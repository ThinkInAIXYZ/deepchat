pub mod read;
#[cfg(feature = "testing")]
mod testing_ext;
#[cfg(feature = "testing")]
pub use testing_ext::{SessionTreeExt, TreeTestExt, tree as session_tree};

use crate::{
    agent_loop::input_queue::inherit_operator_appends,
    host::{HostError, HostFuture, ToolExecutionContext},
    prompt::guide::{GuideEntries, GuideEntry, GuideScope},
    tool_registry::{ToolContribution, ToolHandler, ToolRegistry},
};
use dim_agent_runtime::{
    AgentError, BranchDirectory, BranchDirectoryEntry, BranchDirectoryState, BranchLifecycle,
    BranchOptions, BranchRefusal, BranchRuntime, Dispatcher, InputWrite, LineCall, Names,
    OpeningKind, OpeningReporter, QueryComparison, QueryEvent, QueryFilter, QueryOperand,
    QueryOutput, QueryPage, QueryPick, QuerySelect, QuerySpec, QueryValue, Result, RouteError,
    SessionScope, StoredBranch, StoredEvent, Timeline, TimelineFactory, TimelineInfo, TimelineKey,
    TimelineLifecycle, TimelineQuery, TimelineQueryReply, TimelineQueryScope, TimelineStore,
};
use dim_agent_types::*;
use futures_util::{FutureExt, future::join_all};
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use rutis::{Ctx, Error};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    num::NonZeroU64,
    panic::AssertUnwindSafe,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::OwnedMutexGuard;
use tokio::{
    sync::{oneshot, watch},
    task::JoinHandle,
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

mod branch_line;
mod branch_tool;
mod lifecycle;
mod plugins;
#[cfg(feature = "testing")]
pub mod testing;
#[cfg(test)]
mod tests;
use branch_line::*;
pub use branch_line::{BranchLine, BranchLinePlugin, BranchLineView, LineRole};
use branch_tool::*;
pub use branch_tool::{BranchToolConfig, never_cancelled};
pub use plugins::{BranchToolPlugin, TimelineTreePlugin, TreeTimelinePlugin};

type Ready = watch::Sender<Option<Result<Arc<BranchRuntime>>>>;
type ReadyWait = watch::Receiver<Option<Result<Arc<BranchRuntime>>>>;

#[derive(Clone, Copy)]
enum CreationPhase {
    Running,
    SessionClosing,
    Recovery,
}

enum Opening {
    Start {
        start: BranchStartData,
        first: Option<InputMessageData>,
    },
    Resume,
}

type OwedMove = (DefaultMove, Option<oneshot::Sender<u64>>);
#[derive(Clone)]
struct MoveWriter {
    scope: Arc<SessionScope>,
    branch: Arc<BranchLifecycle>,
    session: Arc<dim_agent_runtime::SessionLifecycle>,
    stop: CancellationToken,
}
struct Node {
    info: TimelineInfo,
    opening_idle_notice: IdleNotice,
    context: Option<Arc<BranchRuntime>>,
    ready: Ready,
    turn_end: watch::Sender<u64>,
    replacement: Option<InputMessageData>,
    started: bool,
    owed: VecDeque<OwedMove>,
    writer: Option<MoveWriter>,
}
enum ChildTerminal {
    Ended(u64),
    CreateFailed,
}

struct EndedLine {
    head: u64,
    info: TimelineInfo,
    end_event: Option<u64>,
}
struct CreationContent<'a> {
    parent: &'a str,
    at: u64,
    prompt: &'a str,
    title: Option<&'a str>,
    source: &'a BranchSource,
    replace: bool,
}
pub(crate) struct RecordedCreation {
    prompt: String,
    title: Option<String>,
    source: BranchSource,
    creation_key: Option<String>,
    replace: bool,
}

impl RecordedCreation {
    pub(crate) fn replaces(&self) -> bool {
        self.replace
    }
}

pub(crate) async fn creation_at(
    store: &dyn TimelineStore,
    scope: dim_agent_runtime::TimelineReadScope,
    child: &str,
) -> Result<Option<RecordedCreation>> {
    let reply = store
        .query(
            &scope,
            &QuerySpec {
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
                                path: "data.branch".into(),
                            },
                            values: vec![child.into()],
                        },
                    ],
                }),
                select: QuerySelect::Fields {
                    fields: vec![
                        "data.prompt".into(),
                        "data.title".into(),
                        "data.source".into(),
                        "data.creation_key".into(),
                        "data.replace".into(),
                    ],
                },
                group_by: vec![],
                pick: None,
                order_by: vec![],
            },
            Some(&QueryPage {
                limit: NonZeroU64::MIN,
                after: None,
            }),
        )
        .await?;
    let QueryOutput::Rows { rows } = reply.result else {
        unreachable!("field selection returns rows")
    };
    let Some(row) = rows.into_iter().next() else {
        return Ok(None);
    };
    let [prompt, title, source, creation_key, replace] = row.values.as_slice() else {
        return Err(AgentError::Storage(
            "branch/create carries no creation content".into(),
        ));
    };
    let QueryValue::Value {
        value: serde_json::Value::String(prompt),
    } = prompt
    else {
        return Err(AgentError::Storage(
            "branch/create carries no prompt".into(),
        ));
    };
    let optional_text = |value: &QueryValue| -> Result<Option<String>> {
        match value {
            QueryValue::Missing => Ok(None),
            QueryValue::Value {
                value: serde_json::Value::String(text),
            } => Ok(Some(text.clone())),
            _ => Err(AgentError::Storage(
                "branch/create carries an invalid text field".into(),
            )),
        }
    };
    let title = optional_text(title)?;
    let creation_key = optional_text(creation_key)?;
    let replace = matches!(
        replace,
        QueryValue::Value {
            value: serde_json::Value::Bool(true)
        }
    );
    let QueryValue::Value { value: source } = source else {
        return Err(AgentError::Storage(
            "branch/create carries no source".into(),
        ));
    };
    let source = serde_json::from_value(source.clone()).map_err(|error| {
        AgentError::Storage(format!("branch/create source is invalid: {error}"))
    })?;
    Ok(Some(RecordedCreation {
        prompt: prompt.clone(),
        title,
        source,
        creation_key,
        replace,
    }))
}
struct PendingEnd {
    sequence: u64,
    data: BranchEndData,
}
#[derive(Clone)]
struct Undelivered {
    end_event: u64,
    data: BranchEndData,
    error: AgentError,
}
struct Admission<'a> {
    tree: &'a TimelineTree,
}
impl Drop for Admission<'_> {
    fn drop(&mut self) {
        let mut state = self.tree.state.lock().unwrap();
        state.admitting -= 1;
        drop(state);
        self.tree.admitted.notify_waiters();
    }
}
#[derive(Clone)]
struct DefaultMove {
    from: Option<String>,
    to: String,
}
struct TreeState {
    nodes: BTreeMap<String, Node>,
    ended: BTreeMap<String, EndedLine>,
    pending: BTreeMap<String, PendingEnd>,
    undelivered: BTreeMap<String, Undelivered>,
    default: String,
    default_from: Option<String>,
    publishing_default: Option<(u64, DefaultMove)>,
    closing: bool,
    cleanup_errors: Vec<AgentError>,
    admitting: usize,
}
pub struct TimelineTree {
    weak: Weak<Self>,
    state: Mutex<TreeState>,
    factory: Arc<TimelineFactory>,
    store: Arc<dyn TimelineStore>,
    session_id: String,
    ctx: Ctx,
    reporter: OnceLock<Option<OpeningReporter>>,
    cancel: CancellationToken,
    builds: TaskTracker,
    close_result: watch::Sender<Option<Result<()>>>,
    close_task: Mutex<Option<JoinHandle<()>>>,
    close_started: AtomicBool,
    end_notify: tokio::sync::Notify,
    default_moved: watch::Sender<u64>,
    #[cfg(feature = "testing")]
    default_hold: Mutex<Option<testing::DefaultHold>>,
    retry: tokio::sync::Mutex<()>,
    operations: Arc<tokio::sync::Mutex<()>>,
    settling: TaskTracker,
    admitted: tokio::sync::Notify,
}
pub const BRANCH_TITLE_NOTICE_SOURCE: &str = "TimelineTree";
pub const BRANCH_TITLE_NOTICE_KIND: &str = "branchTitle";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchTitleNotice {
    pub branch_id: String,
    pub title: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateLine {
    pub parent: String,
    pub at: u64,
    pub options: BranchOptions,
    #[serde(default)]
    pub open: Option<ToolOpening>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creation_key: Option<String>,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolOpening {
    pub idle_notice: bool,
    pub max_open_lines: u64,
}
#[rutis::service]
impl TimelineTree {
    pub fn directory(&self) -> BranchDirectory {
        let state = self.state.lock().unwrap();
        let mut lines = Self::directory_records(&state);
        let default = match &state.publishing_default {
            Some((sequence, change))
                if lines
                    .iter()
                    .any(|line| line.info.id == ROOT_BRANCH_ID && line.head >= *sequence) =>
            {
                change.to.clone()
            }
            _ => state.default.clone(),
        };
        drop(state);
        lines.sort_by(|a, b| {
            let order = |id: &str| id != ROOT_BRANCH_ID;
            (order(&a.info.id), &a.info.id).cmp(&(order(&b.info.id), &b.info.id))
        });
        BranchDirectory { default, lines }
    }
    pub async fn resolve_existing(
        &self,
        line: CreateLine,
        cancelled: Arc<
            dyn Fn() -> BoxFuture<'static, std::result::Result<(), Error>> + Send + Sync,
        >,
    ) -> std::result::Result<Option<String>, AgentError> {
        let Some(key) = line.creation_key.as_deref() else {
            return Ok(None);
        };
        if key.is_empty() {
            return Err(AgentError::InvalidInput(
                "creationKey must not be empty when present".into(),
            ));
        }
        let Some(existing) = self.creation_by_key(key) else {
            return Ok(None);
        };
        let admission = CancellationToken::new();
        let cancel_on_drop = admission.clone().drop_guard();
        let caller = admission.clone();
        let content = CreationContent {
            parent: &line.parent,
            at: line.at,
            prompt: &line.options.prompt,
            title: line.options.title.as_deref(),
            source: &line.options.source,
            replace: false,
        };
        let resolved = self.resolve_creation(existing, &content, &admission);
        tokio::pin!(resolved);
        let resolved = tokio::select! {
            result = &mut resolved => result,
            _ = cancelled() => {
                caller.cancel();
                resolved.await
            }
        };
        cancel_on_drop.disarm();
        resolved.map(Some)
    }
    pub fn line(&self, id: String) -> std::result::Result<BranchDirectoryEntry, AgentError> {
        let entry = self
            .directory()
            .lines
            .into_iter()
            .find(|entry| entry.info.id == id)
            .ok_or_else(|| AgentError::UnknownBranch(id.clone()))?;
        Ok(entry)
    }
    pub fn dispatched_head(&self, id: &str) -> Result<u64> {
        let state = self.state.lock().unwrap();
        if let Some(ended) = state.ended.get(id) {
            return Ok(ended.head);
        }
        state
            .nodes
            .get(id)
            .and_then(|node| match &*node.ready.borrow() {
                Some(Ok(branch)) => Some(branch.dispatch().sequence),
                _ => None,
            })
            .ok_or_else(|| AgentError::UnknownBranch(id.into()))
    }
    pub async fn end(
        &self,
        id: String,
        source: BranchSource,
        final_message: Option<String>,
    ) -> std::result::Result<(), AgentError> {
        self.end_with_final(&id, source, final_message).await
    }
    pub async fn set_default(
        &self,
        id: String,
        source: BranchSource,
    ) -> std::result::Result<String, AgentError> {
        self.set_default_branch(&id, source, None).await
    }
    pub async fn rename(
        &self,
        id: String,
        title: String,
    ) -> std::result::Result<BranchDirectoryEntry, AgentError> {
        self.rename_branch(&id, &title).await
    }
    pub async fn read(
        &self,
        line: String,
        query: TimelineQuery,
    ) -> std::result::Result<TimelineQueryReply, AgentError> {
        if query.include_publishing {
            return Err(AgentError::InvalidInput(
                "a line read stops at the published head".into(),
            ));
        }
        self.line(line.clone())?;
        let continuation = query
            .page
            .as_ref()
            .and_then(|page| page.after.as_ref())
            .filter(|cursor| cursor.binding == plain_binding(&line))
            .and_then(|cursor| match cursor.keys.as_slice() {
                [
                    QueryValue::Value { value },
                    QueryValue::Value { value: through },
                ] => Some((value.as_u64()?, through.as_u64()?)),
                _ => None,
            });
        let plain = matches!(query.query.select, QuerySelect::Events)
            && query.scope != TimelineQueryScope::Chain
            && query.query.filter.is_none()
            && query.query.group_by.is_empty()
            && query.query.pick.is_none()
            && query.query.order_by.is_empty()
            && (query.page.as_ref().is_none_or(|page| page.after.is_none())
                || continuation.is_some());
        if !plain {
            return self.query(&line, query).await;
        }
        let head = self
            .head(&line)
            .ok_or_else(|| AgentError::UnknownBranch(line.clone()))?;
        let (after, carried) = match (&query.from, continuation) {
            (Some(from), None) if from.branch_id == line => (from.sequence.saturating_sub(1), None),
            (Some(_), None) => {
                return Err(AgentError::InvalidInput(
                    "an event read starts in the line it reads".into(),
                ));
            }
            (None, Some((sequence, through))) => (sequence, Some(through)),
            (None, None) => (0, None),
            (Some(_), Some(_)) => {
                return Err(AgentError::InvalidInput(
                    "a continuation and a start position cannot both be given".into(),
                ));
            }
        };
        let limit = match &query.page {
            Some(page) => usize::try_from(page.limit.get()).unwrap_or(usize::MAX),
            None => {
                return Err(AgentError::InvalidInput(
                    "an event read names its page size".into(),
                ));
            }
        };
        let frozen = carried.or(query.through).unwrap_or(head);
        let events = self.page(&line, after, limit, frozen).await?;
        let reached = events.last().map(|event| event.sequence).unwrap_or(after);
        let next = (reached < frozen).then(|| dim_agent_runtime::QueryCursor {
            binding: plain_binding(&line),
            keys: vec![
                dim_agent_runtime::QueryValue::Value {
                    value: serde_json::json!(reached),
                },
                dim_agent_runtime::QueryValue::Value {
                    value: serde_json::json!(frozen),
                },
            ],
        });
        Ok(TimelineQueryReply {
            through: frozen,
            result: QueryOutput::Events {
                events: events
                    .into_iter()
                    .map(|event| QueryEvent {
                        group: vec![],
                        position: TimelinePosition {
                            branch_id: line.clone(),
                            sequence: event.sequence,
                        },
                        event,
                    })
                    .collect(),
            },
            next,
        })
    }
    pub async fn page_end(
        &self,
        id: String,
        after: u64,
        limit: u64,
        through: u64,
    ) -> std::result::Result<u64, AgentError> {
        let head = self
            .head(&id)
            .ok_or_else(|| AgentError::UnknownBranch(id.clone()))?;
        if limit == 0 {
            return Err(AgentError::InvalidInput(
                "a page keeps at least one fact".into(),
            ));
        }
        if after > through || through > head {
            return Err(AgentError::InvalidInput("future Timeline cursor".into()));
        }
        let target = after.saturating_add(limit).min(through);
        if let Some(context) = self.owned_context(&id) {
            let timeline = context.timeline();
            timeline.batch_end(after).await?;
            timeline.batch_end(through).await?;
            timeline.batch_end_at(target).await
        } else {
            let key = TimelineKey {
                session_id: self.session_id.clone(),
                branch_id: id,
            };
            self.store.batch_end(&key, after).await?;
            self.store.batch_end(&key, through).await?;
            self.store.batch_end_at(&key, target).await
        }
    }
    pub async fn batch_end(
        &self,
        id: String,
        sequence: u64,
    ) -> std::result::Result<(), AgentError> {
        self.batch_end_of(&id, sequence).await
    }
    pub async fn create(
        &self,
        line: CreateLine,
        cancelled: Arc<
            dyn Fn() -> BoxFuture<'static, std::result::Result<(), Error>> + Send + Sync,
        >,
    ) -> std::result::Result<String, AgentError> {
        let admission = CancellationToken::new();
        let cancel_on_drop = admission.clone().drop_guard();
        let caller = admission.clone();
        let open = line.open.map(|open| ToolOpen {
            idle_notice: if open.idle_notice {
                IdleNotice::Steer
            } else {
                IdleNotice::None
            },
            max_open_lines: usize::try_from(open.max_open_lines).unwrap_or(usize::MAX),
        });
        let created = self.create_child(
            line.parent,
            line.at,
            line.options,
            line.creation_key,
            Admit {
                cancel: admission,
                open,
            },
            First::Plain,
        );
        tokio::pin!(created);
        let created = tokio::select! {
            result = &mut created => result,
            _ = cancelled() => {
                caller.cancel();
                created.await
            }
        };
        cancel_on_drop.disarm();
        Ok(match created? {
            Creation::Created(branch) | Creation::Reused(branch) => branch,
            Creation::Moved(_) => {
                unreachable!("a creation without a fixed position is never moved")
            }
        })
    }
    pub async fn display(
        &self,
        id: String,
    ) -> std::result::Result<read::DirectoryDisplay, AgentError> {
        read::display(self, id).await
    }
    pub fn end_committed(&self, id: String) -> std::result::Result<bool, AgentError> {
        let entry = self.line(id)?;
        Ok(entry.state != BranchDirectoryState::Open)
    }
    pub async fn adopted_configuration(
        &self,
        id: String,
        through: Option<u64>,
    ) -> std::result::Result<read::AdoptedConfiguration, AgentError> {
        read::adopted_configuration(self, id, through).await
    }
}

pub struct ReplaceLine {
    pub parent: String,
    pub at: u64,
    pub checked_at: u64,
    pub from: String,
    pub options: BranchOptions,
    pub creation_key: String,
    pub input: InputMessageData,
}

pub struct Replacement {
    pub branch: String,
    pub event: Arc<AgentEvent>,
}

pub enum ReplaceOutcome {
    Created {
        branch: String,
        event: Arc<AgentEvent>,
    },
    Repeated {
        branch: String,
        event: Arc<AgentEvent>,
    },
    Moved {
        input: InputMessageData,
    },
}

enum Creation {
    Created(String),
    Reused(String),
    Moved(Option<InputMessageData>),
}

struct Admit {
    cancel: CancellationToken,
    open: Option<ToolOpen>,
}

enum First {
    Plain,
    Replace {
        expected: u64,
        input: InputMessageData,
    },
}

pub async fn replacement(tree: &TimelineTree, creation_key: &str) -> Result<Option<Replacement>> {
    tree.replacement(creation_key).await
}

pub async fn replace(tree: &TimelineTree, line: ReplaceLine) -> Result<ReplaceOutcome> {
    tree.replace(line).await
}

pub async fn lock_default(tree: &TimelineTree, expected: &str) -> Option<OwnedMutexGuard<()>> {
    let operations = tree.operations.clone().lock_owned().await;
    let state = tree.state.lock().unwrap();
    (!state.closing && state.default == expected).then_some(operations)
}

impl TimelineTree {
    async fn replacement(&self, creation_key: &str) -> Result<Option<Replacement>> {
        let Some((info, ready)) = self.creation_by_key(creation_key) else {
            return Ok(None);
        };
        if !info.replace {
            return Ok(None);
        }
        if let Some(ready) = ready {
            Self::await_branch(ready).await?;
        }
        let Some(context) = self.owned_context(&info.id) else {
            if self.state.lock().unwrap().ended.contains_key(&info.id) {
                return Err(AgentError::BranchEnded(info.id));
            }
            return Err(AgentError::UnknownBranch(info.id));
        };
        Self::published(context.timeline(), context.timeline().committed()).await?;
        let Some(event) = context.face().lookup(creation_key.to_owned()).await? else {
            return Err(AgentError::Storage(
                "a replacement branch carries no message".into(),
            ));
        };
        Ok(Some(Replacement {
            branch: info.id,
            event,
        }))
    }

    async fn replace(&self, line: ReplaceLine) -> Result<ReplaceOutcome> {
        let source = line.options.source.clone();
        let creates = match self
            .create_child(
                line.parent.clone(),
                line.at,
                line.options,
                Some(line.creation_key.clone()),
                Admit {
                    cancel: CancellationToken::new(),
                    open: None,
                },
                First::Replace {
                    expected: line.checked_at,
                    input: line.input,
                },
            )
            .await?
        {
            Creation::Created(_) => true,
            Creation::Reused(_) => false,
            Creation::Moved(input) => {
                let Some(input) = input else {
                    return Err(AgentError::Storage(
                        "a replacement branch carries no message".into(),
                    ));
                };
                return Ok(ReplaceOutcome::Moved { input });
            }
        };
        let key = line.creation_key.clone();
        let Some(replacement) = self.replacement(&key).await? else {
            return Err(AgentError::Storage(
                "a replacement branch carries no message".into(),
            ));
        };
        let Replacement { branch, event } = replacement;
        if !creates {
            return Ok(ReplaceOutcome::Repeated { branch, event });
        }
        self.set_default_branch(&branch, source, Some(line.from.as_str()))
            .await?;
        Ok(ReplaceOutcome::Created { branch, event })
    }
}
fn same_creation_source(a: &BranchSource, b: &BranchSource) -> bool {
    match (a, b) {
        (BranchSource::Host { .. }, BranchSource::Host { .. })
        | (BranchSource::User { .. }, BranchSource::User { .. }) => true,
        (
            BranchSource::Tool {
                turn_id: at,
                request_id: ar,
                call_id: ac,
            },
            BranchSource::Tool {
                turn_id: bt,
                request_id: br,
                call_id: bc,
            },
        ) => at == bt && ar == br && ac == bc,
        _ => false,
    }
}
fn contiguous_page(
    events: Vec<dim_agent_runtime::QueryEvent>,
    after: u64,
    end: u64,
) -> Result<Vec<Arc<AgentEvent>>> {
    let expected = end - after;
    if events.len() as u64 != expected
        || events.iter().zip(after + 1..=end).any(|(row, sequence)| {
            row.position.sequence != sequence || row.event.sequence != sequence
        })
    {
        return Err(AgentError::Storage(
            "Timeline read contains a sequence gap".into(),
        ));
    }
    Ok(events.into_iter().map(|row| row.event).collect())
}

async fn open_page(
    timeline: &Timeline,
    after: u64,
    limit: usize,
    through: u64,
) -> Result<Vec<Arc<AgentEvent>>> {
    if after >= through || limit == 0 {
        return Ok(vec![]);
    }
    let target = after
        .saturating_add(u64::try_from(limit).unwrap_or(u64::MAX))
        .min(through);
    let end = timeline.batch_end_at(target).await?;
    if end < target || end > through {
        return Err(AgentError::Storage(
            "invalid Timeline batch boundary".into(),
        ));
    }
    let count = end
        .checked_sub(after)
        .and_then(NonZeroU64::new)
        .expect("a page keeps one fact");
    let reply = timeline
        .query(TimelineQuery {
            scope: TimelineQueryScope::Branch,
            from: Some(TimelinePosition {
                branch_id: timeline.branch_id(),
                sequence: after + 1,
            }),
            through: Some(end),
            include_publishing: false,
            query: QuerySpec {
                filter: None,
                select: QuerySelect::Events,
                group_by: vec![],
                pick: None,
                order_by: vec![],
            },
            page: Some(QueryPage {
                limit: count,
                after: None,
            }),
        })
        .await?;
    let QueryOutput::Events { events } = reply.result else {
        unreachable!("event selection returns events")
    };
    contiguous_page(events, after, end)
}
