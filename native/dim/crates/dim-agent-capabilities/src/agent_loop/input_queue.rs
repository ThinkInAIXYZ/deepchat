mod pending;
mod recovery;
pub use recovery::{history_replacements, input_replacements};
pub(crate) use recovery::{inherit_operator_appends, settle_stored_line};

use crate::{
    host::{CancelledFn, HostError, SessionFiles, cancelled_on},
    methods::{Interruption, MethodCall, MethodDecl, RpcError, SessionMethods, params, reply},
    timeline_tree::TimelineTree,
};
use dim_agent_runtime::{
    AgentError, Dispatcher, InputSnapshot, LineCall, Names, Registrations, Result, SESSION_GROUP,
    SessionScope, StateCell, Timeline, line_owner,
};
use dim_agent_types::*;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, ErrorKind, Key, TypeKey};
use rutis::{Ctx, Error};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
enum Decision {
    Apply(String, InputMode),
    Delete(String, Option<InputMessageData>),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum Withdrawal {
    Deleted { sequence: u64 },
    NotHeld,
}

type WithdrawalAnswer = (Withdrawal, Option<Arc<AgentEvent>>);
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WithdrawalOutcome {
    #[serde(flatten)]
    pub withdrawal: Withdrawal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement: Option<Arc<AgentEvent>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<SubmitWarning>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InputUpdateRequest {
    pub input_id: String,
    pub user: UserInput,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<InputReference>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum InputUpdate {
    #[serde(rename_all = "camelCase")]
    Updated {
        input_id: String,
        sequence: u64,
    },
    NotHeld,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InputUpdateOutcome {
    #[serde(flatten)]
    pub update: InputUpdate,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<SubmitWarning>,
}

struct Entry {
    id: String,
    sequence: u64,
    kind: EntryKind,
}
enum EntryKind {
    Input {
        mode: InputMode,
        released: bool,
        will_open: bool,
    },
    Handover {
        turn_id: String,
    },
}
#[derive(Default)]
enum TurnSlot {
    #[default]
    Idle,
    Starting,
    Open(String),
}

impl TurnSlot {
    fn is_idle(&self) -> bool {
        matches!(self, Self::Idle)
    }

    fn is_open_id(&self, turn_id: &str) -> bool {
        matches!(self, Self::Open(open) if open == turn_id)
    }
}

struct InFlightWithdrawal {
    sequence: u64,
    by_submission_stop: bool,
}

#[derive(Default)]
struct QueueState {
    entries: Vec<Entry>,
    queued: usize,
    turn: TurnSlot,
    compactions: HashSet<u64>,
    withdrawing: HashMap<String, InFlightWithdrawal>,
    ending: bool,
}
impl QueueState {
    fn can_release_queue(&self) -> bool {
        self.turn.is_idle() && self.compactions.is_empty()
    }
    fn release_next_queue(&mut self) -> Vec<Decision> {
        if !self.can_release_queue() {
            return Vec::new();
        }
        let Some(next) = self.entries.iter().find(|entry| {
            matches!(
                entry.kind,
                EntryKind::Input {
                    mode: InputMode::Queue,
                    released: false,
                    ..
                }
            ) && !self.withdrawing.contains_key(&entry.id)
        }) else {
            return Vec::new();
        };
        let next = next.id.clone();
        self.release(&next)
    }
    fn step(&mut self, event: &AgentEvent) -> Vec<Decision> {
        match &event.kind {
            EventKind::InputMessage(data) => {
                let mut decisions = self.input(
                    &event.id,
                    event.sequence,
                    data.effective_mode(),
                    data.handover
                        .as_ref()
                        .map(|handover| handover.turn_id.as_str()),
                );
                decisions.extend(self.settle());
                decisions
            }
            EventKind::TurnStart(data) => {
                self.turn = TurnSlot::Open(data.turn_id.clone());
                Vec::new()
            }
            EventKind::BranchEnd(_) => {
                self.ending = true;
                self.settle()
            }
            EventKind::StopInterrupt(data) => {
                for entry in &mut self.entries {
                    if (data.scope == InterruptScope::Branch || entry.sequence <= event.sequence)
                        && let EntryKind::Input { will_open, .. } = &mut entry.kind
                    {
                        *will_open = false;
                    }
                }
                if matches!(self.turn, TurnSlot::Starting) && !self.has_starting_driver() {
                    self.turn = TurnSlot::Idle;
                }
                self.settle()
            }
            EventKind::ContextCompact(_) => {
                self.compactions.insert(event.sequence);
                Vec::new()
            }
            EventKind::ContextCompaction(data) => {
                if let Some(command) = data.command
                    && self.compactions.remove(&command)
                    && !self.ending
                {
                    return self.release_next_queue();
                }
                Vec::new()
            }
            EventKind::TurnEnd(data) => {
                let mut decisions = self.end_turn(&data.turn_id);
                if self.ending {
                    self.turn = TurnSlot::Idle;
                    decisions.extend(self.settle());
                }
                decisions
            }
            EventKind::InputConsumed(data) => {
                if let Some(index) = self
                    .entries
                    .iter()
                    .position(|entry| entry.id == data.input_id)
                {
                    let entry = self.entries.remove(index);
                    self.queued -= usize::from(matches!(entry.kind, EntryKind::Input { .. }));
                }
                Vec::new()
            }
            EventKind::InputDeleted(data) => {
                if let Some(index) = self
                    .entries
                    .iter()
                    .position(|entry| entry.id == data.input_id)
                {
                    let entry = self.entries.remove(index);
                    self.queued -= usize::from(matches!(entry.kind, EntryKind::Input { .. }));
                    if matches!(entry.kind, EntryKind::Input { released: true, .. }) {
                        if matches!(self.turn, TurnSlot::Starting) && !self.has_starting_driver() {
                            self.turn = TurnSlot::Idle;
                        }
                        if !self.ending {
                            return self.release_next_queue();
                        }
                    }
                }
                Vec::new()
            }
            EventKind::InputWithdraw(data) => {
                self.withdrawing.remove(&data.input_id);
                self.withdraw(&data.input_id, data.steer.clone())
            }
            _ => Vec::new(),
        }
    }
    fn input(
        &mut self,
        id: &str,
        sequence: u64,
        mode: InputMode,
        handover: Option<&str>,
    ) -> Vec<Decision> {
        if let Some(turn_id) = handover {
            if !self.turn.is_open_id(turn_id) {
                return vec![Decision::Delete(id.to_owned(), None)];
            }
            self.entries.push(Entry {
                id: id.to_owned(),
                sequence,
                kind: EntryKind::Handover {
                    turn_id: turn_id.to_owned(),
                },
            });
            return Vec::new();
        }
        self.queued += 1;
        self.entries.push(Entry {
            id: id.to_owned(),
            sequence,
            kind: EntryKind::Input {
                mode,
                released: false,
                will_open: false,
            },
        });
        if self.ending || self.withdrawing.contains_key(id) {
            return Vec::new();
        }
        let held_queue = self.entries.iter().any(|entry| {
            matches!(
                entry.kind,
                EntryKind::Input {
                    mode: InputMode::Queue,
                    released: false,
                    ..
                }
            ) && entry.id != id
                && !self.withdrawing.contains_key(&entry.id)
        });
        match mode {
            InputMode::Queue if !self.can_release_queue() || held_queue => Vec::new(),
            _ => self.release(id),
        }
    }
    fn settle(&mut self) -> Vec<Decision> {
        if !self.ending || !self.turn.is_idle() {
            return Vec::new();
        }
        self.queued = 0;
        self.entries
            .drain(..)
            .map(|entry| Decision::Delete(entry.id, None))
            .collect()
    }
    fn end_turn(&mut self, turn: &str) -> Vec<Decision> {
        self.turn = if self.has_starting_driver() {
            TurnSlot::Starting
        } else {
            TurnSlot::Idle
        };
        let mut decisions = Vec::new();
        self.entries.retain(|entry| {
            let ended = matches!(&entry.kind, EntryKind::Handover { turn_id } if turn_id == turn);
            if ended {
                decisions.push(Decision::Delete(entry.id.clone(), None));
            }
            !ended
        });
        decisions.extend(self.release_next_queue());
        decisions
    }
    fn withdraw(&mut self, id: &str, steer: Option<InputMessageData>) -> Vec<Decision> {
        if self.ending && steer.is_some() {
            return Vec::new();
        }
        match self.entries.iter().position(|entry| {
            entry.id == id && !matches!(entry.kind, EntryKind::Input { released: true, .. })
        }) {
            Some(index) => {
                let entry = self.entries.remove(index);
                self.queued -= usize::from(matches!(entry.kind, EntryKind::Input { .. }));
                vec![Decision::Delete(id.to_owned(), steer)]
            }
            None => Vec::new(),
        }
    }
    fn has_starting_driver(&self) -> bool {
        self.entries.iter().any(|entry| {
            matches!(
                entry.kind,
                EntryKind::Input {
                    released: true,
                    will_open: true,
                    ..
                }
            )
        })
    }
    fn release(&mut self, id: &str) -> Vec<Decision> {
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.id == id) else {
            return Vec::new();
        };
        let EntryKind::Input {
            mode,
            released,
            will_open,
            ..
        } = &mut entry.kind
        else {
            return Vec::new();
        };
        *released = true;
        let mode = *mode;
        if mode != InputMode::Append {
            *will_open = true;
            if self.turn.is_idle() {
                self.turn = TurnSlot::Starting;
            }
        }
        vec![Decision::Apply(entry.id.clone(), mode)]
    }
    fn held_queue_suffix(&self, id: &str) -> Option<Vec<(String, u64)>> {
        if self.ending {
            return None;
        }
        let index = self.entries.iter().position(|entry| {
            entry.id == id
                && matches!(
                    entry.kind,
                    EntryKind::Input {
                        mode: InputMode::Queue,
                        released: false,
                        ..
                    }
                )
        })?;
        Some(
            self.entries[index..]
                .iter()
                .filter(|entry| {
                    matches!(
                        entry.kind,
                        EntryKind::Input {
                            mode: InputMode::Queue,
                            released: false,
                            ..
                        }
                    )
                })
                .map(|entry| (entry.id.clone(), entry.sequence))
                .collect(),
        )
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PendingRequest {
    pub input_id: String,
    #[serde(default)]
    pub published_cutoff: Option<u64>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingReply {
    pub pending: bool,
}

type PendingWithdrawal = Option<(u64, WithdrawalAnswer)>;

pub(crate) enum StopInspection {
    Ended,
    WaitWithdrawal(u64),
    AppendedWithdrawal(u64),
    Released { wait_seq: u64 },
    Missing { through: u64 },
}

pub struct InputQueue {
    state: Mutex<QueueState>,
    observable: Arc<StateCell<InputSnapshot>>,
    pending_snapshot: Mutex<Option<(u64, usize)>>,
    timeline: Arc<Timeline>,
    dispatcher: Arc<Dispatcher>,
    answers: Mutex<HashMap<u64, PendingWithdrawal>>,
    answered: tokio::sync::Notify,
    update_gate: tokio::sync::Mutex<()>,
    lifecycle: CancellationToken,
    checks: Arc<SubmitChecks>,
    ctx: Ctx,
    skills_branch: Key<crate::skills::SkillsBranch>,
    skills_config: Key<crate::skills::SkillsConfig>,
    prompt: Key<crate::prompt::Prompt>,
    registry: Key<crate::tool_registry::ToolRegistry>,
}

struct WithdrawalWaiter<'a> {
    queue: &'a InputQueue,
    sequence: u64,
}

impl Drop for WithdrawalWaiter<'_> {
    fn drop(&mut self) {
        self.queue.answers.lock().unwrap().remove(&self.sequence);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SteerOrigin {
    Client,
    Promoted,
}

pub(crate) async fn latest_replacement(
    tree: &TimelineTree,
    branch: &str,
    input_id: &str,
    through: u64,
) -> Result<Option<(String, u64)>> {
    let mut current = input_id.to_owned();
    let mut deleted_at = None;
    loop {
        let result = tree
            .read(
                branch.to_owned(),
                dim_agent_runtime::TimelineQuery {
                    scope: dim_agent_runtime::TimelineQueryScope::Branch,
                    from: None,
                    through: Some(through),
                    include_publishing: false,
                    query: dim_agent_runtime::QuerySpec {
                        filter: Some(dim_agent_runtime::QueryFilter::And {
                            conditions: vec![
                                dim_agent_runtime::QueryFilter::In {
                                    value: dim_agent_runtime::QueryOperand::Field {
                                        path: "kind".into(),
                                    },
                                    values: vec!["input/deleted".into()],
                                },
                                dim_agent_runtime::QueryFilter::In {
                                    value: dim_agent_runtime::QueryOperand::Field {
                                        path: "data.input_id".into(),
                                    },
                                    values: vec![current.clone().into()],
                                },
                            ],
                        }),
                        select: dim_agent_runtime::QuerySelect::Events,
                        group_by: Vec::new(),
                        pick: Some(dim_agent_runtime::QueryPick::First),
                        order_by: Vec::new(),
                    },
                    page: Some(dim_agent_runtime::QueryPage {
                        limit: std::num::NonZeroU64::MIN,
                        after: None,
                    }),
                },
            )
            .await?;
        let dim_agent_runtime::QueryOutput::Events { events } = result.result else {
            unreachable!("input deletion selects events");
        };
        let Some(row) = events.first() else {
            return Ok(deleted_at.map(|sequence| (current, sequence)));
        };
        let deleted = row.position.sequence;
        let Some(next) = input_replacements(tree, branch, deleted)
            .await?
            .remove(&deleted)
        else {
            return Ok(deleted_at.map(|sequence| (current, sequence)));
        };
        current = next;
        deleted_at = Some(deleted);
    }
}

pub(crate) fn inspect_for_stop(
    queue: &InputQueue,
    input_id: &str,
    reason: Option<String>,
    line: &dim_agent_runtime::Line,
) -> Result<StopInspection> {
    let mut state = queue.state.lock().unwrap();
    if queue.lifecycle.is_cancelled() {
        return Err(AgentError::Closed("InputQueue".into()));
    }
    if state.ending || line.ended() {
        return Ok(StopInspection::Ended);
    }
    let Some(entry) = state.entries.iter().find(|entry| entry.id == input_id) else {
        return Ok(StopInspection::Missing {
            through: queue.timeline.committed(),
        });
    };
    match &entry.kind {
        EntryKind::Input {
            released: false, ..
        } => {
            if let Some(pending) = state.withdrawing.get(input_id) {
                return Ok(StopInspection::WaitWithdrawal(pending.sequence));
            }
            let command = InputWithdrawData {
                input_id: input_id.to_owned(),
                reason,
                steer: None,
            };
            #[cfg(feature = "testing")]
            super::testing::pause_if_held(input_id);
            let Some(sequence) = line.append_if_active(EventKind::InputWithdraw(command))? else {
                return Ok(StopInspection::Ended);
            };
            state.withdrawing.insert(
                input_id.to_owned(),
                InFlightWithdrawal {
                    sequence,
                    by_submission_stop: true,
                },
            );
            queue.answers.lock().unwrap().insert(sequence, None);
            Ok(StopInspection::AppendedWithdrawal(sequence))
        }
        EntryKind::Input { released: true, .. } | EntryKind::Handover { .. } => {
            Ok(StopInspection::Released {
                wait_seq: entry.sequence,
            })
        }
    }
}

#[rutis::service]
impl InputQueue {
    pub async fn withdraw(&self, command: InputWithdrawData) -> Result<WithdrawalOutcome> {
        self.withdraw_outcome(command, SteerOrigin::Client).await
    }

    pub async fn update(&self, request: InputUpdateRequest) -> Result<InputUpdateOutcome> {
        self.update_outcome(request).await
    }

    fn publish(&self, through: u64, queued: usize) {
        let mut pending = self.pending_snapshot.lock().unwrap();
        let through = through.max(pending.as_ref().map_or(0, |(at, _)| *at));
        *pending = Some((through, queued));
        self.publish_ready(&mut pending);
    }
    fn publish_ready(&self, pending: &mut Option<(u64, usize)>) {
        if pending
            .as_ref()
            .is_some_and(|(at, _)| self.timeline.sequence() >= *at)
        {
            let (_, queued) = pending.take().expect("a published snapshot");
            if self.observable.get().queued != queued {
                self.observable.set(InputSnapshot { queued });
            }
        }
    }
    async fn on_event(&self, event: Arc<AgentEvent>) -> Result<()> {
        if matches!(event.kind, EventKind::InputApplied(_)) {
            self.publish_ready(&mut self.pending_snapshot.lock().unwrap());
            return Ok(());
        }
        let restored = if matches!(
            &event.kind,
            EventKind::InputWithdraw(InputWithdrawData { steer: Some(_), .. })
        ) {
            let mut owned = (*event).clone();
            if let EventKind::InputWithdraw(InputWithdrawData {
                steer: Some(candidate),
                ..
            }) = &mut owned.kind
            {
                self.restore_candidate(&owned.id, owned.sequence, candidate)
                    .await?;
            }
            Some(owned)
        } else {
            None
        };
        let event = restored.as_ref().unwrap_or(event.as_ref());
        let mut state = self.state.lock().unwrap();
        let decisions = state.step(event);
        let (published, answer) = self.write(&mut state, decisions, event.sequence)?;
        self.publish(published, state.queued);
        if matches!(event.kind, EventKind::InputWithdraw(_)) {
            if let Some(waiter) = self.answers.lock().unwrap().get_mut(&event.sequence) {
                *waiter = Some((published, answer));
            }
            self.answered.notify_waiters();
        }
        Ok(())
    }
    pub async fn pending(&self, request: PendingRequest) -> Result<PendingReply> {
        if request.input_id.is_empty() {
            return Err(AgentError::InvalidInput("inputId must not be empty".into()));
        }
        let through = request
            .published_cutoff
            .unwrap_or_else(|| self.timeline.sequence());
        self.wait_dispatched(through).await?;
        let pending = self
            .state
            .lock()
            .unwrap()
            .entries
            .iter()
            .any(|entry| entry.id == request.input_id);
        Ok(PendingReply { pending })
    }

    async fn promotion_allowed(&self, id: &str, steer: Option<&InputMessageData>) -> Result<bool> {
        let refused = steer
            .and_then(|steer| steer.user.as_ref())
            .and_then(|user| {
                crate::skills::reject_promoted_skills(&self.ctx, &self.skills_branch, user).err()
            });
        if refused.is_some() {
            self.wait_dispatched(self.timeline.sequence()).await?;
        }
        let state = self.state.lock().unwrap();
        let held = !state.ending
            && state
                .entries
                .iter()
                .any(|e| e.id == id && !matches!(e.kind, EntryKind::Input { released: true, .. }));
        if !held {
            return Ok(false);
        }
        refused.map_or(Ok(true), Err)
    }

    pub(crate) async fn wait_published(&self, through: u64) -> Result<()> {
        let short = || {
            self.timeline
                .failure()
                .map(AgentError::from)
                .unwrap_or_else(|| AgentError::Closed("InputQueue".into()))
        };
        tokio::select! {
            result = self.timeline.published(through) => match result {
                Ok(()) => Ok(()),
                Err(_) => Err(short()),
            },
            _ = self.lifecycle.cancelled() => match self.timeline.sequence() >= through {
                true => Ok(()),
                false => Err(short()),
            },
        }
    }

    pub(crate) async fn wait_dispatched(&self, through: u64) -> Result<()> {
        let short = || {
            self.dispatcher
                .dispatch()
                .failure
                .map(AgentError::from)
                .or_else(|| self.timeline.failure().map(AgentError::from))
                .unwrap_or_else(|| AgentError::Closed("InputQueue".into()))
        };
        tokio::select! {
            result = self.dispatcher.reached(through) => match result {
                Ok(()) => Ok(()),
                Err(fault) => Err(AgentError::from(fault)),
            },
            _ = self.lifecycle.cancelled() => match self.dispatcher.sequence() >= through {
                true => Ok(()),
                false => Err(short()),
            },
        }
    }

    async fn run_submit_checks(
        &self,
        entry: SubmitEntry,
        mode: InputMode,
        user: &mut Option<UserInput>,
        references: &mut Vec<InputReference>,
        resolve_references: bool,
    ) -> Result<Vec<SubmitWarning>> {
        let check = SubmitCheckRequest {
            entry,
            branch_id: self.timeline.branch_id(),
            user: user.clone(),
            mode,
            references: references.clone(),
        };
        let answer = self
            .checks
            .check_with_references(
                check,
                resolve_references,
                || {
                    resolve_references
                        || self.ctx.get_at(&self.skills_config).is_none()
                        || crate::skills::expands_promoted_skills(
                            self.ctx.get_at(&self.prompt).as_deref(),
                            self.ctx.get_at(&self.registry).as_deref(),
                        )
                },
                cancelled_on(&self.lifecycle),
            )
            .await
            .map_err(|error| match error {
                SubmitCheckError::Blocked { message } => AgentError::InputBlocked(message),
                SubmitCheckError::Interrupted { message } => AgentError::Cancelled(message),
                SubmitCheckError::Closed { message } => AgentError::Reloading(message),
            })?;
        *user = answer.user;
        *references = answer.references;
        Ok(answer.warnings)
    }

    async fn update_outcome(&self, request: InputUpdateRequest) -> Result<InputUpdateOutcome> {
        if request.input_id.is_empty() {
            return Err(AgentError::InvalidInput("inputId must not be empty".into()));
        }
        if request.user.contains_runtime_thread_block() {
            return Err(AgentError::InvalidInput(
                "client input must not supply runtime <dim-thread> blocks".into(),
            ));
        }
        if !request.user.has_operator_content() {
            return Err(AgentError::InvalidInput(
                "user input content must not be empty".into(),
            ));
        }
        let candidate = InputMessageData {
            user: Some(request.user),
            mode: Some(InputMode::Queue),
            references: request.references,
            ..Default::default()
        };
        candidate
            .validate()
            .map_err(|reason| AgentError::InvalidInput(reason.into()))?;
        let mut updated_user = candidate.user;
        let mut updated_references = candidate.references;

        let _guard = tokio::select! {
            biased;
            _ = self.lifecycle.cancelled() => return Err(AgentError::Closed("InputQueue".into())),
            guard = self.update_gate.lock() => guard,
        };

        self.wait_dispatched(self.timeline.sequence()).await?;
        let target_sequence = {
            let state = self.state.lock().unwrap();
            let Some(suffix) = state.held_queue_suffix(&request.input_id) else {
                return Ok(InputUpdateOutcome {
                    update: InputUpdate::NotHeld,
                    warnings: Vec::new(),
                });
            };
            suffix[0].1
        };
        let target_original = self
            .load_original(&request.input_id, target_sequence)
            .await?;
        if !target_original
            .user
            .as_ref()
            .is_some_and(UserInput::has_operator_content)
        {
            return Err(AgentError::InvalidInput(
                "cannot update a non-operator input".into(),
            ));
        }
        let mut loaded = HashMap::from([(request.input_id.clone(), target_original)]);

        let warnings = self
            .run_submit_checks(
                SubmitEntry::Submit,
                InputMode::Queue,
                &mut updated_user,
                &mut updated_references,
                true,
            )
            .await?;

        let mut withdrawal = None;
        let (new_id, new_sequence, last_sequence) = loop {
            if let Some(sequence) = withdrawal.take() {
                #[cfg(feature = "testing")]
                super::testing::pause_if_held(&request.input_id);
                self.wait_dispatched(sequence).await?;
            }
            self.wait_dispatched(self.timeline.sequence()).await?;
            let missing: Vec<(String, u64)> = {
                let state = self.state.lock().unwrap();
                let Some(suffix) = state.held_queue_suffix(&request.input_id) else {
                    return Ok(InputUpdateOutcome {
                        update: InputUpdate::NotHeld,
                        warnings: Vec::new(),
                    });
                };
                suffix
                    .into_iter()
                    .filter(|(id, _)| !loaded.contains_key(id))
                    .collect()
            };
            for (id, sequence) in missing {
                let original = self.load_original(&id, sequence).await?;
                loaded.insert(id, original);
            }

            let mut state = self.state.lock().unwrap();
            if self.lifecycle.is_cancelled() {
                return Err(AgentError::Closed("InputQueue".into()));
            }
            let Some(suffix) = state.held_queue_suffix(&request.input_id) else {
                return Ok(InputUpdateOutcome {
                    update: InputUpdate::NotHeld,
                    warnings: Vec::new(),
                });
            };
            withdrawal = suffix
                .iter()
                .filter_map(|(id, _)| state.withdrawing.get(id))
                .find(|pending| pending.by_submission_stop)
                .map(|pending| pending.sequence);
            if withdrawal.is_some() || suffix.iter().any(|(id, _)| !loaded.contains_key(id)) {
                continue;
            }

            let mut deleted_ids = Vec::with_capacity(suffix.len());
            let mut drafts = Vec::with_capacity(suffix.len() * 2);
            for (index, (id, _)) in suffix.into_iter().enumerate() {
                let original = loaded.get(&id).expect("loaded held input");
                if index == 0 {
                    deleted_ids.push(id);
                    drafts.push(
                        EventKind::InputMessage(InputMessageData {
                            submission_id: None,
                            user: updated_user.clone(),
                            blocks: original.blocks.clone(),
                            mode: Some(InputMode::Queue),
                            web_search: original.web_search,
                            handover: None,
                            references: updated_references.clone(),
                        })
                        .into(),
                    );
                } else if original
                    .user
                    .as_ref()
                    .is_some_and(UserInput::has_operator_content)
                {
                    deleted_ids.push(id);
                    drafts.push(
                        EventKind::InputMessage(InputMessageData {
                            submission_id: None,
                            user: original.user.clone(),
                            blocks: original.blocks.clone(),
                            mode: Some(InputMode::Queue),
                            web_search: original.web_search,
                            handover: None,
                            references: original.references.clone(),
                        })
                        .into(),
                    );
                }
            }
            for input_id in &deleted_ids {
                drafts.push(
                    EventKind::InputDeleted(InputDeletedData {
                        input_id: input_id.clone(),
                    })
                    .into(),
                );
            }
            let events = self.timeline.append_batch(drafts)?;
            let removed: std::collections::HashSet<&str> =
                deleted_ids.iter().map(String::as_str).collect();
            state
                .entries
                .retain(|entry| !removed.contains(entry.id.as_str()));
            state.queued -= deleted_ids.len();
            let replacement = &events[0];
            let last = events.last().expect("nonempty update batch").sequence;
            break (replacement.id.clone(), replacement.sequence, last);
        };

        let unknown = || {
            AgentError::PublicationUnknown(format!(
                "update {last_sequence} was accepted, but its outcome was not published; check the input after recovery"
            ))
        };
        tokio::select! {
            result = self.timeline.published(last_sequence) => {
                if result.is_err() {
                    return Err(unknown());
                }
            }
            _ = self.lifecycle.cancelled() => {
                if self.timeline.sequence() < last_sequence {
                    return Err(unknown());
                }
            }
        }
        let _ = self.wait_dispatched(last_sequence).await;
        Ok(InputUpdateOutcome {
            update: InputUpdate::Updated {
                input_id: new_id,
                sequence: new_sequence,
            },
            warnings,
        })
    }

    async fn withdraw_outcome(
        &self,
        mut request: InputWithdrawData,
        origin: SteerOrigin,
    ) -> Result<WithdrawalOutcome> {
        let mut warnings = Vec::new();
        let mut verify_skills = false;
        if let Some(steer) = request.steer.as_mut() {
            if origin == SteerOrigin::Client
                && steer
                    .user
                    .as_ref()
                    .is_some_and(UserInput::contains_runtime_thread_block)
            {
                return Err(AgentError::InvalidInput(
                    "client input must not supply runtime <dim-thread> blocks".into(),
                ));
            }
            steer
                .validate()
                .map_err(|reason| AgentError::InvalidInput(reason.into()))?;
            verify_skills =
                origin == SteerOrigin::Promoted && self.ctx.get_at(&self.skills_config).is_some();
            if verify_skills
                && crate::skills::carries_promoted_skill(steer.user.as_ref())
                && !self
                    .promotion_allowed(&request.input_id, Some(steer))
                    .await?
            {
                return Ok(WithdrawalOutcome {
                    withdrawal: Withdrawal::NotHeld,
                    replacement: None,
                    warnings: Vec::new(),
                });
            }
            warnings = self
                .run_submit_checks(
                    SubmitEntry::Steer,
                    InputMode::Steer,
                    &mut steer.user,
                    &mut steer.references,
                    origin == SteerOrigin::Client,
                )
                .await?;
            verify_skills &= crate::skills::carries_promoted_skill(steer.user.as_ref());
        }
        let (withdrawal, replacement) = self.withdraw_commit(request, verify_skills).await?;
        let warnings = if replacement.is_some() {
            warnings
        } else {
            Vec::new()
        };
        Ok(WithdrawalOutcome {
            withdrawal,
            replacement,
            warnings,
        })
    }
    async fn withdraw_commit(
        &self,
        command: InputWithdrawData,
        verify_skills: bool,
    ) -> Result<WithdrawalAnswer> {
        command
            .validate_external()
            .map_err(|reason| AgentError::InvalidInput(reason.into()))?;
        let sequence = loop {
            let through = verify_skills.then(|| self.timeline.committed());
            if let Some(through) = through {
                self.wait_dispatched(through).await?;
                if !self
                    .promotion_allowed(&command.input_id, command.steer.as_ref())
                    .await?
                {
                    return Ok((Withdrawal::NotHeld, None));
                }
            }
            let mut state = self.state.lock().unwrap();
            let drafts = vec![EventKind::InputWithdraw(command.clone()).into()];
            let Some(events) = (match through {
                Some(through) => self.timeline.append_at(through, drafts)?,
                None => Some(self.timeline.append_batch(drafts)?),
            }) else {
                continue;
            };
            state
                .withdrawing
                .entry(command.input_id.clone())
                .or_insert(InFlightWithdrawal {
                    sequence: events[0].sequence,
                    by_submission_stop: false,
                });
            self.answers
                .lock()
                .unwrap()
                .insert(events[0].sequence, None);
            break events[0].sequence;
        };
        self.wait_withdrawal_answer(sequence).await
    }

    pub(crate) async fn wait_withdrawal_answer(&self, sequence: u64) -> Result<WithdrawalAnswer> {
        let _waiter = WithdrawalWaiter {
            queue: self,
            sequence,
        };
        let unknown = || {
            AgentError::PublicationUnknown(format!(
                "withdrawal {sequence} was accepted, but its outcome was not published; check the input after recovery"
            ))
        };
        loop {
            let answered = self.answered.notified();
            tokio::pin!(answered);
            answered.as_mut().enable();
            let waiting_publish = {
                let answers = self.answers.lock().unwrap();
                match answers.get(&sequence).and_then(Option::as_ref) {
                    Some((published, answer))
                        if answer.1.is_some() || self.timeline.sequence() >= *published =>
                    {
                        return Ok(answer.clone());
                    }
                    Some((published, answer)) => Some((*published, answer.clone())),
                    None => None,
                }
            };
            if let Some((published, answer)) = waiting_publish {
                tokio::select! {
                    result = self.timeline.published(published) => match result {
                        Ok(()) => return Ok(answer),
                        Err(_) => return Err(unknown()),
                    },
                    _ = self.lifecycle.cancelled() => {
                        return Err(unknown());
                    }
                }
            }
            if self.timeline.failure().is_some() {
                return Err(unknown());
            }
            tokio::select! {
                _ = answered => {}
                result = self.timeline.published(u64::MAX) => {
                    if result.is_err() {
                        return Err(unknown());
                    }
                }
                _ = self.lifecycle.cancelled() => {
                    return Err(unknown());
                }
            }
        }
    }
}
pub struct InputQueuePlugin {
    state: Key<StateCell<InputSnapshot>>,
    queue: Key<InputQueue>,
    timeline: Key<Timeline>,
    dispatcher: Key<Dispatcher>,
    checks: Key<SubmitChecks>,
    skills_branch: Key<crate::skills::SkillsBranch>,
    skills_config: Key<crate::skills::SkillsConfig>,
    prompt: Key<crate::prompt::Prompt>,
    registry: Key<crate::tool_registry::ToolRegistry>,
}
impl InputQueuePlugin {
    pub fn new(names: &Names<'_>) -> std::result::Result<Self, Error> {
        Ok(Self {
            state: names.state_cell()?,
            queue: names.key()?,
            timeline: names.key()?,
            dispatcher: names.key()?,
            checks: names.key()?,
            skills_branch: Key::of().instance(names.instance(dim_agent_runtime::BRANCH_GROUP)?),
            skills_config: crate::skills::config_key(names.instance(SESSION_GROUP)?),
            prompt: names.key()?,
            registry: names.key()?,
        })
    }
}
impl DynPlugin for InputQueuePlugin {
    fn name(&self) -> &str {
        "InputQueue"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.timeline.erase(),
            self.dispatcher.erase(),
            self.checks.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let timeline = ctx.require_at(&self.timeline)?;
            let dispatcher = ctx.require_at(&self.dispatcher)?;
            let checks = ctx.require_at(&self.checks)?;
            let queue = Arc::new(InputQueue {
                state: Mutex::new(QueueState::default()),
                observable: Arc::new(StateCell::new(InputSnapshot::default())),
                pending_snapshot: Mutex::new(None),
                checks,
                timeline,
                dispatcher: dispatcher.clone(),
                answers: Mutex::new(HashMap::new()),
                answered: tokio::sync::Notify::new(),
                update_gate: tokio::sync::Mutex::new(()),
                lifecycle: ctx.cancellation_token(),
                ctx: ctx.clone(),
                skills_branch: self.skills_branch.clone(),
                skills_config: self.skills_config.clone(),
                prompt: self.prompt.clone(),
                registry: self.registry.clone(),
            });
            let owner = queue.clone();
            let read = queue.clone();
            let context = ctx.clone();
            dispatcher
                .consume(
                    ctx,
                    "InputQueue".into(),
                    [
                        "input/message",
                        "input/consumed",
                        "input/withdraw",
                        "turn/start",
                        "turn/end",
                        "branch/end",
                        "stop/interrupt",
                        "context/compact",
                        "context/compaction",
                        "input/applied",
                        "input/deleted",
                    ]
                    .map(String::from)
                    .to_vec(),
                    Arc::new(move || {
                        let read = read.clone();
                        let context = context.clone();
                        Box::pin(async move { read.rebuild(&context).await })
                    }),
                    Arc::new(move |event| {
                        let owner = owner.clone();
                        Box::pin(async move { owner.on_event(event).await })
                    }),
                )
                .await?;
            ctx.provide_at(self.state.clone(), queue.observable.clone())?;
            ctx.provide_at(
                rutis::host::Key::<InputQueue>::of().instance(rutis::host::CtxHost::instance(ctx)),
                queue.clone(),
            )?;
            ctx.provide_at(self.queue.clone(), queue)?;
            Ok(Effect::Done)
        })
    }
}

pub const INPUT_METHODS: &str = "session.input";

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SubmitEntry {
    Submit,
    Branch,
    Steer,
}
impl SubmitEntry {
    pub fn name(self) -> &'static str {
        match self {
            Self::Submit => "submit",
            Self::Branch => "branch",
            Self::Steer => "steer",
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubmitCheckRequest {
    pub entry: SubmitEntry,
    pub branch_id: String,
    pub user: Option<UserInput>,
    pub mode: InputMode,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<InputReference>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResolvedReferences {
    pub blocks: Vec<String>,
    pub warnings: Vec<SubmitWarning>,
    pub references: Vec<InputReference>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SubmitCheckReply {
    #[serde(rename_all = "camelCase")]
    Proceed {
        blocks: Vec<String>,
        warnings: Vec<String>,
    },
    Block {
        message: String,
    },
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmitCheckAnswer {
    pub user: Option<UserInput>,
    pub warnings: Vec<SubmitWarning>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<InputReference>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum SubmitCheckError {
    #[error("{message}")]
    Blocked { message: String },
    #[error("{message}")]
    Interrupted { message: String },
    #[error("{message}")]
    Closed { message: String },
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum SubmitCheckRegistrationError {
    #[error("submit check {name} is registered already")]
    Duplicate { name: String },
    #[error("{message}")]
    Invalid { message: String },
    #[error("{message}")]
    Closed { message: String },
}

#[derive(Clone)]
pub struct CheckCancelled {
    token: CancellationToken,
}

impl CheckCancelled {
    pub fn new(token: CancellationToken) -> Self {
        Self { token }
    }

    pub fn token(&self) -> CancellationToken {
        self.token.clone()
    }

    pub async fn cancelled(&self) {
        self.token.cancelled().await;
    }
}

impl serde::Serialize for CheckCancelled {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        let token = self.token.clone();
        let dynamic =
            rutis_bridge::session::Dynamic(rutis_bridge::session::Value::callback(move |_| {
                let token = token.clone();
                Ok(rutis_bridge::session::Value::future(async move {
                    token.cancelled().await;
                    Ok(rutis_bridge::session::Value::Undefined)
                }))
            }));
        dynamic.serialize(serializer)
    }
}

type CheckCallback = Arc<
    dyn Fn(
            SubmitCheckRequest,
            CheckCancelled,
        ) -> BoxFuture<'static, std::result::Result<SubmitCheckReply, HostError>>
        + Send
        + Sync,
>;

type ReferenceResolver = Arc<
    dyn Fn(
            SubmitCheckRequest,
            CheckCancelled,
        ) -> BoxFuture<'static, std::result::Result<ResolvedReferences, HostError>>
        + Send
        + Sync,
>;

#[derive(Default)]
struct ReferenceResolverSlot {
    next_id: u64,
    active: Option<(u64, String, ReferenceResolver)>,
}

#[derive(Clone, Default)]
pub struct SubmitChecks {
    checks: Arc<Registrations<CheckCallback>>,
    reference_resolver: Arc<Mutex<ReferenceResolverSlot>>,
    closed: CancellationToken,
}

impl SubmitChecks {
    fn with_closing(closed: CancellationToken) -> Self {
        Self {
            checks: Arc::default(),
            reference_resolver: Arc::default(),
            closed,
        }
    }

    pub fn register_reference_resolver(
        checks: &Self,
        ctx: &Ctx,
        name: String,
        resolver: impl Fn(
            SubmitCheckRequest,
            CheckCancelled,
        )
            -> BoxFuture<'static, std::result::Result<ResolvedReferences, HostError>>
        + Send
        + Sync
        + 'static,
    ) -> std::result::Result<(), SubmitCheckRegistrationError> {
        if checks.closed.is_cancelled() {
            return Err(SubmitCheckRegistrationError::Closed {
                message: "submit checks are closed".into(),
            });
        }
        if name.is_empty() {
            return Err(SubmitCheckRegistrationError::Invalid {
                message: "reference resolver name must not be empty".into(),
            });
        }
        let id = {
            let mut slot = checks.reference_resolver.lock().unwrap();
            if let Some((_, existing, _)) = &slot.active {
                return Err(SubmitCheckRegistrationError::Duplicate {
                    name: existing.clone(),
                });
            }
            slot.next_id += 1;
            let id = slot.next_id;
            slot.active = Some((id, name, Arc::new(resolver)));
            id
        };
        let slot = Arc::downgrade(&checks.reference_resolver);
        let registered = ctx.effect(move || async move {
            if let Some(slot) = slot.upgrade() {
                let mut guard = slot.lock().unwrap();
                if guard.active.as_ref().is_some_and(|(at, _, _)| *at == id) {
                    guard.active = None;
                }
            }
            Ok(())
        });
        match registered {
            Ok(_) => Ok(()),
            Err(error) => {
                let mut guard = checks.reference_resolver.lock().unwrap();
                if guard.active.as_ref().is_some_and(|(at, _, _)| *at == id) {
                    guard.active = None;
                }
                Err(SubmitCheckRegistrationError::Closed {
                    message: error.to_string(),
                })
            }
        }
    }

    async fn check_with_references(
        &self,
        request: SubmitCheckRequest,
        resolve_references: bool,
        keep_skills: impl Fn() -> bool,
        cancelled: CancelledFn,
    ) -> std::result::Result<SubmitCheckAnswer, SubmitCheckError> {
        if self.closed.is_cancelled() {
            return Err(SubmitCheckError::Closed {
                message: "submit checks are closed".into(),
            });
        }
        let mut wait = cancelled();
        let already_cancelled =
            std::future::poll_fn(|cx| std::task::Poll::Ready(wait.as_mut().poll(cx).is_ready()))
                .await;
        if already_cancelled {
            return Err(SubmitCheckError::Interrupted {
                message: "submit checks were interrupted".into(),
            });
        }
        let cancel = self.closed.child_token();
        let _finish = cancel.clone().drop_guard();
        let run = async {
            let mut blocks = Vec::new();
            let mut warnings = Vec::new();
            for registration in self.checks.all() {
                if self.closed.is_cancelled() {
                    return Err(SubmitCheckError::Closed {
                        message: "submit checks are closed".into(),
                    });
                }
                if cancel.is_cancelled() {
                    return Err(SubmitCheckError::Interrupted {
                        message: "submit checks were interrupted".into(),
                    });
                }
                match (registration.value)(
                    request.clone(),
                    CheckCancelled::new(cancel.child_token()),
                )
                .await
                {
                    Ok(SubmitCheckReply::Proceed {
                        blocks: added,
                        warnings: raised,
                    }) => {
                        if registration.name == crate::skills::SUBMIT_CHECK && !keep_skills() {
                            continue;
                        }
                        for block in added {
                            if !markup::runtime_context(1, &block)
                                || markup::runtime_element(1, &block) == Some("dim-thread")
                            {
                                tracing::warn!(
                                    check = %registration.name,
                                    "submit check context dropped: it is not an allowed runtime marker element"
                                );
                                continue;
                            }
                            blocks.push(block);
                        }
                        warnings.extend(raised.into_iter().map(|message| SubmitWarning {
                            check: registration.name.clone(),
                            message,
                            code: None,
                        }));
                    }
                    Ok(SubmitCheckReply::Block { message }) => {
                        if self.closed.is_cancelled() {
                            return Err(SubmitCheckError::Closed {
                                message: "submit checks are closed".into(),
                            });
                        }
                        if cancel.is_cancelled() {
                            return Err(SubmitCheckError::Interrupted {
                                message: "submit checks were interrupted".into(),
                            });
                        }
                        return Err(SubmitCheckError::Blocked { message });
                    }
                    Err(_) if self.closed.is_cancelled() => {
                        return Err(SubmitCheckError::Closed {
                            message: "submit checks are closed".into(),
                        });
                    }
                    Err(_) if cancel.is_cancelled() => {
                        return Err(SubmitCheckError::Interrupted {
                            message: "submit checks were interrupted".into(),
                        });
                    }
                    Err(_) => {}
                }
            }
            if self.closed.is_cancelled() {
                return Err(SubmitCheckError::Closed {
                    message: "submit checks are closed".into(),
                });
            }
            if cancel.is_cancelled() {
                return Err(SubmitCheckError::Interrupted {
                    message: "submit checks were interrupted".into(),
                });
            }
            let references = if request.entry == SubmitEntry::Branch {
                Vec::new()
            } else if resolve_references && !request.references.is_empty() {
                let resolver = self
                    .reference_resolver
                    .lock()
                    .unwrap()
                    .active
                    .as_ref()
                    .map(|(_, name, resolver)| (name.clone(), resolver.clone()));
                let Some((resolver_name, resolver)) = resolver else {
                    return Err(SubmitCheckError::Blocked {
                        message: "Thread references are unavailable on this server".into(),
                    });
                };
                match resolver(request.clone(), CheckCancelled::new(cancel.child_token())).await {
                    Ok(resolved) => {
                        for block in resolved.blocks {
                            if !markup::runtime_context(1, &block) {
                                tracing::warn!(
                                    check = %resolver_name,
                                    "reference resolver context dropped: it is not a runtime marker element"
                                );
                                continue;
                            }
                            blocks.push(block);
                        }
                        warnings.extend(resolved.warnings);
                        resolved.references
                    }
                    Err(_) if self.closed.is_cancelled() => {
                        return Err(SubmitCheckError::Closed {
                            message: "submit checks are closed".into(),
                        });
                    }
                    Err(_) if cancel.is_cancelled() => {
                        return Err(SubmitCheckError::Interrupted {
                            message: "submit checks were interrupted".into(),
                        });
                    }
                    Err(error) => {
                        return Err(SubmitCheckError::Blocked {
                            message: error.to_string(),
                        });
                    }
                }
            } else if resolve_references {
                Vec::new()
            } else {
                request.references.clone()
            };
            if self.closed.is_cancelled() {
                return Err(SubmitCheckError::Closed {
                    message: "submit checks are closed".into(),
                });
            }
            if cancel.is_cancelled() {
                return Err(SubmitCheckError::Interrupted {
                    message: "submit checks were interrupted".into(),
                });
            }
            let mut user = request.user;
            match request.entry {
                SubmitEntry::Branch => {
                    if !blocks.is_empty() {
                        tracing::warn!(
                            contexts = blocks.len(),
                            "submit check contexts dropped: a branch's first input is its prompt"
                        );
                    }
                }
                SubmitEntry::Submit | SubmitEntry::Steer => place_blocks(&mut user, blocks),
            }
            Ok(SubmitCheckAnswer {
                user,
                warnings,
                references,
            })
        };
        tokio::pin!(run);
        tokio::select! {
            biased;
            _ = &mut wait => {
                cancel.cancel();
                run.await
            }
            result = &mut run => result,
        }
    }
}

#[rutis::service]
impl SubmitChecks {
    pub fn register(
        &self,
        ctx: &Ctx,
        name: String,
        check: impl Fn(
            SubmitCheckRequest,
            CheckCancelled,
        ) -> BoxFuture<'static, std::result::Result<SubmitCheckReply, HostError>>
        + Send
        + Sync
        + 'static,
    ) -> std::result::Result<(), SubmitCheckRegistrationError> {
        if self.closed.is_cancelled() {
            return Err(SubmitCheckRegistrationError::Closed {
                message: "submit checks are closed".into(),
            });
        }
        if name.is_empty() {
            return Err(SubmitCheckRegistrationError::Invalid {
                message: "submit check name must not be empty".into(),
            });
        }
        self.checks
            .register(ctx, name.clone(), Arc::new(check))
            .map(|_| ())
            .map_err(|error| match error.kind() {
                Some(ErrorKind::PluginFailed(_)) => {
                    SubmitCheckRegistrationError::Duplicate { name }
                }
                _ => SubmitCheckRegistrationError::Closed {
                    message: error.to_string(),
                },
            })
    }

    pub async fn check(
        &self,
        request: SubmitCheckRequest,
        cancelled: CancelledFn,
    ) -> std::result::Result<SubmitCheckAnswer, SubmitCheckError> {
        self.check_with_references(request, true, || true, cancelled)
            .await
    }
}

fn place_blocks(user: &mut Option<UserInput>, blocks: Vec<String>) {
    let Some(user) = user.as_mut().filter(|user| user.has_operator_content()) else {
        if !blocks.is_empty() {
            tracing::warn!("submit check contexts dropped: the input has no operator content");
        }
        return;
    };
    for text in blocks {
        if !markup::runtime_context(user.content.len(), &text) {
            tracing::warn!("submit check context dropped: it is not a runtime marker element");
            continue;
        }
        user.content.push(ContentBlock::Text { text });
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdateParams {
    #[serde(rename = "sessionId")]
    _session_id: String,
    branch_id: String,
    input_id: String,
    user: UserInput,
    #[serde(default)]
    references: Vec<InputReference>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WithdrawParams {
    #[serde(rename = "sessionId")]
    _session_id: String,
    branch_id: String,
    input_id: String,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    steer: Option<UserInput>,
    #[serde(default, deserialize_with = "crate::host::optional_non_null")]
    steer_sequence: Option<u64>,
    #[serde(default)]
    references: Vec<InputReference>,
}

pub struct InputMethodsPlugin {
    tree: Key<TimelineTree>,
    scope: Key<SessionScope>,
    methods: Key<SessionMethods>,
    checks: Key<SubmitChecks>,
    files: Option<Key<SessionFiles>>,
}
impl InputMethodsPlugin {
    pub fn new(names: &Names<'_>) -> std::result::Result<Self, Error> {
        Ok(Self {
            tree: names.key()?,
            scope: names.key()?,
            methods: names.key()?,
            checks: names.key()?,
            files: names
                .registered::<SessionFiles>()
                .then(|| names.key())
                .transpose()?,
        })
    }
}
impl DynPlugin for InputMethodsPlugin {
    fn name(&self) -> &str {
        "InputMethods"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.tree.erase(), self.scope.erase(), self.methods.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let tree = ctx.require_at(&self.tree)?;
            let scope = ctx.require_at(&self.scope)?;
            let methods = ctx.require_at(&self.methods)?;
            let files = self.files.as_ref().and_then(|key| ctx.get_at(key));
            let checks = Arc::new(SubmitChecks::with_closing(ctx.cancellation_token()));
            ctx.provide_at(self.checks.clone(), checks)?;
            SessionMethods::register_handler(
                &methods,
                ctx,
                INPUT_METHODS,
                vec![
                    MethodDecl::new("session.input.withdraw", true, Interruption::Report),
                    MethodDecl::new("session.input.update", true, Interruption::Report),
                    MethodDecl::new("session.input.pending", false, Interruption::Report),
                ],
                Arc::new(move |call, cancel, _| {
                    let MethodCall {
                        method,
                        params: value,
                        origin,
                    } = call;
                    let thread_ref = origin
                        .caller
                        .as_ref()
                        .is_none_or(|caller| caller.offers(THREAD_REF_FEATURE));
                    let tree = tree.clone();
                    let scope = scope.clone();
                    let files = files.clone();
                    Box::pin(async move {
                        if method == "session.input.pending" {
                            return pending::read(&tree, value, thread_ref, &cancel).await;
                        }
                        if method == "session.input.update" {
                            let p: UpdateParams = params(value)?;
                            if p.user.contains_runtime_thread_block() {
                                return Err(RpcError::invalid(
                                    "client input must not supply runtime <dim-thread> blocks",
                                ));
                            }
                            SessionFiles::validate_uploads(
                                files.as_deref(),
                                &scope.session_id(),
                                &p.user.content,
                                &cancel,
                            )
                            .await?;
                            SessionFiles::validate_images(
                                files.as_deref(),
                                &scope.session_id(),
                                &p.user.content,
                                &cancel,
                            )
                            .await?;
                            let update = scope.line_call(LineCall::new(
                                p.branch_id,
                                "inputQueue",
                                "update",
                                vec![
                                    serde_json::to_value(InputUpdateRequest {
                                        input_id: p.input_id,
                                        user: p.user,
                                        references: p.references,
                                    })
                                    .expect("an update request is data"),
                                ],
                            ));
                            let mut outcome: InputUpdateOutcome = serde_json::from_value(
                                tokio::select! {
                                    biased;
                                    _ = cancel.cancelled() => return Err(RpcError::interrupted()),
                                    reply = update => reply?,
                                }
                                .unwrap_or_default(),
                            )
                            .map_err(|error| RpcError::app(-32603, "update", error.to_string()))?;
                            if !thread_ref {
                                outcome.warnings = outcome
                                    .warnings
                                    .into_iter()
                                    .map(SubmitWarning::without_code)
                                    .collect();
                            }
                            return reply(outcome);
                        }
                        let p: WithdrawParams = params(value)?;
                        if !p.references.is_empty() && p.steer.is_none() {
                            return Err(RpcError::invalid("references require explicit steer"));
                        }
                        let (user, blocks, web_search, references, steer_origin) = match (
                            p.steer,
                            p.steer_sequence,
                        ) {
                            (Some(_), Some(_)) => {
                                return Err(RpcError::invalid(
                                    "steer and steerSequence are mutually exclusive",
                                ));
                            }
                            (None, Some(sequence)) => {
                                let original = tokio::select! {
                                    biased;
                                    _ = cancel.cancelled() => return Err(RpcError::interrupted()),
                                    result = pending::original_input(
                                        &tree, &p.branch_id, &p.input_id, sequence,
                                    ) => result?,
                                };
                                (
                                    original.user,
                                    crate::context::block::instruction_source(&original.blocks)
                                        .map(|text| crate::context::block::raw(text.into(), None))
                                        .into_iter()
                                        .collect(),
                                    original.web_search,
                                    original.references,
                                    SteerOrigin::Promoted,
                                )
                            }
                            (user, None) => {
                                if user
                                    .as_ref()
                                    .is_some_and(UserInput::contains_runtime_thread_block)
                                {
                                    return Err(RpcError::invalid(
                                        "client input must not supply runtime <dim-thread> blocks",
                                    ));
                                }
                                (user, Vec::new(), None, p.references, SteerOrigin::Client)
                            }
                        };
                        if let Some(user) = &user {
                            SessionFiles::validate_uploads(
                                files.as_deref(),
                                &scope.session_id(),
                                &user.content,
                                &cancel,
                            )
                            .await?;
                        }
                        let steer = user.map(|user| InputMessageData {
                            user: Some(user),
                            blocks,
                            mode: Some(InputMode::Steer),
                            web_search,
                            references,
                            ..Default::default()
                        });
                        let withdraw_data = InputWithdrawData {
                            input_id: p.input_id,
                            reason: p.reason,
                            steer,
                        };
                        let queue = line_owner::<InputQueue>(&scope, &p.branch_id)?;
                        let outcome = tokio::select! {
                            biased;
                            _ = cancel.cancelled() => return Err(RpcError::interrupted()),
                            reply = queue.withdraw_outcome(withdraw_data, steer_origin) => {
                                reply.map_err(RpcError::from)?
                            }
                        };
                        let replacement = outcome.replacement;
                        let mut result = match outcome.withdrawal {
                            Withdrawal::Deleted { sequence } => {
                                if replacement.is_some() {
                                    let line = p.branch_id.clone();
                                    let confirmed = scope.line_call(LineCall::new(
                                        line.clone(),
                                        "timelineContext",
                                        "waitPublished",
                                        vec![serde_json::json!(sequence)],
                                    ));
                                    tokio::select! {
                                        result = confirmed => {
                                            let _ = result;
                                        }
                                        _ = cancel.cancelled() =>
                                            return Err(RpcError::interrupted()),
                                    }
                                    let unknown = |reason: String| {
                                        RpcError::app(
                                            -32000,
                                            "publication_unknown",
                                            format!(
                                                "committed, but publication was not confirmed ({reason}); query history after recovery"
                                            ),
                                        )
                                    };
                                    let published: u64 = serde_json::from_value(
                                        scope
                                            .line_call(LineCall::new(
                                                line,
                                                "timeline",
                                                "sequence",
                                                vec![],
                                            ))
                                            .await
                                            .map_err(|error| unknown(error.to_string()))?
                                            .unwrap_or_default(),
                                    )
                                    .map_err(|error| unknown(error.to_string()))?;
                                    if published < sequence {
                                        return Err(RpcError::app(
                                            -32000,
                                            "publication_unknown",
                                            "committed, but publication was not confirmed; query history after recovery",
                                        ));
                                    }
                                }
                                serde_json::json!({"status": "deleted", "sequence": sequence})
                            }
                            Withdrawal::NotHeld => serde_json::json!({"status": "notHeld"}),
                        };
                        if let Some(event) = replacement {
                            result["steer"] = serde_json::json!({"inputId": event.id, "sequence": event.sequence});
                            if !outcome.warnings.is_empty() {
                                let warnings: Vec<_> = if thread_ref {
                                    outcome.warnings
                                } else {
                                    outcome
                                        .warnings
                                        .into_iter()
                                        .map(SubmitWarning::without_code)
                                        .collect()
                                };
                                result["warnings"] = serde_json::json!(warnings);
                            }
                        }
                        reply(result)
                    })
                }),
            )?;
            Ok(Effect::Done)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::HostError;

    use rutis::Plugin;
    use rutis::host::{CtxHost, FiberState, FiberView};
    use std::sync::Mutex;
    use tokio::sync::Notify;

    #[derive(Clone)]
    enum Answer {
        Proceed(Vec<String>),
        ProceedWith {
            blocks: Vec<String>,
            warnings: Vec<String>,
        },
        Block(String),
        Fail,
        Gate {
            entered: Arc<Notify>,
            cancelled: Arc<Mutex<bool>>,
        },
    }

    fn request(user: Option<UserInput>) -> SubmitCheckRequest {
        SubmitCheckRequest {
            entry: SubmitEntry::Submit,
            branch_id: "main".into(),
            user,
            mode: InputMode::Queue,
            references: Vec::new(),
        }
    }

    fn operator(text: &str) -> Option<UserInput> {
        Some(UserInput {
            content: vec![ContentBlock::Text {
                text: text.to_owned(),
            }],
        })
    }

    fn placed(text: &str, blocks: &[&str]) -> Option<UserInput> {
        let mut user = operator(text).expect("operator content");
        for block in marked(blocks) {
            user.content.push(ContentBlock::Text { text: block });
        }
        Some(user)
    }

    fn check(
        log: &Arc<Mutex<Vec<&'static str>>>,
        label: &'static str,
        answer: Answer,
    ) -> CheckCallback {
        let log = log.clone();
        Arc::new(move |_: SubmitCheckRequest, cancel: CheckCancelled| {
            log.lock().unwrap().push(label);
            let answer = answer.clone();
            Box::pin(async move {
                match answer {
                    Answer::Proceed(blocks) => Ok(SubmitCheckReply::Proceed {
                        blocks,
                        warnings: Vec::new(),
                    }),
                    Answer::ProceedWith { blocks, warnings } => {
                        Ok(SubmitCheckReply::Proceed { blocks, warnings })
                    }
                    Answer::Block(message) => Ok(SubmitCheckReply::Block { message }),
                    Answer::Fail => Err(HostError::failed("the check failed")),
                    Answer::Gate { entered, cancelled } => {
                        entered.notify_one();
                        cancel.cancelled().await;
                        *cancelled.lock().unwrap() = true;
                        Err(HostError::failed("cancelled while running"))
                    }
                }
            })
        })
    }
    fn proceed(blocks: &[&str]) -> Answer {
        Answer::Proceed(blocks.iter().map(|block| marker(block)).collect())
    }
    fn proceed_with(blocks: &[&str], warnings: &[&str]) -> Answer {
        Answer::ProceedWith {
            blocks: blocks.iter().map(|block| marker(block)).collect(),
            warnings: warnings
                .iter()
                .map(|warning| (*warning).to_owned())
                .collect(),
        }
    }
    fn marker(text: &str) -> String {
        format!("<dim-hooks kind=\"prompt-submit\">{text}</dim-hooks>")
    }
    fn marked(blocks: &[&str]) -> Vec<String> {
        blocks.iter().map(|block| marker(block)).collect()
    }

    struct ChecksPart {
        checks: Arc<SubmitChecks>,
        entries: Vec<(&'static str, CheckCallback)>,
    }
    impl Plugin for ChecksPart {
        type Deps = ();
        fn name(&self) -> &str {
            "TestSubmitChecks"
        }
        async fn apply(&self, ctx: &Ctx, (): Self::Deps) -> rutis::Result {
            for (name, check) in &self.entries {
                let check = check.clone();
                self.checks
                    .register(ctx, (*name).to_owned(), move |request, cancelled| {
                        check(request, cancelled)
                    })?;
            }
            Ok(())
        }
    }

    async fn mount(
        root: &Ctx,
        checks: &Arc<SubmitChecks>,
        entries: Vec<(&'static str, CheckCallback)>,
    ) -> FiberView {
        let part = root.plugin(ChecksPart {
            checks: checks.clone(),
            entries,
        });
        (&part).await.unwrap();
        assert_eq!(part.state().state, FiberState::Active);
        part
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn checks_run_in_name_order_and_the_first_block_answers() {
        let root = Ctx::root().unwrap();
        let checks = Arc::new(SubmitChecks::default());
        let log = Arc::new(Mutex::new(Vec::new()));
        let part = mount(
            &root,
            &checks,
            vec![
                ("zeta", check(&log, "zeta", proceed(&["z"]))),
                (
                    "alpha",
                    check(&log, "alpha", Answer::Block("no prompts".into())),
                ),
                ("mid", check(&log, "mid", proceed(&["m"]))),
            ],
        )
        .await;
        assert_eq!(
            checks
                .check(
                    request(operator("hi")),
                    cancelled_on(&CancellationToken::new())
                )
                .await,
            Err(SubmitCheckError::Blocked {
                message: "no prompts".into()
            })
        );
        assert_eq!(*log.lock().unwrap(), ["alpha"]);
        part.shutdown().await.unwrap();
        root.shutdown().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn proceeding_checks_add_their_blocks_in_name_order() {
        let root = Ctx::root().unwrap();
        let checks = Arc::new(SubmitChecks::default());
        let log = Arc::new(Mutex::new(Vec::new()));
        let part = mount(
            &root,
            &checks,
            vec![
                ("zeta", check(&log, "zeta", proceed(&["3"]))),
                ("alpha", check(&log, "alpha", proceed(&["1"]))),
                ("mid", check(&log, "mid", proceed(&["2"]))),
            ],
        )
        .await;
        assert_eq!(
            checks
                .check(
                    request(operator("hi")),
                    cancelled_on(&CancellationToken::new())
                )
                .await,
            Ok(SubmitCheckAnswer {
                user: placed("hi", &["1", "2", "3"]),
                warnings: Vec::new(),
                references: Vec::new(),
            })
        );
        assert_eq!(*log.lock().unwrap(), ["alpha", "mid", "zeta"]);
        part.shutdown().await.unwrap();
        root.shutdown().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn warnings_name_their_check_in_name_order() {
        let root = Ctx::root().unwrap();
        let checks = Arc::new(SubmitChecks::default());
        let log = Arc::new(Mutex::new(Vec::new()));
        let part = mount(
            &root,
            &checks,
            vec![
                (
                    "zeta",
                    check(&log, "zeta", proceed_with(&[], &["zeta failed"])),
                ),
                (
                    "alpha",
                    check(&log, "alpha", proceed_with(&["1"], &["alpha failed"])),
                ),
            ],
        )
        .await;
        assert_eq!(
            checks
                .check(
                    request(operator("hi")),
                    cancelled_on(&CancellationToken::new())
                )
                .await,
            Ok(SubmitCheckAnswer {
                user: placed("hi", &["1"]),
                warnings: vec![
                    SubmitWarning {
                        check: "alpha".into(),
                        message: "alpha failed".into(),
                        code: None,
                    },
                    SubmitWarning {
                        check: "zeta".into(),
                        message: "zeta failed".into(),
                        code: None,
                    },
                ],
                references: Vec::new(),
            })
        );
        part.shutdown().await.unwrap();
        root.shutdown().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_block_that_is_not_a_marker_is_dropped_and_is_no_warning() {
        let root = Ctx::root().unwrap();
        let checks = Arc::new(SubmitChecks::default());
        let log = Arc::new(Mutex::new(Vec::new()));
        let part = mount(
            &root,
            &checks,
            vec![(
                "alpha",
                check(
                    &log,
                    "alpha",
                    Answer::ProceedWith {
                        blocks: vec!["bare text".into(), marker("kept")],
                        warnings: Vec::new(),
                    },
                ),
            )],
        )
        .await;
        assert_eq!(
            checks
                .check(
                    request(operator("hi")),
                    cancelled_on(&CancellationToken::new())
                )
                .await,
            Ok(SubmitCheckAnswer {
                user: placed("hi", &["kept"]),
                warnings: Vec::new(),
                references: Vec::new(),
            })
        );
        part.shutdown().await.unwrap();
        root.shutdown().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_check_that_fails_counts_as_proceed() {
        let root = Ctx::root().unwrap();
        let checks = Arc::new(SubmitChecks::default());
        let log = Arc::new(Mutex::new(Vec::new()));
        let part = mount(
            &root,
            &checks,
            vec![
                ("alpha", check(&log, "alpha", Answer::Fail)),
                ("beta", check(&log, "beta", proceed(&["b"]))),
            ],
        )
        .await;
        assert_eq!(
            checks
                .check(
                    request(operator("hi")),
                    cancelled_on(&CancellationToken::new())
                )
                .await,
            Ok(SubmitCheckAnswer {
                user: placed("hi", &["b"]),
                warnings: Vec::new(),
                references: Vec::new(),
            })
        );
        assert_eq!(*log.lock().unwrap(), ["alpha", "beta"]);
        part.shutdown().await.unwrap();
        root.shutdown().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_interrupted_call_runs_no_check() {
        let root = Ctx::root().unwrap();
        let checks = Arc::new(SubmitChecks::default());
        let log = Arc::new(Mutex::new(Vec::new()));
        let part = mount(
            &root,
            &checks,
            vec![("alpha", check(&log, "alpha", proceed(&[])))],
        )
        .await;
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(matches!(
            checks
                .check(request(operator("hi")), cancelled_on(&cancel))
                .await,
            Err(SubmitCheckError::Interrupted { .. })
        ));
        assert!(log.lock().unwrap().is_empty());
        part.shutdown().await.unwrap();
        root.shutdown().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_interrupted_call_stops_a_running_check() {
        let root = Ctx::root().unwrap();
        let checks = Arc::new(SubmitChecks::default());
        let log = Arc::new(Mutex::new(Vec::new()));
        let entered = Arc::new(Notify::new());
        let cancelled = Arc::new(Mutex::new(false));
        let part = mount(
            &root,
            &checks,
            vec![(
                "alpha",
                check(
                    &log,
                    "alpha",
                    Answer::Gate {
                        entered: entered.clone(),
                        cancelled: cancelled.clone(),
                    },
                ),
            )],
        )
        .await;
        let cancel = CancellationToken::new();
        let running = tokio::spawn({
            let checks = checks.clone();
            let cancel = cancel.clone();
            async move {
                checks
                    .check(request(operator("hi")), cancelled_on(&cancel))
                    .await
            }
        });
        entered.notified().await;
        cancel.cancel();
        let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), running)
            .await
            .expect("the interrupted call did not return");
        assert!(matches!(
            outcome.unwrap(),
            Err(SubmitCheckError::Interrupted { .. })
        ));
        assert!(
            *cancelled.lock().unwrap(),
            "the check did not see its token cancelled"
        );
        part.shutdown().await.unwrap();
        root.shutdown().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_second_check_under_a_name_fails_until_its_part_unloads() {
        struct DuplicatePart {
            checks: Arc<SubmitChecks>,
            second: Arc<Mutex<Option<SubmitCheckRegistrationError>>>,
        }
        impl Plugin for DuplicatePart {
            type Deps = ();
            fn name(&self) -> &str {
                "DuplicateChecks"
            }
            async fn apply(&self, ctx: &Ctx, (): Self::Deps) -> rutis::Result {
                let first = check(&Arc::new(Mutex::new(Vec::new())), "dup", proceed(&[]));
                let second = first.clone();
                self.checks
                    .register(ctx, "dup".to_owned(), move |request, cancelled| {
                        first(request, cancelled)
                    })?;
                *self.second.lock().unwrap() = self
                    .checks
                    .register(ctx, "dup".to_owned(), move |request, cancelled| {
                        second(request, cancelled)
                    })
                    .err();
                Ok(())
            }
        }
        let root = Ctx::root().unwrap();
        let checks = Arc::new(SubmitChecks::default());
        let second = Arc::new(Mutex::new(None));
        let part = root.plugin(DuplicatePart {
            checks: checks.clone(),
            second: second.clone(),
        });
        (&part).await.unwrap();
        assert_eq!(
            *second.lock().unwrap(),
            Some(SubmitCheckRegistrationError::Duplicate { name: "dup".into() }),
            "a second duplicate name registered"
        );
        part.shutdown().await.unwrap();

        let log = Arc::new(Mutex::new(Vec::new()));
        let again = mount(
            &root,
            &checks,
            vec![("dup", check(&log, "dup", proceed(&[])))],
        )
        .await;
        assert_eq!(
            checks
                .check(
                    request(operator("hi")),
                    cancelled_on(&CancellationToken::new())
                )
                .await,
            Ok(SubmitCheckAnswer {
                user: placed("hi", &[]),
                warnings: Vec::new(),
                references: Vec::new(),
            })
        );
        assert_eq!(*log.lock().unwrap(), ["dup"]);
        again.shutdown().await.unwrap();
        root.shutdown().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_unloaded_part_withdraws_its_checks() {
        let root = Ctx::root().unwrap();
        let checks = Arc::new(SubmitChecks::default());
        let log = Arc::new(Mutex::new(Vec::new()));
        let part = mount(
            &root,
            &checks,
            vec![(
                "alpha",
                check(&log, "alpha", Answer::Block("no prompts".into())),
            )],
        )
        .await;
        assert_eq!(
            checks
                .check(
                    request(operator("hi")),
                    cancelled_on(&CancellationToken::new())
                )
                .await,
            Err(SubmitCheckError::Blocked {
                message: "no prompts".into()
            })
        );
        part.shutdown().await.unwrap();
        assert_eq!(
            checks
                .check(
                    request(operator("hi")),
                    cancelled_on(&CancellationToken::new())
                )
                .await,
            Ok(SubmitCheckAnswer {
                user: placed("hi", &[]),
                warnings: Vec::new(),
                references: Vec::new(),
            })
        );
        assert_eq!(
            *log.lock().unwrap(),
            ["alpha"],
            "the withdrawn check still ran"
        );
        root.shutdown().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reference_resolver_has_a_single_owner_and_fails_closed() {
        struct ResolverPart {
            checks: Arc<SubmitChecks>,
            name: &'static str,
            fail: bool,
            err: Arc<Mutex<Option<SubmitCheckRegistrationError>>>,
        }
        impl Plugin for ResolverPart {
            type Deps = ();
            fn name(&self) -> &str {
                self.name
            }
            async fn apply(&self, ctx: &Ctx, (): Self::Deps) -> rutis::Result {
                let fail = self.fail;
                let res = SubmitChecks::register_reference_resolver(
                    &self.checks,
                    ctx,
                    self.name.into(),
                    move |_, _| {
                        Box::pin(async move {
                            if fail {
                                Err(HostError::failed("resolver unavailable"))
                            } else {
                                Ok(ResolvedReferences::default())
                            }
                        })
                    },
                );
                *self.err.lock().unwrap() = res.err();
                Ok(())
            }
        }
        let root = Ctx::root().unwrap();
        let checks = Arc::new(SubmitChecks::default());
        let first_err = Arc::new(Mutex::new(None));
        let second_err = Arc::new(Mutex::new(None));
        let first = root.plugin(ResolverPart {
            checks: checks.clone(),
            name: "threads",
            fail: true,
            err: first_err.clone(),
        });
        (&first).await.unwrap();
        assert_eq!(*first_err.lock().unwrap(), None);

        let second = root.plugin(ResolverPart {
            checks: checks.clone(),
            name: "other",
            fail: false,
            err: second_err.clone(),
        });
        (&second).await.unwrap();
        assert_eq!(
            *second_err.lock().unwrap(),
            Some(SubmitCheckRegistrationError::Duplicate {
                name: "threads".into()
            })
        );
        second.shutdown().await.unwrap();

        let mut req = request(operator("hi"));
        req.references = vec![InputReference::Session {
            session_id: "t1".into(),
        }];
        assert_eq!(
            checks
                .check(req.clone(), cancelled_on(&CancellationToken::new()))
                .await,
            Err(SubmitCheckError::Blocked {
                message: "resolver unavailable".into()
            })
        );

        first.shutdown().await.unwrap();
        assert!(matches!(
            checks
                .check(req, cancelled_on(&CancellationToken::new()))
                .await,
            Err(SubmitCheckError::Blocked { .. })
        ));
        root.shutdown().await.unwrap();
    }
}
