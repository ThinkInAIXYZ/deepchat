pub mod guide;
mod recovery;
pub mod settings;
pub mod sources;
pub mod state;
#[cfg(feature = "testing")]
pub mod testing;

use crate::{
    context::block as context_block,
    context::preparation::{ConfigurationPublisher, PublishedInput, ToolSetAdoption},
    host_config::{HostAdoption, InstructionGate, InstructionSource, InstructionTokens, TurnPin},
    prompt::guide::{GuideComposeRequest, GuideEntries},
    prompt::sources::{
        InstructionAdmission, InstructionLoad, InstructionStamp, PromptLoadError, PromptSources,
    },
    prompt::state::PromptSnapshot,
    skills::{INSTRUCTIONS_SOURCE, LIST},
};
use dim_agent_runtime::*;
use dim_agent_types::*;
use futures_util::FutureExt;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, TypeKey};
use rutis::{Ctx, Error};
use std::{
    collections::{BTreeMap, BTreeSet},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Arc, Mutex},
};
use tokio::sync::oneshot;
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use uuid::Uuid;

type Key = (String, PromptScope);

pub(crate) fn branch_entry<'a>(
    prompts: &'a PromptSnapshot,
    source: &str,
) -> Option<&'a PromptEntry> {
    prompts.entries.get(&(
        source.to_owned(),
        PromptScope::Branch {
            timeline: ROOT_BRANCH_ID.into(),
        },
    ))
}

#[derive(Clone)]
pub struct TurnDelivery {
    pub turn_id: String,
    pub request_id: String,
}

#[derive(Clone, Debug)]
pub(crate) enum LoadedValue {
    Plain(Option<PromptEntry>),
    Instruction(Option<InstructionLoad>),
}

type LoadedPrompts = Vec<(PromptSourceTarget, LoadedValue)>;

#[derive(Default, Clone, Copy)]
struct SourceMeta {
    next_seq: u64,
    settled_seq: u64,
}

fn is_root_branch_scope(scope: &PromptScope) -> bool {
    matches!(scope, PromptScope::Branch { timeline } if timeline == ROOT_BRANCH_ID)
}

fn project_open(state: &PromptState, tokens: &InstructionTokens) -> bool {
    state.turn_pin.as_ref().map_or_else(
        || !tokens.lock().unwrap()[InstructionSource::Project.index()].is_cancelled(),
        |(_, pin)| pin.mode(InstructionSource::Project) == InstructionMode::Auto,
    )
}

fn push_revoke(changes: &mut Vec<PromptChange>, source: &str, scope: &PromptScope) {
    let change = PromptChange::Revoke {
        source: source.to_owned(),
        scope: scope.clone(),
    };
    if !changes.contains(&change) {
        changes.push(change);
    }
}

fn push_entry_change(
    entries: &BTreeMap<Key, PromptEntry>,
    changes: &mut Vec<PromptChange>,
    source: String,
    scope: PromptScope,
    value: Option<PromptEntry>,
) {
    let key = (source.clone(), scope.clone());
    match value {
        Some(entry) if entries.get(&key) != Some(&entry) => {
            changes.push(PromptChange::Set { entry });
        }
        None if entries.contains_key(&key) => push_revoke(changes, &source, &scope),
        _ => {}
    }
}

pub(crate) fn push_revoke_all(
    entries: &BTreeMap<Key, PromptEntry>,
    changes: &mut Vec<PromptChange>,
    source_name: &str,
) {
    for (source, scope) in entries.keys() {
        if source == source_name {
            push_revoke(changes, source, scope);
        }
    }
}

fn change_source(change: &PromptChange) -> &str {
    match change {
        PromptChange::Set { entry } => &entry.source,
        PromptChange::Revoke { source, .. } => source,
    }
}

fn list_state_block(block: &InputBlock) -> bool {
    matches!(
        block,
        InputBlock::Raw { text, .. }
            if text.starts_with("<dim-state source=\"dim/skills/list\"")
    )
}

fn forced_list_block(entry: Option<&PromptEntry>, scope: &PromptScope) -> InputBlock {
    if let Some(entry) = entry {
        return context_input(entry, false, Some(entry), false);
    }
    let source = crate::skills::LIST;
    let scope = serde_json::to_string(scope).expect("prompt scope serializes");
    context_block::retire(
        format!("<dim-state source=\"{source}\" cleared=\"true\"></dim-state>"),
        format!("state:{source}:{scope}"),
    )
}

fn map_load_error(
    target: &PromptSourceTarget,
    cancel: &CancellationToken,
    error: PromptLoadError,
) -> Option<PromptConfigureError> {
    match error {
        PromptLoadError::Cancelled { .. } | PromptLoadError::Closed { .. }
            if cancel.is_cancelled() =>
        {
            None
        }
        PromptLoadError::Closed { message } => Some(PromptConfigureError::Closed { message }),
        other => Some(PromptConfigureError::SourceFailed {
            message: format!("prompt source {} failed: {other}", target.source),
        }),
    }
}

fn prompt_configure_error(error: PromptConfigureError) -> AgentError {
    match error {
        PromptConfigureError::InvalidInput { message }
        | PromptConfigureError::SourceFailed { message } => AgentError::InvalidInput(message),
        PromptConfigureError::Closed { message } => AgentError::Closed(message),
        PromptConfigureError::Reloading { message } => AgentError::Reloading(message),
        PromptConfigureError::Cancelled { message } => AgentError::Cancelled(message),
        PromptConfigureError::Commit { message } => AgentError::fault("Prompt", message),
    }
}

fn validate_entry(target: &PromptSourceTarget, entry: &PromptEntry) -> Result<()> {
    if entry.source != target.source || entry.scope != target.scope {
        return Err(AgentError::InvalidInput(format!(
            "prompt source {} returned a different identity",
            target.source
        )));
    }
    if entry.delivery == PromptDelivery::System
        && !matches!(entry.scope, PromptScope::Branch { .. })
    {
        return Err(AgentError::InvalidInput(
            "system prompts require branch scope".into(),
        ));
    }
    Ok(())
}

fn context_rules(before: &PromptSnapshot, changes: &[PromptChange]) -> Vec<PublishedInput> {
    context_changes(before, changes, false)
        .into_iter()
        .map(|block| PublishedInput {
            block,
            handover: true,
        })
        .collect()
}

pub async fn migrate_prompt_references(timeline: Arc<Timeline>) -> Result<bool> {
    recovery::migrate(&timeline).await
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolAdoptOutcome {
    Adopted { sequence: u64 },
    Unchanged,
    Superseded,
}

enum Adoption {
    Event(Arc<AgentEvent>),
    Open {
        event: Arc<AgentEvent>,
        snapshot: Box<PromptSnapshot>,
        reply: oneshot::Sender<Result<()>>,
    },
    Guide,
    Tools {
        tools: ToolSetAdoption,
        host: Option<HostAdoption>,
        delivery: Option<TurnDelivery>,
        cancel: CancellationToken,
        reply: oneshot::Sender<Result<ToolAdoptOutcome>>,
    },
    Instructions {
        host: HostAdoption,
        delivery: Option<TurnDelivery>,
        cancel: CancellationToken,
        reply: oneshot::Sender<Result<ToolAdoptOutcome>>,
    },
}

struct Pending {
    update: ConfigureUpdate,
    given: BTreeMap<Key, LoadedValue>,
    versions: BTreeMap<Key, u64>,
    cancel: CancellationToken,
    started: bool,
    loaded: Option<std::result::Result<LoadedPrompts, PromptConfigureError>>,
    waiting_through: Option<u64>,
    reply: Vec<oneshot::Sender<std::result::Result<ConfigureOutcome, PromptConfigureError>>>,
}

#[derive(Default)]
struct PromptState {
    closed: bool,
    owners: BTreeMap<Key, String>,
    configuration_owner: Option<String>,
    adopted_versions: BTreeMap<Key, u64>,
    pending: BTreeMap<String, Pending>,
    instructions: [SourceMeta; 2],
    turn_pin: Option<(String, TurnPin)>,
    skills: Option<Arc<[String]>>,
    skills_list_input: Option<String>,
    read_owed: [u64; 2],
    read_paid: [u64; 2],
}

pub struct Prompt {
    sources: Arc<PromptSources>,
    skills: rutis::host::Key<crate::skills::SessionSkills>,
    skills_config: rutis::host::Key<crate::skills::SkillsConfig>,
    publisher: Arc<ConfigurationPublisher>,
    timeline: Arc<Timeline>,
    dispatcher: Arc<Dispatcher>,
    scope: Arc<dim_agent_runtime::SessionScope>,
    lifecycle: CancellationToken,
    branch_phase: Arc<BranchLifecycle>,
    opening: Arc<BranchOpening>,
    opened: tokio::sync::watch::Sender<Option<Result<()>>>,
    guide: Arc<GuideEntries>,
    ctx: Ctx,
    tasks: TaskTracker,
    state: Mutex<PromptState>,
    snapshot: Arc<StateCell<PromptSnapshot>>,
    projection: Mutex<recovery::Projection>,
    pending_settled: tokio::sync::watch::Sender<u64>,
    adoption: tokio::sync::mpsc::UnboundedSender<Adoption>,
    this: std::sync::OnceLock<std::sync::Weak<Self>>,
}

enum InstructionStampCheck {
    Accepted,
    ReopenDropped,
    Stale,
}

impl Prompt {
    fn canonical_skill_target(&self, target: &mut PromptSourceTarget) -> Result<()> {
        if self.ctx.get_at(&self.skills_config).is_none()
            || !matches!(target.source.as_str(), LIST | INSTRUCTIONS_SOURCE)
        {
            return Ok(());
        }
        let PromptScope::Branch { timeline } = &target.scope else {
            return Err(AgentError::InvalidInput(
                "skill prompt sources require branch scope".into(),
            ));
        };
        let own = self.branch_phase.identity().branch_id;
        let ancestry = self.timeline.ancestors();
        if *timeline != own && !ancestry.iter().any(|(branch, _)| branch == timeline) {
            return Err(AgentError::InvalidInput(
                "prompt scope is outside branch ancestry".into(),
            ));
        }
        target.scope = PromptScope::Branch {
            timeline: ROOT_BRANCH_ID.into(),
        };
        Ok(())
    }

    fn validate_update(update: &ConfigureUpdate) -> Result<()> {
        let mut seen = BTreeSet::new();
        for target in &update.sources {
            if !seen.insert((target.source.clone(), target.scope.clone())) {
                return Err(AgentError::InvalidInput(format!(
                    "duplicate prompt target: {}",
                    target.source
                )));
            }
        }
        Ok(())
    }

    fn supersede(state: &mut PromptState, id: &str) {
        if state
            .pending
            .get(id)
            .is_some_and(|pending| pending.waiting_through.is_some())
        {
            return;
        }
        if let Some(pending) = state.pending.get(id) {
            pending.cancel.cancel();
            state.owners.retain(|_, owner| owner != id);
            if state.configuration_owner.as_deref() == Some(id) {
                state.configuration_owner = None;
            }
        }
    }

    fn ensure_open(&self) -> std::result::Result<(), PromptConfigureError> {
        let state = self.state.lock().unwrap();
        self.ensure_open_locked(&state)
    }

    fn check_open_locked(&self, state: &PromptState) -> Result<()> {
        if let Some(fault) = self.scope.failure() {
            return Err(AgentError::from(fault));
        }
        if self.branch_phase.phase() >= BranchPhase::Closing {
            return Err(AgentError::Closed("Prompt".into()));
        }
        if self.lifecycle.is_cancelled() {
            return Err(AgentError::Reloading(CAPABILITY_RELOADING.into()));
        }
        if state.closed {
            return Err(AgentError::Closed("Prompt".into()));
        }
        Ok(())
    }

    fn ensure_open_locked(
        &self,
        state: &PromptState,
    ) -> std::result::Result<(), PromptConfigureError> {
        self.check_open_locked(state)
            .map_err(PromptConfigureError::from)
    }

    fn instruction_admitted_locked(
        state: &PromptState,
        source: InstructionSource,
        gate: &InstructionGate,
        turn_adoption: bool,
    ) -> bool {
        let Some((_, pin)) = state.turn_pin.as_ref() else {
            return true;
        };
        let index = source.index();
        pin.mode(source) == InstructionMode::Auto
            && gate.mode == InstructionMode::Auto
            && pin.generation(source) == gate.generations[index]
            && (turn_adoption || !pin.reenabled(source))
    }

    fn source_read_reenabled(
        state: &PromptState,
        source: InstructionSource,
        gate: &InstructionGate,
        turn_adoption: bool,
    ) -> bool {
        let index = source.index();
        let Some((_, pin)) = state.turn_pin.as_ref() else {
            return false;
        };
        gate.mode == InstructionMode::Auto
            && !gate.off_token.is_cancelled()
            && pin.mode(source) == InstructionMode::Auto
            && pin.generation(source) == gate.generations[index]
            && !turn_adoption
            && pin.reenabled(source)
    }

    fn admit_instruction_read(
        &self,
        source: InstructionSource,
        root_branch_scope: bool,
        skip_off: bool,
        turn_adoption: bool,
    ) -> Result<Option<InstructionAdmission>> {
        let gate = crate::prompt::sources::instruction_gate(&self.sources, source)?;
        if skip_off && gate.mode == InstructionMode::Off {
            return Ok(None);
        }
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return Ok(None);
        }
        if !Self::instruction_admitted_locked(&state, source, &gate, turn_adoption) {
            if Self::source_read_reenabled(&state, source, &gate, turn_adoption) {
                let index = source.index();
                state.read_owed[index] = state.read_owed[index].wrapping_add(1);
            }
            return Ok(None);
        }
        let owed = state.read_owed[source.index()];
        let project_open_at_read = project_open(&state, &gate.tokens);
        let project_token_open_at_read =
            !gate.tokens.lock().unwrap()[InstructionSource::Project.index()].is_cancelled();
        let start_seq = if root_branch_scope {
            let meta = &mut state.instructions[source.index()];
            meta.next_seq += 1;
            meta.next_seq
        } else {
            0
        };
        Ok(Some(InstructionAdmission {
            gate,
            start_seq,
            project_open_at_read,
            project_token_open_at_read,
            turn_adoption,
            owed,
        }))
    }

    fn check_instruction_stamp_locked(
        state: &PromptState,
        stamp: &InstructionStamp,
        root_branch_scope: bool,
    ) -> InstructionStampCheck {
        if stamp.gate.mode == InstructionMode::Auto && stamp.gate.off_token.is_cancelled() {
            return InstructionStampCheck::Stale;
        }
        if !Self::instruction_admitted_locked(state, stamp.source, &stamp.gate, stamp.turn_adoption)
        {
            return if Self::source_read_reenabled(
                state,
                stamp.source,
                &stamp.gate,
                stamp.turn_adoption,
            ) {
                InstructionStampCheck::ReopenDropped
            } else {
                InstructionStampCheck::Stale
            };
        }
        if !root_branch_scope {
            return InstructionStampCheck::Accepted;
        }
        if stamp.source == InstructionSource::User {
            let token_open_now = !stamp.gate.tokens.lock().unwrap()
                [InstructionSource::Project.index()]
            .is_cancelled();
            let pin_open_now = state.turn_pin.as_ref().map_or(token_open_now, |(_, pin)| {
                pin.mode(InstructionSource::Project) == InstructionMode::Auto
            });
            if (!stamp.project_open_at_read && pin_open_now)
                || (!stamp.project_token_open_at_read && token_open_now)
            {
                return InstructionStampCheck::ReopenDropped;
            }
            if !stamp.turn_adoption
                && state
                    .turn_pin
                    .as_ref()
                    .is_some_and(|(_, pin)| pin.reenabled(InstructionSource::Project))
            {
                return InstructionStampCheck::ReopenDropped;
            }
        }
        if stamp.start_seq < state.instructions[stamp.source.index()].settled_seq {
            return InstructionStampCheck::Stale;
        }
        InstructionStampCheck::Accepted
    }

    fn write_checked_instructions(
        &self,
        drafts: Vec<EventDraft>,
        accepted_stamps: &[(InstructionStamp, bool)],
        retry_stale: &mut bool,
        before: impl FnOnce(&PromptState) -> Result<()>,
        after: impl FnOnce(&mut PromptState, &[Arc<AgentEvent>]),
    ) -> Result<Vec<Arc<AgentEvent>>> {
        let mut state = self.state.lock().unwrap();
        before(&state)?;
        let _order = accepted_stamps
            .first()
            .map(|(stamp, _)| stamp.gate.order.read().unwrap());
        let mut current = true;
        for (stamp, root_scope) in accepted_stamps {
            if !Self::accept_instruction_stamp(&mut state, stamp, *root_scope) {
                current = false;
            }
        }
        if !current {
            *retry_stale = true;
            return Err(AgentError::Cancelled("instruction stamp expired".into()));
        }
        let events = self.write(drafts)?;
        for event in &events {
            if let EventKind::InputMessage(data) = &event.kind
                && data.handover.is_none()
                && data.blocks.iter().any(list_state_block)
            {
                state.skills_list_input = Some(event.id.clone());
            }
        }
        Self::record_instruction_stamps_locked(&mut state, accepted_stamps, true);
        drop(_order);
        after(&mut state, &events);
        Ok(events)
    }

    fn collect_loaded_changes(
        current: &PromptSnapshot,
        state: &mut PromptState,
        loaded: &[(PromptSourceTarget, LoadedValue)],
        skip_system: bool,
    ) -> (Vec<PromptChange>, Vec<(InstructionStamp, bool)>) {
        let system = |entry: Option<&PromptEntry>| {
            entry.is_some_and(|entry| entry.delivery == PromptDelivery::System)
        };
        let mut changes = Vec::new();
        let mut accepted = Vec::new();
        for (target, value) in loaded {
            match value {
                LoadedValue::Plain(value) => {
                    let old = current
                        .entries
                        .get(&(target.source.clone(), target.scope.clone()));
                    if skip_system && (system(old) || system(value.as_ref())) {
                        continue;
                    }
                    push_entry_change(
                        &current.entries,
                        &mut changes,
                        target.source.clone(),
                        target.scope.clone(),
                        value.clone(),
                    );
                }
                LoadedValue::Instruction(None) => {}
                LoadedValue::Instruction(Some(InstructionLoad { entry, stamp })) => {
                    let root_scope = is_root_branch_scope(&target.scope);
                    if !Self::accept_instruction_stamp(state, stamp, root_scope) {
                        continue;
                    }
                    if stamp.gate.mode == InstructionMode::Off && root_scope {
                        push_revoke_all(&current.entries, &mut changes, stamp.source.name());
                    } else {
                        push_entry_change(
                            &current.entries,
                            &mut changes,
                            target.source.clone(),
                            target.scope.clone(),
                            entry.clone(),
                        );
                        if root_scope
                            && stamp.gate.mode == InstructionMode::Auto
                            && stamp.dedupes_user
                        {
                            push_revoke_all(
                                &current.entries,
                                &mut changes,
                                crate::prompt::sources::USER_INSTRUCTIONS,
                            );
                        }
                    }
                    accepted.push((stamp.clone(), root_scope));
                }
            }
        }
        (changes, accepted)
    }

    fn record_instruction_stamps(&self, accepted: &[(InstructionStamp, bool)]) {
        if accepted.is_empty() {
            return;
        }
        let mut state = self.state.lock().unwrap();
        Self::record_instruction_stamps_locked(&mut state, accepted, false);
    }

    fn accept_instruction_stamp(
        state: &mut PromptState,
        stamp: &InstructionStamp,
        root_scope: bool,
    ) -> bool {
        match Self::check_instruction_stamp_locked(state, stamp, root_scope) {
            InstructionStampCheck::Accepted => true,
            InstructionStampCheck::ReopenDropped => {
                let index = stamp.source.index();
                state.read_owed[index] = state.read_owed[index].wrapping_add(1);
                false
            }
            InstructionStampCheck::Stale => false,
        }
    }

    fn record_instruction_stamps_locked(
        state: &mut PromptState,
        accepted: &[(InstructionStamp, bool)],
        advance_user: bool,
    ) {
        if state.closed {
            return;
        }
        let mut valid = Vec::with_capacity(accepted.len());
        for (stamp, root_scope) in accepted {
            if *root_scope && Self::accept_instruction_stamp(state, stamp, true) {
                valid.push(stamp);
            }
        }
        for stamp in valid {
            let index = stamp.source.index();
            state.read_paid[index] = state.read_paid[index].max(stamp.owed);
            let settled = &mut state.instructions[index].settled_seq;
            *settled = (*settled).max(stamp.start_seq);
            if advance_user && stamp.gate.mode == InstructionMode::Auto && stamp.dedupes_user {
                let user = &mut state.instructions[InstructionSource::User.index()];
                user.next_seq += 1;
                user.settled_seq = user.next_seq;
            }
        }
    }

    fn register(
        &self,
        id: String,
        update: ConfigureUpdate,
        given: BTreeMap<Key, LoadedValue>,
        versions: BTreeMap<Key, u64>,
        reply: Option<oneshot::Sender<std::result::Result<ConfigureOutcome, PromptConfigureError>>>,
    ) -> Result<()> {
        Self::validate_update(&update)?;
        let mut state = self.state.lock().unwrap();
        self.check_open_locked(&state)?;
        if state.pending.contains_key(&id) {
            return Err(AgentError::InvalidInput(
                "prompt operation is already registered".into(),
            ));
        }
        state.pending.insert(
            id,
            Pending {
                update,
                given,
                versions,
                cancel: self.lifecycle.child_token(),
                started: false,
                loaded: None,
                waiting_through: None,
                reply: reply.into_iter().collect(),
            },
        );
        Ok(())
    }

    fn finish(
        &self,
        id: &str,
        result: std::result::Result<ConfigureOutcome, PromptConfigureError>,
    ) {
        let mut state = self.state.lock().unwrap();
        if let Some(pending) = state.pending.remove(id) {
            if matches!(
                result,
                Ok(ConfigureOutcome::Adopted | ConfigureOutcome::Unchanged)
            ) {
                for (key, version) in &pending.versions {
                    let slot = state
                        .adopted_versions
                        .entry(key.clone())
                        .or_insert(*version);
                    if *version > *slot {
                        *slot = *version;
                    }
                }
            }
            state.owners.retain(|_, owner| owner != id);
            if state.configuration_owner.as_deref() == Some(id) {
                state.configuration_owner = None;
            }
            self.pending_settled.send_modify(|version| *version += 1);
            for reply in pending.reply {
                let _ = reply.send(result.clone());
            }
        }
    }

    async fn load(
        &self,
        update: &ConfigureUpdate,
        mut given: BTreeMap<Key, LoadedValue>,
        turn_adoption: bool,
        cancel: CancellationToken,
    ) -> std::result::Result<LoadedPrompts, PromptConfigureError> {
        let mut loaded = Vec::with_capacity(update.sources.len());
        for target in &update.sources {
            if cancel.is_cancelled() {
                return Ok(loaded);
            }
            if let Some(value) = given.remove(&(target.source.clone(), target.scope.clone())) {
                loaded.push((target.clone(), value));
                continue;
            }
            if (target.source == crate::skills::LIST
                || target.source == crate::skills::INSTRUCTIONS_SOURCE)
                && let Some(session_skills) = self.session_skills()?
            {
                let selection = self.skill_selection();
                let value = if target.source == crate::skills::LIST {
                    let entry =
                        session_skills.list_entry(selection.as_deref(), target.scope.clone());
                    #[cfg(feature = "testing")]
                    test_pause(self, "load-list").await;
                    LoadedValue::Plain(entry)
                } else {
                    LoadedValue::Plain(
                        session_skills
                            .instructions_entry(selection.as_deref(), target.scope.clone()),
                    )
                };
                loaded.push((target.clone(), value));
                continue;
            }
            #[cfg(feature = "testing")]
            if target.source == crate::prompt::sources::USER_INSTRUCTIONS {
                test_pause(self, "load-user").await;
            }
            let span = tracing::info_span!(
                "prompt.load",
                session_id = %self.branch_phase.identity().session_id,
                branch_id = %self.branch_phase.identity().branch_id,
                prompt_source = %target.source,
                prompt_scope = match target.scope {
                    PromptScope::Branch { .. } => "branch",
                    PromptScope::Turn { .. } => "turn",
                    PromptScope::Task { .. } => "task",
                },
                prompt_version = tracing::field::Empty,
                outcome = tracing::field::Empty,
            );
            let defect = |panic| {
                span.record("outcome", "defect");
                PromptConfigureError::from(self.report_panic(panic))
            };
            let result: std::result::Result<LoadedValue, PromptLoadError> =
                if crate::prompt::sources::has_builtin_instructions(&self.sources)
                    && let Some(source) = InstructionSource::from_name(&target.source)
                {
                    let Some(admission) = self
                        .admit_instruction_read(
                            source,
                            is_root_branch_scope(&target.scope),
                            false,
                            turn_adoption,
                        )
                        .map_err(|error| {
                            span.record("outcome", "interrupted");
                            PromptConfigureError::from(error)
                        })?
                    else {
                        span.record("outcome", "returned");
                        loaded.push((target.clone(), LoadedValue::Instruction(None)));
                        continue;
                    };
                    AssertUnwindSafe(crate::prompt::sources::load_instruction(
                        &self.sources,
                        target.clone(),
                        source,
                        admission,
                        cancel.clone(),
                    ))
                    .catch_unwind()
                    .await
                    .map_err(defect)?
                    .map(LoadedValue::Instruction)
                } else {
                    let future = catch_unwind(AssertUnwindSafe(|| {
                        self.sources
                            .load(target.clone(), crate::host::cancelled_on(&cancel))
                    }))
                    .map_err(defect)?;
                    AssertUnwindSafe(future)
                        .catch_unwind()
                        .await
                        .map_err(defect)?
                        .map(LoadedValue::Plain)
                };
            span.record(
                "outcome",
                match &result {
                    Ok(_) if !cancel.is_cancelled() => "returned",
                    Ok(_)
                    | Err(PromptLoadError::Cancelled { .. } | PromptLoadError::Closed { .. }) => {
                        "interrupted"
                    }
                    Err(_) => "failure",
                },
            );
            let value = match result {
                Ok(value) => value,
                Err(error) => match map_load_error(target, &cancel, error) {
                    Some(error) => return Err(error),
                    None => return Ok(loaded),
                },
            };
            let entry = match &value {
                LoadedValue::Plain(entry) => entry.as_ref(),
                LoadedValue::Instruction(loaded) => loaded.as_ref().and_then(|v| v.entry.as_ref()),
            };
            if let Some(entry) = entry {
                span.record("prompt_version", entry.version.as_str());
                validate_entry(target, entry).map_err(PromptConfigureError::from)?;
            }
            loaded.push((target.clone(), value));
        }
        Ok(loaded)
    }

    fn report_panic(&self, panic: Box<dyn std::any::Any + Send>) -> AgentError {
        let error = AgentError::fault("Prompt", panic_message(panic));
        self.scope.report_fault(error.clone().into());
        error
    }

    fn start(self: &Arc<Self>, id: &str) -> Result<()> {
        let (update, cancel, given) = {
            let mut state = self.state.lock().unwrap();
            let Some(pending) = state.pending.get(id) else {
                return Ok(());
            };
            let update = pending.update.clone();
            let versions = pending.versions.clone();
            let cancel = pending.cancel.clone();
            let stale = versions.iter().any(|(key, version)| {
                state
                    .adopted_versions
                    .get(key)
                    .is_some_and(|&adopted| adopted > *version)
                    || state.owners.get(key).is_some_and(|owner| {
                        owner != id
                            && state.pending.get(owner).is_some_and(|current| {
                                !current.cancel.is_cancelled()
                                    && current
                                        .versions
                                        .get(key)
                                        .is_some_and(|&current_version| current_version > *version)
                            })
                    })
            });
            if stale {
                cancel.cancel();
            } else {
                let coalesced = (update.model.is_none()
                    && !versions.is_empty()
                    && update.sources.len() == versions.len())
                .then(|| {
                    state.owners.values().find_map(|owner| {
                        (owner != id
                            && state.pending.get(owner).is_some_and(|current| {
                                !current.cancel.is_cancelled()
                                    && current.update.model.is_none()
                                    && current.update.sources.len() == current.versions.len()
                                    && current.versions == versions
                            }))
                        .then(|| owner.clone())
                    })
                });
                if let Some(Some(owner_id)) = coalesced {
                    if let Some(mut duplicate) = state.pending.remove(id)
                        && let Some(current) = state.pending.get_mut(&owner_id)
                    {
                        current.reply.append(&mut duplicate.reply);
                    }
                    return Ok(());
                }
                let mut replaced = BTreeSet::new();
                for target in &update.sources {
                    if let Some(previous) = state
                        .owners
                        .get(&(target.source.clone(), target.scope.clone()))
                    {
                        replaced.insert(previous.clone());
                    }
                }
                if update.model.is_some()
                    && let Some(previous) = &state.configuration_owner
                {
                    replaced.insert(previous.clone());
                }
                for previous in replaced {
                    Self::supersede(&mut state, &previous);
                }
                for target in &update.sources {
                    state
                        .owners
                        .insert((target.source.clone(), target.scope.clone()), id.to_owned());
                }
                if update.model.is_some() {
                    state.configuration_owner = Some(id.to_owned());
                }
            }
            let pending = state.pending.get_mut(id).unwrap();
            if std::mem::replace(&mut pending.started, true) {
                return Err(AgentError::fault(
                    "Prompt",
                    "configure request consumed twice",
                ));
            }
            (update, cancel, std::mem::take(&mut pending.given))
        };
        let owner = self.clone();
        let id = id.to_owned();
        self.tasks.spawn(async move {
            let result = if cancel.is_cancelled() {
                Err(PromptConfigureError::Cancelled {
                    message: "prompt load".into(),
                })
            } else {
                owner.load(&update, given, false, cancel.clone()).await
            };
            {
                let mut state = owner.state.lock().unwrap();
                let Some(pending) = state.pending.get_mut(&id) else {
                    return;
                };
                pending.loaded = Some(result);
            }
            if let Err(error) = owner.timeline.append(
                EventKind::PromptConfigureResult(PromptConfigureControlData {
                    operation_id: id.clone(),
                })
                .into(),
            ) {
                owner.finish(&id, Err(PromptConfigureError::from(error)));
            }
        });
        Ok(())
    }

    async fn publish_tools(
        &self,
        tools: ToolSetAdoption,
        host: Option<HostAdoption>,
        delivery: Option<TurnDelivery>,
        cancel: &CancellationToken,
    ) -> Result<ToolAdoptOutcome> {
        self.publish(host, Some(tools), delivery, cancel).await
    }

    async fn publish_instructions(
        &self,
        host: HostAdoption,
        delivery: Option<TurnDelivery>,
        cancel: &CancellationToken,
    ) -> Result<ToolAdoptOutcome> {
        self.publish(Some(host), None, delivery, cancel).await
    }

    async fn publish(
        &self,
        host: Option<HostAdoption>,
        tools: Option<ToolSetAdoption>,
        delivery: Option<TurnDelivery>,
        cancel: &CancellationToken,
    ) -> Result<ToolAdoptOutcome> {
        if cancel.is_cancelled() {
            return Ok(ToolAdoptOutcome::Superseded);
        }
        let through = self.timeline.sequence();
        self.advance(through).await?;
        let pending = self.state.lock().unwrap().skills_list_input.clone();
        if let Some(id) = pending {
            let consumed =
                recovery::consumed(&self.timeline, std::slice::from_ref(&id), through).await?;
            if consumed.contains(&id) {
                self.state.lock().unwrap().skills_list_input = None;
            }
        }
        let force_list = delivery.is_some()
            && host.as_ref().is_some_and(|host| host.apply)
            && self.state.lock().unwrap().skills_list_input.is_some();
        let selection_changed = host.as_ref().is_some_and(|host| {
            host.mount.effective_skills(&host.config).map(Arc::from)
                != self.state.lock().unwrap().skills
        });
        let tools_changed = tools.is_some();
        let split_root = match (&host, tools_changed) {
            (Some(host), true) if host.split_creation => {
                recovery::root_uses_creation_profile(&self.timeline, through, &host.config).await?
            }
            _ => false,
        };
        let targets: Vec<PromptSourceTarget> = host
            .as_ref()
            .filter(|_| crate::prompt::sources::has_builtin_instructions(&self.sources))
            .map(|host| {
                let state = self.state.lock().unwrap();
                let pin = state.turn_pin.as_ref().map_or(&host.pin, |(_, pin)| pin);
                InstructionSource::ALL
                    .iter()
                    .filter(|source| Self::instruction_read_due(&state, pin, **source))
                    .map(|source| PromptSourceTarget {
                        source: source.name().into(),
                        scope: PromptScope::Branch {
                            timeline: ROOT_BRANCH_ID.into(),
                        },
                    })
                    .collect()
            })
            .unwrap_or_default();
        let clear_reenable = !targets.is_empty()
            || host
                .as_ref()
                .is_some_and(|host| host.instructions.is_some());
        let loaded = if targets.is_empty() {
            Vec::new()
        } else {
            match self
                .load(
                    &ConfigureUpdate {
                        sources: targets,
                        model: None,
                    },
                    BTreeMap::new(),
                    true,
                    cancel.clone(),
                )
                .await
            {
                Ok(loaded) => loaded,
                Err(PromptConfigureError::Cancelled { .. }) => {
                    return Ok(ToolAdoptOutcome::Superseded);
                }
                Err(error) => return Err(prompt_configure_error(error)),
            }
        };
        #[cfg(feature = "testing")]
        if !loaded.is_empty() {
            test_pause(self, "turn-adopt-checked").await;
        }
        #[cfg(feature = "testing")]
        let mut retried = false;
        let mut list_written = false;
        loop {
            let root_scope = PromptScope::Branch {
                timeline: ROOT_BRANCH_ID.into(),
            };
            let (changes, model, accepted_stamps, forced_list) = {
                let current = self.projection.lock().unwrap();
                let mut changes = match &host {
                    Some(host) if tools_changed => {
                        host.snapshot
                            .changes(&host.config, &current.snapshot, split_root)?
                    }
                    _ => Vec::new(),
                };
                let mut forced_list = None;
                if let Some(host) = &host
                    && host.apply
                {
                    let list = match self.session_skills() {
                        Ok(Some(skills)) => Some(skills.list_entry(
                            host.mount.effective_skills(&host.config),
                            root_scope.clone(),
                        )),
                        Ok(None) => None,
                        Err(error @ AgentError::Reloading(_))
                            if selection_changed || force_list =>
                        {
                            return Err(error);
                        }
                        Err(AgentError::Reloading(_)) => None,
                        Err(error) => return Err(error),
                    };
                    if let Some(entry) = &list {
                        if force_list {
                            changes.retain(|change| change_source(change) != crate::skills::LIST);
                            match entry {
                                Some(entry) => changes.push(PromptChange::Set {
                                    entry: entry.clone(),
                                }),
                                None => changes.push(PromptChange::Revoke {
                                    source: crate::skills::LIST.into(),
                                    scope: root_scope.clone(),
                                }),
                            }
                        } else {
                            push_entry_change(
                                &current.snapshot.entries,
                                &mut changes,
                                crate::skills::LIST.to_owned(),
                                root_scope.clone(),
                                entry.clone(),
                            );
                        }
                    }
                    list_written = list.is_some();
                    forced_list = force_list.then_some(list.clone()).flatten();
                }
                let model = host.as_ref().filter(|_| tools_changed).and_then(|host| {
                    current
                        .configuration
                        .is_none()
                        .then(|| host.config.model.clone())
                });
                if let Some(host) = &host
                    && crate::prompt::sources::has_builtin_instructions(&self.sources)
                {
                    for source in InstructionSource::ALL {
                        if host.pin.mode(source) == InstructionMode::Off {
                            push_revoke_all(&current.snapshot.entries, &mut changes, source.name());
                        }
                    }
                }
                let mut state = self.state.lock().unwrap();
                let (instruction_changes, stamps) =
                    Self::collect_loaded_changes(&current.snapshot, &mut state, &loaded, false);
                for change in instruction_changes {
                    if matches!(change, PromptChange::Revoke { .. }) {
                        changes.retain(|existing| existing != &change);
                    }
                    changes.push(change);
                }
                (changes, model, stamps, forced_list)
            };
            #[cfg(feature = "testing")]
            if !retried {
                testing::publish_selected(
                    &self.branch_phase.identity().session_id,
                    &self.branch_phase.identity().branch_id,
                )
                .await;
            }
            let mut retry_stale = false;
            let forced_scope = root_scope.clone();
            let published = self
                .adopt(
                    changes,
                    model,
                    tools.clone(),
                    delivery.as_ref(),
                    move |before, changes| {
                        let mut inputs = context_rules(before, changes);
                        if let Some(pinned) = &forced_list {
                            inputs.retain(|input| !list_state_block(&input.block));
                            let block = forced_list_block(pinned.as_ref(), &forced_scope);
                            inputs.push(PublishedInput {
                                block: block.clone(),
                                handover: true,
                            });
                            inputs.push(PublishedInput {
                                block,
                                handover: false,
                            });
                        }
                        inputs
                    },
                    |mut drafts| {
                        if let Some(host) = &host
                            && host.apply
                        {
                            drafts.push(host.mount.draft());
                        }
                        if cancel.is_cancelled() {
                            return Err(AgentError::Cancelled(
                                "instruction adoption superseded".into(),
                            ));
                        }
                        self.write_checked_instructions(
                            drafts,
                            &accepted_stamps,
                            &mut retry_stale,
                            |_| Ok(()),
                            |state, _| {
                                if let Some(host) = &host
                                    && host.apply
                                {
                                    for (source, written) in
                                        [(LIST, list_written), (INSTRUCTIONS_SOURCE, true)]
                                    {
                                        if written
                                            && let Some(owner) = state
                                                .owners
                                                .get(&(source.to_owned(), root_scope.clone()))
                                                .cloned()
                                        {
                                            Self::supersede(state, &owner);
                                        }
                                    }
                                    state.skills =
                                        host.mount.effective_skills(&host.config).map(Arc::from);
                                }
                                if clear_reenable && let Some((_, pin)) = state.turn_pin.as_mut() {
                                    pin.reenable = [false; 2];
                                }
                            },
                        )
                    },
                )
                .await;
            if retry_stale && matches!(&published, Err(AgentError::Cancelled(_))) {
                #[cfg(feature = "testing")]
                {
                    retried = true;
                }
                continue;
            }
            return match published {
                Ok(Some(sequence)) => Ok(ToolAdoptOutcome::Adopted { sequence }),
                Ok(None) => Ok(ToolAdoptOutcome::Unchanged),
                Err(AgentError::Cancelled(_)) => Ok(ToolAdoptOutcome::Superseded),
                Err(error) => Err(error),
            };
        }
    }

    fn guide_baseline(&self) -> SystemPrompt {
        self.guide.compose(GuideComposeRequest {
            branch: self.branch_phase.identity().branch_id,
            base: None,
        })
    }

    fn listen_guide(self: &Arc<Self>, composed: SystemPrompt) {
        let branch_id = self.branch_phase.identity().branch_id;
        let branch_phase = self.branch_phase.clone();
        let owner = self.clone();
        self.tasks.spawn(async move {
            let seen = Arc::new(Mutex::new(composed));
            let moving = owner.clone();
            let delivery = move |system: SystemPrompt| -> BoxFuture<
                'static,
                std::result::Result<(), crate::prompt::guide::GuideObserveError>,
            > {
                let owner = moving.clone();
                let seen = seen.clone();
                Box::pin(async move {
                    if owner.branch_phase.phase() >= BranchPhase::Closing {
                        return Ok(());
                    }
                    {
                        let mut seen = seen.lock().unwrap();
                        if *seen == system {
                            return Ok(());
                        }
                        *seen = system;
                    }
                    let _ = owner.adoption.send(Adoption::Guide);
                    Ok(())
                })
            };
            let listening = owner.guide.observe(
                &owner.ctx,
                GuideComposeRequest {
                    branch: branch_id,
                    base: None,
                },
                delivery,
            );
            tokio::select! {
                biased;
                _ = branch_phase.closing() => {}
                _ = owner.lifecycle.cancelled() => {}
                result = listening => {
                    if let Err(error) = result {
                        tracing::debug!(%error, "the guide listener ended");
                    }
                }
            }
        });
    }

    async fn adopt_guide(&self) -> Result<()> {
        if self.projection.lock().unwrap().configuration.is_none() {
            return Ok(());
        }
        AssertUnwindSafe(async {
            self.advance(self.timeline.sequence()).await?;
            let (snapshot, configuration) = {
                let projection = self.projection.lock().unwrap();
                (
                    projection.snapshot.clone(),
                    projection.configuration.clone(),
                )
            };
            self.publisher
                .adopt_guide(&snapshot, configuration.as_ref())
                .await?;
            self.advance(self.timeline.sequence()).await.map(|_| ())
        })
        .catch_unwind()
        .await
        .unwrap_or_else(|panic| Err(AgentError::fault("Prompt", panic_message(panic))))
    }

    fn schedule_adoption(self: &Arc<Self>, event: Arc<AgentEvent>) -> Result<()> {
        match self.adoption.send(Adoption::Event(event)) {
            Ok(()) => Ok(()),
            Err(_) if self.lifecycle.is_cancelled() => Ok(()),
            Err(_) => Err(AgentError::Closed("Prompt".into())),
        }
    }

    fn instruction_read_due(state: &PromptState, pin: &TurnPin, source: InstructionSource) -> bool {
        let index = source.index();
        pin.reenable[index]
            || (state.read_owed[index] > state.read_paid[index]
                && pin.mode(source) == InstructionMode::Auto)
    }
    fn session_skills(&self) -> Result<Option<Arc<crate::skills::SessionSkills>>> {
        if self.ctx.get_at(&self.skills_config).is_none() {
            return Ok(None);
        }
        self.ctx
            .get_at(&self.skills)
            .map(Some)
            .ok_or_else(|| AgentError::Reloading("skills".into()))
    }
    fn skill_selection(&self) -> Option<Arc<[String]>> {
        let state = self.state.lock().unwrap();
        state
            .turn_pin
            .as_ref()
            .map_or_else(|| state.skills.clone(), |(_, pin)| pin.skills.clone())
    }
    async fn consume_result(&self, id: &str) -> Result<()> {
        let (update, loaded, open, valid) = {
            let mut state = self.state.lock().unwrap();
            let Some(pending) = state.pending.get_mut(id) else {
                return Ok(());
            };
            let (update, cancelled, loaded) = {
                let update = pending.update.clone();
                let cancelled = pending.cancel.is_cancelled();
                let loaded = pending.loaded.take().ok_or_else(|| {
                    AgentError::fault(
                        "Prompt",
                        "configure result consumed before loading completed",
                    )
                })?;
                (update, cancelled, loaded)
            };
            let open = self.check_open_locked(&state);
            let valid = !cancelled
                && update.sources.iter().all(|target| {
                    state
                        .owners
                        .get(&(target.source.clone(), target.scope.clone()))
                        .is_some_and(|owner| owner == id)
                })
                && (update.model.is_none() || state.configuration_owner.as_deref() == Some(id));
            (update, loaded, open, valid)
        };
        if let Err(error) = open {
            self.finish(id, Err(PromptConfigureError::from(error.clone())));
            return Err(error);
        }
        if !valid {
            self.finish(id, Ok(ConfigureOutcome::Superseded));
            #[cfg(feature = "testing")]
            if update
                .sources
                .iter()
                .any(|target| target.source == crate::skills::LIST)
            {
                test_pause(self, "list-result-consumed").await;
            }
            return Ok(());
        }
        let loaded = match loaded {
            Ok(value) => value,
            Err(error) => {
                self.finish(id, Err(error));
                return Ok(());
            }
        };
        if loaded.len() != update.sources.len() {
            self.finish(id, Ok(ConfigureOutcome::Superseded));
            return Ok(());
        }
        if let Err(error) = self.advance(self.timeline.sequence()).await {
            self.finish(id, Err(PromptConfigureError::from(error.clone())));
            return Err(error);
        }
        let scopes: Vec<_> = update
            .sources
            .iter()
            .map(|target| target.scope.clone())
            .collect();
        if let Err(error) = self.ensure_scopes(&scopes, self.timeline.sequence()).await {
            self.finish(id, Err(PromptConfigureError::from(error.clone())));
            return Err(error);
        }
        #[cfg(feature = "testing")]
        let mut retried = false;
        loop {
            let (changes, accepted_stamps) = {
                let projection = self.projection.lock().unwrap();
                let mut state = self.state.lock().unwrap();
                if update
                    .sources
                    .iter()
                    .any(|target| !projection.snapshot.active(&target.scope))
                {
                    drop(state);
                    drop(projection);
                    self.finish(id, Ok(ConfigureOutcome::Superseded));
                    return Ok(());
                }
                Self::collect_loaded_changes(&projection.snapshot, &mut state, &loaded, false)
            };
            #[cfg(feature = "testing")]
            if !retried {
                testing::read_checked(&self.branch_phase.identity().session_id, "r6-refresh").await;
            }
            let mut retry_stale = false;
            match self
                .adopt(
                    changes,
                    update.model.clone(),
                    None,
                    None,
                    context_rules,
                    |drafts| {
                        self.write_checked_instructions(
                            drafts,
                            &accepted_stamps,
                            &mut retry_stale,
                            |state| {
                                self.check_open_locked(state)?;
                                let pending_valid = state.pending.get(id).is_some_and(|pending| {
                                    !pending.cancel.is_cancelled()
                                        && pending.versions.iter().all(|(key, version)| {
                                            state
                                                .adopted_versions
                                                .get(key)
                                                .is_none_or(|&adopted| *version >= adopted)
                                        })
                                });
                                if pending_valid {
                                    Ok(())
                                } else {
                                    Err(AgentError::Cancelled("prompt adoption superseded".into()))
                                }
                            },
                            |state, events| {
                                state
                                    .pending
                                    .get_mut(id)
                                    .expect("valid pending adoption")
                                    .waiting_through = events
                                    .iter()
                                    .rev()
                                    .find(|event| !matches!(event.kind, EventKind::InputMessage(_)))
                                    .map(|event| event.sequence);
                            },
                        )
                    },
                )
                .await
            {
                Ok(sequence) => {
                    let outcome = match sequence {
                        Some(_) => ConfigureOutcome::Adopted,
                        None => ConfigureOutcome::Unchanged,
                    };
                    self.finish(id, Ok(outcome));
                    #[cfg(feature = "testing")]
                    if update
                        .sources
                        .iter()
                        .any(|target| target.source == crate::skills::LIST)
                    {
                        test_pause(self, "list-result-consumed").await;
                    }
                    break;
                }
                Err(AgentError::Cancelled(_)) if retry_stale => {
                    #[cfg(feature = "testing")]
                    {
                        retried = true;
                    }
                    continue;
                }
                Err(AgentError::Cancelled(_)) => {
                    if let Err(error) = self.ensure_open() {
                        self.finish(id, Err(error));
                    } else {
                        self.finish(id, Ok(ConfigureOutcome::Superseded));
                    }
                    break;
                }
                Err(error) => {
                    self.finish(id, Err(PromptConfigureError::from(error.clone())));
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    fn write(&self, drafts: Vec<EventDraft>) -> Result<Vec<Arc<AgentEvent>>> {
        if drafts.is_empty() {
            return Ok(Vec::new());
        }
        self.timeline.append_batch(drafts)
    }

    async fn adopt(
        &self,
        changes: Vec<PromptChange>,
        model: Option<ModelSelection>,
        tools: Option<ToolSetAdoption>,
        delivery: Option<&TurnDelivery>,
        inputs: impl FnOnce(&PromptSnapshot, &[PromptChange]) -> Vec<PublishedInput> + Send,
        write: impl FnOnce(Vec<EventDraft>) -> Result<Vec<Arc<AgentEvent>>> + Send,
    ) -> Result<Option<u64>> {
        let sequence = {
            let projection = self.projection.lock().unwrap();
            self.publisher.publish(
                (&projection.snapshot, projection.configuration.as_ref()),
                changes,
                model,
                tools,
                delivery,
                inputs,
                write,
            )?
        };
        if let Some(sequence) = sequence {
            self.publisher.await_published(sequence).await?;
            self.advance(sequence).await?;
        }
        Ok(sequence)
    }

    async fn configure_inner(
        self: Arc<Self>,
        mut request: PromptConfigure,
    ) -> std::result::Result<ConfigureOutcome, PromptConfigureError> {
        self.ensure_open()?;
        let mut targets = Vec::with_capacity(request.sources.len() + request.reload.len());
        for source in &request.sources {
            let PromptSourceAdoption { target, entry, .. } = source;
            if let Some(entry) = entry.as_ref() {
                validate_entry(target, entry).map_err(PromptConfigureError::from)?;
            }
            targets.push(target.clone());
        }
        for target in &mut request.reload {
            self.canonical_skill_target(target)
                .map_err(PromptConfigureError::from)?;
        }
        targets.extend(request.reload);
        let update = ConfigureUpdate {
            sources: targets,
            model: request.model,
        };
        Self::validate_update(&update).map_err(PromptConfigureError::from)?;
        let mut given = BTreeMap::new();
        let mut versions = BTreeMap::new();
        for source in request.sources {
            let key = (source.target.source, source.target.scope);
            if let Some(version) = source.version {
                versions.insert(key.clone(), version);
            }
            given.insert(key, LoadedValue::Plain(source.entry));
        }
        if !versions.is_empty() {
            let coalesced = {
                let mut state = self.state.lock().unwrap();
                self.ensure_open_locked(&state)?;
                let stale = versions.iter().any(|(key, version)| {
                    state
                        .adopted_versions
                        .get(key)
                        .is_some_and(|&adopted| adopted > *version)
                        || state.pending.values().any(|pending| {
                            !pending.cancel.is_cancelled()
                                && pending
                                    .versions
                                    .get(key)
                                    .is_some_and(|&pending_version| pending_version > *version)
                        })
                });
                if stale {
                    return Ok(ConfigureOutcome::Superseded);
                }
                if update.model.is_none() && update.sources.len() == versions.len() {
                    state
                        .pending
                        .values_mut()
                        .find(|pending| {
                            !pending.cancel.is_cancelled()
                                && pending.update.model.is_none()
                                && pending.update.sources.len() == pending.versions.len()
                                && pending.versions == versions
                        })
                        .map(|pending| {
                            let (send, receive) = oneshot::channel();
                            pending.reply.push(send);
                            receive
                        })
                } else {
                    None
                }
            };
            if let Some(receive) = coalesced {
                return receive.await.map_err(|_| PromptConfigureError::Commit {
                    message: "configure operation ended without result".into(),
                })?;
            }
        }
        self.submit(update, given, versions).await
    }

    async fn submit(
        &self,
        update: ConfigureUpdate,
        given: BTreeMap<Key, LoadedValue>,
        versions: BTreeMap<Key, u64>,
    ) -> std::result::Result<ConfigureOutcome, PromptConfigureError> {
        let id = Uuid::new_v4().to_string();
        let (send, receive) = oneshot::channel();
        // The request is handled only after it is published, so registering
        // it first is enough; a failed write takes the registration back.
        self.register(id.clone(), update, given, versions, Some(send))
            .map_err(PromptConfigureError::from)?;
        if let Err(error) = self.timeline.append(
            EventKind::PromptConfigureRequest(PromptConfigureControlData {
                operation_id: id.clone(),
            })
            .into(),
        ) {
            self.state.lock().unwrap().pending.remove(&id);
            return Err(PromptConfigureError::from(error));
        }
        receive.await.map_err(|_| PromptConfigureError::Commit {
            message: "configure operation ended without result".into(),
        })?
    }
}

pub struct PromptPlugin {
    timeline: rutis::host::Key<Timeline>,
    dispatcher: rutis::host::Key<Dispatcher>,
    sources: rutis::host::Key<PromptSources>,
    publisher: rutis::host::Key<ConfigurationPublisher>,
    lifecycle: rutis::host::Key<BranchLifecycle>,
    scope: rutis::host::Key<dim_agent_runtime::SessionScope>,
    branch_phase: rutis::host::Key<BranchLifecycle>,
    opening: rutis::host::Key<BranchOpening>,
    guide: rutis::host::Key<GuideEntries>,
    state: rutis::host::Key<StateCell<PromptSnapshot>>,
    prompt: rutis::host::Key<Prompt>,
    skills: rutis::host::Key<crate::skills::SessionSkills>,
    skills_config: rutis::host::Key<crate::skills::SkillsConfig>,
}
impl PromptPlugin {
    pub fn new(names: &Names<'_>) -> std::result::Result<Self, Error> {
        Ok(Self {
            timeline: names.key()?,
            dispatcher: names.key()?,
            sources: names.key()?,
            publisher: names.key()?,
            lifecycle: names.key()?,
            scope: names.key()?,
            branch_phase: names.key()?,
            opening: rutis::host::Key::of().instance(names.instance(BRANCH_GROUP)?),
            guide: names.key()?,
            state: names.state_cell()?,
            prompt: names.key()?,
            skills: rutis::host::Key::of()
                .instance(names.instance(dim_agent_runtime::SESSION_GROUP)?),
            skills_config: crate::skills::config_key(
                names.instance(dim_agent_runtime::SESSION_GROUP)?,
            ),
        })
    }
}
impl DynPlugin for PromptPlugin {
    fn name(&self) -> &str {
        "Prompt"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.lifecycle.erase(),
            self.timeline.erase(),
            self.dispatcher.erase(),
            self.sources.erase(),
            self.publisher.erase(),
            self.scope.erase(),
            self.branch_phase.erase(),
            self.opening.erase(),
            self.guide.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let timeline = ctx.require_at(&self.timeline)?;
            let dispatcher = ctx.require_at(&self.dispatcher)?;
            let sources = ctx.require_at(&self.sources)?;
            let publisher = ctx.require_at(&self.publisher)?;
            let _lifecycle = ctx.require_at(&self.lifecycle)?;
            let scope = ctx.require_at(&self.scope)?;
            let branch_phase = ctx.require_at(&self.branch_phase)?;
            let opening = ctx.require_at(&self.opening)?;
            let guide = ctx.require_at(&self.guide)?;
            if ctx.cancellation_token().is_cancelled() {
                return Ok(Effect::Done);
            }
            let (adoption, mut adoptions) = tokio::sync::mpsc::unbounded_channel();
            let state = Arc::new(StateCell::new(PromptSnapshot::default()));
            let service = Arc::new(Prompt {
                this: std::sync::OnceLock::new(),
                sources,
                skills: self.skills.clone(),
                skills_config: self.skills_config.clone(),
                publisher,
                timeline: timeline.clone(),
                dispatcher: dispatcher.clone(),
                scope,
                lifecycle: ctx.cancellation_token(),
                branch_phase,
                opening,
                opened: tokio::sync::watch::channel(None).0,
                guide,
                ctx: ctx.clone(),
                tasks: TaskTracker::new(),
                state: Mutex::new(PromptState::default()),
                snapshot: state.clone(),
                projection: Mutex::new(recovery::Projection::default()),
                pending_settled: tokio::sync::watch::channel(0).0,
                adoption,
            });

            let _ = service.this.set(std::sync::Arc::downgrade(&service));
            let owner = service.clone();
            ctx.effect(move || async move {
                owner.lifecycle.cancel();
                {
                    let mut state = owner.state.lock().unwrap();
                    state.closed = true;
                    for pending in state.pending.values() {
                        pending.cancel.cancel();
                    }
                }
                owner.tasks.close();
                owner.tasks.wait().await;
                let ids = owner
                    .state
                    .lock()
                    .unwrap()
                    .pending
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>();
                let error = if let Some(fault) = owner.scope.failure() {
                    PromptConfigureError::from(AgentError::from(fault))
                } else if owner.branch_phase.phase() >= BranchPhase::Closing {
                    PromptConfigureError::Closed {
                        message: "Prompt is closed".into(),
                    }
                } else {
                    PromptConfigureError::Reloading {
                        message: CAPABILITY_RELOADING.into(),
                    }
                };
                for id in ids {
                    owner.finish(&id, Err(error.clone()));
                }
                Ok(())
            })?;

            let gate = Arc::new(tokio::sync::Mutex::new(0u64));
            let mut projecting = gate.lock().await;
            let handler_gate = gate.clone();
            let prompt = service.clone();
            dispatcher.listen(
                ctx,
                "Prompt".to_owned(),
                vec![
                    "prompt/configure-request".to_owned(),
                    "prompt/configure-result".to_owned(),
                    "prompt/changed".to_owned(),
                    "context/configured".to_owned(),
                    "turn/start".to_owned(),
                    "turn/end".to_owned(),
                    "branch/start".to_owned(),
                    "branch/resume".to_owned(),
                    "context/scope".to_owned(),
                    "stop/interrupt".to_owned(),
                    recovery::KEY.to_owned(),
                ],
                Arc::new(move |event| {
                    let prompt = prompt.clone();
                    let gate = handler_gate.clone();
                    Box::pin(async move {
                        let result: std::result::Result<(), AgentError> = async move {
                            let projected_through = *gate.lock().await;
                            if event.sequence <= projected_through {
                                return Ok(());
                            }
                            {
                                let mut state = prompt.state.lock().unwrap();
                                match &event.kind {
                                    EventKind::TurnEnd(data)
                                        if state
                                            .turn_pin
                                            .as_ref()
                                            .is_some_and(|(id, _)| id == &data.turn_id) =>
                                    {
                                        state.turn_pin = None;
                                    }
                                    EventKind::BranchStart(_) => state.turn_pin = None,
                                    _ => {}
                                }
                                for pending in state.pending.values() {
                                    let sources = &pending.update.sources;
                                    let expired = sources.iter().any(|target| match &event.kind {
                                        EventKind::TurnEnd(data) => matches!(
                                            &target.scope,
                                            PromptScope::Turn { id, .. } if id == &data.turn_id
                                        ),
                                        EventKind::BranchStart(_) => {
                                            matches!(target.scope, PromptScope::Turn { .. })
                                        }
                                        EventKind::ContextScope(data)
                                            if data.status == ContextScopeStatus::Ended =>
                                        {
                                            target.scope == data.scope
                                        }
                                        _ => false,
                                    });
                                    let interrupted = matches!(
                                        &event.kind,
                                        EventKind::StopInterrupt(data)
                                            if data.scope == InterruptScope::Branch
                                    );
                                    if expired || interrupted {
                                        pending.cancel.cancel();
                                    }
                                }
                            }
                            let delivered = match &event.kind {
                                EventKind::PromptChanged(data) => {
                                    recovery::delivered(
                                        &prompt.timeline,
                                        &prompt.branch_phase.identity().branch_id,
                                        data,
                                        event.sequence,
                                    )
                                    .await?
                                }
                                _ => true,
                            };
                            let opening = {
                                let mut projection = prompt.projection.lock().unwrap();
                                if event.kind.key() == recovery::KEY {
                                    let EventKind::Extension(data) = &event.kind else {
                                        unreachable!("private recovery event")
                                    };
                                    if data
                                        .data()
                                        .get("schema")
                                        .and_then(serde_json::Value::as_str)
                                        != Some(recovery::SCHEMA)
                                    {
                                        return Err(AgentError::fault(
                                            "Prompt",
                                            "unsupported recovery schema",
                                        ));
                                    }
                                    projection.publish(&prompt, event.sequence);
                                } else {
                                    projection.step(
                                        &prompt,
                                        &event.id,
                                        event.sequence,
                                        &event.kind,
                                        delivered,
                                    )?;
                                }
                                if matches!(
                                    event.kind,
                                    EventKind::BranchStart(_) | EventKind::BranchResume(_)
                                ) {
                                    let (sequence, snapshot) =
                                        projection.opening.take().ok_or_else(|| {
                                            AgentError::fault("Prompt", "missing opening snapshot")
                                        })?;
                                    if sequence != event.sequence {
                                        return Err(AgentError::fault(
                                            "Prompt",
                                            "opening snapshot has advanced",
                                        ));
                                    }
                                    Some(snapshot)
                                } else {
                                    None
                                }
                            };
                            if let Some(snapshot) = opening {
                                let (reply, opened) = oneshot::channel();
                                prompt.opening.admit(Box::pin(async move {
                                    opened
                                        .await
                                        .map_err(|_| AgentError::Closed("Prompt".into()))?
                                }))?;
                                prompt
                                    .adoption
                                    .send(Adoption::Open {
                                        event: event.clone(),
                                        snapshot: Box::new(snapshot),
                                        reply,
                                    })
                                    .map_err(|_| AgentError::Closed("Prompt".into()))?;
                            } else if matches!(
                                event.kind,
                                EventKind::PromptConfigureRequest(_)
                                    | EventKind::PromptConfigureResult(_)
                            ) {
                                prompt.schedule_adoption(event)?;
                            }
                            Ok(())
                        }
                        .await;
                        result.map_err(Into::into)
                    })
                }),
            )?;
            let projected_through = timeline.sequence();
            #[cfg(feature = "testing")]
            testing::rebuild_stopped(
                &service.branch_phase.identity().session_id,
                &service.branch_phase.identity().branch_id,
            )
            .await;
            let projection = recovery::Projection::restore(&service, projected_through).await?;
            state.set(projection.snapshot.clone());
            *service.projection.lock().unwrap() = projection;
            *projecting = projected_through;
            drop(projecting);
            let owner = service.clone();
            service.tasks.spawn(async move {
                loop {
                    let item = tokio::select! {
                        biased;
                        _ = owner.lifecycle.cancelled() => break,
                        item = adoptions.recv() => item,
                    };
                    let result = match item {
                        None => break,
                        Some(Adoption::Event(event)) => AssertUnwindSafe(async {
                            match &event.kind {
                                EventKind::PromptConfigureRequest(data) => {
                                    owner.start(&data.operation_id)
                                }
                                EventKind::PromptConfigureResult(data) => {
                                    owner.consume_result(&data.operation_id).await
                                }
                                _ => unreachable!("only configure controls retain an event"),
                            }
                        })
                        .catch_unwind()
                        .await
                        .unwrap_or_else(|panic| {
                            Err(AgentError::fault("Prompt", panic_message(panic)))
                        }),
                        Some(Adoption::Open {
                            event,
                            snapshot,
                            reply,
                        }) => {
                            let composed = owner.guide_baseline();
                            let mut result =
                                AssertUnwindSafe(async { owner.open(&event, *snapshot).await })
                                    .catch_unwind()
                                    .await
                                    .unwrap_or_else(|panic| {
                                        Err(AgentError::fault("Prompt", panic_message(panic)))
                                    });
                            if result.is_ok() && !crate::prompt::guide::is_off(&owner.guide) {
                                owner.listen_guide(composed);
                                result = owner.adopt_guide().await;
                            }
                            owner.opened.send_replace(Some(result.clone()));
                            let _ = reply.send(result.clone());
                            result
                        }
                        Some(Adoption::Guide) => owner.adopt_guide().await,
                        Some(Adoption::Tools {
                            tools,
                            host,
                            delivery,
                            cancel,
                            reply,
                        }) => {
                            let result = AssertUnwindSafe(
                                owner.publish_tools(tools, host, delivery, &cancel),
                            )
                            .catch_unwind()
                            .await
                            .unwrap_or_else(|panic| {
                                Err(AgentError::fault("Prompt", panic_message(panic)))
                            });
                            let _ = reply.send(result.clone());
                            result.map(|_| ())
                        }
                        Some(Adoption::Instructions {
                            host,
                            delivery,
                            cancel,
                            reply,
                        }) => {
                            let result = AssertUnwindSafe(
                                owner.publish_instructions(host, delivery, &cancel),
                            )
                            .catch_unwind()
                            .await
                            .unwrap_or_else(|panic| {
                                Err(AgentError::fault("Prompt", panic_message(panic)))
                            });
                            let _ = reply.send(result.clone());
                            result.map(|_| ())
                        }
                    };
                    if let Err(error) = result
                        && !matches!(
                            error,
                            AgentError::Cancelled(_)
                                | AgentError::Closed(_)
                                | AgentError::Reloading(_)
                                | AgentError::InvalidInput(_)
                        )
                    {
                        owner.scope.report_fault(error.into());
                        break;
                    }
                }
            });

            ctx.provide_at(self.state.clone(), state)?;
            ctx.provide_at(
                rutis::host::Key::<Prompt>::of().instance(rutis::host::CtxHost::instance(ctx)),
                service.clone(),
            )?;
            ctx.provide_at::<Prompt>(self.prompt.clone(), service)?;
            Ok(Effect::Done)
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptConfigure {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<ModelSelection>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<PromptSourceAdoption>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reload: Vec<PromptSourceTarget>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptSourceAdoption {
    pub target: PromptSourceTarget,
    #[serde(default)]
    pub entry: Option<PromptEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum PromptConfigureError {
    #[error("{message}")]
    InvalidInput { message: String },
    #[error("{message}")]
    SourceFailed { message: String },
    #[error("{message}")]
    Closed { message: String },
    #[error("{message}")]
    Reloading { message: String },
    #[error("{message}")]
    Cancelled { message: String },
    #[error("{message}")]
    Commit { message: String },
}

impl From<AgentError> for PromptConfigureError {
    fn from(error: AgentError) -> Self {
        let message = error.to_string();
        match error {
            AgentError::InvalidInput(_) => Self::InvalidInput { message },
            AgentError::Closed(_) | AgentError::BranchEnded(_) => Self::Closed { message },
            AgentError::Reloading(_) => Self::Reloading { message },
            AgentError::Cancelled(_) => Self::Cancelled { message },
            _ => Self::Commit { message },
        }
    }
}

#[rutis::service]
impl Prompt {
    pub fn adopted_version(&self, target: PromptSourceTarget) -> Option<u64> {
        self.state
            .lock()
            .unwrap()
            .adopted_versions
            .get(&(target.source, target.scope))
            .copied()
    }

    pub async fn configure(
        &self,
        request: PromptConfigure,
    ) -> std::result::Result<ConfigureOutcome, PromptConfigureError> {
        let this = self
            .this
            .get()
            .and_then(std::sync::Weak::upgrade)
            .ok_or_else(|| PromptConfigureError::Closed {
                message: "Prompt is closed".into(),
            })?;
        this.configure_inner(request).await
    }
}

impl Prompt {
    fn snapshot_inner(&self) -> crate::prompt::state::PromptSnapshot {
        self.snapshot.get()
    }

    async fn adopted_configuration_inner(&self) -> Result<(Option<ModelConfiguration>, u64)> {
        let captured = self.timeline.committed();
        #[cfg(feature = "testing")]
        testing::read_captured(
            &self.branch_phase.identity().session_id,
            &self.branch_phase.identity().branch_id,
        )
        .await;
        if self.branch_phase.phase() >= BranchPhase::Closing {
            return Err(AgentError::Cancelled("prompt adoption".into()));
        }
        #[cfg(feature = "testing")]
        testing::read_checked(
            &self.branch_phase.identity().session_id,
            &self.branch_phase.identity().branch_id,
        )
        .await;
        let through = self.advance_active(captured).await?;
        let projection = self.projection.lock().unwrap();
        let configuration = projection
            .configuration
            .as_ref()
            .map(|data| (*data.settings).clone());
        Ok((configuration, projection.source_through.max(through)))
    }

    async fn initial_completion_inner(&self) -> Result<()> {
        let mut opened = self.opened.subscribe();
        loop {
            if let Some(result) = opened.borrow_and_update().clone() {
                return result;
            }
            tokio::select! {
                _ = self.branch_phase.closing() => return Err(AgentError::Cancelled("initial prompt".into())),
                _ = self.lifecycle.cancelled() => return Err(AgentError::Closed("Prompt".into())),
                changed = opened.changed() => changed.map_err(|_| AgentError::Closed("Prompt".into()))?,
            }
        }
    }

    async fn open(&self, event: &AgentEvent, mut current: PromptSnapshot) -> Result<()> {
        let Some(initial) = self.sources.initial() else {
            return Ok(());
        };
        let new_session = matches!(
            &event.kind,
            EventKind::BranchStart(BranchStartData { parent: None, .. })
        );
        let adopt_initial =
            new_session || (current.configuration.is_none() && initial.model.is_some());
        let update = if adopt_initial {
            initial
        } else {
            ConfigureUpdate {
                sources: initial.sources.clone(),
                model: None,
            }
        };
        Self::validate_update(&update)?;
        let scopes: Vec<_> = update
            .sources
            .iter()
            .map(|target| target.scope.clone())
            .collect();
        self.opening_scopes(&mut current, &scopes, event.sequence)
            .await?;
        let cancel = self.lifecycle.child_token();
        let load = self.load(&update, BTreeMap::new(), false, cancel.clone());
        tokio::pin!(load);
        let loaded = tokio::select! {
            result = &mut load => result.map_err(|error| match error {
                PromptConfigureError::InvalidInput { message }
                | PromptConfigureError::SourceFailed { message } => {
                    AgentError::InvalidInput(message)
                }
                PromptConfigureError::Closed { message } => AgentError::Closed(message),
                PromptConfigureError::Reloading { message } => AgentError::Reloading(message),
                PromptConfigureError::Cancelled { message } => AgentError::Cancelled(message),
                PromptConfigureError::Commit { message } => AgentError::fault("Prompt", message),
            })?,
            _ = self.branch_phase.closing() => {
                cancel.cancel();
                let _ = load.await;
                return Err(AgentError::Cancelled("initial prompt".into()));
            }
        };
        if cancel.is_cancelled()
            || matches!(
                self.branch_phase.phase(),
                BranchPhase::Closing | BranchPhase::Closed
            )
        {
            return Err(AgentError::Cancelled("initial prompt".into()));
        }
        if update
            .sources
            .iter()
            .any(|target| !current.active(&target.scope))
        {
            return Err(AgentError::InvalidInput(
                "initial prompt contains an inactive scope".into(),
            ));
        }
        self.advance(self.timeline.sequence()).await?;
        self.ensure_scopes(&scopes, self.timeline.sequence())
            .await?;
        #[cfg(feature = "testing")]
        let mut retried = false;
        loop {
            let (changes, accepted_stamps) = {
                let projection = self.projection.lock().unwrap();
                let mut state = self.state.lock().unwrap();
                Self::collect_loaded_changes(
                    &projection.snapshot,
                    &mut state,
                    &loaded,
                    !adopt_initial,
                )
            };
            #[cfg(feature = "testing")]
            if !retried {
                testing::read_checked(&self.branch_phase.identity().session_id, "open-publish")
                    .await;
            }
            let mut retry_stale = false;
            match self
                .adopt(
                    changes,
                    update.model.clone(),
                    None,
                    None,
                    context_rules,
                    |drafts| {
                        self.write_checked_instructions(
                            drafts,
                            &accepted_stamps,
                            &mut retry_stale,
                            |_| {
                                if cancel.is_cancelled()
                                    || matches!(
                                        self.branch_phase.phase(),
                                        BranchPhase::Closing | BranchPhase::Closed
                                    )
                                {
                                    Err(AgentError::Cancelled("initial prompt".into()))
                                } else {
                                    Ok(())
                                }
                            },
                            |_, _| {},
                        )
                    },
                )
                .await
            {
                Ok(_) => {
                    break;
                }
                Err(AgentError::Cancelled(_)) if retry_stale => {
                    #[cfg(feature = "testing")]
                    {
                        retried = true;
                    }
                    continue;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

fn context_changes(
    before: &PromptSnapshot,
    adopted: &[PromptChange],
    ended: bool,
) -> Vec<InputBlock> {
    let mut targets = BTreeMap::new();
    for change in adopted {
        match change {
            PromptChange::Set { entry } => {
                targets.insert((&entry.source, &entry.scope), Some(entry));
            }
            PromptChange::Revoke { source, scope } => {
                targets.insert((source, scope), None);
            }
        }
    }
    let mut changes = Vec::new();
    for ((source, scope), new) in targets {
        let key = (source.clone(), scope.clone());
        let old = before
            .entries
            .get(&key)
            .filter(|entry| entry.delivery != PromptDelivery::System);
        let new = new.filter(|entry| entry.delivery != PromptDelivery::System);
        if old != new
            && let Some(entry) = new.or(old)
        {
            changes.push((entry, old.is_some(), new));
        }
    }
    changes.sort_by_key(|(entry, _, _)| (entry.order, &entry.source, &entry.scope));
    changes
        .into_iter()
        .map(|(entry, old, new)| context_input(entry, old, new, ended))
        .collect()
}

fn context_input(
    entry: &PromptEntry,
    old: bool,
    new: Option<&PromptEntry>,
    ended: bool,
) -> InputBlock {
    let (source, scope) = (&entry.source, &entry.scope);
    let key = format!(
        "{}:{source}:{}",
        if entry.delivery == PromptDelivery::State {
            "state"
        } else {
            "rule"
        },
        serde_json::to_string(scope).expect("prompt scope serializes")
    );
    match (entry.delivery, new) {
        (PromptDelivery::State, Some(new)) => context_block::raw(
            format!(
                "<dim-state source=\"{}\">{}</dim-state>",
                context_block::attr(source),
                new.body
            ),
            Some(key),
        ),
        (PromptDelivery::State, None) => context_block::retire(
            format!(
                "<dim-state source=\"{}\" cleared=\"true\"></dim-state>",
                context_block::attr(source)
            ),
            key,
        ),
        (_, Some(new)) => context_block::raw(
            rule_text(
                source,
                scope,
                if old { "replace" } else { "set" },
                &new.body,
            ),
            Some(key),
        ),
        (_, None) => {
            let scope_text = context_block::text(&scope_text(scope));
            let (op, body) = if ended {
                (
                    "expired",
                    format!(
                        "{scope_text} has ended, so this rule no longer applies there. Other scopes are unaffected."
                    ),
                )
            } else {
                (
                    "revoke",
                    format!(
                        "This rule no longer applies to {scope_text}. Other scopes are unaffected."
                    ),
                )
            };
            context_block::retire(rule_text(source, scope, op, &body), key)
        }
    }
}

fn rule_text(source: &str, scope: &PromptScope, op: &str, body: &str) -> String {
    context_block::element(
        "dim-rule",
        &[
            ("source", source),
            ("scope", &scope_text(scope)),
            ("op", op),
        ],
        body,
    )
}

fn scope_text(scope: &PromptScope) -> String {
    match scope {
        PromptScope::Branch { .. } => "branch".into(),
        PromptScope::Turn { id, .. } => format!("turn {id}"),
        PromptScope::Task { id, .. } => format!("task {id}"),
    }
}

pub(crate) fn pin_turn(prompt: &Prompt, turn_id: String, pin: TurnPin) {
    prompt.state.lock().unwrap().turn_pin = Some((turn_id, pin));
}

pub(crate) fn seed_skills(prompt: &Prompt, skills: Option<Vec<String>>) {
    prompt.state.lock().unwrap().skills = skills.map(Arc::from);
}

pub(crate) fn pinned_skill_selection(prompt: &Prompt) -> Option<Option<Arc<[String]>>> {
    prompt
        .state
        .lock()
        .unwrap()
        .turn_pin
        .as_ref()
        .map(|(_, pin)| pin.skills.clone())
}

pub(crate) fn skill_instructions_text(prompt: &Prompt) -> Result<Option<String>> {
    Ok(prompt
        .session_skills()?
        .map(|skills| skills.instructions.to_string()))
}

pub(crate) fn skill_selection_for_turn(prompt: &Prompt, turn_id: &str) -> Option<Arc<[String]>> {
    let state = prompt.state.lock().unwrap();
    match &state.turn_pin {
        Some((id, pin)) if id == turn_id => pin.skills.clone(),
        _ => state.skills.clone(),
    }
}

pub(crate) fn skill_selection_empty(prompt: &Prompt) -> bool {
    prompt
        .skill_selection()
        .is_some_and(|skills| skills.is_empty())
}

pub(crate) fn clear_turn_pin(prompt: &Prompt, turn_id: &str) {
    let mut state = prompt.state.lock().unwrap();
    if state.turn_pin.as_ref().is_some_and(|(id, _)| id == turn_id) {
        state.turn_pin = None;
    }
}

pub(crate) fn prepare_instruction_read(
    prompt: &Prompt,
    source: InstructionSource,
) -> Option<InstructionAdmission> {
    prompt
        .admit_instruction_read(source, true, true, false)
        .ok()
        .flatten()
}

pub(crate) fn settle_instruction_unchanged(prompt: &Prompt, loaded: InstructionLoad) {
    prompt.record_instruction_stamps(&[(loaded.stamp, true)]);
}

#[cfg(feature = "testing")]
pub(crate) async fn test_pause(prompt: &Prompt, name: &str) {
    let tag = format!("{name}:{}", prompt.timeline.branch_id());
    testing::read_checked(&prompt.branch_phase.identity().session_id, &tag).await;
}

pub(crate) async fn configure_periodic(
    prompt: &Prompt,
    changed: LoadedPrompts,
) -> std::result::Result<ConfigureOutcome, PromptConfigureError> {
    #[cfg(feature = "testing")]
    test_pause(prompt, "periodic-ready").await;
    let mut targets = Vec::with_capacity(changed.len());
    let mut given = BTreeMap::new();
    {
        let mut state = prompt.state.lock().unwrap();
        prompt.ensure_open_locked(&state)?;
        for (target, value) in changed {
            let key = (target.source.clone(), target.scope.clone());
            let entry = match &value {
                LoadedValue::Plain(entry) => entry.as_ref(),
                LoadedValue::Instruction(Some(loaded)) => {
                    if !Prompt::accept_instruction_stamp(&mut state, &loaded.stamp, true) {
                        continue;
                    }
                    loaded.entry.as_ref()
                }
                LoadedValue::Instruction(None) => continue,
            };
            if let Some(entry) = entry {
                validate_entry(&target, entry).map_err(PromptConfigureError::from)?;
            }
            given.insert(key, value);
            targets.push(target);
        }
    }
    let outcome = if targets.is_empty() {
        Ok(ConfigureOutcome::Unchanged)
    } else {
        prompt
            .submit(
                ConfigureUpdate {
                    sources: targets,
                    model: None,
                },
                given,
                BTreeMap::new(),
            )
            .await
    };
    #[cfg(feature = "testing")]
    test_pause(prompt, "periodic-done").await;
    outcome
}

pub(crate) fn adopt_tools<'a>(
    prompt: &'a Prompt,
    tools: ToolSetAdoption,
    host: Option<HostAdoption>,
    delivery: Option<TurnDelivery>,
    cancel: CancellationToken,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<ToolAdoptOutcome>> + Send + 'a>> {
    Box::pin(async move {
        let (reply, result) = oneshot::channel();
        prompt
            .adoption
            .send(Adoption::Tools {
                tools,
                host,
                delivery,
                cancel,
                reply,
            })
            .map_err(|_| AgentError::Closed("Prompt".into()))?;
        result
            .await
            .map_err(|_| AgentError::Closed("Prompt".into()))?
    })
}

pub(crate) fn adopt_instructions<'a>(
    prompt: &'a Prompt,
    host: HostAdoption,
    delivery: Option<TurnDelivery>,
    cancel: CancellationToken,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<ToolAdoptOutcome>> + Send + 'a>> {
    Box::pin(async move {
        let (reply, result) = oneshot::channel();
        prompt
            .adoption
            .send(Adoption::Instructions {
                host,
                delivery,
                cancel,
                reply,
            })
            .map_err(|_| AgentError::Closed("Prompt".into()))?;
        result
            .await
            .map_err(|_| AgentError::Closed("Prompt".into()))?
    })
}

pub async fn initial_completion(prompt: &Prompt) -> Result<()> {
    prompt.initial_completion_inner().await
}

pub(crate) fn instruction_read_owed(prompt: &Prompt) -> [bool; 2] {
    let state = prompt.state.lock().unwrap();
    std::array::from_fn(|index| state.read_owed[index] > state.read_paid[index])
}

pub fn snapshot(prompt: &Prompt) -> crate::prompt::state::PromptSnapshot {
    prompt.snapshot_inner()
}

pub async fn adopted_configuration(prompt: &Prompt) -> Result<(Option<ModelConfiguration>, u64)> {
    prompt.adopted_configuration_inner().await
}

pub async fn wait_pending(prompt: &Prompt, targets: &[PromptSourceTarget]) {
    let mut settled = prompt.pending_settled.subscribe();
    loop {
        let active = {
            let state = prompt.state.lock().unwrap();
            if state.closed {
                return;
            }
            let _ = settled.borrow_and_update();
            targets.iter().any(|target| {
                state
                    .owners
                    .get(&(target.source.clone(), target.scope.clone()))
                    .and_then(|owner| state.pending.get(owner))
                    .is_some_and(|pending| !pending.cancel.is_cancelled())
            })
        };
        if !active {
            return;
        }
        tokio::select! {
            biased;
            _ = prompt.branch_phase.closing() => return,
            _ = prompt.lifecycle.cancelled() => return,
            changed = settled.changed() => {
                if changed.is_err() {
                    return;
                }
            }
        }
    }
}
