use crate::{
    context::policy::check_cancel,
    host::{HostError, HostFuture},
    timeline_tree::TimelineTree,
};
use dim_agent_runtime::{
    AgentError, QueryEvent, QueryFilter, QueryOperand, QueryOrder, QueryOrderKey, QueryOutput,
    QueryPage, QuerySelect, QuerySpec, StoredBranch, TimelineKey, TimelineQuery,
    TimelineQueryDirection, TimelineQueryReply, TimelineQueryScope, TimelineReadScope,
    TimelineReadSegment, TimelineStore,
};
use dim_agent_types::*;
use jiff::Timestamp;
use serde_json::{Value, json};
#[cfg(feature = "testing")]
use std::collections::HashSet;
use std::{collections::HashMap, sync::Arc};
use tokio_util::sync::CancellationToken;

pub mod recall;
mod search;

const PAGE_ENTRIES: usize = 20;
const PAGE_CHARACTERS: usize = 8_000;
const PART_MAX_CHARS: usize = 120;
const ABOUT_MAX_CHARS: usize = 200;
const PAGE_EVENTS: usize = 128;

pub fn query_properties() -> JsonObject {
    let Value::Object(properties) = json!({
        "about": {
            "type": "string",
            "minLength": 1,
            "maxLength": ABOUT_MAX_CHARS,
            "description": "Words to look for; all must appear, in any order, ignoring case."
        },
        "tool": {
            "type": "string",
            "minLength": 1,
            "description": "Only calls to this tool."
        },
        "before": {"type": "string", "description": "A line's id; show what came before it."},
        "open": {"type": "string", "description": "A line's id; show it in full."},
        "offset": {
            "type": "integer",
            "minimum": 0,
            "description": "With open: continue from here, a line of a turn or a character of one thing."
        }
    }) else {
        unreachable!("an object literal")
    };
    properties
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Person {
    Second,
    Third,
}

impl Person {
    fn called(self) -> &'static str {
        match self {
            Self::Second => "you called",
            Self::Third => "called",
        }
    }
    fn started_calling(self) -> &'static str {
        match self {
            Self::Second => "you started calling",
            Self::Third => "started calling",
        }
    }
    fn working(self) -> &'static str {
        match self {
            Self::Second => "(while you were working)",
            Self::Third => "(while working)",
        }
    }
    fn current_version(self) -> &'static str {
        match self {
            Self::Second => " (current version in your context)",
            Self::Third => " (current version)",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NarrativeBranch {
    pub head: u64,
    pub chain: Vec<String>,
    pub replace: bool,
}

pub trait NarrativeSource: Send + Sync {
    fn branch<'a>(&'a self, branch_id: &'a str) -> HostFuture<'a, NarrativeBranch>;
    fn read<'a>(
        &'a self,
        branch_id: &'a str,
        query: TimelineQuery,
    ) -> HostFuture<'a, TimelineQueryReply>;
}

impl NarrativeSource for TimelineTree {
    fn branch<'a>(&'a self, branch_id: &'a str) -> HostFuture<'a, NarrativeBranch> {
        Box::pin(async move {
            let first = self
                .line(branch_id.to_owned())
                .map_err(HostError::from_agent)?;
            let head = first.head;
            let mut chain = vec![branch_id.to_owned()];
            let mut parent = first.info.parent;
            while let Some(next) = parent {
                let line = self.line(next.clone()).map_err(HostError::from_agent)?;
                chain.push(next);
                parent = line.info.parent;
            }
            chain.reverse();
            Ok(NarrativeBranch {
                head,
                chain,
                replace: first.info.replace,
            })
        })
    }

    fn read<'a>(
        &'a self,
        branch_id: &'a str,
        query: TimelineQuery,
    ) -> HostFuture<'a, TimelineQueryReply> {
        let branch_id = branch_id.to_owned();
        Box::pin(async move {
            TimelineTree::read(self, branch_id, query)
                .await
                .map_err(HostError::from_agent)
        })
    }
}

pub struct StoredNarrativeSource {
    store: Arc<dyn TimelineStore>,
    session_id: String,
    branches: HashMap<String, StoredBranch>,
}

impl StoredNarrativeSource {
    pub async fn load(
        store: Arc<dyn TimelineStore>,
        session_id: String,
        cancel: &CancellationToken,
    ) -> Result<Self, HostError> {
        let rows = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(HostError::Cancelled("narrative".into())),
            rows = store.branches(&session_id) => rows.map_err(HostError::from_agent)?,
        };
        let branches = rows
            .into_iter()
            .map(|branch| (branch.info.id.clone(), branch))
            .collect();
        Ok(Self {
            store,
            session_id,
            branches,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.branches.is_empty()
    }

    fn stored_scope(&self, branch: &str, from: u64, through: u64) -> TimelineReadScope {
        TimelineReadScope {
            key: TimelineKey {
                session_id: self.session_id.clone(),
                branch_id: branch.into(),
            },
            through,
            segments: vec![TimelineReadSegment {
                branch_id: branch.into(),
                from,
                through,
                stored_through: through,
                tail: vec![],
            }],
        }
    }
}

impl NarrativeSource for StoredNarrativeSource {
    fn branch<'a>(&'a self, branch_id: &'a str) -> HostFuture<'a, NarrativeBranch> {
        Box::pin(async move {
            let first = self.branches.get(branch_id).ok_or_else(|| {
                HostError::from_agent(AgentError::UnknownBranch(branch_id.into()))
            })?;
            let head = first.sequence;
            let parent = first.info.parent.clone();
            let mut chain = vec![branch_id.to_owned()];
            let mut ancestor = parent.as_deref();
            while let Some(next) = ancestor {
                if chain.len() > self.branches.len() {
                    return Err(HostError::from_agent(AgentError::Storage(
                        "stored branch lineage contains a cycle".into(),
                    )));
                }
                let found = self
                    .branches
                    .get(next)
                    .ok_or_else(|| HostError::from_agent(AgentError::UnknownBranch(next.into())))?;
                chain.push(next.to_owned());
                ancestor = found.info.parent.as_deref();
            }
            chain.reverse();
            let replace = match (parent.as_deref(), first.info.create_anchor) {
                (Some(parent), Some(anchor)) => crate::timeline_tree::creation_at(
                    self.store.as_ref(),
                    self.stored_scope(parent, anchor, anchor),
                    branch_id,
                )
                .await
                .map_err(HostError::from_agent)?
                .is_some_and(|creation| creation.replaces()),
                _ => false,
            };
            Ok(NarrativeBranch {
                head,
                chain,
                replace,
            })
        })
    }

    fn read<'a>(
        &'a self,
        branch_id: &'a str,
        query: TimelineQuery,
    ) -> HostFuture<'a, TimelineQueryReply> {
        Box::pin(async move {
            let stored = self.branches.get(branch_id).ok_or_else(|| {
                HostError::from_agent(AgentError::UnknownBranch(branch_id.into()))
            })?;
            query
                .query
                .validate(query.page.as_ref())
                .map_err(HostError::from_agent)?;
            if query.through.is_none()
                && query.page.as_ref().is_some_and(|page| page.after.is_some())
            {
                return Err(HostError::from_agent(AgentError::InvalidInput(
                    "continued queries require the original through".into(),
                )));
            }
            let through = query.through.unwrap_or(stored.sequence);
            if through > stored.sequence {
                return Err(HostError::from_agent(AgentError::InvalidInput(format!(
                    "future timeline sequence {through}"
                ))));
            }
            let mut scope = self.stored_scope(branch_id, 1, through);
            if query.scope == TimelineQueryScope::Chain {
                let mut info = &stored.info;
                let mut ancestors = Vec::new();
                let mut visited = 0usize;
                while let Some(parent) = &info.parent {
                    visited += 1;
                    if visited > self.branches.len() {
                        return Err(HostError::from_agent(AgentError::Storage(
                            "stored branch lineage contains a cycle".into(),
                        )));
                    }
                    let cut = info.branch_point.unwrap_or(0);
                    if cut > 0 {
                        ancestors.extend(self.stored_scope(parent, 1, cut).segments);
                    }
                    info = &self
                        .branches
                        .get(parent)
                        .ok_or_else(|| {
                            HostError::from_agent(AgentError::UnknownBranch(parent.clone()))
                        })?
                        .info;
                }
                ancestors.reverse();
                ancestors.extend(scope.segments);
                scope.segments = ancestors;
            }
            if let Some(from) = query.from {
                let index = scope
                    .segments
                    .iter()
                    .position(|segment| segment.branch_id == from.branch_id)
                    .ok_or_else(|| {
                        HostError::from_agent(AgentError::InvalidInput(
                            "query start is outside its branch scope".into(),
                        ))
                    })?;
                if from.sequence == 0 || from.sequence > scope.segments[index].through {
                    return Err(HostError::from_agent(AgentError::InvalidInput(
                        "query start is outside its sequence range".into(),
                    )));
                }
                scope.segments.drain(..index);
                scope.segments[0].from = from.sequence;
            }
            let result = self
                .store
                .query(&scope, &query.query, query.page.as_ref())
                .await
                .map_err(HostError::from_agent)?;
            Ok(TimelineQueryReply {
                through,
                result: result.result,
                next: result.next,
            })
        })
    }
}

pub async fn read(
    tree: &TimelineTree,
    branch_id: &str,
    turn: Option<&str>,
    person: Person,
    query: &Query,
    cancel: &CancellationToken,
) -> Result<ToolResult, HostError> {
    read_from(tree, branch_id, turn, person, query, cancel).await
}

pub async fn read_from(
    source: &dyn NarrativeSource,
    branch_id: &str,
    turn: Option<&str>,
    person: Person,
    query: &Query,
    cancel: &CancellationToken,
) -> Result<ToolResult, HostError> {
    let cancelled = || HostError::Cancelled(query.reader.into());
    let branch = tokio::select! {
        _ = cancel.cancelled() => return Err(cancelled()),
        branch = source.branch(branch_id) => branch?,
    };
    if query.open.is_none() && (query.about.is_some() || query.tool.is_some()) {
        return tokio::select! {
            _ = cancel.cancelled() => Err(cancelled()),
            result = search::run(source, branch_id, branch, person, query, cancel) => result,
        };
    }
    if query.open.is_some() {
        return tokio::select! {
            _ = cancel.cancelled() => Err(cancelled()),
            answer = search::open(source, branch_id, branch, person, query, cancel) => answer,
        };
    }
    tokio::select! {
        _ = cancel.cancelled() => Err(cancelled()),
        answer = search::index(
            source,
            branch_id,
            branch,
            turn.unwrap_or_default(),
            person,
            query,
            cancel,
        ) => answer,
    }
}

enum Kind<'a> {
    Input {
        input: &'a InputMessageData,
        live: Vec<bool>,
        working: bool,
    },
    Reply {
        text: String,
        state: ReplyState,
    },
    Call(Box<Call>),
    Interrupt,
    Permission {
        mode: String,
    },
    Compaction {
        current: bool,
    },
    Fork {
        parent: &'a str,
    },
    SessionFork,
}

enum ReplyState {
    Writing,
    Completed,
    CutOff(String),
}

#[derive(Default)]
struct Call {
    name: String,
    input: Option<JsonObject>,
    approval: Option<Approval>,
    result: Option<Outcome>,
    exec: Option<Exec>,
    sub_agent: Option<SubAgent>,
}

enum Approval {
    Denied(Option<String>),
    Cancelled(String),
}

struct Outcome {
    time: u64,
    text: String,
    error: bool,
    never_dispatched: bool,
    reloaded: bool,
    effects: Vec<ToolEffect>,
}

struct Exec {
    task: String,
    ended: Option<(u64, ExecStatus, String)>,
}

struct SubAgent {
    agent: String,
    outcome: CollaborationOutcome,
    text: String,
}

struct Thing<'a> {
    origin: usize,
    anchor: usize,
    kind: Kind<'a>,
}

struct Turn<'a> {
    start: usize,
    id: &'a str,
    turn_id: &'a str,
    outcome: Option<OutcomeText>,
}

#[derive(Clone, Copy)]
enum OutcomeText {
    Completed,
    Failed,
    Cancelled,
}

impl OutcomeText {
    fn text(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Clone, Copy)]
enum Entry {
    Turn(usize),
    Thing(usize),
}

struct Line<'a> {
    time: u64,
    id: &'a str,
    text: String,
}

pub struct Query {
    reader: &'static str,
    about: Option<String>,
    tool: Option<String>,
    before: Option<String>,
    open: Option<String>,
    offset: Option<usize>,
}

impl Query {
    pub fn parse(reader: &'static str, input: &JsonObject) -> Result<Self, String> {
        let mut query = Self {
            reader,
            about: None,
            tool: None,
            before: None,
            open: None,
            offset: None,
        };
        let string = |field: &str, value: &Value, limit: Option<usize>| {
            let Some(text) = value.as_str() else {
                return Err(format!("{reader}: {field} must be a string."));
            };
            if text.trim().is_empty() {
                return Err(format!("{reader}: {field} must be a non-empty string."));
            }
            if let Some(limit) = limit
                && text.chars().count() > limit
            {
                return Err(format!(
                    "{reader}: {field} must be at most {limit} characters."
                ));
            }
            Ok(text.to_owned())
        };
        for (field, value) in input {
            match field.as_str() {
                "about" => query.about = Some(string(field, value, Some(ABOUT_MAX_CHARS))?),
                "tool" => query.tool = Some(string(field, value, None)?),
                "before" => query.before = Some(string(field, value, None)?),
                "open" => query.open = Some(string(field, value, None)?),
                "offset" => {
                    let Some(offset) = value.as_u64() else {
                        return Err(format!("{reader}: offset must be a non-negative integer."));
                    };
                    query.offset = Some(usize::try_from(offset).unwrap_or(usize::MAX));
                }
                _ => {
                    return Err(format!(
                        "{reader}: {} must be a known argument.",
                        part(field)
                    ));
                }
            }
        }
        if query.open.is_some()
            && (query.about.is_some() || query.tool.is_some() || query.before.is_some())
        {
            return Err(format!(
                "{reader}: open shows one turn or thing; drop about, tool and before."
            ));
        }
        if query.offset.is_some() && query.open.is_none() {
            return Err(format!("{reader}: offset needs open."));
        }
        Ok(query)
    }

    fn words(&self) -> Vec<String> {
        self.about
            .as_deref()
            .map(|about| about.split_whitespace().map(str::to_lowercase).collect())
            .unwrap_or_default()
    }

    fn tool_lower(&self) -> Option<String> {
        self.tool.as_deref().map(str::to_lowercase)
    }
}

struct Narrative<'a> {
    events: &'a [Arc<AgentEvent>],
    things: Vec<Thing<'a>>,
    owners: Vec<Option<usize>>,
    turns: Vec<Turn<'a>>,
    top: Vec<Entry>,
    ids: HashMap<&'a str, Entry>,
    told: Told<'a>,
    own_start: usize,
    floor: usize,
    person: Person,
    replace: bool,
}

#[cfg(feature = "testing")]
type Told<'a> = HashSet<&'a str>;
#[cfg(not(feature = "testing"))]
type Told<'a> = std::marker::PhantomData<&'a ()>;

fn tell<'a>(told: &mut Told<'a>, id: &'a str) {
    #[cfg(feature = "testing")]
    told.insert(id);
    #[cfg(not(feature = "testing"))]
    let _ = (told, id);
}

impl<'a> Narrative<'a> {
    #[cfg(feature = "testing")]
    fn new(events: &'a [Arc<AgentEvent>]) -> Self {
        Self::fold(events, 0, events.len(), Person::Second, false)
    }

    fn fold(
        events: &'a [Arc<AgentEvent>],
        floor: usize,
        own_start: usize,
        person: Person,
        replace: bool,
    ) -> Self {
        let own_start = events
            .iter()
            .rposition(|event| matches!(event.kind, EventKind::BranchStart(_)))
            .unwrap_or(own_start);
        let last_block = last_blocks(events);
        let mut things: Vec<Thing<'a>> = Vec::new();
        let mut owners: Vec<Option<usize>> = Vec::new();
        let mut turns: Vec<Turn<'a>> = Vec::new();
        let mut told = Told::default();
        let mut open_turn: Option<usize> = None;
        let mut working = false;
        let mut turn_interrupted = false;
        let mut inputs: HashMap<&'a str, (usize, &'a InputMessageData)> = HashMap::new();
        let mut replies: HashMap<&'a str, usize> = HashMap::new();
        let mut calls: HashMap<(&'a str, &'a str), usize> = HashMap::new();
        let mut approvals: HashMap<&'a str, (usize, bool)> = HashMap::new();
        let mut tasks: HashMap<&'a str, usize> = HashMap::new();
        let mut collaborations: HashMap<&'a str, usize> = HashMap::new();
        let mut summary = None;

        for (index, event) in events.iter().enumerate() {
            let id = event.id.as_str();
            let mut joined = false;
            match &event.kind {
                EventKind::InputMessage(data) => {
                    inputs.insert(id, (index, data));
                }
                EventKind::InputConsumed(data) => {
                    if let Some((origin, input)) = inputs.get(data.input_id.as_str()) {
                        joined = true;
                        things.push(Thing {
                            origin: *origin,
                            anchor: index,
                            kind: Kind::Input {
                                input,
                                live: live_blocks(input, *origin, &last_block),
                                working,
                            },
                        });
                        owners.push(open_turn);
                        tell(&mut told, id);
                    }
                }
                EventKind::TurnStart(data) => {
                    turns.push(Turn {
                        start: index,
                        id,
                        turn_id: data.turn_id.as_str(),
                        outcome: None,
                    });
                    open_turn = Some(turns.len() - 1);
                    working = false;
                    turn_interrupted = false;
                }
                EventKind::TurnEnd(data) => {
                    if let Some(position) = turns
                        .iter()
                        .position(|turn| turn.turn_id == data.turn_id && turn.outcome.is_none())
                    {
                        turns[position].outcome = Some(match &data.outcome {
                            TurnOutcome::Completed { .. } => OutcomeText::Completed,
                            TurnOutcome::Failed { .. } => OutcomeText::Failed,
                            TurnOutcome::Cancelled { .. } => OutcomeText::Cancelled,
                        });
                        if open_turn == Some(position) {
                            open_turn = None;
                            turn_interrupted = false;
                        }
                    }
                }
                EventKind::ModelStart(data) => {
                    working = true;
                    replies.insert(data.request_id.as_str(), things.len());
                    things.push(Thing {
                        origin: index,
                        anchor: index,
                        kind: Kind::Reply {
                            text: String::new(),
                            state: ReplyState::Writing,
                        },
                    });
                    owners.push(open_turn);
                }
                EventKind::Text(data) => {
                    if let Some(thing) = replies
                        .get(data.request_id.as_str())
                        .and_then(|position| things.get_mut(*position))
                        && let Kind::Reply { text, .. } = &mut thing.kind
                    {
                        text.push_str(&data.delta);
                        tell(&mut told, id);
                    }
                }
                EventKind::ModelContent(data) => {
                    if let Some(thing) = replies
                        .get(data.request_id.as_str())
                        .and_then(|position| things.get_mut(*position))
                        && let Kind::Reply { text, .. } = &mut thing.kind
                    {
                        *text = content_text(&data.content);
                        tell(&mut told, id);
                    }
                }
                EventKind::ModelOutputEnd(data) => {
                    if let Some(thing) = replies
                        .get(data.request_id.as_str())
                        .and_then(|position| things.get_mut(*position))
                        && let Kind::Reply { state, .. } = &mut thing.kind
                    {
                        *state = match &data.outcome {
                            ModelOutputOutcome::Completed { .. } => ReplyState::Completed,
                            ModelOutputOutcome::Failed { error, .. } => {
                                ReplyState::CutOff(format!("failed: {error}"))
                            }
                            ModelOutputOutcome::Cancelled { reason } => {
                                ReplyState::CutOff(format!("cancelled: {reason}"))
                            }
                        };
                        tell(&mut told, id);
                    }
                }
                EventKind::ToolUseStart(data) => {
                    calls.insert(
                        (data.request_id.as_str(), data.call_id.as_str()),
                        things.len(),
                    );
                    things.push(Thing {
                        origin: index,
                        anchor: index,
                        kind: Kind::Call(Box::new(Call {
                            name: data.name.clone(),
                            ..Call::default()
                        })),
                    });
                    owners.push(open_turn);
                }
                EventKind::ToolUse(data) => {
                    if let Some(call) = calls
                        .get(&(data.request_id.as_str(), data.call.id.as_str()))
                        .and_then(|position| call_at(&mut things, *position))
                    {
                        call.input = Some(data.call.input.clone());
                        joined = true;
                    }
                }
                EventKind::ToolResult(data) => {
                    for item in &data.results {
                        let Some(position) = calls
                            .get(&(data.request_id.as_str(), item.call_id.as_str()))
                            .copied()
                        else {
                            continue;
                        };
                        if let Some(call) = call_at(&mut things, position) {
                            call.result = Some(Outcome {
                                time: event.create_at,
                                text: result_text(&item.result),
                                error: item.result.is_error.unwrap_or(false),
                                never_dispatched: data.call_event_id.is_none(),
                                reloaded: {
                                    use crate::workspace_tools::tool_executor;
                                    matches!(
                                        tool_executor::SettlementDisposition::of(
                                            event.tags.as_deref(),
                                            &item.call_id,
                                        ),
                                        Some(tool_executor::SettlementDisposition::Reload)
                                    )
                                },
                                effects: item.result.shortened_effects().unwrap_or_default(),
                            });
                            joined = true;
                        }
                    }
                }
                EventKind::ApprovalRequest(data) => {
                    if let ApprovalSource::Tool {
                        request_id,
                        call_id,
                        ..
                    } = &data.source
                        && let Some(position) =
                            calls.get(&(request_id.as_str(), call_id.as_str())).copied()
                    {
                        approvals.insert(data.approval_id.as_str(), (position, false));
                        joined = true;
                    }
                }
                EventKind::ApprovalRespond(data) => {
                    if let Some((position, responded)) =
                        approvals.get_mut(data.approval_id.as_str())
                    {
                        if !*responded && !turn_interrupted {
                            *responded = true;
                            let position = *position;
                            if let Some(call) = call_at(&mut things, position) {
                                call.approval = match data.decision {
                                    ApprovalDecision::Deny => Some(Approval::Denied(
                                        data.reason
                                            .as_deref()
                                            .map(str::trim)
                                            .filter(|reason| !reason.is_empty())
                                            .map(str::to_owned),
                                    )),
                                    ApprovalDecision::Allow => None,
                                };
                            }
                        }
                        joined = true;
                    }
                }
                EventKind::ApprovalCancelled(data) => {
                    if let Some((position, _)) = approvals.remove(data.approval_id.as_str()) {
                        if let Some(call) = call_at(&mut things, position) {
                            call.approval = Some(Approval::Cancelled(data.reason.clone()));
                        }
                        joined = true;
                    }
                }
                EventKind::ExecStarted(data) => {
                    if let Some(position) = calls
                        .get(&(data.request_id.as_str(), data.call_id.as_str()))
                        .copied()
                    {
                        if let Some(call) = call_at(&mut things, position) {
                            call.exec = Some(Exec {
                                task: data.task_id.clone(),
                                ended: None,
                            });
                        }
                        tasks.insert(data.task_id.as_str(), position);
                        joined = true;
                    }
                }
                EventKind::ExecEnded(data) => {
                    if let Some(position) = tasks.get(data.task_id.as_str()).copied() {
                        if let Some(call) = call_at(&mut things, position)
                            && let Some(exec) = &mut call.exec
                        {
                            exec.ended =
                                Some((event.create_at, data.status, result_text(&data.result)));
                        }
                        joined = true;
                    }
                }
                EventKind::CollaborationRequest(data) => {
                    if let Some(position) = calls
                        .get(&(data.request_id.as_str(), data.call_id.as_str()))
                        .copied()
                    {
                        collaborations.insert(id, position);
                        joined = true;
                    }
                }
                EventKind::CollaborationMessage(data) => {
                    joined = calls.contains_key(&(data.request_id.as_str(), data.call_id.as_str()));
                }
                EventKind::CollaborationResult(data) => {
                    if let Some(position) =
                        collaborations.get(data.request_event_id.as_str()).copied()
                    {
                        if let Some(call) = call_at(&mut things, position) {
                            call.sub_agent = Some(SubAgent {
                                agent: data.agent_id.clone(),
                                outcome: data.outcome.clone(),
                                text: data.text.clone(),
                            });
                        }
                        joined = true;
                    }
                }
                EventKind::BranchCreate(data) => {
                    if let BranchSource::Tool {
                        request_id,
                        call_id,
                        ..
                    } = &data.source
                    {
                        joined = calls.contains_key(&(request_id.as_str(), call_id.as_str()));
                    }
                }
                EventKind::StopInterrupt(_) => {
                    turn_interrupted = true;
                    things.push(Thing {
                        origin: index,
                        anchor: index,
                        kind: Kind::Interrupt,
                    });
                    owners.push(open_turn);
                    tell(&mut told, id);
                }
                EventKind::PermissionChanged(data) => {
                    things.push(Thing {
                        origin: index,
                        anchor: index,
                        kind: Kind::Permission {
                            mode: preset(&data.policy.preset).into(),
                        },
                    });
                    owners.push(open_turn);
                    tell(&mut told, id);
                }
                EventKind::ContextCompaction(data) => {
                    if matches!(data.outcome, ContextCompactionResult::Completed { .. }) {
                        summary = Some(things.len());
                        things.push(Thing {
                            origin: index,
                            anchor: index,
                            kind: Kind::Compaction { current: false },
                        });
                        owners.push(open_turn);
                    }
                }
                EventKind::BranchStart(data) => {
                    open_turn = None;
                    turn_interrupted = false;
                    if index == own_start
                        && !replace
                        && let Some(parent) = &data.parent
                    {
                        things.push(Thing {
                            origin: index,
                            anchor: index,
                            kind: Kind::Fork { parent },
                        });
                        owners.push(None);
                    }
                }
                EventKind::SessionForked(_) => {
                    things.push(Thing {
                        origin: index,
                        anchor: index,
                        kind: Kind::SessionFork,
                    });
                    owners.push(open_turn);
                    tell(&mut told, id);
                }
                _ => {}
            }
            if joined {
                tell(&mut told, id);
            }
        }
        if let Some(position) = summary
            && let Kind::Compaction { current } = &mut things[position].kind
        {
            *current = true;
        }
        let (things, owners): (Vec<Thing<'a>>, Vec<Option<usize>>) = things
            .into_iter()
            .zip(owners)
            .filter(|(thing, _)| {
                !matches!(&thing.kind, Kind::Reply { text, .. } if text.trim().is_empty())
            })
            .unzip();
        for thing in &things {
            let origin = events[thing.origin].id.as_str();
            tell(&mut told, origin);
        }
        for turn in &turns {
            tell(&mut told, turn.id);
        }
        let mut top: Vec<Entry> = turns
            .iter()
            .enumerate()
            .map(|(index, _)| Entry::Turn(index))
            .chain(
                things
                    .iter()
                    .enumerate()
                    .zip(&owners)
                    .filter(|(_, owner)| owner.is_none())
                    .map(|((index, _), _)| Entry::Thing(index)),
            )
            .collect();
        let mut ids: HashMap<&'a str, Entry> = HashMap::new();
        for (index, turn) in turns.iter().enumerate() {
            if turn.start >= floor {
                ids.insert(turn.id, Entry::Turn(index));
            }
        }
        for (index, thing) in things.iter().enumerate() {
            if thing.anchor >= floor {
                ids.insert(events[thing.origin].id.as_str(), Entry::Thing(index));
            }
        }
        top.sort_by_key(|entry| entry_anchor(&turns, &things, *entry));

        Self {
            events,
            things,
            owners,
            turns,
            top,
            ids,
            told,
            own_start,
            floor,
            person,
            replace,
        }
    }

    fn answer(&self, calling_turn: &str, arguments: &Query) -> ToolResult {
        if let Some(open) = &arguments.open {
            let Some(entry) = self.ids.get(open.as_str()).copied() else {
                return unknown(open);
            };
            return match entry {
                Entry::Turn(index) => self.turn_page(index, arguments.offset.unwrap_or(0)),
                Entry::Thing(index) => self.thing_page(index, arguments.offset.unwrap_or(0)),
            };
        }
        let before = match &arguments.before {
            Some(before) => match self.ids.get(before.as_str()).copied() {
                Some(entry) => Some(entry_anchor(&self.turns, &self.things, entry)),
                None => {
                    return unknown(before);
                }
            },
            None => None,
        };
        if arguments.about.is_some() || arguments.tool.is_some() {
            self.search(arguments, before)
        } else {
            self.index(before, calling_turn)
        }
    }

    fn entries(&self, before: Option<usize>) -> impl Iterator<Item = Entry> + '_ {
        self.top
            .iter()
            .rev()
            .copied()
            .filter(|entry| entry_anchor(&self.turns, &self.things, *entry) >= self.floor)
            .filter(move |entry| {
                before.is_none_or(|before| entry_anchor(&self.turns, &self.things, *entry) < before)
            })
    }

    fn matches<'s>(
        &'s self,
        tool: Option<&'s str>,
        words: &'s [String],
        before: Option<usize>,
    ) -> impl Iterator<Item = usize> + 's {
        let tool = tool.map(str::to_lowercase);
        (0..self.things.len())
            .rev()
            .filter(move |index| self.owners[*index].is_some())
            .filter(move |index| self.things[*index].anchor >= self.floor)
            .filter(move |index| before.is_none_or(|before| self.things[*index].anchor < before))
            .filter(move |index| match tool.as_deref() {
                Some(tool) => match &self.things[*index].kind {
                    Kind::Call(call) => call.name.to_lowercase() == tool,
                    _ => false,
                },
                None => true,
            })
            .filter(move |index| {
                let text = self.body(&self.things[*index]).to_lowercase();
                words.iter().all(|word| text.contains(word))
            })
    }

    fn index(&self, before: Option<usize>, calling_turn: &str) -> ToolResult {
        let entries: Vec<Entry> = self.entries(before).collect();
        let more = entries.len() > PAGE_ENTRIES;
        let lines: Vec<Line<'a>> = entries
            .iter()
            .take(PAGE_ENTRIES)
            .map(|entry| self.entry_line(*entry, calling_turn))
            .collect();
        let mut output = self.render(&lines);
        if more {
            let last = lines.last().expect("a full page");
            output.push(format!(
                "Earlier: before={}. Open one: open={}.",
                last.id, lines[0].id
            ));
        } else {
            output.push("Nothing earlier.".into());
        }
        let next = more.then(|| json!({"before": lines.last().expect("a full page").id}));
        page("turns", output, &ids_of(&lines), next)
    }

    fn search(&self, arguments: &Query, before: Option<usize>) -> ToolResult {
        let words = arguments.words();
        let matching: Vec<usize> = self
            .matches(arguments.tool.as_deref(), &words, before)
            .collect();
        if matching.is_empty() {
            let last = if before.is_some() {
                "No more.".to_owned()
            } else {
                format!("Nothing matches {}.", filters(arguments))
            };
            return page("search", vec![last], &[], None);
        }
        let more = matching.len() > PAGE_ENTRIES;
        let lines: Vec<Line<'a>> = matching
            .iter()
            .take(PAGE_ENTRIES)
            .map(|index| self.thing_line(&self.things[*index]))
            .collect();
        let mut output = self.render(&lines);
        match (more, lines.last()) {
            (true, Some(last)) => output.push(format!("More: before={}.", last.id)),
            _ => output.push("No more.".into()),
        }
        let next = more.then(|| json!({"before": lines.last().expect("a full page").id}));
        page("search", output, &ids_of(&lines), next)
    }

    fn turn_page(&self, index: usize, offset: usize) -> ToolResult {
        let turn = &self.turns[index];
        let lines: Vec<Line<'a>> = self
            .things
            .iter()
            .zip(&self.owners)
            .filter(|(_, owner)| **owner == Some(index))
            .map(|(thing, _)| self.thing_line(thing))
            .collect();
        if lines.is_empty() && offset == 0 {
            return page("turn", vec!["Nothing in this turn.".into()], &[], None);
        }
        if offset >= lines.len() {
            return ToolResult::error(format!("Turn {} has {} lines.", turn.id, lines.len()));
        }
        let end = (offset + PAGE_ENTRIES).min(lines.len());
        let shown = &lines[offset..end];
        let mut output = self.render(shown);
        let next = if end < lines.len() {
            output.push(format!("More of this turn: open={} offset={end}.", turn.id));
            Some(json!({"open": turn.id, "offset": end}))
        } else {
            output.push(format!("End of turn. Open one: open={}.", shown[0].id));
            None
        };
        page("turn", output, &ids_of(shown), next)
    }

    fn thing_page(&self, index: usize, offset: usize) -> ToolResult {
        let thing = &self.things[index];
        let id = self.events[thing.origin].id.as_str();
        let text = self.full(thing);
        let total = text.chars().count();
        if offset >= total {
            return ToolResult::error(format!("{id} has {total} characters."));
        }
        let stop = offset + PAGE_CHARACTERS;
        let start = text
            .char_indices()
            .nth(offset)
            .map_or(text.len(), |(at, _)| at);
        let end = if stop >= total {
            text.len()
        } else {
            text.char_indices()
                .nth(stop)
                .map_or(text.len(), |(at, _)| at)
        };
        let mut output = vec![text[start..end].to_owned()];
        let next = if stop < total {
            output.push(format!("Continue: open={id} offset={stop}."));
            Some(json!({"open": id, "offset": stop}))
        } else {
            output.push("End.".into());
            None
        };
        page("full", output, &[id], next)
    }

    fn render(&self, lines: &[Line<'a>]) -> Vec<String> {
        let mut output = Vec::new();
        let mut day = None;
        for line in lines {
            let date = date(line.time);
            if day.as_deref() != Some(date.as_str()) {
                output.push(format!("{date} (UTC)"));
                day = Some(date);
            }
            output.push(format!("{} {} {}", clock(line.time), line.id, line.text));
        }
        output
    }

    fn entry_line(&self, entry: Entry, calling_turn: &str) -> Line<'a> {
        match entry {
            Entry::Turn(index) => {
                let turn = &self.turns[index];
                Line {
                    time: self.events[turn.start].create_at,
                    id: turn.id,
                    text: self.turn_line(index, calling_turn),
                }
            }
            Entry::Thing(index) => self.thing_line(&self.things[index]),
        }
    }

    fn thing_line(&self, thing: &Thing<'a>) -> Line<'a> {
        Line {
            time: self.events[thing.origin].create_at,
            id: self.events[thing.origin].id.as_str(),
            text: self.line(thing),
        }
    }

    fn line(&self, thing: &Thing<'a>) -> String {
        match &thing.kind {
            Kind::Input {
                input,
                live,
                working,
            } => input_line(input, live, *working, self.person),
            Kind::Reply { text, state } => {
                format!("{}: {}", reply_label(state, self.person, false), part(text))
            }
            Kind::Call(call) => call_line(call, self.events[thing.origin].create_at, self.person),
            Kind::Interrupt => "the user interrupted the turn".into(),
            Kind::Permission { mode } => format!("permission mode changed to {mode}"),
            Kind::Compaction { current } => compaction_line(*current, self.person),
            Kind::Fork { parent } => format!("this line was opened by {}", part(parent)),
            Kind::SessionFork => {
                "this conversation was copied from another session up to here".into()
            }
        }
    }

    fn turn_line(&self, index: usize, calling_turn: &str) -> String {
        let turn = &self.turns[index];
        let mut parts = Vec::new();
        let opening: Vec<(&InputMessageData, &[bool])> = self
            .things
            .iter()
            .zip(&self.owners)
            .filter(|(_, owner)| **owner == Some(index))
            .filter_map(|(thing, _)| match &thing.kind {
                Kind::Input {
                    input,
                    live,
                    working: false,
                } => Some((*input, live.as_slice())),
                _ => None,
            })
            .collect();
        match opening
            .iter()
            .find(|(input, _)| input.user.is_some())
            .or_else(|| {
                opening
                    .iter()
                    .find(|(input, _)| line_write(input).is_some())
            })
            .or_else(|| {
                opening
                    .iter()
                    .find(|(input, _)| input.effective_mode() != InputMode::Append)
            })
            .or_else(|| opening.first())
        {
            Some((input, live)) => parts.push(match (line_write(input), &input.user) {
                (Some(write), _) => format!("turn: {}", write_line(&write, false, self.person)),
                (None, Some(user)) => format!("turn: user \"{}\"", part(&user_text(user))),
                (None, None) => format!("turn: {}", blocks_line(&input.blocks, live)),
            }),
            None => parts.push("turn: no opening input".into()),
        }
        let summary = self.tool_summary(index);
        if !summary.is_empty() {
            parts.push(format!("{} {}", self.person.called(), part(&summary)));
        }
        parts.push(self.outcome_text(turn, calling_turn).into());
        parts.join(" — ")
    }

    fn tool_summary(&self, index: usize) -> String {
        let mut tools: Vec<(&str, usize)> = Vec::new();
        for (thing, owner) in self.things.iter().zip(&self.owners) {
            if *owner != Some(index) {
                continue;
            }
            let Kind::Call(call) = &thing.kind else {
                continue;
            };
            match tools.iter_mut().find(|(name, _)| *name == call.name) {
                Some((_, count)) => *count += 1,
                None => tools.push((call.name.as_str(), 1)),
            }
        }
        tools
            .into_iter()
            .map(|(name, count)| {
                if count == 1 {
                    name.to_owned()
                } else {
                    format!("{name} ×{count}")
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn outcome_text(&self, turn: &Turn<'a>, calling_turn: &str) -> &'static str {
        match turn.outcome {
            Some(outcome) => outcome.text(),
            None if turn.turn_id == calling_turn => "in progress",
            None if turn.start < self.own_start && !self.replace => "continued on the parent line",
            None if turn.start < self.own_start => "cut off",
            None => "in progress",
        }
    }

    fn full(&self, thing: &Thing<'a>) -> String {
        let event = &self.events[thing.origin];
        let heading = heading(thing, event.id.as_str(), event.create_at, self.person);
        format!("{heading}\n{}", self.body(thing))
    }

    fn body(&self, thing: &Thing<'a>) -> String {
        let time = self.events[thing.origin].create_at;
        match &thing.kind {
            Kind::Input { input, live, .. } => {
                let mut output = Vec::new();
                if let Some(user) = &input.user {
                    output.push(String::new());
                    output.push(user_full(user));
                }
                for (position, block) in input.blocks.iter().enumerate() {
                    let InputBlock::Raw { text, key, retire } = block;
                    let marker = if live[position] {
                        self.person.current_version()
                    } else if *retire && key.is_some() {
                        " (ended)"
                    } else {
                        ""
                    };
                    output.push(String::new());
                    output.push(format!("{text}{marker}"));
                }
                output.join("\n")
            }
            Kind::Reply { text, .. } => format!("\n{text}"),
            Kind::Call(call) => {
                let mut ending = ending(call, time, true);
                for effect in call.result.iter().flat_map(|result| &result.effects) {
                    ending.push('\n');
                    ending.push_str(&effect_line(effect));
                }
                match &call.input {
                    Some(input) => format!(
                        "{}\n\n{ending}",
                        serde_json::to_string_pretty(input).unwrap_or_else(|_| "{}".into())
                    ),
                    None => format!("\n{ending}"),
                }
            }
            _ => format!("\n{}", self.line(thing)),
        }
    }
}

fn heading(thing: &Thing<'_>, id: &str, time: u64, person: Person) -> String {
    let clock = clock(time);
    match &thing.kind {
        Kind::Input {
            input,
            live,
            working,
        } => {
            if let Some(write) = line_write(input) {
                let label = match (&write, *working) {
                    (
                        LineWrite::Message {
                            from,
                            final_message: true,
                            ..
                        },
                        _,
                    ) => {
                        format!("line {}'s final message", part(from))
                    }
                    (LineWrite::Message { from, .. }, true) => {
                        format!("line {} {}", part(from), person.working())
                    }
                    (LineWrite::Message { from, .. }, false) => format!("line {}", part(from)),
                    (LineWrite::Idle { branch, .. }, _) => {
                        format!("line {}'s turn ended", part(branch))
                    }
                    (LineWrite::Ended { branch }, _) => {
                        format!("line {} was ended", part(branch))
                    }
                };
                return format!("{clock} {id} {label}");
            }
            match (&input.user, *working) {
                (Some(_), true) => format!("{clock} {id} user {}", person.working()),
                (Some(_), false) => format!("{clock} {id} user"),
                (None, _) => format!("{clock} {id} {}", part(&blocks_name(&input.blocks, live))),
            }
        }
        Kind::Reply { state, .. } => format!("{clock} {id} {}", reply_label(state, person, true)),
        Kind::Call(call) => format!("{clock} {id} {}", call_heading(call, person)),
        _ => format!("{clock} {id} {}", line_heading(thing)),
    }
}

fn page(level: &str, output: Vec<String>, ids: &[&str], next: Option<Value>) -> ToolResult {
    let mut structured = JsonObject::new();
    structured.insert("level".into(), Value::String(level.into()));
    structured.insert(
        "ids".into(),
        Value::Array(ids.iter().map(|id| Value::String((*id).into())).collect()),
    );
    if let Some(next) = next {
        structured.insert("next".into(), next);
    }
    ToolResult {
        structured_content: Some(structured),
        ..ToolResult::text(output.join("\n"))
    }
}

fn ids_of<'a>(lines: &[Line<'a>]) -> Vec<&'a str> {
    lines.iter().map(|line| line.id).collect()
}

fn entry_anchor<'a>(turns: &[Turn<'a>], things: &[Thing<'a>], entry: Entry) -> usize {
    match entry {
        Entry::Turn(index) => turns[index].start,
        Entry::Thing(index) => things[index].anchor,
    }
}

fn call_at<'t>(things: &'t mut [Thing<'_>], position: usize) -> Option<&'t mut Call> {
    match &mut things.get_mut(position)?.kind {
        Kind::Call(call) => Some(call.as_mut()),
        _ => None,
    }
}

fn last_blocks(events: &[Arc<AgentEvent>]) -> HashMap<&str, (usize, usize)> {
    let mut inputs: HashMap<&str, (usize, &InputMessageData)> = HashMap::new();
    let mut last = HashMap::new();
    for (index, event) in events.iter().enumerate() {
        match &event.kind {
            EventKind::InputMessage(data) => {
                inputs.insert(event.id.as_str(), (index, data));
            }
            EventKind::InputConsumed(data) => {
                let Some((origin, input)) = inputs.get(data.input_id.as_str()) else {
                    continue;
                };
                for (position, block) in input.blocks.iter().enumerate() {
                    let InputBlock::Raw { key: Some(key), .. } = block else {
                        continue;
                    };
                    last.insert(key.as_str(), (*origin, position));
                }
            }
            _ => {}
        }
    }
    last
}

fn live_blocks(
    input: &InputMessageData,
    origin: usize,
    last: &HashMap<&str, (usize, usize)>,
) -> Vec<bool> {
    input
        .blocks
        .iter()
        .enumerate()
        .map(|(position, block)| {
            let InputBlock::Raw {
                key: Some(key),
                retire,
                ..
            } = block
            else {
                return false;
            };
            !retire && last.get(key.as_str()) == Some(&(origin, position))
        })
        .collect()
}

fn content_text(parts: &[MessagePart]) -> String {
    parts
        .iter()
        .filter_map(|part| match part {
            MessagePart::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn user_text(user: &UserInput) -> String {
    user.content
        .iter()
        .map(|block| block.text().unwrap_or("[image]"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn user_full(user: &UserInput) -> String {
    user.content
        .iter()
        .map(|block| block.text().unwrap_or("[image]"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn result_text(result: &ToolResult) -> String {
    let mut text = match &result.content {
        ToolContent::Text(text) => text.clone(),
        ToolContent::Blocks(blocks) => blocks
            .iter()
            .map(|block| block.text().unwrap_or("[image]"))
            .collect::<Vec<_>>()
            .join("\n"),
    };
    for _ in result.blob_refs.iter().flatten() {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str("[file]");
    }
    if let Some(messages) = &result.context_messages
        && !messages.is_empty()
    {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&format!("with {} context messages", messages.len()));
    }
    text
}

fn reply_label(state: &ReplyState, person: Person, full: bool) -> String {
    match (state, person) {
        (ReplyState::Writing, Person::Second) => "you (still writing)".into(),
        (ReplyState::Writing, Person::Third) => "reply (still writing)".into(),
        (ReplyState::Completed, Person::Second) => "you".into(),
        (ReplyState::Completed, Person::Third) => "reply".into(),
        (ReplyState::CutOff(reason), person) => {
            let reason = if full { reason.clone() } else { part(reason) };
            match person {
                Person::Second => format!("your reply was cut off ({reason})"),
                Person::Third => format!("the reply was cut off ({reason})"),
            }
        }
    }
}

fn compaction_line(current: bool, person: Person) -> String {
    if current && person == Person::Second {
        "the conversation up to here was summarized (that summary is in your context)".into()
    } else {
        "the conversation up to here was summarized".into()
    }
}

fn input_line(input: &InputMessageData, live: &[bool], working: bool, person: Person) -> String {
    if let Some(write) = line_write(input) {
        return write_line(&write, working, person);
    }
    let speaker = if working {
        format!("user {}", person.working())
    } else {
        "user".into()
    };
    let blocks = blocks_name(&input.blocks, live);
    match (&input.user, input.blocks.is_empty()) {
        (Some(user), true) => format!("{speaker}: {}", part(&user_text(user))),
        (Some(user), false) => format!("{speaker}: {} + {}", part(&user_text(user)), part(&blocks)),
        (None, _) => blocks_line(&input.blocks, live),
    }
}

fn blocks_name(blocks: &[InputBlock], live: &[bool]) -> String {
    blocks
        .iter()
        .enumerate()
        .map(|(position, block)| {
            let InputBlock::Raw { text, key, retire } = block;
            let mut name = match tag(text) {
                Some(tag) => tag.replace('"', ""),
                None => "block".into(),
            };
            if live[position] {
                name.push_str(" (current)");
            } else if *retire && key.is_some() {
                name.push_str(" (ended)");
            }
            name
        })
        .collect::<Vec<_>>()
        .join(", ")
}

enum LineWrite<'a> {
    Message {
        from: &'a str,
        text: &'a str,
        final_message: bool,
    },
    Idle {
        branch: &'a str,
        status: &'a str,
    },
    Ended {
        branch: &'a str,
    },
}

fn line_write(input: &InputMessageData) -> Option<LineWrite<'_>> {
    for block in &input.blocks {
        let InputBlock::Raw { text, .. } = block;
        let Some(head) = tag(text) else {
            continue;
        };
        let name = head.split(' ').next().unwrap_or_default();
        let write = match name {
            "dim-branch-message" => LineWrite::Message {
                from: attribute(head, "from")?,
                text: body_line(text),
                final_message: attribute(head, "final") == Some("true"),
            },
            "dim-branch-idle" => LineWrite::Idle {
                branch: attribute(head, "branch")?,
                status: attribute(head, "status")?,
            },
            "dim-branch-ended" => LineWrite::Ended {
                branch: attribute(head, "branch")?,
            },
            _ => continue,
        };
        return Some(write);
    }
    None
}

fn write_line(write: &LineWrite<'_>, working: bool, person: Person) -> String {
    match write {
        LineWrite::Message {
            from,
            text,
            final_message: true,
        } => {
            format!(
                "line {}'s final message: {}",
                part(from),
                value(text, false)
            )
        }
        LineWrite::Message {
            from,
            text,
            final_message: false,
        } if working => format!(
            "line {} {}: {}",
            part(from),
            person.working(),
            value(text, false)
        ),
        LineWrite::Message {
            from,
            text,
            final_message: false,
        } => {
            format!("line {}: {}", part(from), value(text, false))
        }
        LineWrite::Idle { branch, status } => format!(
            "line {}'s turn ended ({}) without a message{}",
            part(branch),
            part(status),
            match person {
                Person::Second => " to you",
                Person::Third => "",
            }
        ),
        LineWrite::Ended { branch } => format!("line {} was ended from outside", part(branch)),
    }
}

fn body_line(text: &str) -> &str {
    body(text).lines().next().unwrap_or_default()
}

fn body(text: &str) -> &str {
    match tag(text) {
        Some(head) => {
            let name = head.split(' ').next().unwrap_or_default();
            let (_, rest) = text.split_once('>').unwrap_or_default();
            let rest = rest.trim();
            rest.strip_suffix(format!("</{name}>").as_str())
                .unwrap_or(rest)
                .trim()
        }
        None => text,
    }
}

fn flat_body(text: &str) -> String {
    body(text).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn attribute<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    let spelled = format!("{name}=\"");
    let at = head.find(&spelled)?;
    let rest = &head[at + spelled.len()..];
    let end = rest.find('"')?;
    Some(&rest[..end])
}

fn tag(text: &str) -> Option<&str> {
    let rest = text.strip_prefix('<')?;
    let end = rest.find('>')?;
    let head = &rest[..end];
    (!head.is_empty() && !head.starts_with('/')).then_some(head)
}

fn blocks_line(blocks: &[InputBlock], live: &[bool]) -> String {
    let names = part(&blocks_name(blocks, live));
    let Some(InputBlock::Raw { text, .. }) = blocks.first() else {
        return names;
    };
    match flat_body(text) {
        body if body.is_empty() => names,
        body => format!("{names}: {}", part(&body)),
    }
}

fn call_line(call: &Call, origin: u64, person: Person) -> String {
    let brief = call.input.as_ref().map(brief).unwrap_or_default();
    if brief.is_empty() {
        format!(
            "{} → {}",
            call_heading(call, person),
            ending(call, origin, false)
        )
    } else {
        format!(
            "{} {} → {}",
            call_heading(call, person),
            part(&brief),
            ending(call, origin, false)
        )
    }
}

fn call_heading(call: &Call, person: Person) -> String {
    if call.input.is_some() {
        format!("{} {}", person.called(), part(&call.name))
    } else {
        format!(
            "{} {} (arguments not received)",
            person.started_calling(),
            part(&call.name)
        )
    }
}

fn ending(call: &Call, origin: u64, full: bool) -> String {
    if let Some(Approval::Denied(reason)) = &call.approval
        && !call.result.as_ref().is_some_and(|result| result.reloaded)
    {
        return match reason {
            Some(reason) => format!("denied by the user: {}", value(reason, full)),
            None => "denied by the user".into(),
        };
    }
    if let Some(Approval::Cancelled(reason)) = &call.approval {
        return format!("approval cancelled: {}", value(reason, full));
    }
    if let Some(result) = &call.result
        && result.never_dispatched
    {
        return format!(
            "not run{}: {}",
            when(result.time, origin),
            value(&result.text, full)
        );
    }
    if let Some(sub_agent) = &call.sub_agent {
        let (label, text) = match &sub_agent.outcome {
            CollaborationOutcome::Completed => ("answered", sub_agent.text.as_str()),
            CollaborationOutcome::Failed { reason } => ("failed", reason.as_str()),
            CollaborationOutcome::Cancelled { reason } => ("cancelled", reason.as_str()),
        };
        return format!(
            "sub-agent {} {label}: {}",
            value(&sub_agent.agent, full),
            value(text, full)
        );
    }
    if let Some(exec) = &call.exec {
        if let Some((time, status, text)) = &exec.ended {
            return format!(
                "ran in background task {}; finished at {}: {}: {}",
                value(&exec.task, full),
                clock(*time),
                status_text(*status),
                value(text, full)
            );
        }
        return format!("running in background task {}", value(&exec.task, full));
    }
    if let Some(result) = &call.result {
        let label = if result.error { "error" } else { "ok" };
        return format!(
            "{label}{}: {}",
            when(result.time, origin),
            value(&result.text, full)
        );
    }
    "no result yet".into()
}

fn unknown(id: &str) -> ToolResult {
    ToolResult::error(format!(
        "No turn or line has id {}. Read without open or before for the latest turns.",
        part(id)
    ))
}

fn effect_line(effect: &ToolEffect) -> String {
    match effect {
        ToolEffect::FileWritten { path } => format!("wrote {path}"),
        ToolEffect::CommandRun {
            command,
            exit_code,
            signal,
        } => match (exit_code, signal) {
            (Some(code), _) => format!("ran {command} (exit {code})"),
            (None, Some(signal)) => format!("ran {command} (signal {signal})"),
            (None, None) => format!("ran {command}"),
        },
    }
}

fn status_text(status: ExecStatus) -> &'static str {
    match status {
        ExecStatus::Completed => "ok",
        ExecStatus::Failed => "error",
        ExecStatus::Cancelled => "cancelled",
    }
}

fn value(text: &str, full: bool) -> String {
    if full {
        return text.to_owned();
    }
    let text = part(text);
    if text.chars().any(char::is_whitespace) {
        format!("\"{text}\"")
    } else {
        text
    }
}

fn when(time: u64, origin: u64) -> String {
    if time / 60_000 == origin / 60_000 {
        String::new()
    } else {
        format!(" ({})", clock(time))
    }
}

fn brief(input: &JsonObject) -> String {
    input
        .iter()
        .map(|(key, value)| match value {
            Value::String(text) => {
                let (first, more) = first_line(text);
                let text = if more { format!("{first}…") } else { first };
                format!("{key}={}", quote(&text))
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => format!("{key}={value}"),
            Value::Array(_) | Value::Object(_) => format!("{key}={{…}}"),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn quote(text: &str) -> String {
    if text.chars().any(char::is_whitespace) {
        format!("\"{text}\"")
    } else {
        text.to_owned()
    }
}

fn part(text: &str) -> String {
    let (first, _) = first_line(text);
    if first.chars().count() <= PART_MAX_CHARS {
        return first;
    }
    let mut cut: String = first.chars().take(PART_MAX_CHARS - 1).collect();
    cut.push('…');
    cut
}

fn first_line(text: &str) -> (String, bool) {
    let mut chosen: Option<&str> = None;
    let mut more = false;
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if chosen.is_none() {
            if !line.trim().is_empty() {
                chosen = Some(line);
            }
        } else if !line.trim().is_empty() {
            more = true;
            break;
        }
    }
    (chosen.unwrap_or_default().to_owned(), more)
}

fn filters(arguments: &Query) -> String {
    match (&arguments.about, &arguments.tool) {
        (Some(about), Some(tool)) => format!("about \"{about}\" and tool {}", part(tool)),
        (Some(about), None) => format!("about \"{about}\""),
        (None, Some(tool)) => format!("tool {}", part(tool)),
        (None, None) => String::new(),
    }
}

fn line_heading<'a>(thing: &Thing<'a>) -> String {
    match &thing.kind {
        Kind::Interrupt => "interrupt".into(),
        Kind::Permission { mode } => format!("permission {mode}"),
        Kind::Compaction { .. } => "summarized".into(),
        Kind::Fork { parent } => format!("fork of {}", part(parent)),
        Kind::SessionFork => "session fork".into(),
        Kind::Input { .. } | Kind::Reply { .. } | Kind::Call(_) => {
            unreachable!("inputs, replies and calls render their own full views")
        }
    }
}

fn preset(preset: &PermissionPreset) -> &'static str {
    match preset {
        PermissionPreset::ReadOnly => "read-only",
        PermissionPreset::WorkspaceWrite => "workspace-write",
        PermissionPreset::AutoReview => "auto-review",
        PermissionPreset::FullAccess => "full-access",
    }
}

fn time(millis: u64) -> Timestamp {
    Timestamp::from_millisecond(millis as i64).unwrap_or(Timestamp::UNIX_EPOCH)
}

fn clock(millis: u64) -> String {
    time(millis).strftime("%H:%M").to_string()
}

fn date(millis: u64) -> String {
    time(millis).strftime("%Y-%m-%d").to_string()
}

#[cfg(feature = "testing")]
pub mod testing {
    use super::Narrative as Fold;
    use dim_agent_types::{AgentEvent, JsonObject, ToolResult};
    use std::sync::Arc;

    pub struct Narrative<'a>(Fold<'a>);

    impl<'a> Narrative<'a> {
        pub fn new(events: &'a [Arc<AgentEvent>]) -> Self {
            Self(Fold::new(events))
        }

        pub fn answer(&self, calling_turn: &str, input: &JsonObject) -> ToolResult {
            match super::Query::parse(super::recall::RECALL_TOOL, input) {
                Ok(arguments) => self.0.answer(calling_turn, &arguments),
                Err(message) => ToolResult::error(message),
            }
        }

        pub fn tells(&self, event_id: &str) -> bool {
            self.0.told.contains(event_id)
        }
    }
}

#[cfg(test)]
mod stored_tests {
    use super::*;
    use dim_agent_runtime::{MemoryTimelineStore, SessionConfig, StoredEvent};

    fn stored(id: &str, sequence: u64, kind: EventKind) -> StoredEvent {
        StoredEvent {
            event: Arc::new(AgentEvent {
                id: id.into(),
                sequence,
                create_at: sequence * 1_000,
                tags: None,
                parent_call_id: None,
                kind,
            }),
            trace: None,
            batch_end: sequence,
        }
    }

    async fn append(store: &MemoryTimelineStore, key: TimelineKey, events: Vec<StoredEvent>) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        store
            .append(
                key,
                events,
                Box::new(move |result| {
                    let _ = tx.send(result);
                }),
            )
            .unwrap();
        rx.await.unwrap().unwrap();
    }

    fn text_of(result: ToolResult) -> String {
        match result.content {
            ToolContent::Text(text) => text,
            ToolContent::Blocks(blocks) => blocks
                .iter()
                .filter_map(ToolContentBlock::text)
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }

    #[tokio::test]
    async fn stored_narrative_source_reads_inherited_chain_and_search_without_tree() {
        let store = Arc::new(MemoryTimelineStore::default());
        store
            .create_session("s1", &SessionConfig::default())
            .await
            .unwrap();
        let main_key = TimelineKey {
            session_id: "s1".into(),
            branch_id: "main".into(),
        };
        append(
            &store,
            main_key.clone(),
            vec![
                stored(
                    "in-1",
                    1,
                    EventKind::InputMessage(InputMessageData::text(
                        "parent prompt",
                        Some(InputMode::Queue),
                    )),
                ),
                stored(
                    "c-1",
                    2,
                    EventKind::InputConsumed(InputConsumedData {
                        input_id: "in-1".into(),
                    }),
                ),
                stored(
                    "ts-1",
                    3,
                    EventKind::TurnStart(TurnStartData {
                        turn_id: "t1".into(),
                    }),
                ),
                stored(
                    "ms-1",
                    4,
                    EventKind::ModelStart(ModelStartData {
                        turn_id: "t1".into(),
                        request_id: "r1".into(),
                    }),
                ),
                stored(
                    "tx-1",
                    5,
                    EventKind::Text(DeltaData {
                        turn_id: "t1".into(),
                        request_id: "r1".into(),
                        delta: "ParentMarker answer".into(),
                    }),
                ),
                stored(
                    "me-1",
                    6,
                    EventKind::ModelOutputEnd(ModelOutputEndData {
                        turn_id: "t1".into(),
                        request_id: "r1".into(),
                        outcome: ModelOutputOutcome::Completed {
                            finish_reason: FinishReason::EndTurn,
                        },
                    }),
                ),
                stored(
                    "te-1",
                    7,
                    EventKind::TurnEnd(TurnEndData {
                        turn_id: "t1".into(),
                        outcome: TurnOutcome::Completed {
                            reason: "end_turn".into(),
                        },
                    }),
                ),
                stored(
                    "bc-1",
                    8,
                    EventKind::BranchCreate(BranchCreateData {
                        replace: false,
                        creation_key: None,
                        branch: "child".into(),
                        at: BranchCreateAt::Sequence { sequence: 7 },
                        source: BranchSource::Host {
                            operation_id: "op".into(),
                        },
                        prompt: "branch work".into(),
                        title: None,
                    }),
                ),
            ],
        )
        .await;
        let child_key = TimelineKey {
            session_id: "s1".into(),
            branch_id: "child".into(),
        };
        append(
            &store,
            child_key,
            vec![
                stored(
                    "bs-1",
                    1,
                    EventKind::BranchStart(BranchStartData {
                        parent: Some("main".into()),
                        create_event: Some(8),
                    }),
                ),
                stored(
                    "in-2",
                    2,
                    EventKind::InputMessage(InputMessageData::text(
                        "child prompt",
                        Some(InputMode::Queue),
                    )),
                ),
                stored(
                    "c-2",
                    3,
                    EventKind::InputConsumed(InputConsumedData {
                        input_id: "in-2".into(),
                    }),
                ),
                stored(
                    "ts-2",
                    4,
                    EventKind::TurnStart(TurnStartData {
                        turn_id: "t2".into(),
                    }),
                ),
                stored(
                    "ms-2",
                    5,
                    EventKind::ModelStart(ModelStartData {
                        turn_id: "t2".into(),
                        request_id: "r2".into(),
                    }),
                ),
                stored(
                    "tx-2",
                    6,
                    EventKind::Text(DeltaData {
                        turn_id: "t2".into(),
                        request_id: "r2".into(),
                        delta: "ChildMarker answer".into(),
                    }),
                ),
                stored(
                    "me-2",
                    7,
                    EventKind::ModelOutputEnd(ModelOutputEndData {
                        turn_id: "t2".into(),
                        request_id: "r2".into(),
                        outcome: ModelOutputOutcome::Completed {
                            finish_reason: FinishReason::EndTurn,
                        },
                    }),
                ),
                stored(
                    "te-2",
                    8,
                    EventKind::TurnEnd(TurnEndData {
                        turn_id: "t2".into(),
                        outcome: TurnOutcome::Completed {
                            reason: "end_turn".into(),
                        },
                    }),
                ),
            ],
        )
        .await;

        let cancel = CancellationToken::new();
        let source = StoredNarrativeSource::load(store, "s1".into(), &cancel)
            .await
            .unwrap();
        let branch = source.branch("child").await.unwrap();
        assert_eq!(branch.head, 8);
        assert_eq!(branch.chain, vec!["main", "child"]);

        let idx_query = Query::parse("read_thread", &JsonObject::new()).unwrap();
        let idx = text_of(
            read_from(&source, "child", None, Person::Third, &idx_query, &cancel)
                .await
                .unwrap(),
        );
        assert!(idx.contains("parent prompt"), "{idx}");
        assert!(idx.contains("child prompt"), "{idx}");

        let about_input = json!({"about": "parentmarker"})
            .as_object()
            .unwrap()
            .clone();
        let about_query = Query::parse("read_thread", &about_input).unwrap();
        let found = text_of(
            read_from(&source, "child", None, Person::Third, &about_query, &cancel)
                .await
                .unwrap(),
        );
        assert!(found.contains("ParentMarker answer"), "{found}");
    }
}
