pub(crate) mod branch_input;
pub mod environment_clients;
pub mod execution_prompt;
pub mod external_agent;
pub mod input_queue;
pub mod narrative;
pub mod prompt_suggestion;
pub mod read;
pub mod steer;
pub mod wait;

use crate::{
    agent_loop::steer::REPLACED_BY_STEER,
    context::policy::{CompactionStep, ContextPolicy, configured_request},
    history::{HistoryRenderer, StreamedFold},
    host::{
        CancelledFn, CompactionStrategyHost, ContextModelHost, HostError, PrepareModelHost,
        ToolExecutionContext, observe_cell,
    },
    workspace_tools::tool_binding::ToolBinding,
};
use dim_agent_runtime::{
    AgentError, BranchLifecycle, BranchPhase, CAPABILITY_RELOADING, Dispatcher, Line, LoopPhase,
    LoopSnapshot, Names, QueryComparison, QueryFilter, QueryOperand, QueryOutput, QueryPage,
    QueryPick, QuerySelect, QuerySpec, QueryValue, Result, StateCell, Timeline, TimelineQuery,
    TimelineQueryScope,
};
use dim_agent_types::*;
use futures_util::FutureExt;
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, ErrorKind, Key, TypeKey};
use std::collections::{HashMap, HashSet};
use std::num::NonZeroU64;
use std::panic::AssertUnwindSafe;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

#[derive(PartialEq)]
enum Stage {
    Preparing,
    Model,
    Tools,
}
struct Request {
    id: String,
    stage: Stage,
    calls: Vec<ToolCall>,
    call_event_id: Option<String>,
    source: Option<ContextPrepareData>,
    preparation: Option<CancellationToken>,
    started: Vec<String>,
    replaced: bool,
    chain: Option<FailureChain>,
}
struct Preparation {
    through: u64,
    turn_start: u64,
    turn_settled: Arc<AtomicBool>,
    host_config: Option<crate::host_config::HostAdoption>,
    turn_id: String,
    request_id: String,
    recovery: Option<ContextPrepareData>,
    chain: Option<FailureChain>,
    web_search: bool,
}
struct Turn {
    host_config: Option<crate::host_config::HostAdoption>,
    turn_settled: Arc<AtomicBool>,
    id: String,
    opener: Option<String>,
    opened_at: Option<u64>,
    request: Option<Request>,
    ending: bool,
    branch_ended: bool,
    interrupted: Option<String>,
    interrupt_sequence: Option<u64>,
    failed: Option<String>,
    continued: bool,
    deferred: Option<FailureChain>,
    web_search: bool,
}

impl Turn {
    fn opening(id: String) -> Self {
        Self {
            id,
            opener: None,
            host_config: None,
            turn_settled: Arc::new(AtomicBool::new(false)),
            opened_at: None,
            request: None,
            ending: false,
            branch_ended: false,
            interrupted: None,
            interrupt_sequence: None,
            failed: None,
            continued: false,
            deferred: None,
            web_search: false,
        }
    }
}

impl Request {
    fn preparing(
        id: String,
        source: Option<ContextPrepareData>,
        chain: Option<FailureChain>,
    ) -> Self {
        Self {
            id,
            stage: Stage::Preparing,
            calls: Vec::new(),
            call_event_id: None,
            source,
            preparation: None,
            started: Vec::new(),
            replaced: false,
            chain,
        }
    }
}

fn reload_settlement(outcome: &ModelOutputOutcome) -> bool {
    match outcome {
        ModelOutputOutcome::Failed { error, .. } => error == CAPABILITY_RELOADING,
        ModelOutputOutcome::Cancelled { reason } => reason == CAPABILITY_RELOADING,
        ModelOutputOutcome::Completed { .. } => false,
    }
}

struct Applied {
    id: String,
    sequence: u64,
    mode: InputMode,
}
impl Applied {
    fn new(event: &AgentEvent, data: &InputAppliedData) -> Self {
        Self {
            id: data.input_id.clone(),
            sequence: event.sequence,
            mode: data.mode.unwrap_or_default(),
        }
    }
}
struct Command {
    sequence: u64,
    consumed: bool,
    running: Option<CancellationToken>,
}
#[derive(Default)]
struct CompactionSlot {
    command: Option<Command>,
    stop_reason: Option<String>,
}
impl CompactionSlot {
    fn running(&self) -> bool {
        self.command
            .as_ref()
            .is_some_and(|command| command.running.is_some())
    }
    fn waiting(&self) -> bool {
        self.command
            .as_ref()
            .is_some_and(|command| command.consumed && command.running.is_none())
    }
}
pub const ALREADY_IN_PROGRESS: &str = "a compaction is already in progress";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopSubmissionAction {
    Turn { turn_id: String, interrupt: u64 },
    Deleted { sequence: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubmissionStopOutcome {
    Withdrawn { sequence: u64 },
    TurnStopped { sequence: u64 },
    None,
}

pub struct AgentLoop(LoopDriver);

enum LoopDriver {
    Native(Arc<NativeAgentLoop>),
    External(ExternalLoop),
}

type ExternalStop = dyn Fn(&str, String) -> Result<Option<u64>> + Send + Sync;
type ExternalSubmissionStop =
    dyn Fn(&Line, &str, String) -> Result<Option<StopSubmissionAction>> + Send + Sync;

struct ExternalLoop {
    observable: Arc<StateCell<LoopSnapshot>>,
    stop_turn: Box<ExternalStop>,
    stop_submission: Box<ExternalSubmissionStop>,
    branch: String,
    lifecycle: CancellationToken,
    branch_lifecycle: Arc<BranchLifecycle>,
}

impl ExternalLoop {
    fn ensure_open(&self) -> std::result::Result<(), LoopOperationError> {
        if self.branch_lifecycle.phase() >= BranchPhase::Closing {
            return Err(LoopOperationError::Closed {
                message: format!("branch {} is closed", self.branch),
            });
        }
        if self.lifecycle.is_cancelled() {
            return Err(LoopOperationError::Reloading {
                message: CAPABILITY_RELOADING.into(),
            });
        }
        Ok(())
    }

    fn ensure_open_agent(&self) -> Result<()> {
        if self.branch_lifecycle.phase() >= BranchPhase::Closing {
            return Err(AgentError::Closed(format!(
                "branch {} is closed",
                self.branch
            )));
        }
        if self.lifecycle.is_cancelled() {
            return Err(AgentError::Reloading(CAPABILITY_RELOADING.into()));
        }
        Ok(())
    }
}

#[cfg(feature = "testing")]
pub mod testing {
    use std::sync::Mutex;
    use tokio::sync::oneshot;

    type Hold = (String, oneshot::Sender<()>, oneshot::Receiver<()>);
    static HOLDS: Mutex<Vec<Hold>> = Mutex::new(Vec::new());

    pub fn hold_external_stop(turn_id: String) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (arrived, wait) = oneshot::channel();
        let (release, resume) = oneshot::channel();
        HOLDS.lock().unwrap().push((turn_id, arrived, resume));
        (wait, release)
    }

    pub(super) fn pause_if_held(turn_id: &str) {
        let mut holds = HOLDS.lock().unwrap();
        if let Some(index) = holds.iter().position(|(id, ..)| id == turn_id) {
            let (_, arrived, resume) = holds.swap_remove(index);
            drop(holds);
            let _ = arrived.send(());
            tokio::task::block_in_place(|| {
                let _ = resume.blocking_recv();
            });
        }
    }
}

pub fn external_agent_loop(
    observable: Arc<StateCell<LoopSnapshot>>,
    branch_lifecycle: Arc<BranchLifecycle>,
    lifecycle: CancellationToken,
    stop_turn: impl Fn(&str, String) -> Result<Option<u64>> + Send + Sync + 'static,
    stop_submission: impl Fn(&Line, &str, String) -> Result<Option<StopSubmissionAction>>
    + Send
    + Sync
    + 'static,
) -> Arc<AgentLoop> {
    let branch = branch_lifecycle.identity().branch_id;
    Arc::new(AgentLoop(LoopDriver::External(ExternalLoop {
        observable,
        stop_turn: Box::new(stop_turn),
        stop_submission: Box::new(stop_submission),
        branch,
        lifecycle,
        branch_lifecycle,
    })))
}

pub async fn stop_submission(
    line: &Line,
    tree: &crate::timeline_tree::TimelineTree,
    initial_input_id: &str,
    initial_sequence: u64,
    reason: Option<String>,
) -> Result<SubmissionStopOutcome> {
    let branch = line.id().to_owned();
    let mut input_id = initial_input_id.to_owned();
    let mut input_seq = initial_sequence;
    let wait_seq = loop {
        let queue = line.service::<input_queue::InputQueue>()?;
        queue.wait_dispatched(input_seq).await?;
        match input_queue::inspect_for_stop(&queue, &input_id, reason.clone(), line)? {
            input_queue::StopInspection::Ended => return Ok(SubmissionStopOutcome::None),
            input_queue::StopInspection::WaitWithdrawal(seq) => {
                queue.wait_dispatched(seq).await?;
                input_seq = input_seq.max(seq);
            }
            input_queue::StopInspection::AppendedWithdrawal(seq) => {
                let (withdrawal, _) = queue.wait_withdrawal_answer(seq).await?;
                if let input_queue::Withdrawal::Deleted { sequence } = withdrawal {
                    return Ok(SubmissionStopOutcome::Withdrawn { sequence });
                }
                return Err(AgentError::PublicationUnknown(format!(
                    "withdrawal {seq} was accepted, but the input was no longer held"
                )));
            }
            input_queue::StopInspection::Released { wait_seq } => break wait_seq,
            input_queue::StopInspection::Missing { through } => {
                queue.wait_published(through).await?;
                if let Some((next_id, deleted_seq)) =
                    input_queue::latest_replacement(tree, &branch, &input_id, through).await?
                {
                    input_id = next_id;
                    input_seq = deleted_seq;
                    continue;
                }
                break input_seq;
            }
        }
    };
    stop_released(line, &input_id, wait_seq, reason).await
}

async fn stop_released(
    line: &Line,
    input_id: &str,
    wait_seq: u64,
    reason: Option<String>,
) -> Result<SubmissionStopOutcome> {
    line.reached(wait_seq).await.map_err(AgentError::from)?;
    let owner = line.service::<AgentLoop>()?;
    let interrupt_reason = reason.unwrap_or_else(|| "User interrupted the run.".into());
    let action = match &owner.0 {
        LoopDriver::Native(native) => {
            native.ensure_open_agent()?;
            native.stop_submission_inner(line, input_id, interrupt_reason)?
        }
        LoopDriver::External(external) => {
            external.ensure_open_agent()?;
            #[cfg(feature = "testing")]
            testing::pause_if_held(input_id);
            (external.stop_submission)(line, input_id, interrupt_reason)?
        }
    };
    let unknown = |error: AgentError| {
        AgentError::PublicationUnknown(format!(
            "stop for input {input_id} was accepted, but its outcome could not be confirmed: {error}"
        ))
    };
    let sequence = match action {
        Some(StopSubmissionAction::Turn { turn_id, interrupt }) => line
            .wait_turn_stopped(&turn_id, interrupt)
            .await
            .map_err(unknown)?,
        Some(StopSubmissionAction::Deleted { sequence }) => {
            line.context()
                .wait_published(sequence)
                .await
                .map_err(unknown)?;
            line.reached(sequence)
                .await
                .map_err(|error| unknown(error.into()))?;
            sequence
        }
        None => return Ok(SubmissionStopOutcome::None),
    };
    Ok(SubmissionStopOutcome::TurnStopped { sequence })
}

struct NativeAgentLoop {
    turn: Mutex<Option<Turn>>,
    compaction: Mutex<CompactionSlot>,
    projection: Mutex<Option<StreamedFold>>,
    observable: Arc<StateCell<LoopSnapshot>>,
    timeline: Arc<Timeline>,
    interrupted_at: AtomicU64,
    ending: AtomicBool,
    pending: Mutex<Vec<Applied>>,
    claimed: Mutex<HashSet<String>>,
    prepare: Arc<PrepareModelHost>,
    binding: Arc<ToolBinding>,
    prompt: Arc<crate::prompt::Prompt>,
    history: Arc<HistoryRenderer>,
    preparation: Arc<crate::context::preparation::ContextPreparation>,
    guide: Arc<crate::prompt::guide::GuideEntries>,
    branch: String,
    session_id: String,
    policy: Option<ContextPolicy>,
    tasks: TaskTracker,
    lifecycle: CancellationToken,
    branch_lifecycle: Arc<BranchLifecycle>,
    dispatcher: Arc<Dispatcher>,
    ctx: Ctx,
    environments: Option<Key<crate::environment::SessionEnvironments>>,
    files: Option<Key<crate::host::SessionFiles>>,
    staged_files: crate::file_storage::session_files::RemoteStageCache,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum LoopOperationError {
    #[error("{message}")]
    Closed { message: String },
    #[error("{message}")]
    Reloading { message: String },
    #[error("{message}")]
    Commit { message: String },
}

impl From<AgentError> for LoopOperationError {
    fn from(error: AgentError) -> Self {
        let message = error.to_string();
        match error {
            AgentError::Closed(_) | AgentError::BranchEnded(_) => Self::Closed { message },
            AgentError::Reloading(_) => Self::Reloading { message },
            _ => Self::Commit { message },
        }
    }
}

pub async fn submit_prepared(
    line: &Line,
    through: u64,
    input: InputMessageData,
    model: ModelId,
    connection: crate::host::ResolvedModelConnection,
) -> Result<Option<dim_agent_runtime::InputWrite>> {
    let Some(submission) = input.submission_id.clone() else {
        return Err(AgentError::InvalidInput(
            "A prepared turn requires a submission ID".into(),
        ));
    };
    if input.handover.is_some()
        || input.effective_mode() != InputMode::Queue
        || input.user.is_none()
    {
        return Err(AgentError::InvalidInput(
            "A prepared turn requires a new user message".into(),
        ));
    }
    input
        .validate()
        .map_err(|e| AgentError::InvalidInput(e.into()))?;
    let context = line.context();
    let receipt = async || -> Result<_> {
        Ok(context
            .lookup(submission.clone())
            .await?
            .map(|event| dim_agent_runtime::InputWrite {
                event,
                written: false,
            }))
    };
    let current = line.sequence();
    let previous = receipt().await?;
    if previous.is_some()
        || through != current
        || dim_agent_runtime::core::current_parent_call_id().is_some()
    {
        return Ok(previous);
    }
    match start_prepared(line, through, input, model, connection)? {
        Some(write) => Ok(Some(write)),
        None => receipt().await,
    }
}

fn start_prepared(
    line: &Line,
    through: u64,
    mut input: InputMessageData,
    model: ModelId,
    connection: crate::host::ResolvedModelConnection,
) -> Result<Option<dim_agent_runtime::InputWrite>> {
    let dispatch_or_lookup_error = |error| line.dispatch().failure.map_or(error, AgentError::from);
    let owner = line
        .service::<AgentLoop>()
        .map_err(dispatch_or_lookup_error)?;
    let LoopDriver::Native(owner) = &owner.0 else {
        return Ok(None);
    };
    let provider = line
        .service::<crate::model_provider::ModelProvider>()
        .map_err(dispatch_or_lookup_error)?;
    let mut slot = owner.turn.lock().unwrap();
    let progress = line.dispatch();
    if let Some(failure) = progress.failure {
        return Err(failure.into());
    }
    if line.ended()
        || line.is_closing()
        || owner.ensure_open().is_err()
        || owner.ending.load(Ordering::Acquire)
        || progress.sequence != through
        || slot.is_some()
        || owner.compaction.lock().unwrap().command.is_some()
    {
        return Ok(None);
    }
    let turn_id = uuid::Uuid::new_v4().to_string();
    let request_id = uuid::Uuid::new_v4().to_string();
    let input_id = uuid::Uuid::new_v4().to_string();
    let opener = input_id.clone();
    input.handover = Some(InputHandover {
        turn_id: turn_id.clone(),
        request_id: request_id.clone(),
    });
    let mut events = vec![
        EventKind::TurnStart(TurnStartData {
            turn_id: turn_id.clone(),
        })
        .into(),
        EventDraft::from(EventKind::InputMessage(input)).with_id(input_id.clone()),
    ];
    for pending in owner.pending.lock().unwrap().iter() {
        if pending.mode != InputMode::Append {
            return Ok(None);
        }
        events.push(
            EventKind::InputConsumed(InputConsumedData {
                input_id: pending.id.clone(),
            })
            .into(),
        );
    }
    events.extend([
        EventKind::InputConsumed(InputConsumedData { input_id }).into(),
        EventKind::ModelStart(ModelStartData {
            turn_id: turn_id.clone(),
            request_id: request_id.clone(),
        })
        .into(),
    ]);
    let Some(reservation) = crate::model_provider::TurnReservation::acquire(&provider) else {
        return Ok(None);
    };
    let (written, host_config) = owner.binding.start_turn(&owner.prompt, &turn_id, || {
        dim_agent_runtime::core::append_at_dispatch(&owner.dispatcher, through, events)
    })?;
    let Some(events) = written else {
        crate::prompt::clear_turn_pin(&owner.prompt, &turn_id);
        return Ok(None);
    };
    reservation.bind(turn_id.clone(), model, connection);
    let mut turn = Turn::opening(turn_id);
    turn.opener = Some(opener);
    turn.host_config = host_config;
    turn.request = Some(Request::preparing(request_id, None, None));
    *slot = Some(turn);
    Ok(Some(dim_agent_runtime::InputWrite {
        event: events[1].clone(),
        written: true,
    }))
}

#[rutis::service]
impl AgentLoop {
    pub fn compact(&self) -> std::result::Result<u64, LoopOperationError> {
        match &self.0 {
            LoopDriver::Native(native) => {
                native.ensure_open()?;
                native.compact_inner().map_err(LoopOperationError::from)
            }
            LoopDriver::External(external) => {
                external.ensure_open()?;
                Err(LoopOperationError::Commit {
                    message: "context compaction is managed by the external agent".into(),
                })
            }
        }
    }

    pub fn stop_turn(
        &self,
        turn_id: String,
        reason: String,
    ) -> std::result::Result<Option<u64>, LoopOperationError> {
        match &self.0 {
            LoopDriver::Native(native) => {
                native.ensure_open()?;
                native
                    .stop_turn_inner(&turn_id, reason)
                    .map_err(LoopOperationError::from)
            }
            LoopDriver::External(external) => {
                external.ensure_open()?;
                #[cfg(feature = "testing")]
                testing::pause_if_held(&turn_id);
                (external.stop_turn)(&turn_id, reason).map_err(LoopOperationError::from)
            }
        }
    }

    pub fn state(&self) -> LoopSnapshot {
        match &self.0 {
            LoopDriver::Native(native) => native.observable.get(),
            LoopDriver::External(external) => external.observable.get(),
        }
    }

    #[allow(
        clippy::type_complexity,
        reason = "rutis::service parses the raw callback type syntax"
    )]
    pub async fn observe(
        &self,
        listener: Arc<
            dyn Fn(LoopSnapshot) -> BoxFuture<'static, std::result::Result<(), rutis::Error>>
                + Send
                + Sync,
        >,
        cancelled: CancelledFn,
    ) {
        match &self.0 {
            LoopDriver::Native(native) => {
                observe_cell(&native.observable, &native.lifecycle, listener, cancelled).await
            }
            LoopDriver::External(external) => {
                observe_cell(
                    &external.observable,
                    &external.lifecycle,
                    listener,
                    cancelled,
                )
                .await
            }
        }
    }
}

#[cfg(feature = "testing")]
pub trait AgentLoopTestExt {
    fn fail_dispatch_for_test(&self, error: AgentError);
    fn rebuild_for_test(&self) -> BoxFuture<'_, Result<(bool, u64)>>;
}

#[cfg(feature = "testing")]
impl AgentLoopTestExt for AgentLoop {
    fn fail_dispatch_for_test(&self, error: AgentError) {
        if let LoopDriver::Native(native) = &self.0 {
            native.dispatcher.fail(error.into());
        }
    }

    fn rebuild_for_test(&self) -> BoxFuture<'_, Result<(bool, u64)>> {
        Box::pin(async move {
            let LoopDriver::Native(native) = &self.0 else {
                return Ok((false, 0));
            };
            native.rebuild().await?;
            Ok((
                native.ending.load(Ordering::Acquire),
                native.interrupted_at.load(Ordering::Acquire),
            ))
        })
    }
}

impl NativeAgentLoop {
    fn ensure_open(&self) -> std::result::Result<(), LoopOperationError> {
        if self.branch_lifecycle.phase() >= BranchPhase::Closing {
            return Err(LoopOperationError::Closed {
                message: format!("branch {} is closed", self.branch),
            });
        }
        if self.lifecycle.is_cancelled() {
            return Err(LoopOperationError::Reloading {
                message: CAPABILITY_RELOADING.into(),
            });
        }
        Ok(())
    }
    fn ensure_open_agent(&self) -> Result<()> {
        if self.branch_lifecycle.phase() >= BranchPhase::Closing {
            return Err(AgentError::Closed(format!(
                "branch {} is closed",
                self.branch
            )));
        }
        if self.lifecycle.is_cancelled() {
            return Err(AgentError::Reloading(CAPABILITY_RELOADING.into()));
        }
        Ok(())
    }
    fn clear_projection(&self) {
        *self.projection.lock().unwrap() = None;
    }
    fn publish(&self, slot: &Option<Turn>) {
        let open = slot.as_ref().filter(|turn| turn.opened_at.is_some());
        let phase = match slot {
            Some(turn) if turn.interrupted.is_some() => LoopPhase::Stopping,
            Some(turn) if turn.opened_at.is_some() => LoopPhase::Running,
            _ => LoopPhase::Idle,
        };
        let snapshot = LoopSnapshot {
            phase,
            turn_id: open.map(|turn| turn.id.clone()),
        };
        if self.observable.get() != snapshot {
            self.observable.set(snapshot);
        }
    }
    fn first_driving_input(&self) -> Option<String> {
        if self.ending.load(Ordering::Acquire) {
            return None;
        }
        let interrupted_at = self.interrupted_at.load(Ordering::Acquire);
        let claimed = self.claimed.lock().unwrap();
        self.pending
            .lock()
            .unwrap()
            .iter()
            .find(|input| {
                input.mode != InputMode::Append
                    && input.sequence > interrupted_at
                    && !claimed.contains(&input.id)
            })
            .map(|input| input.id.clone())
    }
    fn driven(&self) -> bool {
        self.first_driving_input().is_some()
    }
    fn compact_inner(&self) -> Result<u64> {
        let mut compaction = self.compaction.lock().unwrap();
        if self.ending.load(Ordering::Acquire) {
            return Err(AgentError::BranchEnded(self.branch.clone()));
        }
        if let Some(command) = &compaction.command {
            return Ok(command.sequence);
        }
        let sequence = self
            .timeline
            .append(EventKind::ContextCompact(ContextCompactData {}).into())?
            .sequence;
        compaction.command = Some(Command {
            sequence,
            consumed: false,
            running: None,
        });
        Ok(sequence)
    }
    fn stop_turn_inner(&self, turn_id: &str, reason: String) -> Result<Option<u64>> {
        let mut slot = self.turn.lock().unwrap();
        let Some(turn) = slot
            .as_mut()
            .filter(|turn| turn.id == turn_id && !turn.ending && turn.interrupted.is_none())
        else {
            return Ok(None);
        };
        let Some(sequence) = dim_agent_runtime::core::try_interrupt_turn(&self.timeline, &reason)?
        else {
            return Ok(None);
        };
        turn.interrupted = Some(reason);
        turn.interrupt_sequence = Some(sequence);
        Ok(Some(sequence))
    }
    fn stop_submission_inner(
        &self,
        line: &Line,
        input_id: &str,
        reason: String,
    ) -> Result<Option<StopSubmissionAction>> {
        let mut slot = self.turn.lock().unwrap();
        self.ensure_open_agent()?;
        if let Some(turn) = slot.as_mut() {
            if turn.opener.as_deref() == Some(input_id) {
                if turn.ending || turn.interrupted.is_some() {
                    return Ok(None);
                }
                let Some(sequence) =
                    dim_agent_runtime::core::try_interrupt_turn(&self.timeline, &reason)?
                else {
                    return Ok(None);
                };
                turn.interrupted = Some(reason);
                turn.interrupt_sequence = Some(sequence);
                return Ok(Some(StopSubmissionAction::Turn {
                    turn_id: turn.id.clone(),
                    interrupt: sequence,
                }));
            }
            if !turn.ending && turn.interrupted.is_none() && turn.failed.is_none() {
                return Ok(None);
            }
        }
        if self.ending.load(Ordering::Acquire) {
            return Ok(None);
        }
        let interrupted_at = self.interrupted_at.load(Ordering::Acquire);
        let claimed = self.claimed.lock().unwrap();
        let mut pending = self.pending.lock().unwrap();
        let Some(index) = pending.iter().position(|input| {
            input.mode != InputMode::Append
                && input.sequence > interrupted_at
                && !claimed.contains(&input.id)
        }) else {
            return Ok(None);
        };
        if pending[index].id != input_id {
            return Ok(None);
        }
        #[cfg(feature = "testing")]
        testing::pause_if_held(input_id);
        let Some(sequence) = line.append_if_active(EventKind::InputDeleted(InputDeletedData {
            input_id: input_id.to_owned(),
        }))?
        else {
            return Ok(None);
        };
        pending.remove(index);
        Ok(Some(StopSubmissionAction::Deleted { sequence }))
    }
    fn try_start(&self, slot: &mut Option<Turn>) -> Result<()> {
        if slot.is_some()
            || self.lifecycle.is_cancelled()
            || self.compaction.lock().unwrap().running()
        {
            return Ok(());
        }
        let Some(opener) = self.first_driving_input() else {
            return Ok(());
        };
        let id = uuid::Uuid::new_v4().to_string();
        let mut turn = Turn::opening(id.clone());
        turn.opener = Some(opener);
        let (_, host_config) = self.binding.start_turn(&self.prompt, &id, || {
            self.timeline.append(
                EventKind::TurnStart(TurnStartData {
                    turn_id: id.clone(),
                })
                .into(),
            )
        })?;
        turn.host_config = host_config;
        *slot = Some(turn);
        Ok(())
    }
    fn end(&self, turn: &mut Turn, outcome: TurnOutcome) -> Result<()> {
        let calls = if let Some(request) = turn
            .request
            .as_ref()
            .filter(|request| request.stage == Stage::Tools && request.call_event_id.is_none())
        {
            let mut calls: Vec<&ToolCall> = request.calls.iter().collect();
            let mut starts = HashMap::new();
            for (index, id) in request.started.iter().enumerate() {
                starts.entry(id.as_str()).or_insert(index);
            }
            calls.sort_by_key(|call| starts.get(call.id.as_str()).copied());
            calls.into_iter().map(|call| call.id.clone()).collect()
        } else {
            Vec::new()
        };
        self.settle_turn(turn, outcome, calls)
    }
    fn settle_turn(&self, turn: &mut Turn, outcome: TurnOutcome, calls: Vec<String>) -> Result<()> {
        if turn.ending {
            return Err(AgentError::fault("Loop", "turn ended twice"));
        }
        turn.ending = true;
        self.clear_projection();
        let outcome = match &turn.failed {
            Some(error) => TurnOutcome::Failed {
                error: error.clone(),
            },
            None => outcome,
        };
        let mut events = Vec::new();
        if let TurnOutcome::Cancelled { .. } = &outcome
            && !self.ending.load(Ordering::Acquire)
            && let Some(through) = turn.interrupt_sequence
            && let Some(opener) = &turn.opener
        {
            events = self.claim_inputs(through, Some(opener));
        }
        if !calls.is_empty() {
            let request = turn
                .request
                .as_ref()
                .expect("undispatched calls belong to a request");
            let reason = match &outcome {
                TurnOutcome::Completed { reason } | TurnOutcome::Cancelled { reason } => reason,
                TurnOutcome::Failed { error } => error,
            };
            events.push(
                EventKind::ToolResult(ToolResultData {
                    turn_id: turn.id.clone(),
                    request_id: request.id.clone(),
                    call_event_id: None,
                    results: calls
                        .into_iter()
                        .map(|call_id| ToolCallResult {
                            call_id,
                            result: ToolResult::error(format!("Tool was not executed: {reason}")),
                        })
                        .collect(),
                })
                .into(),
            );
        }
        dim_agent_runtime::core::append_turn_end(
            &self.timeline,
            events,
            TurnEndData {
                turn_id: turn.id.clone(),
                outcome,
            },
            turn.interrupted.as_deref(),
        )
    }
    fn next_model(
        self: &Arc<Self>,
        turn: &mut Turn,
        source: Option<ContextPrepareData>,
        chain: Option<FailureChain>,
        at: u64,
    ) -> Result<()> {
        if let Some(error) = turn.failed.clone() {
            return self.end(turn, TurnOutcome::Failed { error });
        }
        if let Some(reason) = &turn.interrupted {
            return self.end(
                turn,
                TurnOutcome::Cancelled {
                    reason: reason.clone(),
                },
            );
        }
        if turn.branch_ended {
            return self.end(
                turn,
                TurnOutcome::Completed {
                    reason: "branch_end".into(),
                },
            );
        }
        if source.is_none() {
            let mut compaction = self.compaction.lock().unwrap();
            if compaction.running() {
                turn.request = None;
                turn.deferred = chain;
                return Ok(());
            }
            if compaction.waiting() {
                turn.request = None;
                turn.deferred = chain;
                self.start_step(&mut compaction, Some(turn.id.clone()), at);
                return Ok(());
            }
        }
        self.start_request(turn, source, chain)
    }
    fn cancel_compaction(
        &self,
        compaction: &mut CompactionSlot,
        turn_id: Option<String>,
        command: u64,
        through: u64,
        reason: String,
    ) -> Result<()> {
        self.timeline.append(
            EventKind::ContextCompaction(ContextCompactionData {
                turn_id,
                request_id: None,
                command: Some(command),
                start: None,
                through,
                outcome: ContextCompactionResult::Cancelled { reason },
            })
            .into(),
        )?;
        compaction.command = None;
        Ok(())
    }
    fn start_step(
        self: &Arc<Self>,
        compaction: &mut CompactionSlot,
        turn_id: Option<String>,
        through: u64,
    ) {
        if self.lifecycle.is_cancelled() {
            return;
        }
        self.clear_projection();
        let cancel = self.lifecycle.child_token();
        let command = compaction.command.as_mut().expect("a waiting step");
        command.running = Some(cancel.clone());
        let command = command.sequence;
        compaction.stop_reason = None;
        let owner = self.clone();
        self.tasks.spawn(async move {
            let result = AssertUnwindSafe(owner.run_step(turn_id, command, through, cancel))
                .catch_unwind()
                .await
                .map_err(|panic| AgentError::fault("Loop", dim_agent_runtime::panic_message(panic)))
                .and_then(|result| result);
            if let Err(error) = result {
                owner.dispatcher.fail(error.into());
            }
        });
    }
    async fn run_step(
        &self,
        turn_id: Option<String>,
        command: u64,
        through: u64,
        cancel: CancellationToken,
    ) -> Result<()> {
        let unstarted = |outcome| {
            self.timeline.append(
                EventKind::ContextCompaction(ContextCompactionData {
                    turn_id: turn_id.clone(),
                    request_id: None,
                    command: Some(command),
                    start: None,
                    through,
                    outcome,
                })
                .into(),
            )?;
            Ok(())
        };
        let failed = |error: String| {
            unstarted(ContextCompactionResult::Failed {
                error,
                diagnostics: None,
            })
        };
        let cancelled = || {
            if self.lifecycle.is_cancelled() {
                return CAPABILITY_RELOADING.to_owned();
            }
            self.compaction
                .lock()
                .unwrap()
                .stop_reason
                .clone()
                .unwrap_or_else(|| "Operation cancelled".to_owned())
        };
        let Some(policy) = &self.policy else {
            return failed("Context compaction is not available".into());
        };
        let (context, history) = self
            .history
            .rendered_context(&self.timeline, through)
            .await?;
        let tool_mode = self.binding.effective_mode();
        let Some(request) = configured_request(
            &crate::context::policy::PolicyContext::from_context(context.clone()),
            &history,
            tool_mode,
        ) else {
            return failed("Context is not configured; adopt a model first".into());
        };
        let view = policy
            .view(
                request,
                crate::context::policy::PolicyContext::from_context(context),
                history,
                through,
                Vec::new(),
            )
            .await
            .map_err(|error| AgentError::fault("Loop", error.to_string()))?;
        let model = match policy
            .resolver
            .resolve(view.prepared.clone(), cancel.clone())
            .await
        {
            Ok(_) | Err(_) if cancel.is_cancelled() => {
                return unstarted(ContextCompactionResult::Cancelled {
                    reason: cancelled(),
                });
            }
            Ok(model) => model,
            Err(error) => return failed(error.to_string()),
        };
        let estimate = ContextPolicy::local_estimate(&view.prepared, model.as_ref());
        policy
            .compact_step(
                CompactionStep {
                    turn_id,
                    request_id: None,
                    command: Some(command),
                    through,
                    trigger: CompactionTrigger::Manual,
                    provider_budget: None,
                },
                &view,
                model,
                &estimate,
                cancel,
                &cancelled,
            )
            .await
            .map_err(|error| match error {
                HostError::Cancelled(reason) => AgentError::Cancelled(reason),
                error => AgentError::fault("Loop", error.to_string()),
            })?;
        Ok(())
    }
    fn claim_inputs(&self, through: u64, required_opener: Option<&str>) -> Vec<EventDraft> {
        let mut claimed = self.claimed.lock().unwrap();
        let pending = self.pending.lock().unwrap();
        if let Some(opener) = required_opener
            && (claimed.contains(opener) || !pending.iter().any(|input| input.id == opener))
        {
            return Vec::new();
        }
        pending
            .iter()
            .filter(|input| input.sequence <= through && claimed.insert(input.id.clone()))
            .map(|input| {
                EventKind::InputConsumed(InputConsumedData {
                    input_id: input.id.clone(),
                })
                .into()
            })
            .collect()
    }
    fn start_request(
        &self,
        turn: &mut Turn,
        source: Option<ContextPrepareData>,
        chain: Option<FailureChain>,
    ) -> Result<()> {
        let mut events = match source {
            Some(_) => Vec::new(),
            None => self.claim_inputs(u64::MAX, None),
        };
        let id = uuid::Uuid::new_v4().to_string();
        events.push(
            EventKind::ModelStart(ModelStartData {
                turn_id: turn.id.clone(),
                request_id: id.clone(),
            })
            .into(),
        );
        for event in events {
            self.timeline.append(event)?;
        }
        turn.request = Some(Request::preparing(id, source, chain));
        Ok(())
    }
    fn steer(&self, turn: &mut Turn) {
        if turn.opened_at.is_none()
            || turn.ending
            || turn.interrupted.is_some()
            || turn.failed.is_some()
            || !self.driven()
        {
            return;
        }
        let Some(request) = turn
            .request
            .as_mut()
            .filter(|request| request.stage != Stage::Tools)
        else {
            return;
        };
        request.replaced = true;
        if let Some(cancel) = &request.preparation {
            cancel.cancel();
        }
    }
    async fn rebuild(&self) -> Result<u64> {
        let through = self.timeline.committed();
        let equal = |path: &str, value: serde_json::Value| QueryFilter::Compare {
            left: QueryOperand::Field { path: path.into() },
            comparison: QueryComparison::Eq,
            right: QueryOperand::Value { value },
        };
        let related = |inner: &str, outer: &str| QueryFilter::Compare {
            left: QueryOperand::Field { path: inner.into() },
            comparison: QueryComparison::Eq,
            right: QueryOperand::Outer { path: outer.into() },
        };
        let current = |handover| QueryFilter::And {
            conditions: vec![
                equal("kind", "input/message".into()),
                if handover {
                    QueryFilter::Present {
                        value: QueryOperand::Field {
                            path: "data.handover".into(),
                        },
                    }
                } else {
                    QueryFilter::Not {
                        condition: Box::new(QueryFilter::Present {
                            value: QueryOperand::Field {
                                path: "data.handover".into(),
                            },
                        }),
                    }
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
                                related("data.input_id", "id"),
                            ],
                        }),
                    }),
                },
            ],
        };
        let mut query = TimelineQuery {
            scope: TimelineQueryScope::Branch,
            from: None,
            through: Some(through),
            include_publishing: true,
            query: QuerySpec {
                filter: Some(QueryFilter::Or {
                    conditions: vec![current(false), current(true)],
                }),
                select: QuerySelect::Fields {
                    fields: vec!["id".into()],
                },
                group_by: vec![],
                pick: None,
                order_by: vec![],
            },
            page: Some(QueryPage {
                limit: NonZeroU64::new(256).unwrap(),
                after: None,
            }),
        };
        let mut pending = Vec::new();
        loop {
            let reply = self.timeline.query(query.clone()).await?;
            let QueryOutput::Rows { rows } = reply.result else {
                unreachable!("Loop selects applied input fields")
            };
            let ids = rows
                .into_iter()
                .map(|row| {
                    let [QueryValue::Value { value }] = <[_; 1]>::try_from(row.values).unwrap()
                    else {
                        unreachable!("current input identity")
                    };
                    value
                })
                .collect::<Vec<_>>();
            let no_inputs = ids.is_empty();
            let mut applied = query.clone();
            applied.query.filter = Some(QueryFilter::And {
                conditions: vec![
                    equal("kind", "input/applied".into()),
                    QueryFilter::In {
                        value: QueryOperand::Field {
                            path: "data.input_id".into(),
                        },
                        values: ids,
                    },
                ],
            });
            applied.query.select = QuerySelect::Fields {
                fields: vec![
                    "data.input_id".into(),
                    "data.mode".into(),
                    "position.sequence".into(),
                ],
            };
            applied.page.as_mut().unwrap().after = None;
            let rows = if no_inputs {
                Vec::new()
            } else {
                let QueryOutput::Rows { rows } = self.timeline.query(applied).await?.result else {
                    unreachable!("applied input fields")
                };
                rows
            };
            for row in rows {
                let Ok(
                    [
                        QueryValue::Value {
                            value: serde_json::Value::String(id),
                        },
                        mode,
                        QueryValue::Value {
                            value: serde_json::Value::Number(sequence),
                        },
                    ],
                ) = <[_; 3]>::try_from(row.values)
                else {
                    return Err(AgentError::fault(
                        "Loop",
                        "an applied input has no identity or sequence",
                    ));
                };
                let mode = match mode {
                    QueryValue::Missing => InputMode::default(),
                    QueryValue::Value { value } => serde_json::from_value(value)
                        .map_err(|error| AgentError::fault("Loop", error.to_string()))?,
                    QueryValue::Elements { .. } => unreachable!("an applied input mode is scalar"),
                };
                pending.push(Applied {
                    id,
                    mode,
                    sequence: sequence
                        .as_u64()
                        .expect("applied sequences are unsigned integers"),
                });
            }
            let Some(next) = reply.next else {
                break;
            };
            query.page.as_mut().expect("pending inputs are paged").after = Some(next);
        }
        pending.sort_by_key(|input| input.sequence);
        *self.pending.lock().unwrap() = pending;
        query
            .page
            .as_mut()
            .expect("control queries are paged")
            .after = None;
        let branch_scope = serde_json::to_value(InterruptScope::Branch)
            .map_err(|error| AgentError::fault("Loop", error.to_string()))?;
        query.query.pick = Some(QueryPick::Last);
        query.query.filter = Some(QueryFilter::And {
            conditions: vec![
                equal("kind", "stop/interrupt".into()),
                QueryFilter::Not {
                    condition: Box::new(equal("data.scope", branch_scope)),
                },
            ],
        });
        query.query.select = QuerySelect::Fields {
            fields: vec!["position.sequence".into()],
        };
        let reply = self.timeline.query(query.clone()).await?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("Loop selects the last interrupt position")
        };
        if let Some(row) = rows.into_iter().next() {
            let [
                QueryValue::Value {
                    value: serde_json::Value::Number(sequence),
                },
            ] = row.values.as_slice()
            else {
                return Err(AgentError::fault("Loop", "an interrupt has no sequence"));
            };
            self.interrupted_at.store(
                sequence
                    .as_u64()
                    .expect("interrupt sequences are unsigned integers"),
                Ordering::Release,
            );
        } else {
            self.interrupted_at.store(0, Ordering::Release);
        }
        let mut ending = query.clone();
        ending.query.pick = Some(QueryPick::Last);
        ending.query.filter = Some(equal("kind", "branch/end".into()));
        ending.query.select = QuerySelect::Fields {
            fields: vec!["position.sequence".into()],
        };
        let reply = self.timeline.query(ending).await?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("Loop selects the branch end position")
        };
        let ending = !rows.is_empty();
        query.query.pick = None;
        query.query.select = QuerySelect::Fields {
            fields: [
                "kind",
                "position.sequence",
                "data.command",
                "data.turn_id",
                "data.through",
            ]
            .map(String::from)
            .to_vec(),
        };
        query.query.filter = Some(QueryFilter::Or {
            conditions: vec![
                QueryFilter::And {
                    conditions: vec![
                        equal("kind", "context/compaction-start".into()),
                        QueryFilter::Present {
                            value: QueryOperand::Field {
                                path: "data.command".into(),
                            },
                        },
                        QueryFilter::Not {
                            condition: Box::new(QueryFilter::Exists {
                                condition: Box::new(QueryFilter::And {
                                    conditions: vec![
                                        equal("kind", "context/compaction".into()),
                                        related("data.start", "position.sequence"),
                                    ],
                                }),
                            }),
                        },
                    ],
                },
                QueryFilter::And {
                    conditions: vec![
                        equal("kind", "context/compact".into()),
                        QueryFilter::Not {
                            condition: Box::new(QueryFilter::Exists {
                                condition: Box::new(QueryFilter::And {
                                    conditions: vec![
                                        QueryFilter::In {
                                            value: QueryOperand::Field {
                                                path: "kind".into(),
                                            },
                                            values: vec![
                                                "context/compaction".into(),
                                                "context/compaction-start".into(),
                                            ],
                                        },
                                        related("data.command", "position.sequence"),
                                    ],
                                }),
                            }),
                        },
                    ],
                },
            ],
        });
        loop {
            let reply = self.timeline.query(query.clone()).await?;
            let QueryOutput::Rows { rows } = reply.result else {
                unreachable!("Loop selects unsettled compaction fields")
            };
            for row in rows {
                let Ok(
                    [
                        QueryValue::Value {
                            value: serde_json::Value::String(kind),
                        },
                        QueryValue::Value {
                            value: serde_json::Value::Number(sequence),
                        },
                        command,
                        turn_id,
                        boundary,
                    ],
                ) = <[_; 5]>::try_from(row.values)
                else {
                    return Err(AgentError::fault(
                        "Loop",
                        "a compaction operation has no kind or sequence",
                    ));
                };
                let sequence = sequence
                    .as_u64()
                    .expect("compaction sequences are unsigned integers");
                let (turn_id, command, start, boundary) = if kind == "context/compact" {
                    (None, sequence, None, sequence)
                } else {
                    let (
                        QueryValue::Value {
                            value: serde_json::Value::Number(command),
                        },
                        QueryValue::Value {
                            value: serde_json::Value::Number(boundary),
                        },
                    ) = (command, boundary)
                    else {
                        return Err(AgentError::fault(
                            "Loop",
                            "a manual compaction has no command or boundary",
                        ));
                    };
                    let turn_id = match turn_id {
                        QueryValue::Missing => None,
                        QueryValue::Value {
                            value: serde_json::Value::String(id),
                        } => Some(id),
                        _ => {
                            return Err(AgentError::fault(
                                "Loop",
                                "a compaction turn identity must be a string",
                            ));
                        }
                    };
                    (
                        turn_id,
                        command
                            .as_u64()
                            .expect("command sequences are unsigned integers"),
                        Some(sequence),
                        boundary
                            .as_u64()
                            .expect("compaction boundaries are unsigned integers"),
                    )
                };
                self.timeline.append(
                    EventKind::ContextCompaction(ContextCompactionData {
                        turn_id,
                        request_id: None,
                        command: Some(command),
                        start,
                        through: boundary,
                        outcome: ContextCompactionResult::Cancelled {
                            reason: CAPABILITY_RELOADING.into(),
                        },
                    })
                    .into(),
                )?;
            }
            let Some(next) = reply.next else {
                break;
            };
            query
                .page
                .as_mut()
                .expect("compaction operations are paged")
                .after = Some(next);
        }
        query
            .page
            .as_mut()
            .expect("turn control queries are paged")
            .after = None;
        query.query.pick = Some(QueryPick::Last);
        query.query.filter = Some(QueryFilter::In {
            value: QueryOperand::Field {
                path: "kind".into(),
            },
            values: vec!["turn/start".into(), "turn/end".into()],
        });
        query.query.select = QuerySelect::Fields {
            fields: vec![
                "kind".into(),
                "data.turn_id".into(),
                "position.sequence".into(),
            ],
        };
        let reply = self.timeline.query(query.clone()).await?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("Loop selects the latest turn control fields")
        };
        let mut restored = None;
        if let Some(row) = rows.into_iter().next() {
            let Ok(
                [
                    QueryValue::Value {
                        value: serde_json::Value::String(kind),
                    },
                    QueryValue::Value {
                        value: serde_json::Value::String(id),
                    },
                    QueryValue::Value {
                        value: serde_json::Value::Number(sequence),
                    },
                ],
            ) = <[_; 3]>::try_from(row.values)
            else {
                return Err(AgentError::fault(
                    "Loop",
                    "a turn control event has no identity or position",
                ));
            };
            if kind == "turn/start" {
                restored = Some(Turn {
                    host_config: None,
                    turn_settled: Arc::new(AtomicBool::new(true)),
                    id,
                    opener: None,
                    opened_at: Some(
                        sequence
                            .as_u64()
                            .expect("turn sequences are unsigned integers"),
                    ),
                    request: None,
                    ending: false,
                    branch_ended: false,
                    interrupted: None,
                    interrupt_sequence: None,
                    failed: Some(CAPABILITY_RELOADING.into()),
                    continued: false,
                    deferred: None,
                    web_search: false,
                });
                query.from = Some(TimelinePosition {
                    branch_id: self.branch.clone(),
                    sequence: sequence
                        .as_u64()
                        .expect("turn sequences are unsigned integers"),
                });
            }
        }
        let mut handed_over = false;
        let mut completed = Vec::<String>::new();
        if let Some(turn) = restored.as_mut() {
            let mut latest = query.clone();
            latest.query.filter = Some(QueryFilter::And {
                conditions: vec![
                    equal("kind", "step/model-start".into()),
                    equal("data.turn_id", turn.id.clone().into()),
                    QueryFilter::Not {
                        condition: Box::new(QueryFilter::Present {
                            value: QueryOperand::Field {
                                path: "parent_call_id".into(),
                            },
                        }),
                    },
                ],
            });
            latest.query.select = QuerySelect::Fields {
                fields: vec!["position.sequence".into()],
            };
            let QueryOutput::Rows { rows } = self.timeline.query(latest).await?.result else {
                unreachable!("latest request position")
            };
            let sequence = match rows.first().and_then(|row| row.values.first()) {
                Some(QueryValue::Value { value }) => value.as_u64().expect("request sequence"),
                _ => through,
            };
            query.from = Some(TimelinePosition {
                branch_id: self.branch.clone(),
                sequence,
            });
            query.query.pick = None;
            query.query.filter = Some(QueryFilter::In {
                value: QueryOperand::Field {
                    path: "kind".into(),
                },
                values: [
                    "step/model-start",
                    "context/prepare",
                    "step/tool-use-start",
                    "step/tool-use",
                    "step/model-output-end",
                    "step/tool-call",
                    "step/tool-result",
                    "stop/interrupt",
                ]
                .map(serde_json::Value::from)
                .to_vec(),
            });
            query.query.select = QuerySelect::Fields {
                fields: [
                    "kind",
                    "id",
                    "data.request_id",
                    "data.call_id",
                    "data.call.id",
                    "data.status",
                    "data.call_event_id",
                    "data.reason",
                    "parent_call_id",
                ]
                .map(String::from)
                .to_vec(),
            };
            loop {
                let reply = self.timeline.query(query.clone()).await?;
                let QueryOutput::Rows { rows } = reply.result else {
                    unreachable!("Loop selects current turn control fields")
                };
                for row in rows {
                    let Ok(
                        [
                            QueryValue::Value {
                                value: serde_json::Value::String(kind),
                            },
                            QueryValue::Value {
                                value: serde_json::Value::String(id),
                            },
                            request_id,
                            call_id,
                            completed_id,
                            status,
                            dispatch,
                            reason,
                            parent_call_id,
                        ],
                    ) = <[_; 9]>::try_from(row.values)
                    else {
                        return Err(AgentError::fault(
                            "Loop",
                            "a request control event has no kind or identity",
                        ));
                    };
                    if matches!(
                        parent_call_id,
                        QueryValue::Value {
                            value: serde_json::Value::String(_)
                        }
                    ) {
                        continue;
                    }
                    if kind == "stop/interrupt" {
                        let QueryValue::Value {
                            value: serde_json::Value::String(reason),
                        } = reason
                        else {
                            return Err(AgentError::fault("Loop", "an interrupt has no reason"));
                        };
                        turn.interrupted = Some(reason);
                        continue;
                    }
                    if kind == "step/model-start" {
                        let QueryValue::Value {
                            value: serde_json::Value::String(id),
                        } = request_id
                        else {
                            return Err(AgentError::fault(
                                "Loop",
                                "a model start has no request identity",
                            ));
                        };
                        turn.request = Some(Request {
                            id,
                            stage: Stage::Model,
                            calls: Vec::new(),
                            call_event_id: None,
                            source: None,
                            preparation: None,
                            started: Vec::new(),
                            replaced: false,
                            chain: None,
                        });
                        handed_over = false;
                        completed.clear();
                        continue;
                    }
                    let Some(request) = turn.request.as_mut() else {
                        continue;
                    };
                    match kind.as_str() {
                        "context/prepare" => handed_over = true,
                        "step/tool-use-start" => {
                            let QueryValue::Value {
                                value: serde_json::Value::String(id),
                            } = call_id
                            else {
                                return Err(AgentError::fault(
                                    "Loop",
                                    "a tool-use start has no call identity",
                                ));
                            };
                            request.started.push(id);
                        }
                        "step/tool-use" => {
                            let QueryValue::Value {
                                value: serde_json::Value::String(id),
                            } = completed_id
                            else {
                                return Err(AgentError::fault(
                                    "Loop",
                                    "a tool-use has no call identity",
                                ));
                            };
                            completed.push(id);
                        }
                        "step/model-output-end" => {
                            if matches!(status, QueryValue::Value { value: serde_json::Value::String(ref status) } if status == "completed")
                            {
                                request.stage = Stage::Tools;
                            } else {
                                turn.request = None;
                                completed.clear();
                            }
                        }
                        "step/tool-call" => request.call_event_id = Some(id),
                        "step/tool-result" if !matches!(dispatch, QueryValue::Missing) => {
                            turn.request = None;
                            completed.clear();
                        }
                        _ => (),
                    }
                }
                let Some(next) = reply.next else {
                    break;
                };
                query
                    .page
                    .as_mut()
                    .expect("request controls are paged")
                    .after = Some(next);
            }
        }
        let mut slot = self.turn.lock().unwrap();
        self.clear_projection();
        *slot = restored;
        self.ending.store(ending, Ordering::Release);
        self.publish(&slot);
        match slot.as_mut() {
            None => self.try_start(&mut slot)?,
            Some(turn) => {
                if let Some(request) = turn
                    .request
                    .as_ref()
                    .filter(|request| request.stage == Stage::Model && !handed_over)
                {
                    self.timeline.append(
                        EventKind::ModelOutputEnd(ModelOutputEndData {
                            turn_id: turn.id.clone(),
                            request_id: request.id.clone(),
                            outcome: ModelOutputOutcome::Failed {
                                error: CAPABILITY_RELOADING.into(),
                                budget: None,
                                presentation: None,
                                failure: None,
                            },
                        })
                        .into(),
                    )?;
                } else if !turn.request.as_ref().is_some_and(|request| {
                    request.stage == Stage::Model || request.call_event_id.is_some()
                }) {
                    if let Some(request) = &turn.request {
                        let mut starts = HashMap::new();
                        for (index, id) in request.started.iter().enumerate() {
                            starts.entry(id.as_str()).or_insert(index);
                        }
                        completed.sort_by_key(|id| starts.get(id.as_str()).copied());
                    }
                    self.settle_turn(
                        turn,
                        TurnOutcome::Failed {
                            error: CAPABILITY_RELOADING.into(),
                        },
                        completed,
                    )?;
                }
            }
        }
        self.binding.retain_only(
            slot.as_ref()
                .and_then(|turn| turn.request.as_ref())
                .map(|request| request.id.as_str()),
        );
        Ok(through)
    }
    fn start_preparation(self: &Arc<Self>, preparation: Preparation) -> CancellationToken {
        let cancel = self.lifecycle.child_token();
        let result_cancel = cancel.clone();
        let owner = self.clone();
        self.tasks.spawn(async move {
            let Preparation {
                mut through,
                turn_start,
                turn_settled,
                host_config,
                turn_id,
                request_id,
                recovery,
                chain,
                web_search,
            } = preparation;
            let previous = owner.projection.lock().unwrap().take();
            let work = AssertUnwindSafe(async {
                if !turn_settled.load(Ordering::Acquire) {
                    #[cfg(feature = "testing")]
                    crate::prompt::testing::preparing(&owner.session_id, &owner.branch).await;
                    if let Some(snapshot) = host_config {
                        owner
                            .dispatcher
                            .reached(turn_start)
                            .await
                            .map_err(AgentError::from)?;
                        let delivery = crate::prompt::TurnDelivery {
                            turn_id: turn_id.clone(),
                            request_id: request_id.clone(),
                        };
                        owner
                            .binding
                            .adopt_host(
                                &owner.prompt,
                                &owner.timeline,
                                snapshot,
                                delivery,
                                &cancel,
                            )
                            .await?;
                    }
                    turn_settled.store(true, Ordering::Release);
                }
                let environments = owner.environments.as_ref().and_then(|k| owner.ctx.get_at(k));
                if recovery.is_none()
                    && let Some(env) = &environments
                    && crate::environment::managed_parent(env).is_some()
                    && let Some(message) = env.get().invalid
                {
                    return Err(AgentError::InvalidInput(format!(
                        "the parent session's execution environments are invalid: {message}"
                    )));
                }
                let tool_mode = owner.binding.effective_mode();
                through = through.max(owner.timeline.sequence());
                if let Some(mut source) = recovery {
                    drop(previous);
                    owner
                        .binding
                        .transfer(&source.request_id, &request_id)
                        .map_err(AgentError::InvalidInput)?;
                    source.turn_id = turn_id.clone();
                    source.request_id = request_id.clone();
                    return Ok((source, None));
                }
                let fold = owner
                    .history
                    .rendered_stream_incremental(&owner.timeline, through, 256, previous)
                    .await?;
                let streamed = fold.context();
                let (prefix, entries, configuration, prompt) = (
                    crate::context::policy::PolicyContext::from_stream(streamed),
                    &streamed.history,
                    &streamed.configuration,
                    streamed.prompt.clone(),
                );
                let mut history = prefix.messages(entries);
                if let Some(environments) = environments {
                    let files = owner.files.as_ref().and_then(|key| owner.ctx.get_at(key));
                    crate::file_storage::session_files::stage_for_environment(
                        crate::file_storage::session_files::StageContext {
                            ctx: &owner.ctx,
                            timeline: &owner.timeline,
                            through,
                            environments: &environments,
                            cache: &owner.staged_files,
                            files: files.as_deref(),
                            session_id: &owner.session_id,
                        },
                        entries,
                        &mut history,
                        &cancel,
                    )
                    .await
                    .map_err(|error| AgentError::fault("Loop", error.to_string()))?;
                }
                let mut settings = match &configuration {
                    Some(data) => crate::host::ModelSettings {
                        provider_id: data.settings.provider_id.clone(),
                        model_id: data.settings.model_id.clone(),
                        capability_snapshot: data.settings.capability_snapshot.clone(),
                        tools: Some(match &data.settings.tools {
                            Some(tools) => {
                                owner
                                    .binding
                                    .bind(
                                        &request_id,
                                        through,
                                        tools,
                                        &data.settings.tool_sources,
                                        tool_mode,
                                    )
                                    .map_err(AgentError::InvalidInput)?
                            }
                            None => owner
                                .binding
                                .bind_current(&request_id, tool_mode, None)
                                .map_err(AgentError::InvalidInput)?,
                        }),
                        system: data.system.clone(),
                        config: crate::context::model::adopted_config(
                            data.settings.capability_snapshot.as_ref(),
                            data.settings.config.as_ref(),
                        ),
                        metadata: data.settings.metadata.clone(),
                    },
                    None => {
                        let mut settings = owner
                            .binding
                            .prepare(&request_id, tool_mode, |tools| {
                                owner
                                    .prepare
                                    .0
                                    .prepare(&turn_id, &request_id, &history, tools)
                                    .map_err(|error| AgentError::fault("Loop", error.to_string()))
                            })?;
                        if !crate::prompt::guide::is_off(&owner.guide) {
                            settings.system = Some(owner.guide.compose(
                                crate::prompt::guide::GuideComposeRequest {
                                    branch: owner.branch.clone(),
                                    base: settings.system,
                                },
                            ));
                        }
                        settings
                    }
                };
                let metadata = settings.metadata.get_or_insert_default();
                metadata.session_id = Some(owner.session_id.clone());
                let web_search = entries
                    .iter()
                    .rev()
                    .find_map(|entry| {
                        entry.web_search.filter(|_| {
                            entry.operator
                                && entry.position.branch_id == owner.branch
                                && entry.position.sequence >= turn_start
                        })
                    })
                    .unwrap_or(web_search);
                metadata.web_search = web_search.then_some(true);
                let current = entries.iter().rposition(|entry| {
                    entry.operator && entry.position.branch_id == owner.branch
                        && entry.position.sequence >= turn_start
                });
                let operator = match current {
                    Some(index) => Some(history.len() - entries.len() + index),
                    None => streamed
                        .pinned_operator(&owner.timeline, through, &turn_id, turn_start)
                        .await?,
                };
                metadata.turn_input = Some(TurnInput::from(operator));
                Ok((ContextPrepareData {
                    turn_id: turn_id.clone(),
                    request_id: request_id.clone(),
                    through,
                    request: Arc::new(settings.request(history)),
                    configuration: configuration.as_ref().map(|data| PromptReference {
                        timeline: data.timeline.clone(),
                        revision: data.revision.clone(),
                    }),
                    prompt,
                    recovery: None,
                    failure_chain: chain,
                }, Some(fold)))
            }).catch_unwind();
            let result = tokio::select! {
                biased;
                _ = cancel.cancelled() => Ok(Err(AgentError::Cancelled("Context read cancelled".into()))),
                result = work => result,
            };
            let result: Result<(ContextPrepareData, Option<StreamedFold>)> = match result {
                Ok(result) => result,
                Err(panic) => {
                    owner.dispatcher.fail(AgentError::fault(
                        "Loop",
                        dim_agent_runtime::panic_message(panic),
                    ).into());
                    return;
                }
            };
            let submitted: std::result::Result<(), AgentError> = (|| {
                let mut slot = owner.turn.lock().unwrap();
                let Some(turn) = slot
                    .as_mut()
                    .filter(|turn| turn.id == turn_id && !turn.ending)
                else {
                    return Ok(());
                };
                let Some(request) = turn
                    .request
                    .as_mut()
                    .filter(|request| request.id == request_id)
                else {
                    return Ok(());
                };
                let reason = turn
                    .interrupted
                    .clone()
                    .or_else(|| {
                        owner
                            .lifecycle
                            .is_cancelled()
                            .then(|| CAPABILITY_RELOADING.to_owned())
                    })
                    .or_else(|| request.replaced.then(|| REPLACED_BY_STEER.to_owned()));
                request.preparation = None;
                let mut next_fold = None;
                let kind = match reason {
                    Some(reason) => EventKind::ModelOutputEnd(ModelOutputEndData {
                        turn_id,
                        request_id,
                        outcome: ModelOutputOutcome::Cancelled { reason },
                    }),
                    None => match result {
                        Ok((source, fold)) => {
                            if let Some(fold) = fold {
                                owner
                                    .preparation
                                    .provide_projection(&source, fold.context().clone());
                                next_fold = Some(fold);
                            }
                            request.source = Some(source.clone());
                            EventKind::ContextPrepare(source)
                        }
                        Err(error) => EventKind::ModelOutputEnd(ModelOutputEndData {
                            turn_id,
                            request_id,
                            outcome: ModelOutputOutcome::Failed {
                                error: error.to_string(),
                                budget: None,
                                presentation: None,
                                failure: None,
                            },
                        }),
                    },
                };
                owner.timeline.append(kind.into())?;
                if let Some(fold) = next_fold {
                    *owner.projection.lock().unwrap() = Some(fold);
                }
                Ok(())
            })();
            if let Err(error) = submitted {
                owner
                    .dispatcher
                    .fail(dim_agent_runtime::SessionFault::from(error));
            }
        });
        result_cancel
    }
    fn on_event(self: &Arc<Self>, event: Arc<AgentEvent>) -> Result<()> {
        if event.parent_call_id.is_some() {
            return Ok(());
        }
        let mut slot = self.turn.lock().unwrap();
        match &event.kind {
            EventKind::InputApplied(data) => {
                let input = Applied::new(&event, data);
                let drives = input.mode != InputMode::Append;
                self.pending.lock().unwrap().push(input);
                match slot.as_mut() {
                    None => return self.try_start(&mut slot),
                    Some(turn) if drives => self.steer(turn),
                    Some(_) => {}
                }
                return Ok(());
            }
            EventKind::InputConsumed(InputConsumedData { input_id })
            | EventKind::InputDeleted(InputDeletedData { input_id }) => {
                self.pending
                    .lock()
                    .unwrap()
                    .retain(|input| &input.id != input_id);
                self.claimed.lock().unwrap().remove(input_id);
                return Ok(());
            }
            EventKind::BranchEnd(data) => {
                self.ending.store(true, Ordering::Release);
                match &data.source {
                    BranchSource::Tool { turn_id, .. } if data.ancestor.is_none() => {
                        if let Some(turn) = slot.as_mut().filter(|turn| &turn.id == turn_id) {
                            turn.branch_ended = true;
                        }
                    }
                    _ => {
                        if let Some(turn) = slot.as_mut().filter(|turn| turn.opened_at.is_none()) {
                            turn.interrupted = Some("timeline closed".into());
                            turn.interrupt_sequence = Some(event.sequence);
                        }
                    }
                }
                return Ok(());
            }
            EventKind::StopInterrupt(data) => {
                match data.scope {
                    InterruptScope::Branch => {
                        self.ending.store(true, Ordering::Release);
                    }
                    InterruptScope::Turn => {
                        self.interrupted_at
                            .fetch_max(event.sequence, Ordering::AcqRel);
                    }
                }
                self.clear_projection();
                let named = slot
                    .as_ref()
                    .is_some_and(|turn| turn.interrupt_sequence == Some(event.sequence));
                if !named {
                    let mut compaction = self.compaction.lock().unwrap();
                    match compaction.command.as_ref() {
                        Some(Command {
                            running: Some(cancel),
                            ..
                        }) => {
                            cancel.cancel();
                            compaction.stop_reason = Some(data.reason.clone());
                        }
                        Some(Command {
                            sequence,
                            consumed: true,
                            ..
                        }) => {
                            let sequence = *sequence;
                            self.cancel_compaction(
                                &mut compaction,
                                slot.as_ref().map(|turn| turn.id.clone()),
                                sequence,
                                event.sequence,
                                data.reason.clone(),
                            )?;
                        }
                        _ => {}
                    }
                }
                if let Some(turn) = slot.as_mut() {
                    turn.interrupted.get_or_insert_with(|| data.reason.clone());
                    turn.interrupt_sequence = turn.interrupt_sequence.max(Some(event.sequence));
                    if named && turn.opened_at.is_some() && turn.request.is_none() && !turn.ending {
                        self.end(
                            turn,
                            TurnOutcome::Cancelled {
                                reason: data.reason.clone(),
                            },
                        )?;
                    }
                    if let Some(cancel) = turn
                        .request
                        .as_ref()
                        .and_then(|request| request.preparation.as_ref())
                    {
                        cancel.cancel();
                    }
                }
                self.publish(&slot);
                return Ok(());
            }
            EventKind::TurnStart(data) => {
                let turn = slot
                    .as_mut()
                    .filter(|turn| {
                        turn.id == data.turn_id && turn.opened_at.is_none() && !turn.ending
                    })
                    .ok_or_else(|| AgentError::fault("Loop", "invalid turn/start"))?;
                turn.opened_at = Some(event.sequence);
                let result = if turn.request.is_some()
                    || turn
                        .interrupt_sequence
                        .is_some_and(|stop| stop > event.sequence)
                {
                    Ok(())
                } else {
                    self.next_model(turn, None, None, event.sequence)
                };
                self.publish(&slot);
                return result;
            }
            EventKind::TurnEnd(data) => {
                if !slot
                    .as_ref()
                    .is_some_and(|turn| turn.id == data.turn_id && turn.ending)
                {
                    return Err(AgentError::fault("Loop", "unexpected turn/end"));
                }
                *slot = None;
                self.clear_projection();
                self.binding.retain_only(None);
                self.publish(&slot);
                let mut compaction = self.compaction.lock().unwrap();
                if compaction.waiting() {
                    if self.ending.load(Ordering::Acquire) {
                        let sequence = compaction
                            .command
                            .as_ref()
                            .expect("a waiting compaction command")
                            .sequence;
                        return self.cancel_compaction(
                            &mut compaction,
                            None,
                            sequence,
                            event.sequence,
                            "timeline closed".into(),
                        );
                    }
                    self.start_step(&mut compaction, None, event.sequence);
                    return Ok(());
                }
                drop(compaction);
                return self.try_start(&mut slot);
            }
            EventKind::ContextCompact(_) => {
                let mut compaction = self.compaction.lock().unwrap();
                match compaction.command.as_mut() {
                    Some(command) if command.sequence == event.sequence => command.consumed = true,
                    Some(_) => {
                        self.timeline.append(
                            EventKind::ContextCompaction(ContextCompactionData {
                                turn_id: slot.as_ref().map(|turn| turn.id.clone()),
                                request_id: None,
                                command: Some(event.sequence),
                                start: None,
                                through: event.sequence,
                                outcome: ContextCompactionResult::Skipped {
                                    reason: ALREADY_IN_PROGRESS.into(),
                                    diagnostics: Box::new(CompactionDiagnosticsRecord {
                                        reason: CompactionReason::Manual,
                                        trigger: CompactionTrigger::Manual,
                                        retain_from: None,
                                        retain_limit: None,
                                        estimated_input_tokens: 0.,
                                        estimated_output_tokens: None,
                                        entries_replaced: 0,
                                        model_call_count: 0,
                                        duration_ms: 0,
                                        model_usage: None,
                                        insufficient_space: None,
                                        strategy: CompactionStrategyRecord {
                                            kind: self.policy.as_ref().map_or_else(
                                                || "none".to_owned(),
                                                |policy| policy.strategy.name().to_owned(),
                                            ),
                                            details: JsonObject::new(),
                                        },
                                    }),
                                },
                            })
                            .into(),
                        )?;
                        return Ok(());
                    }
                    None => {
                        compaction.command = Some(Command {
                            sequence: event.sequence,
                            consumed: true,
                            running: None,
                        })
                    }
                }
                if self.ending.load(Ordering::Acquire) {
                    return self.cancel_compaction(
                        &mut compaction,
                        slot.as_ref().map(|turn| turn.id.clone()),
                        event.sequence,
                        event.sequence,
                        "timeline closed".into(),
                    );
                }
                if slot
                    .as_ref()
                    .is_none_or(|turn| turn.request.is_none() && !turn.ending)
                {
                    let turn_id = slot.as_ref().map(|turn| turn.id.clone());
                    self.start_step(&mut compaction, turn_id, event.sequence);
                }
                return Ok(());
            }
            EventKind::ContextCompaction(data) => {
                self.clear_projection();
                let mut compaction = self.compaction.lock().unwrap();
                let Some(command) = compaction
                    .command
                    .take_if(|command| Some(command.sequence) == data.command)
                else {
                    return Ok(());
                };
                drop(compaction);
                if command.running.is_none() {
                    return Ok(());
                }
                return match slot.as_mut() {
                    Some(turn) if turn.opened_at.is_some() && !turn.ending => {
                        let deferred = turn.deferred.take();
                        self.next_model(turn, None, deferred, event.sequence)
                    }
                    Some(_) => Ok(()),
                    None => self.try_start(&mut slot),
                };
            }
            EventKind::ToolResult(data) if data.call_event_id.is_none() => return Ok(()),
            EventKind::ModelOutputEnd(data)
                if reload_settlement(&data.outcome)
                    && slot.as_ref().is_none_or(|turn| turn.id != data.turn_id) =>
            {
                return Ok(());
            }
            EventKind::ContextPrepare(data) => {
                if let Some(turn) = slot.as_mut().filter(|turn| turn.id == data.turn_id) {
                    turn.web_search = data
                        .request
                        .metadata
                        .as_ref()
                        .and_then(|metadata| metadata.web_search)
                        .unwrap_or(false);
                }
                return Ok(());
            }
            _ => {}
        }
        let turn = slot
            .as_mut()
            .ok_or_else(|| AgentError::fault("Loop", "step outside a turn"))?;
        let request = turn.request.as_mut().ok_or_else(|| {
            AgentError::fault(
                "Loop",
                format!(
                    "{} at {} outside a request (turn {}, ending {})",
                    event.kind.key(),
                    event.sequence,
                    turn.id,
                    turn.ending
                ),
            )
        })?;
        let (turn_id, request_id) = match &event.kind {
            EventKind::ModelStart(d) => (&d.turn_id, &d.request_id),
            EventKind::ToolUseStart(d) => (&d.turn_id, &d.request_id),
            EventKind::ToolUse(d) => (&d.turn_id, &d.request_id),
            EventKind::ModelOutputEnd(d) => (&d.turn_id, &d.request_id),
            EventKind::ToolStart(d) => (&d.turn_id, &d.request_id),
            EventKind::ToolCompleted(d) => (&d.turn_id, &d.request_id),
            EventKind::ToolResult(d) => (&d.turn_id, &d.request_id),
            _ => return Ok(()),
        };
        if turn.ending || turn.id != *turn_id || request.id != *request_id {
            return Err(AgentError::fault(
                "Loop",
                "event does not belong to the active request",
            ));
        }
        match &event.kind {
            EventKind::ModelStart(_) => {
                if request.stage != Stage::Preparing {
                    return Err(AgentError::fault("Loop", "duplicate model-start"));
                }
                request.stage = Stage::Model;
                let reason = turn
                    .interrupted
                    .clone()
                    .or_else(|| request.replaced.then(|| REPLACED_BY_STEER.to_owned()));
                if let Some(reason) = reason {
                    self.timeline.append(
                        EventKind::ModelOutputEnd(ModelOutputEndData {
                            turn_id: turn.id.clone(),
                            request_id: request.id.clone(),
                            outcome: ModelOutputOutcome::Cancelled { reason },
                        })
                        .into(),
                    )?;
                    return Ok(());
                }
                request.preparation = Some(self.start_preparation(Preparation {
                    through: event.sequence,
                    turn_settled: turn.turn_settled.clone(),
                    host_config: turn.host_config.clone(),
                    turn_start: turn.opened_at.expect("only open turns prepare requests"),
                    turn_id: turn.id.clone(),
                    request_id: request.id.clone(),
                    recovery: request.source.clone(),
                    chain: request.chain.clone(),
                    web_search: turn.web_search,
                }));
            }
            EventKind::ToolUseStart(data) if request.stage == Stage::Model => {
                request.started.push(data.call_id.clone())
            }
            EventKind::ToolUse(data) if request.stage == Stage::Model => {
                request.calls.push(data.call.clone())
            }
            EventKind::ModelOutputEnd(data) if request.stage == Stage::Model => {
                match &data.outcome {
                    ModelOutputOutcome::Failed {
                        error,
                        budget,
                        failure,
                        ..
                    } => {
                        let limit = failure
                            .as_deref()
                            .is_some_and(|failure| failure.kind == ModelFailureKind::OutputLimit);
                        let continues = failure.as_deref().is_some_and(|failure| {
                            !failure.retry_forbidden && a_new_request_can_help(failure)
                        });
                        let chain = failure.as_deref().map(|failure| FailureChain {
                            from_request_id: request.id.clone(),
                            attempts: failure.attempts,
                            waited_ms: failure.waited_ms,
                        });
                        if self.policy.is_some()
                            && budget.is_some()
                            && request
                                .source
                                .as_ref()
                                .is_some_and(|s| s.recovery.is_none())
                        {
                            if self.driven() {
                                self.binding.release(&request.id);
                                self.next_model(turn, None, None, event.sequence)?;
                            } else {
                                let mut source = request.source.clone().expect("checked source");
                                source.recovery = budget.clone();
                                if failure.as_deref().is_some_and(|facts| {
                                    facts.kind == ModelFailureKind::ContextTooLong
                                }) {
                                    source.failure_chain = chain;
                                }
                                self.next_model(turn, Some(source), None, event.sequence)?;
                            }
                        } else if continues
                            && !request.started.is_empty()
                            && !turn.continued
                            && turn.interrupted.is_none()
                            && !self.driven()
                        {
                            turn.continued = true;
                            self.binding.release(&request.id);
                            self.next_model(turn, None, chain, event.sequence)?;
                        } else if limit && turn.interrupted.is_none() {
                            self.end(
                                turn,
                                TurnOutcome::Completed {
                                    reason: "output_limit".into(),
                                },
                            )?;
                        } else {
                            self.end(
                                turn,
                                TurnOutcome::Failed {
                                    error: error.clone(),
                                },
                            )?;
                        }
                    }
                    ModelOutputOutcome::Cancelled { reason } => {
                        if reason != CAPABILITY_RELOADING
                            && turn.interrupted.is_none()
                            && self.driven()
                        {
                            self.binding.release(&request.id);
                            self.next_model(turn, None, None, event.sequence)?;
                        } else {
                            if reason == CAPABILITY_RELOADING {
                                turn.failed = Some(CAPABILITY_RELOADING.into());
                            }
                            let reason = turn.interrupted.clone().unwrap_or(reason.clone());
                            self.end(turn, TurnOutcome::Cancelled { reason })?
                        }
                    }
                    ModelOutputOutcome::Completed { finish_reason } => {
                        request.stage = Stage::Tools;
                        if let Some(error) = turn.failed.clone() {
                            self.end(turn, TurnOutcome::Failed { error })?;
                        } else if let Some(reason) = turn.interrupted.clone() {
                            self.end(turn, TurnOutcome::Cancelled { reason })?;
                        } else if !request.calls.is_empty() {
                            let publication = self.binding.claim(
                                &request.id,
                                &request.calls,
                                &ToolExecutionContext {
                                    turn_id: turn.id.clone(),
                                    request_id: request.id.clone(),
                                    branch_id: self.branch.clone(),
                                    env_cwd: None,
                                },
                            );
                            let event = self.timeline.append(
                                EventKind::ToolCall(ToolCallData {
                                    turn_id: turn.id.clone(),
                                    request_id: request.id.clone(),
                                    calls: request.calls.clone(),
                                })
                                .into(),
                            )?;
                            publication.assign(&self.timeline, event.sequence);
                            request.call_event_id = Some(event.id.clone());
                        } else if self.driven() {
                            self.binding.release(&request.id);
                            self.next_model(turn, None, None, event.sequence)?;
                        } else {
                            let reason = match finish_reason {
                                FinishReason::EndTurn => "end_turn",
                                FinishReason::ToolUse => "tool_use",
                                FinishReason::StopSequence => "stop_sequence",
                            };
                            self.end(
                                turn,
                                TurnOutcome::Completed {
                                    reason: reason.into(),
                                },
                            )?;
                        }
                    }
                }
            }
            EventKind::ToolStart(data)
                if request.stage == Stage::Tools
                    && request.call_event_id.as_ref() == Some(&data.call_event_id) => {}
            EventKind::ToolCompleted(data)
                if request.stage == Stage::Tools
                    && request.call_event_id.as_ref() == Some(&data.call_event_id) => {}
            EventKind::ToolResult(data)
                if request.stage == Stage::Tools
                    && data.call_event_id.is_some()
                    && request.call_event_id == data.call_event_id =>
            {
                if data.results.iter().any(|item| {
                    matches!(
                        crate::workspace_tools::tool_executor::SettlementDisposition::of(
                            event.tags.as_deref(),
                            &item.call_id
                        ),
                        Some(crate::workspace_tools::tool_executor::SettlementDisposition::Reload)
                    )
                }) {
                    turn.failed = Some(CAPABILITY_RELOADING.into());
                }
                self.binding.release(&request.id);
                self.next_model(turn, None, None, event.sequence)?;
            }
            _ => {
                return Err(AgentError::fault(
                    "Loop",
                    format!("unexpected {} in request stage", event.kind.key()),
                ));
            }
        }
        Ok(())
    }
}
pub struct LoopPlugin {
    service: Key<AgentLoop>,
    timeline: Key<Timeline>,
    dispatcher: Key<Dispatcher>,
    prepare: Key<PrepareModelHost>,
    binding: Key<ToolBinding>,
    prompt: Key<crate::prompt::Prompt>,
    history: Key<HistoryRenderer>,
    preparation: Key<crate::context::preparation::ContextPreparation>,
    context: Key<ContextModelHost>,
    strategy: Key<CompactionStrategyHost>,
    guide: Key<crate::prompt::guide::GuideEntries>,
    lifecycle: Key<BranchLifecycle>,
    environments: Option<Key<crate::environment::SessionEnvironments>>,
    files: Option<Key<crate::host::SessionFiles>>,
}
impl LoopPlugin {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            service: names.key()?,
            timeline: names.key()?,
            dispatcher: names.key()?,
            prepare: names.key()?,
            binding: names.key()?,
            prompt: names.key()?,
            history: names.key()?,
            preparation: rutis::host::Key::of()
                .instance(names.instance(dim_agent_runtime::BRANCH_GROUP)?),
            context: names.key()?,
            strategy: names.key()?,
            guide: names.key()?,
            lifecycle: names.key()?,
            environments: names
                .registered::<crate::environment::SessionEnvironments>()
                .then(|| names.key())
                .transpose()?,
            files: names
                .registered::<crate::host::SessionFiles>()
                .then(|| names.key())
                .transpose()?,
        })
    }
}
impl DynPlugin for LoopPlugin {
    fn name(&self) -> &str {
        "Loop"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.lifecycle.erase(),
            self.timeline.erase(),
            self.dispatcher.erase(),
            self.prepare.erase(),
            self.binding.erase(),
            self.prompt.erase(),
            self.history.erase(),
            self.preparation.erase(),
            self.context.erase(),
            self.strategy.erase(),
            self.guide.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let timeline = ctx.require_at(&self.timeline)?;
            let dispatcher = ctx.require_at(&self.dispatcher)?;
            let prepare = ctx.require_at(&self.prepare)?;
            let binding = ctx.require_at(&self.binding)?;
            let history = ctx.require_at(&self.history)?;
            let context = ctx.require_at(&self.context)?;
            let strategy = ctx.require_at(&self.strategy)?;
            let guide = ctx.require_at(&self.guide)?;
            let lifecycle = ctx.require_at(&self.lifecycle)?;
            let policy = ContextPolicy::bind(&timeline, &context, &strategy, &history)
                .map_err(|error| rutis::Error::from(ErrorKind::PluginFailed(error.into())))?;
            let native = Arc::new(NativeAgentLoop {
                turn: Mutex::new(None),
                compaction: Mutex::new(CompactionSlot::default()),
                projection: Mutex::new(None),
                observable: Arc::new(StateCell::new(LoopSnapshot::default())),
                timeline,
                interrupted_at: AtomicU64::new(0),
                ending: AtomicBool::new(false),
                pending: Mutex::new(Vec::new()),
                claimed: Mutex::new(HashSet::new()),
                prepare,
                binding,
                prompt: ctx.require_at(&self.prompt)?,
                history,
                preparation: ctx.require_at(&self.preparation)?,
                guide,
                branch: lifecycle.identity().branch_id,
                session_id: lifecycle.identity().session_id,
                policy,
                tasks: TaskTracker::new(),
                lifecycle: ctx.cancellation_token(),
                branch_lifecycle: lifecycle,
                dispatcher: dispatcher.clone(),
                ctx: ctx.clone(),
                environments: self.environments.clone(),
                files: self.files.clone(),
                staged_files: crate::file_storage::session_files::RemoteStageCache::default(),
            });
            let owner = native.clone();
            ctx.effect(move || async move {
                owner.lifecycle.cancel();
                drop(owner.turn.lock().unwrap());
                owner.tasks.close();
                owner.tasks.wait().await;
                owner.clear_projection();
                Ok(())
            })?;
            let owner = native.clone();
            let read = native.clone();
            dispatcher
                .consume(
                    ctx,
                    "Loop".into(),
                    [
                        "input/applied",
                        "input/consumed",
                        "input/deleted",
                        "branch/end",
                        "stop/interrupt",
                        "turn/start",
                        "turn/end",
                        "step/model-start",
                        "step/tool-use-start",
                        "step/tool-use",
                        "step/model-output-end",
                        "step/tool-start",
                        "step/tool-completed",
                        "step/tool-result",
                        "context/prepare",
                        "context/compact",
                        "context/compaction",
                    ]
                    .map(String::from)
                    .to_vec(),
                    Arc::new(move || {
                        let read = read.clone();
                        Box::pin(async move { read.rebuild().await })
                    }),
                    Arc::new(move |event| {
                        let owner = owner.clone();
                        Box::pin(async move { owner.on_event(event) })
                    }),
                )
                .await?;
            ctx.provide_at(
                self.service.clone(),
                Arc::new(AgentLoop(LoopDriver::Native(native))),
            )?;
            Ok(Effect::Done)
        })
    }
}

fn a_new_request_can_help(failure: &ModelFailure) -> bool {
    match failure.kind {
        ModelFailureKind::OutputLimit => {
            failure.provider_code.as_deref() != Some("model_context_window_exceeded")
        }
        ModelFailureKind::Network
        | ModelFailureKind::RateLimited
        | ModelFailureKind::ServerError
        | ModelFailureKind::MalformedResponse
        | ModelFailureKind::Unknown => true,
        ModelFailureKind::AuthRejected
        | ModelFailureKind::QuotaExhausted
        | ModelFailureKind::NotFound
        | ModelFailureKind::InvalidRequest
        | ModelFailureKind::ContentFiltered
        | ModelFailureKind::ContextTooLong => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::defaults::{
        self,
        adapters::{DefaultPrepareModelPlugin, EchoModel, MockTools},
    };
    use crate::history::HistoryRenderer;
    use crate::host::*;
    use dim_agent_runtime::{
        AgentBuilder, AgentConfig, ConfigureUpdate, Feature, SessionConfig, SessionLines,
        testing::{MinimalHost, branch_events},
    };
    use rutis::host::CtxHost;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use tokio_util::sync::CancellationToken;

    #[derive(Default)]
    struct CompactionGate {
        hold: AtomicBool,
        ready: tokio::sync::Notify,
    }

    impl ResolveContextModel for CompactionGate {
        fn resolve(
            &self,
            request: Arc<ModelRequest>,
            cancel: CancellationToken,
        ) -> HostFuture<'_, Arc<dyn ContextModel>> {
            Box::pin(async move {
                if self.hold.swap(false, Ordering::SeqCst) {
                    self.ready.notify_one();
                    cancel.cancelled().await;
                    return Err(HostError::Cancelled("stopped".into()));
                }
                Ok(crate::context::model::window_facts(16_000, 200., &request))
            })
        }
    }

    impl CompactionStrategy for CompactionGate {
        fn name(&self) -> &str {
            "gate"
        }

        fn replacement_size(&self, _: &dyn ContextModel, _: f64) -> f64 {
            0.
        }

        fn compact(
            &self,
            _: CompactionInput,
            _: CancellationToken,
        ) -> HostFuture<'_, StrategyOutcome> {
            Box::pin(async { Err(HostError::failed("unused")) })
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn stale_native_loop_refuses_stop_submission_after_reload() {
        let gate = Arc::new(CompactionGate::default());
        let mut builder = AgentBuilder::new(AgentConfig::default());
        defaults::install_with_prompt(
            &mut builder,
            Arc::new(EmptyPrompt),
            Some(ConfigureUpdate {
                sources: Vec::new(),
                model: Some(ModelSelection {
                    provider_id: "mock".into(),
                    model_id: "echo".into(),
                    capability_snapshot: None,
                    config: None,
                    metadata: None,
                }),
            }),
        );
        defaults::tool_host(&mut builder, Arc::new(MockTools));
        builder
            .session_value(Arc::new(HistoryRenderer::default()))
            .process_value(Arc::new(ModelHost(Arc::new(EchoModel))))
            .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
            .session_value(Arc::new(ContextModelHost(Some(gate.clone()))))
            .session_value(Arc::new(CompactionStrategyHost(Some(gate.clone()))))
            .require_feature(
                Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                    Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
                }),
            );
        let host = MinimalHost::start(&builder).await.unwrap();
        let session = host
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        let line = session.line("main").unwrap();
        for _ in 0..3 {
            session
                .submit("hello ".repeat(24), InputMode::Queue, "main")
                .await
                .unwrap();
            session.idle("main").await.unwrap();
        }
        gate.hold.store(true, Ordering::SeqCst);
        line.service::<AgentLoop>().unwrap().compact().unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), gate.ready.notified())
            .await
            .unwrap();
        let mut message = InputMessageData::text("PROBE_B", Some(InputMode::Steer));
        message.submission_id = Some(uuid::Uuid::new_v4().to_string());
        let b = session.input(message, "main").await.unwrap();
        line.reached(b.sequence).await.unwrap();
        line.reached(line.timeline().committed()).await.unwrap();
        let plugin = session
            .branch_diagnostics("main")
            .unwrap()
            .plugins
            .iter()
            .find(|part| part.name == "Loop")
            .unwrap()
            .id;
        let old = line.service::<AgentLoop>().unwrap();
        let LoopDriver::Native(native) = &old.0 else {
            unreachable!()
        };
        native.ensure_open_agent().unwrap();
        host.root().view(plugin).unwrap().restart().await.unwrap();
        session.idle("main").await.unwrap();
        let outcome =
            native.stop_submission_inner(&line, &b.id, "User interrupted the run.".into());
        if let Ok(Some(StopSubmissionAction::Deleted { sequence })) = &outcome {
            line.context().wait_published(*sequence).await.unwrap();
            line.reached(*sequence).await.unwrap();
        }
        let events = branch_events(&session, "main", b.sequence..).await.unwrap();
        let consumed = events
            .iter()
            .find(|event| matches!(&event.kind, EventKind::InputConsumed(data) if data.input_id == b.id))
            .map(|event| event.sequence);
        let deleted = events
            .iter()
            .find(|event| matches!(&event.kind, EventKind::InputDeleted(data) if data.input_id == b.id))
            .map(|event| event.sequence);
        let prepared = events.iter().any(|event| {
            matches!(
                &event.kind,
                EventKind::ContextPrepare(data)
                    if serde_json::to_string(&data.request).unwrap().contains("PROBE_B")
            )
        });
        host.close().await.unwrap();
        assert!(
            matches!(outcome, Err(AgentError::Reloading(_))),
            "stale native loop must return Reloading after reload: {outcome:?}"
        );
        assert!(consumed.is_some());
        assert!(prepared);
        assert!(deleted.is_none());
    }
}
