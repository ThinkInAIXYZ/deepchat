#[cfg(feature = "testing")]
use crate::prompt::testing::{Stage, member_order_blocked};
use crate::{
    prompt::sources::{self as prompt_sources, BASE, SESSION, sha256_version},
    prompt::state::PromptSnapshot,
    prompt::{Prompt, PromptConfigure, PromptSourceAdoption},
    skills::{INSTRUCTIONS_SOURCE, LIST},
    tool_registry::{Adoption, Declarations, ToolError, ToolRegistry},
};
use dim_agent_runtime::{
    AgentError, BranchDirectoryState, ConfigureOutcome, Dispatcher, InstructionMode,
    InstructionSources, Line, QueryFilter, QueryOperand, QueryOrder, QueryOrderKey, QueryOutput,
    QueryPage, QueryPick, QuerySelect, QuerySpec, QueryValue, Result, Session, SessionConfig,
    Timeline, TimelineQuery, TimelineQueryDirection, TimelineQueryScope,
};
use dim_agent_types::{
    EventDraft, EventKind, ExtensionEvent, PromptChange, PromptDelivery, PromptEntry,
    PromptReference, PromptScope, ROOT_BRANCH_ID, ToolDefinition, ToolMode, ToolSourceVersion,
};
use rutis::host::CtxHost;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    num::NonZeroU64,
    sync::{Arc, Mutex, RwLock, TryLockError, Weak},
};
use tokio_util::sync::CancellationToken;

const APPEND: &str = "dim/host-append";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InstructionSource {
    Project = 0,
    User = 1,
}

impl InstructionSource {
    pub(crate) const ALL: [Self; 2] = [Self::Project, Self::User];

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        match name {
            prompt_sources::PROJECT_INSTRUCTIONS => Some(Self::Project),
            prompt_sources::USER_INSTRUCTIONS => Some(Self::User),
            _ => None,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Project => prompt_sources::PROJECT_INSTRUCTIONS,
            Self::User => prompt_sources::USER_INSTRUCTIONS,
        }
    }

    pub(crate) fn index(self) -> usize {
        self as usize
    }

    pub(crate) fn field(self) -> &'static str {
        match self {
            Self::Project => "projectInstructions",
            Self::User => "userInstructions",
        }
    }

    pub(crate) fn mode(self, modes: InstructionSources) -> InstructionMode {
        [modes.project_instructions, modes.user_instructions][self.index()]
    }
}

pub fn union_off(left: InstructionSources, right: InstructionSources) -> InstructionSources {
    let mut merged = left;
    for source in InstructionSource::ALL {
        if source.mode(left) == InstructionMode::Off || source.mode(right) == InstructionMode::Off {
            match source {
                InstructionSource::Project => merged.project_instructions = InstructionMode::Off,
                InstructionSource::User => merged.user_instructions = InstructionMode::Off,
            }
        }
    }
    merged
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Patch {
    pub tools: Option<Vec<String>>,
    pub append_system_prompt: Option<String>,
    pub project_instructions: Option<InstructionMode>,
    pub user_instructions: Option<InstructionMode>,
    pub skills: Option<Vec<String>>,
}

#[derive(Clone, Debug)]
pub(crate) struct InstructionGate {
    pub mode: InstructionMode,
    pub off_token: CancellationToken,
    pub order: Arc<RwLock<()>>,
    pub generations: [u64; 2],
    pub tokens: InstructionTokens,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TurnPin {
    pub modes: [InstructionMode; 2],
    pub reenable: [bool; 2],
    pub generations: [u64; 2],
    pub skills: Option<Arc<[String]>>,
}

impl TurnPin {
    pub(crate) fn mode(&self, source: InstructionSource) -> InstructionMode {
        self.modes[source.index()]
    }

    pub(crate) fn reenabled(&self, source: InstructionSource) -> bool {
        self.reenable[source.index()]
    }

    pub(crate) fn generation(&self, source: InstructionSource) -> u64 {
        self.generations[source.index()]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SettledInstructions {
    pub modes: [InstructionMode; 2],
    #[serde(default, skip_serializing_if = "is_zero_pair")]
    pub own_generations: [u64; 2],
    #[serde(default, skip_serializing_if = "is_zero_pair")]
    pub inherited_generations: [u64; 2],
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

fn is_zero_pair(value: &[u64; 2]) -> bool {
    *value == [0, 0]
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Creation {
    append_bytes: Option<usize>,
}

fn appended(body: &str, scope: PromptScope) -> Option<PromptEntry> {
    (!body.is_empty()).then(|| PromptEntry {
        source: APPEND.into(),
        version: sha256_version(body),
        body: body.into(),
        scope,
        delivery: PromptDelivery::System,
        order: 51,
    })
}

fn base_prompt_entry(body: &str, scope: PromptScope) -> Option<PromptEntry> {
    (!body.trim().is_empty()).then(|| PromptEntry {
        source: BASE.into(),
        version: sha256_version(body),
        body: body.into(),
        scope,
        delivery: PromptDelivery::System,
        order: 0,
    })
}

fn skills_instructions_entry(body: &str, scope: PromptScope) -> Option<PromptEntry> {
    (!body.trim().is_empty()).then(|| PromptEntry {
        source: INSTRUCTIONS_SOURCE.into(),
        version: sha256_version(body),
        body: body.into(),
        scope,
        delivery: PromptDelivery::System,
        order: 30,
    })
}

impl Creation {
    pub fn capture(system: &mut String, append: Option<&str>) -> Self {
        if let Some(text) = append {
            if !system.is_empty() {
                system.push_str("\n\n");
            }
            system.push_str(text);
        }
        Self {
            append_bytes: append.map(str::len),
        }
    }

    fn split<'a>(&self, system: &'a str) -> Result<(&'a str, &'a str)> {
        let Some(bytes) = self.append_bytes else {
            return Ok((system, ""));
        };
        let invalid = || AgentError::Storage("invalid host prompt boundary".into());
        let (prefix, append) = system
            .split_at_checked(system.len().checked_sub(bytes).ok_or_else(invalid)?)
            .ok_or_else(invalid)?;
        let base = if prefix.is_empty() {
            prefix
        } else {
            prefix.strip_suffix("\n\n").ok_or_else(invalid)?
        };
        Ok((base, append))
    }

    pub async fn record(&self, session: &Session) -> Result<()> {
        let root = session.line(ROOT_BRANCH_ID)?;
        let (base, append) = self.split(&session.config().system_prompt)?;
        if self.append_bytes.is_some() {
            let scope = PromptScope::Branch {
                timeline: ROOT_BRANCH_ID.into(),
            };
            let source = |name: &str, entry| PromptSourceAdoption {
                target: dim_agent_runtime::PromptSourceTarget {
                    source: name.into(),
                    scope: scope.clone(),
                },
                entry,
                version: None,
            };
            let request = PromptConfigure {
                model: root
                    .get::<PromptSnapshot>()
                    .and_then(|state| state.configuration)
                    .is_none()
                    .then(|| session.config().model.clone()),
                sources: vec![
                    source(
                        SESSION,
                        prompt_sources::session_entry(base.into(), scope.clone()),
                    ),
                    source(APPEND, appended(append, scope.clone())),
                ],
                reload: Vec::new(),
            };
            let outcome = root
                .service::<Prompt>()?
                .configure(request)
                .await
                .map_err(|error| AgentError::fault("host prompt", error.to_string()))?;
            if outcome == ConfigureOutcome::Superseded {
                return Err(AgentError::Cancelled(
                    "initial host prompt superseded".into(),
                ));
            }
        }
        let written = root.timeline().append(draft("created", self))?;
        root.reached(written.sequence).await?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Created,
    #[default]
    Update,
    Text,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    #[serde(default)]
    pub origin: Origin,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub append_system_prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_prompt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skills_instructions: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_instructions: Option<InstructionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_instructions: Option<InstructionMode>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub project_generation: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub user_generation: u64,
}

impl Settings {
    fn instruction_mut(&mut self, source: InstructionSource) -> &mut Option<InstructionMode> {
        match source {
            InstructionSource::Project => &mut self.project_instructions,
            InstructionSource::User => &mut self.user_instructions,
        }
    }

    fn advance_generation(&mut self, source: InstructionSource) {
        let generation = match source {
            InstructionSource::Project => &mut self.project_generation,
            InstructionSource::User => &mut self.user_generation,
        };
        *generation += 1;
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snapshot {
    #[serde(skip)]
    pub version: u64,
    pub settings: Settings,
    creation: Option<Creation>,
}

impl Snapshot {
    fn initial(config: &SessionConfig, creation: Option<Creation>) -> Result<Self> {
        let append = creation
            .map(|boundary| boundary.split(&config.system_prompt))
            .transpose()?
            .map(|(_, append)| append.to_owned());
        Ok(Self {
            version: 0,
            settings: Settings {
                tools: config.tools.clone(),
                origin: Origin::Created,
                append_system_prompt: append,
                base_prompt: None,
                skills_instructions: None,
                skills: None,
                project_instructions: None,
                user_instructions: None,
                project_generation: 0,
                user_generation: 0,
            },
            creation,
        })
    }

    pub fn instruction_generations(&self) -> [u64; 2] {
        [
            self.settings.project_generation,
            self.settings.user_generation,
        ]
    }

    pub fn effective_instructions(&self, config: &SessionConfig) -> InstructionSources {
        InstructionSources {
            project_instructions: self.instruction_mode(config, InstructionSource::Project),
            user_instructions: self.instruction_mode(config, InstructionSource::User),
        }
    }

    pub(crate) fn instruction_mode(
        &self,
        config: &SessionConfig,
        source: InstructionSource,
    ) -> InstructionMode {
        match source {
            InstructionSource::Project => self
                .settings
                .project_instructions
                .unwrap_or(config.instructions.project_instructions),
            InstructionSource::User => self
                .settings
                .user_instructions
                .unwrap_or(config.instructions.user_instructions),
        }
    }

    pub fn verify_creation(
        &mut self,
        config: &SessionConfig,
        previous: Option<&str>,
    ) -> Result<()> {
        let creation = Creation {
            append_bytes: previous.map(str::len),
        };
        let invalid =
            || AgentError::InvalidInput("previousAppendSystemPrompt does not match".into());
        let (_, append) = creation
            .split(&config.system_prompt)
            .map_err(|_| invalid())?;
        if append != previous.unwrap_or_default() {
            return Err(invalid());
        }
        self.settings.append_system_prompt = Some(append.into());
        self.creation = Some(creation);
        Ok(())
    }

    pub fn effective_skills<'a>(&'a self, config: &'a SessionConfig) -> Option<&'a [String]> {
        self.settings.skills.as_deref().or(config.skills.as_deref())
    }

    pub(super) fn effective_tools(&self, config: &SessionConfig) -> Option<Vec<String>> {
        let mut tools = self.settings.tools.clone()?;
        if self.settings.origin == Origin::Update {
            let leader = config.collaboration_role == dim_agent_runtime::CollaborationRole::Leader;
            tools.retain(|name| match name.as_str() {
                "ask_user"
                | "request_resource_access"
                | "schedule"
                | "loop"
                | "member_approval_allow"
                | "member_approval_reject" => leader && config.interactive,
                "events" | "goal_update" => leader,
                _ => true,
            });
        }
        Some(tools)
    }

    pub(crate) fn changes(
        &self,
        config: &SessionConfig,
        before: &PromptSnapshot,
        split_root: bool,
    ) -> Result<Vec<PromptChange>> {
        let scope = PromptScope::Branch {
            timeline: ROOT_BRANCH_ID.into(),
        };
        let mut changes = Vec::new();
        let role = before.entries.get(&(SESSION.into(), scope.clone()));
        let set_role = (before.configuration.is_none() && role.is_none())
            || (split_root
                && role.is_some_and(|entry| entry.body == config.system_prompt)
                && !before.entries.contains_key(&(APPEND.into(), scope.clone())));
        let mut change = |source: &str, entry: Option<PromptEntry>| {
            let previous = before.entries.get(&(source.into(), scope.clone()));
            if previous != entry.as_ref() {
                changes.push(match entry {
                    Some(entry) => PromptChange::Set { entry },
                    None => PromptChange::Revoke {
                        source: source.into(),
                        scope: scope.clone(),
                    },
                });
            }
        };
        if set_role {
            let base = match self.creation {
                Some(boundary) => boundary.split(&config.system_prompt)?.0,
                None => &config.system_prompt,
            };
            change(
                SESSION,
                prompt_sources::session_entry(base.into(), scope.clone()),
            );
        }
        if let Some(text) = &self.settings.append_system_prompt {
            change(APPEND, appended(text, scope.clone()));
        }
        if let Some(text) = &self.settings.base_prompt {
            change(BASE, base_prompt_entry(text, scope.clone()));
        }
        if self
            .effective_skills(config)
            .is_some_and(<[String]>::is_empty)
        {
            crate::prompt::push_revoke_all(&before.entries, &mut changes, INSTRUCTIONS_SOURCE);
        } else if let Some(text) = &self.settings.skills_instructions {
            change(
                INSTRUCTIONS_SOURCE,
                skills_instructions_entry(text, scope.clone()),
            );
        }
        Ok(changes)
    }
}

pub(crate) type InstructionTokens = Arc<Mutex<[CancellationToken; 2]>>;

#[derive(Default)]
pub(crate) struct Shared {
    last_generation: Option<CancellationToken>,
    published: Option<Arc<Snapshot>>,
    pending: Option<(Timeline, Arc<Snapshot>)>,
    off_tokens: InstructionTokens,
    instruction_order: Arc<RwLock<()>>,
    pub(crate) inheritance: Option<Arc<SessionInstructionInheritance>>,
    base_prompt_refresh: Arc<tokio::sync::Mutex<()>>,
}

fn reloading() -> AgentError {
    AgentError::Reloading("host configuration".into())
}

impl Shared {
    fn own_instructions(&self, config: &SessionConfig) -> InstructionSources {
        self.current().map_or(config.instructions, |snapshot| {
            snapshot.effective_instructions(config)
        })
    }

    fn sync_tokens(&self, config: &SessionConfig, inherited: InstructionSources) {
        let own = self.pending.as_ref().map_or_else(
            || self.own_instructions(config),
            |(_, pending)| {
                union_off(
                    self.own_instructions(config),
                    pending.effective_instructions(config),
                )
            },
        );
        let effective = union_off(own, inherited);
        let mut tokens = self.off_tokens.lock().unwrap();
        for source in InstructionSource::ALL {
            let token = &mut tokens[source.index()];
            if source.mode(effective) == InstructionMode::Off {
                token.cancel();
            } else if token.is_cancelled() {
                *token = CancellationToken::new();
            }
        }
    }

    pub(crate) fn published_instructions(
        &self,
        config: &SessionConfig,
        inherited: InstructionSources,
    ) -> InstructionSources {
        let own = self
            .published
            .as_ref()
            .map_or(config.instructions, |snapshot| {
                snapshot.effective_instructions(config)
            });
        union_off(own, inherited)
    }

    fn published_generations(&self) -> [u64; 2] {
        self.published
            .as_ref()
            .map_or([0, 0], |snapshot| snapshot.instruction_generations())
    }

    fn inherited_seed(&self, session: &str) -> InheritanceSeed {
        self.inheritance
            .as_ref()
            .and_then(|inheritance| inheritance.inherited(session))
            .unwrap_or_default()
    }

    fn sync_inherited(
        &self,
        config: &SessionConfig,
        session: &str,
        point: &'static str,
    ) -> InheritanceSeed {
        #[cfg(not(feature = "testing"))]
        let _ = point;
        let Some(inheritance) = &self.inheritance else {
            self.sync_tokens(config, InstructionSources::default());
            return InheritanceSeed::default();
        };
        let inner = inheritance.lock_inner(session);
        let seed = inner.seeds.get(session).copied().unwrap_or_default();
        #[cfg(feature = "testing")]
        crate::prompt::testing::sync_inherited_read(session, point);
        self.sync_tokens(config, seed.modes);
        seed
    }

    fn active_generation(&self) -> Result<CancellationToken> {
        self.last_generation
            .as_ref()
            .filter(|token| !token.is_cancelled())
            .cloned()
            .ok_or_else(reloading)
    }

    pub(crate) fn current(&self) -> Option<Arc<Snapshot>> {
        if let Some((root, pending)) = &self.pending
            && root.sequence() >= pending.version
        {
            return Some(pending.clone());
        }
        self.published.clone()
    }

    fn consume(
        &mut self,
        config: &SessionConfig,
        session: &str,
        key: &str,
        sequence: u64,
        data: serde_json::Value,
    ) -> Result<()> {
        let snapshot = match key {
            "host-config/created" => Snapshot::initial(config, Some(decode(key, data)?))?,
            "host-config/updated" => {
                let mut snapshot: Snapshot = decode(key, data)?;
                snapshot.version = sequence;
                snapshot
            }
            _ => unreachable!(),
        };
        if self
            .published
            .as_ref()
            .is_some_and(|previous| previous.version > snapshot.version)
        {
            return Ok(());
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|(_, next)| next.version <= snapshot.version)
        {
            self.pending = None;
        }
        self.published = Some(Arc::new(snapshot));
        self.sync_inherited(config, session, "consume");
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InheritanceSeed {
    pub version: u64,
    pub modes: InstructionSources,
    pub generations: [u64; 2],
}

fn inherited_modes(state: &Shared, session: &str) -> InstructionSources {
    state.inherited_seed(session).modes
}

impl Shared {
    fn published_seed(&self, config: &SessionConfig, session: &str) -> InheritanceSeed {
        let modes = self.published_instructions(config, inherited_modes(self, session));
        InheritanceSeed {
            version: self
                .published
                .as_ref()
                .map_or(0, |snapshot| snapshot.version),
            modes,
            generations: self.published_generations(),
        }
    }
}

pub struct SessionInstructionInheritance {
    families: Arc<crate::environment::SessionEnvironmentResolver>,
    inner: Mutex<Inheritance>,
}

#[derive(Default)]
struct Inheritance {
    tokens: HashMap<String, InstructionTokens>,
    orders: HashMap<String, Arc<RwLock<()>>>,
    seeds: HashMap<String, InheritanceSeed>,
    registries: HashMap<String, Vec<Weak<crate::tool_registry::ToolRegistry>>>,
}

impl SessionInstructionInheritance {
    pub fn new(families: Arc<crate::environment::SessionEnvironmentResolver>) -> Arc<Self> {
        Arc::new(Self {
            families,
            inner: Mutex::default(),
        })
    }

    pub fn inherited(&self, session: &str) -> Option<InheritanceSeed> {
        self.lock_inner(session).seeds.get(session).copied()
    }

    pub fn seed(&self, session: &str, seed: InheritanceSeed) {
        let mut inner = self.lock_inner(session);
        Self::store_seed(&mut inner, session, seed);
    }

    fn lock_inner(&self, session: &str) -> std::sync::MutexGuard<'_, Inheritance> {
        #[cfg(not(feature = "testing"))]
        let _ = session;
        match self.inner.try_lock() {
            Ok(inner) => inner,
            Err(TryLockError::WouldBlock) => {
                #[cfg(feature = "testing")]
                member_order_blocked(session, Stage::InheritanceBlocked);
                self.inner.lock().unwrap()
            }
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        }
    }

    fn store_seed(inner: &mut Inheritance, session: &str, seed: InheritanceSeed) {
        match inner.seeds.entry(session.to_owned()) {
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                if entry.get().version <= seed.version {
                    entry.insert(seed);
                }
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(seed);
            }
        }
    }

    pub(crate) fn register(
        &self,
        session: &str,
        state: &mut Shared,
        config: &SessionConfig,
        registry: Weak<crate::tool_registry::ToolRegistry>,
    ) -> Result<()> {
        let mut inner = self.lock_inner(session);
        if self.families.leader_of(session).is_none() {
            return Ok(());
        }
        let Some(seed) = inner.seeds.get(session).copied() else {
            return Err(AgentError::Storage(format!(
                "the parent Session's instruction switches are unavailable for {session}"
            )));
        };
        state.sync_tokens(config, seed.modes);
        let order = inner
            .orders
            .entry(session.to_owned())
            .or_insert_with(|| state.instruction_order.clone())
            .clone();
        state.instruction_order = order;
        inner
            .tokens
            .insert(session.to_owned(), state.off_tokens.clone());
        inner
            .registries
            .entry(session.to_owned())
            .or_default()
            .push(registry);
        Ok(())
    }

    pub(crate) fn unregister(
        &self,
        session: &str,
        registry: &Weak<crate::tool_registry::ToolRegistry>,
    ) {
        let mut inner = self.lock_inner(session);
        if let Some(registries) = inner.registries.get_mut(session) {
            registries.retain(|candidate| !Weak::ptr_eq(candidate, registry));
            if registries.is_empty() {
                inner.registries.remove(session);
            }
        }
        if let Some(tokens) = inner.tokens.remove(session) {
            tokens
                .lock()
                .unwrap()
                .iter()
                .for_each(CancellationToken::cancel);
        }
        drop(inner);
        #[cfg(feature = "testing")]
        member_order_blocked(session, Stage::MemberOrder);
    }

    pub fn forget(&self, session: &str) {
        let mut inner = self.lock_inner(session);
        inner.tokens.remove(session);
        inner.orders.remove(session);
        inner.seeds.remove(session);
        inner.registries.remove(session);
    }

    fn sync_member_tokens(&self, member: &str) {
        let (registries, order) = {
            let inner = self.lock_inner(member);
            (
                inner.registries.get(member).cloned().unwrap_or_default(),
                inner.orders.get(member).cloned(),
            )
        };
        for registry in registries {
            let Some(registry) = registry.upgrade() else {
                continue;
            };
            let host = match registry.host_config.try_lock() {
                Ok(guard) => guard,
                Err(TryLockError::WouldBlock) => {
                    #[cfg(feature = "testing")]
                    member_order_blocked(member, Stage::TurnFence);
                    registry.host_config.lock().unwrap()
                }
                Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            };
            let _order = order.as_ref().map(|order| match order.try_write() {
                Ok(guard) => guard,
                Err(TryLockError::WouldBlock) => {
                    #[cfg(feature = "testing")]
                    member_order_blocked(member, Stage::Captured);
                    order.write().unwrap()
                }
                Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            });
            host.sync_inherited(&registry.config, member, "propagate");
        }
    }

    pub(crate) fn propagate(&self, session: &str, seed: InheritanceSeed) {
        let fence = InstructionSource::ALL
            .iter()
            .any(|source| source.mode(seed.modes) == InstructionMode::Off);
        'member: for member in self.families.members_of(session) {
            let order = {
                let inner = self.lock_inner(&member);
                if self.families.leader_of(&member).as_deref() != Some(session) {
                    continue;
                }
                inner.orders.get(&member).cloned()
            };
            let held = order.as_ref().map(|order| {
                #[cfg(feature = "testing")]
                crate::prompt::testing::member_order_held(&member);
                match order.try_write() {
                    Ok(guard) => guard,
                    Err(TryLockError::WouldBlock) => {
                        #[cfg(feature = "testing")]
                        member_order_blocked(&member, Stage::Captured);
                        order.write().unwrap()
                    }
                    Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
                }
            });
            {
                let mut inner = self.lock_inner(&member);
                if self.families.leader_of(&member).as_deref() != Some(session) {
                    continue 'member;
                }
                Self::store_seed(&mut inner, &member, seed);
                if fence
                    && let Some(actual) = inner.seeds.get(&member).copied()
                    && let Some(tokens) = inner.tokens.get(&member).cloned()
                {
                    let tokens = tokens.lock().unwrap();
                    for source in InstructionSource::ALL {
                        if source.mode(actual.modes) == InstructionMode::Off {
                            tokens[source.index()].cancel();
                        }
                    }
                }
            }
            drop(held);
            #[cfg(feature = "testing")]
            crate::prompt::testing::sync_inherited_read(
                &member,
                "parent-seed-before-token-refresh",
            );
            self.sync_member_tokens(&member);
        }
    }
}

pub(crate) fn instruction_gate(
    registry: &ToolRegistry,
    source: InstructionSource,
) -> Result<InstructionGate> {
    if registry.closed.is_cancelled() {
        return Err(AgentError::Closed(registry.session_id.clone()));
    }
    let state = registry.host_config.lock().unwrap();
    if state.last_generation.is_none() {
        return Err(reloading());
    }
    let snapshot = state.current();
    let inherited = state.inherited_seed(&registry.session_id);
    let modes = union_off(
        snapshot
            .as_ref()
            .map_or(registry.config.instructions, |snapshot| {
                snapshot.effective_instructions(&registry.config)
            }),
        inherited.modes,
    );
    let own_generations = snapshot
        .as_ref()
        .map_or([0, 0], |snapshot| snapshot.instruction_generations());
    let inherited_generations = inherited.generations;
    let generations = [
        own_generations[0].wrapping_add(inherited_generations[0]),
        own_generations[1].wrapping_add(inherited_generations[1]),
    ];
    let tokens = state.off_tokens.lock().unwrap();
    let off_token = tokens[source.index()].clone();
    drop(tokens);
    Ok(InstructionGate {
        mode: source.mode(modes),
        off_token,
        order: state.instruction_order.clone(),
        generations,
        tokens: state.off_tokens.clone(),
    })
}

fn decode<T: serde::de::DeserializeOwned>(key: &str, data: serde_json::Value) -> Result<T> {
    serde_json::from_value(data).map_err(|error| AgentError::Storage(format!("{key}: {error}")))
}

fn draft(name: &str, data: &impl Serialize) -> EventDraft {
    EventKind::Extension(
        ExtensionEvent::new(
            "host-config",
            name,
            serde_json::to_value(data).expect("host configuration is data"),
        )
        .expect("host configuration extension"),
    )
    .into()
}

#[derive(Clone)]
pub struct HostAdoption {
    pub(crate) snapshot: Arc<Snapshot>,
    pub(crate) config: Arc<SessionConfig>,
    pub(crate) mount: Arc<Mount>,
    pub(crate) pin: TurnPin,
    pub(crate) split_creation: bool,
    pub(crate) apply: bool,
    pub(crate) instructions: Option<SettledInstructions>,
}

fn adopted_body(prompts: &PromptSnapshot, source: &str, target: Option<&String>) -> bool {
    let Some(target) = target else {
        return true;
    };
    let target = (!target.trim().is_empty()).then_some(target.as_str());
    crate::prompt::branch_entry(prompts, source).map(|entry| entry.body.as_str()) == target
}

pub(crate) fn branch_adopted(
    registry: &ToolRegistry,
    previous: &Mount,
    snapshot: &Snapshot,
    prompts: impl FnOnce() -> PromptSnapshot,
) -> bool {
    let skills = snapshot.effective_skills(&registry.config);
    if snapshot.version != previous.version
        || previous.tools != snapshot.effective_tools(&registry.config)
        || previous.effective_skills(&registry.config) != skills
    {
        return false;
    }
    let prompts = prompts();
    if !adopted_body(&prompts, BASE, snapshot.settings.base_prompt.as_ref()) {
        return false;
    }
    if skills.is_some_and(<[String]>::is_empty) {
        return crate::prompt::branch_entry(&prompts, INSTRUCTIONS_SOURCE).is_none()
            && crate::prompt::branch_entry(&prompts, LIST).is_none();
    }
    adopted_body(
        &prompts,
        INSTRUCTIONS_SOURCE,
        snapshot.settings.skills_instructions.as_ref(),
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "the turn start needs the registry, mount, prompt readers, settled state, pin callback, and write callback"
)]
pub(crate) fn at_turn_start<T>(
    registry: &ToolRegistry,
    root: bool,
    previous: &Mount,
    prompts: impl FnOnce() -> PromptSnapshot,
    read_owed: impl FnOnce() -> [bool; 2],
    settled: Option<SettledInstructions>,
    on_pin: impl FnOnce(TurnPin),
    write: impl FnOnce() -> Result<T>,
) -> Result<(T, Option<HostAdoption>)> {
    let state = registry.host_config.lock().unwrap();
    if root {
        state.active_generation()?;
    } else if state.last_generation.is_none() {
        return Err(reloading());
    }
    let snapshot = match &state.pending {
        Some((_, next)) if root => Some(next.clone()),
        _ => state.current(),
    };
    let inherited = state.sync_inherited(&registry.config, &registry.session_id, "turn-start");
    let modes = snapshot.as_ref().map_or(registry.config.instructions, |s| {
        s.effective_instructions(&registry.config)
    });
    let modes = union_off(modes, inherited.modes);
    let own_generations = snapshot
        .as_ref()
        .map_or([0, 0], |snapshot| snapshot.instruction_generations());
    let mut reenable = [false; 2];
    for source in InstructionSource::ALL {
        let index = source.index();
        reenable[index] = source.mode(modes) == InstructionMode::Auto
            && match &settled {
                Some(previous) => {
                    previous.own_generations[index] != own_generations[index]
                        || previous.inherited_generations[index] != inherited.generations[index]
                }
                None => own_generations[index] > 0 || inherited.generations[index] > 0,
            };
    }
    let owed = read_owed();
    for source in InstructionSource::ALL {
        if owed[source.index()] && source.mode(modes) == InstructionMode::Auto {
            reenable[source.index()] = true;
        }
    }
    let turn_pin = TurnPin {
        modes: [modes.project_instructions, modes.user_instructions],
        reenable,
        generations: [
            own_generations[0].wrapping_add(inherited.generations[0]),
            own_generations[1].wrapping_add(inherited.generations[1]),
        ],
        skills: match snapshot.as_ref() {
            Some(snapshot) => snapshot.effective_skills(&registry.config),
            None => registry.config.skills.as_deref(),
        }
        .map(Arc::from),
    };
    let revoke = InstructionSource::ALL.iter().any(|source| {
        let index = source.index();
        turn_pin.modes[index] == InstructionMode::Off
            && settled.is_none_or(|previous| {
                previous.modes[index] != InstructionMode::Off
                    || previous.own_generations[index] != own_generations[index]
                    || previous.inherited_generations[index] != inherited.generations[index]
            })
    });
    let instructions = (revoke || reenable.contains(&true)).then_some(SettledInstructions {
        modes: turn_pin.modes,
        own_generations,
        inherited_generations: inherited.generations,
    });
    let snapshot = match (snapshot, instructions.is_some()) {
        (None, true) => Some(Arc::new(Snapshot::initial(&registry.config, None)?)),
        (snapshot, _) => snapshot,
    };
    let adopted = snapshot.as_ref().is_none_or(|snapshot| {
        snapshot.version == 0 || branch_adopted(registry, previous, snapshot, prompts)
    });
    let apply = !adopted;
    let adoption = snapshot
        .filter(|_| apply || instructions.is_some())
        .map(|snapshot| HostAdoption {
            mount: Arc::new(Mount {
                version: snapshot.version,
                tools: snapshot.effective_tools(&registry.config),
                skills: snapshot.settings.skills.clone(),
                separated: previous.separated || snapshot.creation.is_some(),
            }),
            split_creation: !previous.separated
                && snapshot
                    .creation
                    .is_some_and(|creation| creation.append_bytes.is_some()),
            pin: turn_pin.clone(),
            snapshot,
            config: registry.config.clone(),
            apply,
            instructions,
        });
    on_pin(turn_pin);
    #[cfg(feature = "testing")]
    crate::prompt::testing::turn_start_captured(&registry.session_id);
    let written = write()?;
    #[cfg(feature = "testing")]
    member_order_blocked(&registry.session_id, Stage::TurnWritten);
    Ok((written, adoption))
}

#[derive(Default, Clone, Serialize, Deserialize)]
pub(crate) struct Mount {
    pub separated: bool,
    pub version: u64,
    pub tools: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<String>>,
}

impl Mount {
    pub(crate) fn effective_skills<'a>(
        &'a self,
        config: &'a SessionConfig,
    ) -> Option<&'a [String]> {
        self.skills.as_deref().or(config.skills.as_deref())
    }

    pub(crate) async fn activate(&self, registry: &ToolRegistry) {
        if self.version == 0 {
            return;
        }
        for provider in registry.providers.all() {
            if let Some(activation) = &provider.value.activation
                && registry.mounted(&activation.tool, self.tools.as_deref())
            {
                (activation.start)().await;
            }
        }
    }

    pub(crate) fn effective_mode(&self, registry: &ToolRegistry) -> ToolMode {
        registry.effective_mode_for(self.tools.as_deref())
    }

    pub(crate) fn pin(
        &self,
        registry: &ToolRegistry,
        ctx: &rutis::Ctx,
    ) -> std::result::Result<(Declarations, Adoption), ToolError> {
        let declared = registry.declarations_for(self.tools.as_deref());
        let adopted = self.adopt(
            registry,
            ctx,
            declared.tools.clone(),
            declared.sources.clone(),
        )?;
        Ok((declared, adopted))
    }

    pub(crate) fn adopt(
        &self,
        registry: &ToolRegistry,
        ctx: &rutis::Ctx,
        tools: Vec<ToolDefinition>,
        sources: Vec<ToolSourceVersion>,
    ) -> std::result::Result<Adoption, ToolError> {
        registry.adopt_for(ctx, tools, sources, self.tools.as_deref())
    }

    pub(crate) fn draft(&self) -> EventDraft {
        draft("adopted", self)
    }
}

async fn rebuild(registry: &ToolRegistry, timeline: &Timeline, through: u64) -> Result<Mount> {
    let root = timeline.branch_id() == ROOT_BRANCH_ID;
    let mut keys = vec!["host-config/adopted".into(), "host-config/created".into()];
    if root {
        keys.push("host-config/updated".into());
    }
    let mut mount = Mount {
        version: 0,
        separated: false,
        tools: registry.config.tools.clone(),
        skills: registry.config.skills.clone(),
    };
    if through != 0 || !timeline.ancestors().is_empty() {
        let reply = timeline
            .query(TimelineQuery {
                scope: TimelineQueryScope::Chain,
                from: None,
                through: Some(through),
                include_publishing: root,
                query: QuerySpec {
                    filter: Some(QueryFilter::In {
                        value: QueryOperand::Field {
                            path: "kind".into(),
                        },
                        values: keys.iter().map(|key: &String| key.clone().into()).collect(),
                    }),
                    select: QuerySelect::Fields {
                        fields: vec!["position.sequence".into(), "data".into()],
                    },
                    group_by: vec!["kind".into()],
                    pick: Some(QueryPick::Last),
                    order_by: vec![QueryOrder {
                        key: QueryOrderKey::Position,
                        direction: TimelineQueryDirection::Ascending,
                    }],
                },
                page: Some(QueryPage {
                    limit: NonZeroU64::new(3).unwrap(),
                    after: None,
                }),
            })
            .await?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!()
        };
        for row in rows {
            let [QueryValue::Value { value: key }] = row.group.as_slice() else {
                unreachable!()
            };
            let [
                QueryValue::Value { value: sequence },
                QueryValue::Value { value: data },
            ]: [QueryValue; 2] = row.values.try_into().expect("host configuration fields")
            else {
                unreachable!()
            };
            let key = key.as_str().expect("event kind");
            let sequence = sequence.as_u64().expect("event sequence");
            if root && sequence > timeline.sequence() {
                timeline
                    .published(sequence)
                    .await
                    .map_err(AgentError::from)?;
            }
            if key == "host-config/adopted" {
                mount = decode(key, data)?;
            } else {
                if key == "host-config/created" {
                    mount.separated = true;
                }
                if !root {
                    continue;
                }
                registry.host_config.lock().unwrap().consume(
                    &registry.config,
                    &registry.session_id,
                    key,
                    sequence,
                    data,
                )?;
            }
        }
    }
    Ok(mount)
}

pub(crate) async fn restore(
    ctx: &rutis::Ctx,
    registry: &Arc<ToolRegistry>,
    timeline: &Timeline,
    dispatcher: &Dispatcher,
) -> Result<Mount> {
    if timeline.branch_id() != ROOT_BRANCH_ID {
        return rebuild(registry, timeline, timeline.sequence()).await;
    }
    let generation = ctx.cancellation_token();
    let mount = Arc::new(Mutex::new(None));
    let initial = mount.clone();
    let restore = registry.clone();
    let timeline = timeline.clone();
    let live = registry.clone();
    dispatcher
        .consume(
            ctx,
            "HostConfig".into(),
            ["host-config/created", "host-config/updated"]
                .map(String::from)
                .to_vec(),
            Arc::new(move || {
                let registry = restore.clone();
                let initial = initial.clone();
                let timeline = timeline.clone();
                Box::pin(async move {
                    let through = timeline.committed();
                    let restored = rebuild(&registry, &timeline, through).await?;
                    #[cfg(feature = "testing")]
                    crate::prompt::testing::host_restore(
                        &registry.session_id,
                        &timeline.branch_id(),
                    )
                    .await;
                    *initial.lock().unwrap() = Some(restored);
                    Ok(through)
                })
            }),
            Arc::new(move |event| {
                let EventKind::Extension(extension) = &event.kind else {
                    unreachable!()
                };
                #[cfg(feature = "testing")]
                if extension.key() == "host-config/updated" {
                    crate::prompt::testing::sync_inherited_read(
                        &live.session_id,
                        "root-publication-before-consume",
                    );
                }
                let (result, notify, propagate) = {
                    let mut state = live.host_config.lock().unwrap();
                    let order = state.instruction_order.clone();
                    let _order = match order.try_write() {
                        Ok(guard) => guard,
                        Err(TryLockError::WouldBlock) => {
                            #[cfg(feature = "testing")]
                            crate::prompt::testing::host_order_blocked(&live.session_id);
                            order.write().unwrap()
                        }
                        Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
                    };
                    let before = state.published.as_ref().map_or_else(
                        || live.config.tools.clone(),
                        |snapshot| snapshot.effective_tools(&live.config),
                    );
                    let result = state.consume(
                        &live.config,
                        &live.session_id,
                        extension.key(),
                        event.sequence,
                        extension.data().clone(),
                    );
                    let after = state.published.as_ref().map_or_else(
                        || live.config.tools.clone(),
                        |snapshot| snapshot.effective_tools(&live.config),
                    );
                    let propagate = state.inheritance.clone().map(|inheritance| {
                        (
                            inheritance,
                            state.published_seed(&live.config, &live.session_id),
                        )
                    });
                    (
                        result,
                        extension.key() == "host-config/updated" && before != after,
                        propagate,
                    )
                };
                if result.is_ok() {
                    if let Some((inheritance, seed)) = propagate {
                        inheritance.propagate(&live.session_id, seed);
                    }
                    if notify {
                        live.mode_changes.send_replace(live.mode());
                    }
                }
                Box::pin(async move { result })
            }),
        )
        .await?;
    let inheritance = registry.host_config.lock().unwrap().inheritance.clone();
    if let Some(inheritance) = inheritance {
        let seed = {
            let state = registry.host_config.lock().unwrap();
            state.published_seed(&registry.config, &registry.session_id)
        };
        inheritance.propagate(&registry.session_id, seed);
    }
    {
        let mut state = registry.host_config.lock().unwrap();
        state.sync_inherited(&registry.config, &registry.session_id, "restore");
        state.last_generation = Some(generation);
    }
    Ok(mount
        .lock()
        .unwrap()
        .take()
        .expect("host configuration rebuilt"))
}

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("host configuration version conflict, current version is {current}")]
    Conflict { current: u64 },
    #[error(transparent)]
    Runtime(#[from] AgentError),
}

pub type HostConfigView = (Snapshot, InstructionSources);

impl Shared {
    fn published_snapshot(&self, config: &SessionConfig) -> Result<Snapshot> {
        match &self.published {
            Some(snapshot) => Ok((**snapshot).clone()),
            None => Snapshot::initial(config, None),
        }
    }
}

pub fn get_view(session: &Session) -> Result<HostConfigView> {
    let registry = session.session_service::<ToolRegistry>()?;
    if let Some(error) = session.failure() {
        return Err(error);
    }
    if session.is_closing() || session.is_unloading() || registry.closed.is_cancelled() {
        return Err(AgentError::Closed(session.id().into()));
    }
    let state = registry.host_config.lock().unwrap();
    state.active_generation()?;
    let snapshot = state.published_snapshot(&registry.config)?;
    let instructions = state.published_instructions(
        &registry.config,
        inherited_modes(&state, &registry.session_id),
    );
    Ok((snapshot, instructions))
}

pub fn get(session: &Session) -> Result<Snapshot> {
    Ok(get_view(session)?.0)
}

pub(crate) fn committed_skills(registry: &ToolRegistry) -> Result<Option<Arc<[String]>>> {
    let state = registry.host_config.lock().unwrap();
    state.active_generation()?;
    Ok(match state.current() {
        Some(snapshot) => snapshot.effective_skills(&registry.config).map(Arc::from),
        None => registry.config.skills.clone().map(Arc::from),
    })
}

fn skills_instructions(session: &Session) -> Result<Option<String>> {
    let root = session.line(ROOT_BRANCH_ID)?;
    if let Some(prompt) = root.get::<PromptSnapshot>()
        && let Some(entry) = crate::prompt::branch_entry(&prompt, INSTRUCTIONS_SOURCE)
        && !entry.body.trim().is_empty()
    {
        return Ok(Some(entry.body.clone()));
    }
    let prompt = root.service::<crate::prompt::Prompt>()?;
    Ok(crate::prompt::skill_instructions_text(&prompt)?.filter(|text| !text.trim().is_empty()))
}

pub fn instruction_seed(session: &Session) -> Result<InheritanceSeed> {
    let registry = session.session_service::<ToolRegistry>()?;
    let state = registry.host_config.lock().unwrap();
    state.active_generation()?;
    Ok(state.published_seed(&registry.config, &registry.session_id))
}

pub(crate) fn settled_instructions(registry: &ToolRegistry) -> Option<SettledInstructions> {
    let state = registry.host_config.lock().unwrap();
    state.published.as_ref()?;
    let inherited = state.sync_inherited(&registry.config, &registry.session_id, "settled");
    let modes = state.published_instructions(&registry.config, inherited.modes);
    Some(SettledInstructions {
        modes: [modes.project_instructions, modes.user_instructions],
        own_generations: state.published_generations(),
        inherited_generations: inherited.generations,
    })
}

fn ensure_open(session: &Session, root: &Line, registry: &ToolRegistry) -> Result<()> {
    if let Some(error) = session.failure() {
        return Err(error);
    }
    if root.is_closing()
        || session.is_closing()
        || session.is_unloading()
        || registry.closed.is_cancelled()
    {
        return Err(AgentError::Closed(session.id().into()));
    }
    Ok(())
}

pub async fn update(
    session: &Session,
    current: Snapshot,
    expected: u64,
    patch: Patch,
) -> std::result::Result<Snapshot, UpdateError> {
    Ok(update_view(session, current, expected, patch).await?.0)
}

pub async fn update_view(
    session: &Session,
    current: Snapshot,
    expected: u64,
    patch: Patch,
) -> std::result::Result<(Snapshot, InstructionSources), UpdateError> {
    let root = session.line(ROOT_BRANCH_ID)?;
    let registry = session.session_service::<ToolRegistry>()?;
    ensure_open(session, &root, &registry)?;
    if let Some(tools) = &patch.tools {
        let mut seen = std::collections::HashSet::new();
        for name in tools {
            if name.trim().is_empty() || !seen.insert(name) {
                return Err(AgentError::InvalidInput(
                    "tool names must be nonempty and distinct".into(),
                )
                .into());
            }
        }
    }
    let skills_only = patch.tools.is_none()
        && patch.append_system_prompt.is_none()
        && patch.project_instructions.is_none()
        && patch.user_instructions.is_none();
    let stored_instructions = (patch.skills.is_some()
        && current.settings.skills_instructions.is_none()
        && current
            .effective_skills(&registry.config)
            .is_some_and(<[String]>::is_empty)
            != patch.skills.as_deref().is_some_and(<[String]>::is_empty))
    .then(|| skills_instructions(session))
    .transpose()?
    .flatten();
    if patch.append_system_prompt.is_some() && current.creation.is_none() {
        return Err(AgentError::InvalidInput(
            "cannot verify the original appended prompt, update tools separately".into(),
        )
        .into());
    }
    let generation = registry.host_config.lock().unwrap().active_generation()?;
    let (snapshot, instructions, written) = commit(
        session,
        &root,
        &registry,
        generation,
        Some(expected),
        |latest, state| {
            if latest.version != current.version {
                return Err(UpdateError::Conflict {
                    current: latest.version,
                });
            }
            let mut next = current.clone();
            if let Some(names) = &patch.tools {
                next.settings.tools = Some(names.clone());
            }
            if let Some(names) = &patch.skills {
                next.settings.skills = Some(names.clone());
            }
            if let Some(text) = &stored_instructions {
                next.settings.skills_instructions = Some(text.clone());
            }
            if let Some(text) = &patch.append_system_prompt {
                next.settings.append_system_prompt = Some(text.clone());
            }
            let inherited = inherited_modes(state, session.id());
            let own = current.effective_instructions(&registry.config);
            for (source, requested) in [
                (InstructionSource::Project, patch.project_instructions),
                (InstructionSource::User, patch.user_instructions),
            ] {
                let Some(mode) = requested else {
                    continue;
                };
                if mode == InstructionMode::Auto && source.mode(inherited) == InstructionMode::Off {
                    return Err(AgentError::InvalidInput(format!(
                        "{} is disabled by the parent Session and cannot be re-enabled on a member",
                        source.field()
                    ))
                    .into());
                }
                if mode != source.mode(own) {
                    *next.settings.instruction_mut(source) = Some(mode);
                    next.settings.advance_generation(source);
                }
            }
            if next.settings == current.settings {
                return Ok(None);
            }
            next.settings.origin = if skills_only && current.settings.origin != Origin::Update {
                Origin::Text
            } else {
                Origin::Update
            };
            Ok(Some(next))
        },
    )
    .await?;
    Ok((if written { snapshot } else { current }, instructions))
}

async fn commit(
    session: &Session,
    root: &Line,
    registry: &ToolRegistry,
    generation: CancellationToken,
    expected: Option<u64>,
    next: impl Fn(&Snapshot, &Shared) -> std::result::Result<Option<Snapshot>, UpdateError>,
) -> std::result::Result<(Snapshot, InstructionSources, bool), UpdateError> {
    let consumed = |sequence| {
        let generation = &generation;
        async move {
            tokio::select! {
                biased;
                _ = generation.cancelled() => return Err(reloading()),
                result = root.reached(sequence) => result.map_err(AgentError::from)?,
            };
            if generation.is_cancelled()
                || registry
                    .host_config
                    .lock()
                    .unwrap()
                    .published
                    .as_ref()
                    .is_none_or(|snapshot| snapshot.version < sequence)
            {
                return Err(reloading());
            }
            Ok(())
        }
    };
    loop {
        let (wait, committed, unchanged) = {
            let mut state = registry.host_config.lock().unwrap();
            ensure_open(session, root, registry)?;
            if generation.is_cancelled() {
                return Err(reloading().into());
            }
            if let Some((_, pending)) = &state.pending {
                (pending.version, None, None)
            } else {
                let version = state.published.as_ref().map_or(0, |v| v.version);
                if expected.is_some_and(|expected| expected != version) {
                    return Err(UpdateError::Conflict { current: version });
                }
                let current = match state.current() {
                    Some(snapshot) => (*snapshot).clone(),
                    None => Snapshot::initial(&registry.config, None)?,
                };
                if let Some(mut next) = next(&current, &state)? {
                    let order = state.instruction_order.clone();
                    let _order = match order.try_write() {
                        Ok(guard) => guard,
                        Err(TryLockError::WouldBlock) => {
                            #[cfg(feature = "testing")]
                            crate::prompt::testing::host_order_blocked(&registry.session_id);
                            order.write().unwrap()
                        }
                        Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
                    };
                    let event = root.timeline().append(draft("updated", &next))?;
                    next.version = event.sequence;
                    state.pending = Some((root.timeline().clone(), Arc::new(next.clone())));
                    state.sync_inherited(&registry.config, &registry.session_id, "commit");
                    (event.sequence, Some(next), None)
                } else {
                    let instructions = union_off(
                        current.effective_instructions(&registry.config),
                        inherited_modes(&state, &registry.session_id),
                    );
                    let wait = state
                        .published
                        .as_ref()
                        .map_or(0, |snapshot| snapshot.version);
                    (wait, None, Some((current, instructions)))
                }
            }
        };
        if wait > 0 {
            consumed(wait).await?;
        }
        if let Some((current, instructions)) = unchanged {
            return Ok((current, instructions, false));
        }
        if let Some(next) = committed {
            ensure_open(session, root, registry)?;
            let state = registry.host_config.lock().unwrap();
            let instructions = union_off(
                next.effective_instructions(&registry.config),
                inherited_modes(&state, &registry.session_id),
            );
            return Ok((next, instructions, true));
        }
    }
}

pub struct BasePromptText {
    pub version: String,
    pub adopted_version: Option<String>,
}

impl BasePromptText {
    fn current(&self) -> bool {
        self.adopted_version.as_deref() == Some(self.version.as_str())
    }
}

pub struct BasePromptState {
    pub base: BasePromptText,
    pub skills: Option<BasePromptText>,
}

#[derive(Debug, thiserror::Error)]
pub enum BasePromptError {
    #[error(transparent)]
    Runtime(#[from] AgentError),
    #[error("prompt settings could not be read: {message}")]
    Settings { message: String },
}

impl From<UpdateError> for BasePromptError {
    fn from(error: UpdateError) -> Self {
        match error {
            UpdateError::Runtime(error) => Self::Runtime(error),
            UpdateError::Conflict { current } => Self::Runtime(AgentError::InvalidInput(format!(
                "base prompt refresh conflict, current version is {current}"
            ))),
        }
    }
}

type BranchAdoptions = Vec<Option<String>>;

#[derive(PartialEq, Eq)]
struct BranchState {
    lines: Vec<(String, BranchDirectoryState)>,
    open: Vec<(String, Option<PromptReference>)>,
}

struct BranchScan {
    state: BranchState,
    prompts: Vec<PromptSnapshot>,
}
fn branch_prompts(session: &Session) -> Result<BranchScan> {
    let tree = session.session_service::<crate::timeline_tree::TimelineTree>()?;
    let mut state = BranchState {
        lines: Vec::new(),
        open: Vec::new(),
    };
    let mut prompts = Vec::new();
    for entry in tree.directory().lines {
        state.lines.push((entry.info.id.clone(), entry.state));
        if entry.state != BranchDirectoryState::Open {
            continue;
        }
        let line = match session.line(&entry.info.id) {
            Ok(line) => line,
            Err(error) if entry.info.id == ROOT_BRANCH_ID => return Err(error),
            Err(_) => continue,
        };
        let Some(snapshot) = line.get::<PromptSnapshot>() else {
            if entry.info.id != ROOT_BRANCH_ID && (line.is_closing() || line.ended()) {
                continue;
            }
            return Err(reloading());
        };
        state.open.push((entry.info.id, snapshot.revision.clone()));
        prompts.push(snapshot);
    }
    Ok(BranchScan { state, prompts })
}

fn branch_adoptions(branches: &[PromptSnapshot], source: &str) -> BranchAdoptions {
    branches
        .iter()
        .map(|prompts| {
            crate::prompt::branch_entry(prompts, source).map(|entry| sha256_version(&entry.body))
        })
        .collect()
}

fn ensure_same_generation(
    session: &Session,
    root: &Line,
    registry: &ToolRegistry,
    generation: &CancellationToken,
) -> Result<()> {
    if generation.is_cancelled() {
        return Err(reloading());
    }
    ensure_open(session, root, registry)
}

async fn stable_prompt_inputs(
    session: &Session,
    registry: &ToolRegistry,
) -> std::result::Result<
    Option<(
        prompt_sources::ResolvedBasePrompts,
        Snapshot,
        Vec<PromptSnapshot>,
        Line,
        CancellationToken,
    )>,
    BasePromptError,
> {
    let root = session.line(ROOT_BRANCH_ID)?;
    let generation = registry.host_config.lock().unwrap().active_generation()?;
    let (settings, _, _) = commit(
        session,
        &root,
        registry,
        generation.clone(),
        None,
        |_, _| Ok(None),
    )
    .await?;
    let no_skills = settings
        .effective_skills(session.config())
        .is_some_and(<[String]>::is_empty);
    if settings.settings.base_prompt.is_some()
        && (settings.settings.skills_instructions.is_some() || no_skills)
    {
        let Some(resolved) = prompt_sources::resolve_base_prompts(session).await? else {
            ensure_same_generation(session, &root, registry, &generation)?;
            return Ok(None);
        };
        ensure_same_generation(session, &root, registry, &generation)?;
        return Ok(Some((resolved, settings, Vec::new(), root, generation)));
    }
    let mut before = branch_prompts(session)?;
    loop {
        let Some(resolved) = prompt_sources::resolve_base_prompts(session).await? else {
            ensure_same_generation(session, &root, registry, &generation)?;
            return Ok(None);
        };
        let after = branch_prompts(session)?;
        if before.state == after.state {
            ensure_same_generation(session, &root, registry, &generation)?;
            return Ok(Some((resolved, settings, after.prompts, root, generation)));
        }
        before = after;
    }
}

fn prompt_text(text: &str, adopted: Option<&String>, branches: &BranchAdoptions) -> BasePromptText {
    let version = sha256_version(text);
    let adopted_version = if let Some(adopted) = adopted {
        Some(sha256_version(adopted))
    } else if branches.iter().any(|branch| branch.is_none()) {
        None
    } else {
        branches
            .iter()
            .flatten()
            .find(|branch| *branch != &version)
            .cloned()
            .or_else(|| Some(version.clone()))
    };
    BasePromptText {
        version,
        adopted_version,
    }
}

fn base_prompt_state(
    settings: &Snapshot,
    resolved: &prompt_sources::ResolvedBasePrompts,
    base: &BranchAdoptions,
    skills: &BranchAdoptions,
    no_skills: bool,
) -> BasePromptState {
    BasePromptState {
        base: prompt_text(&resolved.base, settings.settings.base_prompt.as_ref(), base),
        skills: if no_skills {
            None
        } else {
            resolved.skills.as_ref().map(|text| {
                prompt_text(text, settings.settings.skills_instructions.as_ref(), skills)
            })
        },
    }
}

pub async fn base_prompt_get(
    session: &Session,
) -> std::result::Result<Option<BasePromptState>, BasePromptError> {
    let registry = session.session_service::<ToolRegistry>()?;
    let refresh = registry
        .host_config
        .lock()
        .unwrap()
        .base_prompt_refresh
        .clone();
    let _refresh = refresh.lock().await;
    let Some((resolved, settings, branches, _, _)) =
        stable_prompt_inputs(session, &registry).await?
    else {
        return Ok(None);
    };
    let base = branch_adoptions(&branches, BASE);
    let skills = branch_adoptions(&branches, INSTRUCTIONS_SOURCE);
    let no_skills = settings
        .effective_skills(session.config())
        .is_some_and(<[String]>::is_empty);
    Ok(Some(base_prompt_state(
        &settings, &resolved, &base, &skills, no_skills,
    )))
}

pub async fn base_prompt_refresh(
    session: &Session,
) -> std::result::Result<Option<(bool, BasePromptState)>, BasePromptError> {
    let registry = session.session_service::<ToolRegistry>()?;
    let refresh = registry
        .host_config
        .lock()
        .unwrap()
        .base_prompt_refresh
        .clone();
    let _refresh = refresh.lock().await;
    loop {
        let Some((resolved, settings, branches, root, generation)) =
            stable_prompt_inputs(session, &registry).await?
        else {
            return Ok(None);
        };
        let sampled_empty = settings
            .effective_skills(session.config())
            .is_some_and(<[String]>::is_empty);
        let base = branch_adoptions(&branches, BASE);
        let skills = branch_adoptions(&branches, INSTRUCTIONS_SOURCE);
        let (committed, _, written) =
            commit(session, &root, &registry, generation, None, |latest, _| {
                let latest_empty = latest
                    .effective_skills(session.config())
                    .is_some_and(<[String]>::is_empty);
                if latest_empty != sampled_empty {
                    return Ok(None);
                }
                let state = base_prompt_state(latest, &resolved, &base, &skills, latest_empty);
                let changed = !state.base.current()
                    || state
                        .skills
                        .as_ref()
                        .is_some_and(|skills| !skills.current());
                if !changed {
                    return Ok(None);
                }
                let mut next = latest.clone();
                next.settings.origin = if latest.settings.origin == Origin::Update {
                    Origin::Update
                } else {
                    Origin::Text
                };
                next.settings.base_prompt = Some(resolved.base.clone());
                if resolved.skills.is_some() && !latest_empty {
                    next.settings.skills_instructions = resolved.skills.clone();
                }
                Ok(Some(next))
            })
            .await?;
        let committed_empty = committed
            .effective_skills(session.config())
            .is_some_and(<[String]>::is_empty);
        if !written && committed_empty != sampled_empty {
            continue;
        }
        let state = base_prompt_state(&committed, &resolved, &base, &skills, committed_empty);
        return Ok(Some((written, state)));
    }
}
