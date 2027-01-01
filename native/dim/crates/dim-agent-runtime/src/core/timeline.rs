#[cfg(feature = "testing")]
use super::keys::KeyFilter;
use crate::{
    AgentError, BoxFuture, FaultReporter, QueryComparison, QueryFilter, QueryOperand, QueryOutput,
    QueryPage, QuerySelect, QuerySpec, QueryValue, Result, StoredEvent, TimelineKey, TimelineQuery,
    TimelineQueryScope, TimelineStore,
};
use dim_agent_types::{
    AgentEvent, EventDraft, EventKind, InputMessageData, InterruptScope, ProjectionCheckpoint,
    RecoverySnapshot, StopInterruptData, TimelinePosition, TurnEndData, TurnOutcome,
};
use rutis::host::{CtxHost, InstanceId};
use rutis::service;
use rutis::{Ctx, Event};
#[cfg(feature = "testing")]
use rutis::{Disposer, events::SyncCall, host::ErrorKind};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    num::NonZeroU64,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::watch;
use uuid::Uuid;

tokio::task_local! {
    static PARENT_CALL_ID: String;
}

pub async fn with_parent_call_id<F>(parent_call_id: String, future: F) -> F::Output
where
    F: std::future::Future,
{
    PARENT_CALL_ID.scope(parent_call_id, future).await
}

pub fn current_parent_call_id() -> Option<String> {
    PARENT_CALL_ID.try_with(Clone::clone).ok()
}

fn inherit_parent(drafts: &mut [EventDraft]) {
    if let Some(parent) = current_parent_call_id() {
        for draft in drafts {
            if draft.parent_call_id.is_none() {
                draft.parent_call_id = Some(parent.clone());
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
struct BeforeCommit {
    #[serde(skip)]
    name: String,
    draft: EventDraft,
    #[serde(skip)]
    steps: Mutex<Vec<TraceStep>>,
}
impl Event for BeforeCommit {
    const NAME: &'static str = "";
    type Value = EventDraft;
    fn name(&self) -> &str {
        &self.name
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceStep {
    pub handler: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<EventDraft>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimelineTrace {
    pub event_id: String,
    pub original: EventDraft,
    pub steps: Vec<TraceStep>,
}

/// A recovery snapshot and the event it is anchored to.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnchoredSnapshot {
    pub snapshot: RecoverySnapshot,
    pub anchor: Arc<AgentEvent>,
}

#[derive(Debug, Clone)]
pub struct ContextHistory {
    pub checkpoint: Option<ProjectionCheckpoint>,
    pub ancestry: Vec<String>,
    pub events: Vec<Arc<AgentEvent>>,
    pub positions: Vec<TimelinePosition>,
}

#[derive(Clone)]
pub struct Timeline(Arc<Inner>);
struct Inner {
    ctx: Ctx,
    before_name: String,
    before_hooks: Arc<AtomicUsize>,
    key: TimelineKey,
    ancestors: Vec<(String, u64)>,
    store: Arc<dyn TimelineStore>,
    restored_sequence: u64,
    data: Mutex<Data>,
    commit: Mutex<()>,
    changed: watch::Sender<(u64, bool)>,
    faults: FaultReporter,
}
#[derive(Debug, Clone)]
pub(crate) struct SubmissionInput {
    pub id: String,
    pub sequence: u64,
}
pub(crate) enum Appended {
    Written(Arc<AgentEvent>),
    Existing(u64),
    Moved,
}
pub(crate) enum AppendedBatch {
    Written(Vec<Arc<AgentEvent>>),
    Existing(Vec<u64>),
}
#[derive(Default)]
struct Data {
    hot: VecDeque<StoredEvent>,
    allocated: u64,
    published: u64,
    last_input_sequence: u64,
    closing: bool,
    closed: bool,
    failure: Option<AgentError>,
    reader_active: bool,
}
impl Data {
    fn accepts_appends(&self) -> bool {
        !self.closing && self.failure.is_none() && self.allocated == self.published
    }

    fn pending_turn_interrupt(&self) -> Option<&str> {
        let mut reason = None;
        for record in self.hot.iter().rev() {
            match &record.event.kind {
                EventKind::TurnStart(_) | EventKind::TurnEnd(_) => break,
                EventKind::StopInterrupt(stop) => reason = Some(stop.reason.as_str()),
                _ => {}
            }
        }
        reason
    }

    fn hot_get(&self, sequence: u64) -> Option<&StoredEvent> {
        let first = self.hot.front()?.event.sequence;
        let offset = usize::try_from(sequence.checked_sub(first)?).ok()?;
        let record = self.hot.get(offset)?;
        debug_assert_eq!(record.event.sequence, sequence);
        Some(record)
    }

    fn hot_tail(&self, after: u64, through: u64) -> Vec<Arc<AgentEvent>> {
        if through <= after {
            return Vec::new();
        }
        let Some(first) = self.hot.front().map(|r| r.event.sequence) else {
            return Vec::new();
        };
        let last = self.hot.back().map_or(0, |r| r.event.sequence);
        let start_seq = after.saturating_add(1).max(first);
        let end_seq = through.min(last);
        if start_seq > end_seq {
            return Vec::new();
        }
        let start = usize::try_from(start_seq - first).unwrap_or(self.hot.len());
        let count = usize::try_from(end_seq - start_seq + 1).unwrap_or(0);
        self.hot
            .iter()
            .skip(start)
            .take(count)
            .map(|record| record.event.clone())
            .collect()
    }
}
#[service]
impl Timeline {
    #[cfg(feature = "testing")]
    pub fn new(
        ctx: Ctx,
        key: TimelineKey,
        ancestors: Vec<(String, u64)>,
        store: Arc<dyn TimelineStore>,
    ) -> Self {
        Self::branch(
            ctx.instance(),
            ctx,
            key,
            ancestors,
            store,
            0,
            FaultReporter::default(),
        )
    }

    pub(crate) fn branch(
        instance: InstanceId,
        ctx: Ctx,
        key: TimelineKey,
        ancestors: Vec<(String, u64)>,
        store: Arc<dyn TimelineStore>,
        sequence: u64,
        faults: FaultReporter,
    ) -> Self {
        Self(Arc::new(Inner {
            ctx,
            before_name: format!("dim/timeline/{instance}/before"),
            before_hooks: Arc::new(AtomicUsize::new(0)),
            key,
            ancestors,
            store,
            restored_sequence: sequence,
            data: Mutex::new(Data {
                allocated: sequence,
                published: sequence,
                last_input_sequence: sequence,
                ..Default::default()
            }),
            commit: Mutex::new(()),
            changed: watch::channel((sequence, false)).0,
            faults,
        }))
    }
    pub(crate) fn key(&self) -> &TimelineKey {
        &self.0.key
    }
    pub fn branch_id(&self) -> String {
        self.0.key.branch_id.clone()
    }

    pub fn ancestors(&self) -> Vec<(String, u64)> {
        self.0.ancestors.clone()
    }
    pub(crate) fn restored_sequence(&self) -> u64 {
        self.0.restored_sequence
    }
    pub fn append(&self, original: EventDraft) -> std::result::Result<Arc<AgentEvent>, AgentError> {
        let mut events = self.append_batch(vec![original])?;
        Ok(events.pop().expect("single-event batch returned one event"))
    }
    pub fn append_with_create_at(
        &self,
        original: EventDraft,
        create_at: u64,
    ) -> std::result::Result<Arc<AgentEvent>, AgentError> {
        let mut events =
            self.append_batch_registered_with_create_at(vec![original], Some(create_at), |_| {
                Ok(())
            })?;
        Ok(events.pop().expect("single-event batch returned one event"))
    }
    /// Writes a batch of events, all or none.
    pub fn append_batch(&self, originals: Vec<EventDraft>) -> Result<Vec<Arc<AgentEvent>>> {
        self.append_batch_registered(originals, |_| Ok(()))
    }
    /// Writes a batch only while the last allocated sequence is still
    /// `expected`.
    ///
    /// When another batch was written after `expected`, published or not, it
    /// writes nothing and returns no events.
    pub fn append_at(
        &self,
        expected: u64,
        originals: Vec<EventDraft>,
    ) -> Result<Option<Vec<Arc<AgentEvent>>>> {
        self.append_at_guarded(expected, originals, None)
    }
    pub(super) fn append_at_guarded(
        &self,
        expected: u64,
        originals: Vec<EventDraft>,
        progress: Option<&super::DispatchProgress>,
    ) -> Result<Option<Vec<Arc<AgentEvent>>>> {
        let mut moved = false;
        let written = self.append_batch_registered_with_create_at(originals, None, |_| {
            if self.committed() != expected {
                moved = true;
                return Err(AgentError::Cancelled("timeline position moved".into()));
            }
            progress.map(super::DispatchProgress::admission).transpose()
        });
        match written {
            Err(_) if moved => Ok(None),
            written => written.map(Some),
        }
    }
    pub(crate) fn append_batch_registered(
        &self,
        originals: Vec<EventDraft>,
        register: impl FnOnce(&[Arc<AgentEvent>]) -> Result<()>,
    ) -> Result<Vec<Arc<AgentEvent>>> {
        self.append_batch_registered_with_create_at(originals, None, register)
    }
    fn append_batch_registered_with_create_at<G>(
        &self,
        mut originals: Vec<EventDraft>,
        create_at: Option<u64>,
        register: impl FnOnce(&[Arc<AgentEvent>]) -> Result<G>,
    ) -> Result<Vec<Arc<AgentEvent>>> {
        inherit_parent(&mut originals);
        let _append = AppendGuard::enter()?;
        let _commit = self.0.commit.lock().unwrap();
        self.commit(originals, create_at, register)
    }
    pub(crate) async fn input_checked(
        &self,
        data: InputMessageData,
        expected: Option<u64>,
        admit: impl FnOnce() -> Result<()>,
    ) -> Result<Appended> {
        let mut checked_through = 0;
        let mut matched = HashMap::new();
        loop {
            if let Some(id) = data.submission_id.as_deref() {
                let through = self.committed();
                if through > checked_through {
                    let from = (checked_through > 0).then_some(checked_through + 1);
                    self.submissions_in(&[id], from, through, &mut matched)
                        .await?;
                    checked_through = through;
                }
            }
            let _append = AppendGuard::enter()?;
            let _commit = self.0.commit.lock().unwrap();
            if expected.is_some_and(|expected| self.committed() != expected) {
                return Ok(Appended::Moved);
            }
            if let Some(id) = data.submission_id.as_deref() {
                let ids = HashSet::from([id]);
                if !self.scan_hot_submissions(&ids, checked_through, &mut matched)? {
                    continue;
                }
            }
            if let Some(input) = data.submission_id.as_deref().and_then(|id| matched.get(id)) {
                return Ok(Appended::Existing(input.sequence));
            }
            admit()?;
            let mut events =
                self.commit(vec![EventKind::InputMessage(data).into()], None, |_| Ok(()))?;
            return Ok(Appended::Written(
                events.pop().expect("single-event batch returned one event"),
            ));
        }
    }
    pub(crate) async fn inputs_checked(
        &self,
        inputs: Vec<InputMessageData>,
        admit: impl FnOnce() -> Result<()>,
    ) -> Result<AppendedBatch> {
        let mut ids = HashSet::with_capacity(inputs.len());
        let mut ordered = Vec::with_capacity(inputs.len());
        for input in &inputs {
            let Some(id) = input.submission_id.as_deref() else {
                return Err(AgentError::InvalidInput(
                    "every input in a batch must carry a submission id".into(),
                ));
            };
            if !ids.insert(id) {
                return Err(AgentError::InvalidInput(format!(
                    "submission id {id} appears more than once in one batch"
                )));
            }
            ordered.push(id);
        }
        let mut checked_through = 0;
        let mut matched = HashMap::new();
        loop {
            let through = self.committed();
            if through > checked_through {
                let from = (checked_through > 0).then_some(checked_through + 1);
                self.submissions_in(&ordered, from, through, &mut matched)
                    .await?;
                checked_through = through;
            }
            let _append = AppendGuard::enter()?;
            let _commit = self.0.commit.lock().unwrap();
            if !self.scan_hot_submissions(&ids, checked_through, &mut matched)? {
                continue;
            }
            let mut found = Vec::with_capacity(inputs.len());
            let mut pending = Vec::new();
            for &id in &ordered {
                match matched.get(id) {
                    Some(input) => found.push(input.sequence),
                    None => pending.push(id),
                }
            }
            if pending.is_empty() {
                return Ok(AppendedBatch::Existing(found));
            }
            if !found.is_empty() {
                return Err(AgentError::PartialSubmission(pending.join(", ")));
            }
            admit()?;
            let events = self.commit(
                inputs
                    .into_iter()
                    .map(|input| EventKind::InputMessage(input).into())
                    .collect(),
                None,
                |_| Ok(()),
            )?;
            return Ok(AppendedBatch::Written(events));
        }
    }
    pub(crate) async fn submission(
        &self,
        id: &str,
        through: u64,
    ) -> Result<Option<SubmissionInput>> {
        let mut matched = HashMap::new();
        self.submissions_in(&[id], None, through, &mut matched)
            .await?;
        Ok(matched.remove(id))
    }
    async fn submissions_in(
        &self,
        ids: &[&str],
        from: Option<u64>,
        through: u64,
        matched: &mut HashMap<String, SubmissionInput>,
    ) -> Result<()> {
        const SUBMISSION_QUERY_CHUNK_IDS: usize = 500;
        debug_assert_eq!(
            ids.iter()
                .copied()
                .collect::<std::collections::HashSet<_>>()
                .len(),
            ids.len(),
            "submissions_in requires distinct submission ids"
        );
        if ids.is_empty() || through == 0 || from.is_some_and(|start| start > through) {
            return Ok(());
        }
        let from = from.map(|sequence| TimelinePosition {
            branch_id: self.0.key.branch_id.clone(),
            sequence,
        });
        for chunk in ids.chunks(SUBMISSION_QUERY_CHUNK_IDS) {
            let single = match chunk {
                [id] => Some(*id),
                _ => None,
            };
            let id_filter = match single {
                Some(id) => QueryFilter::Compare {
                    left: QueryOperand::Field {
                        path: "data.submission_id".into(),
                    },
                    comparison: QueryComparison::Eq,
                    right: QueryOperand::Value { value: id.into() },
                },
                None => QueryFilter::In {
                    value: QueryOperand::Field {
                        path: "data.submission_id".into(),
                    },
                    values: chunk.iter().map(|id| (*id).into()).collect(),
                },
            };
            let fields = if single.is_some() {
                vec!["id".into(), "position.sequence".into()]
            } else {
                vec![
                    "data.submission_id".into(),
                    "id".into(),
                    "position.sequence".into(),
                ]
            };
            let limit = NonZeroU64::new((chunk.len() + 1) as u64)
                .expect("submission batch limit is nonzero");
            let reply = self
                .query(TimelineQuery {
                    scope: TimelineQueryScope::Branch,
                    from: from.clone(),
                    through: Some(through),
                    include_publishing: true,
                    query: QuerySpec {
                        filter: Some(QueryFilter::And {
                            conditions: vec![
                                QueryFilter::Compare {
                                    left: QueryOperand::Field {
                                        path: "kind".into(),
                                    },
                                    comparison: QueryComparison::Eq,
                                    right: QueryOperand::Value {
                                        value: "input/message".into(),
                                    },
                                },
                                id_filter,
                            ],
                        }),
                        select: QuerySelect::Fields { fields },
                        group_by: Vec::new(),
                        pick: None,
                        order_by: Vec::new(),
                    },
                    page: Some(QueryPage { limit, after: None }),
                })
                .await?;
            let QueryOutput::Rows { rows } = reply.result else {
                unreachable!("submission lookup selects input identities")
            };
            for row in rows {
                let (submission_id, id, sequence) = if let Some(single_id) = single {
                    let Ok(
                        [
                            QueryValue::Value {
                                value: serde_json::Value::String(id),
                            },
                            QueryValue::Value {
                                value: serde_json::Value::Number(sequence),
                            },
                        ],
                    ) = <[_; 2]>::try_from(row.values)
                    else {
                        return Err(AgentError::fault(
                            "timeline.input",
                            "a submission has no event identity or position",
                        ));
                    };
                    (single_id.to_owned(), id, sequence)
                } else {
                    let Ok(
                        [
                            QueryValue::Value {
                                value: serde_json::Value::String(submission_id),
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
                            "timeline.input",
                            "a submission has no event identity or position",
                        ));
                    };
                    (submission_id, id, sequence)
                };
                let sequence = sequence
                    .as_u64()
                    .expect("event sequences are unsigned integers");
                if matched
                    .insert(submission_id.clone(), SubmissionInput { id, sequence })
                    .is_some()
                {
                    return Err(AgentError::AmbiguousSubmission(submission_id));
                }
            }
        }
        Ok(())
    }
    fn commit<G>(
        &self,
        originals: Vec<EventDraft>,
        create_at: Option<u64>,
        register: impl FnOnce(&[Arc<AgentEvent>]) -> Result<G>,
    ) -> Result<Vec<Arc<AgentEvent>>> {
        if let Some(error) = self.0.faults.failure().filter(AgentError::is_storage) {
            return Err(error);
        }
        let first_sequence = {
            let data = self.0.data.lock().unwrap();
            if let Some(error) = &data.failure {
                return Err(error.clone());
            }
            if data.closing {
                return Err(AgentError::Closed(self.0.key.branch_id.clone()));
            }
            data.allocated + 1
        };
        let has_before = self.0.before_hooks.load(Ordering::Acquire) > 0;
        let mut records = Vec::with_capacity(originals.len());
        let mut events = Vec::with_capacity(originals.len());
        for original in originals {
            let (original, mut draft, mut steps) = if !has_before {
                (None, original, Vec::new())
            } else {
                let offered = Arc::new(BeforeCommit {
                    name: self.0.before_name.clone(),
                    draft: original.clone(),
                    steps: Mutex::default(),
                });
                let result = self
                    .0
                    .ctx
                    .waterfall(offered.clone())
                    .sync(|offered| Ok(Some(offered.draft.clone())));
                match result {
                    Ok(Some(draft)) => {
                        let steps = std::mem::take(&mut *offered.steps.lock().unwrap());
                        (Some(original), draft, steps)
                    }
                    Ok(None) => (None, original, Vec::new()),
                    Err(error) => {
                        tracing::warn!(
                            branch = %self.0.key.branch_id,
                            error = %error,
                            "timeline before hook failed; committing original event"
                        );
                        (None, original, Vec::new())
                    }
                }
            };
            let event_id = draft
                .id
                .or_else(|| original.as_ref().and_then(|o| o.id.clone()))
                .unwrap_or_else(|| Uuid::now_v7().to_string());
            let create_at = create_at.unwrap_or_else(unix_millis);
            if let Some(kind) = draft.kind.commit_companion(&event_id) {
                records.push(StoredEvent {
                    event: Arc::new(AgentEvent {
                        id: Uuid::now_v7().to_string(),
                        sequence: first_sequence + records.len() as u64,
                        create_at,
                        tags: None,
                        parent_call_id: draft.parent_call_id.clone(),
                        kind,
                    }),
                    trace: None,
                    batch_end: 0,
                });
            }
            let event = Arc::new(AgentEvent {
                id: event_id,
                sequence: first_sequence + records.len() as u64,
                create_at,
                tags: draft.tags,
                parent_call_id: draft.parent_call_id,
                kind: draft.kind,
            });
            let trace = (!steps.is_empty()).then(|| {
                let mut original = original.expect("trace steps require original draft");
                original.kind.commit_companion(&event.id);
                for result in steps.iter_mut().filter_map(|step| step.result.as_mut()) {
                    result.kind.commit_companion(&event.id);
                }
                TimelineTrace {
                    event_id: event.id.clone(),
                    original,
                    steps,
                }
            });
            events.push(event.clone());
            records.push(StoredEvent {
                event,
                trace,
                batch_end: 0,
            });
        }
        let last_sequence = events
            .last()
            .ok_or_else(|| AgentError::InvalidInput("timeline batch must not be empty".into()))?
            .sequence;
        for record in &mut records {
            record.batch_end = last_sequence;
        }
        let guard = catch_unwind(AssertUnwindSafe(|| register(&events))).map_err(|_| {
            AgentError::fault("timeline.registration", "registration callback panicked")
        })??;
        {
            let mut data = self.0.data.lock().unwrap();
            if let Some(error) = &data.failure {
                return Err(error.clone());
            }
            if data.closing {
                return Err(AgentError::Closed(self.0.key.branch_id.clone()));
            }
            data.allocated = last_sequence;
            if let Some(sequence) = records
                .iter()
                .rev()
                .find(|record| matches!(record.event.kind, EventKind::InputMessage(_)))
                .map(|record| record.event.sequence)
            {
                data.last_input_sequence = sequence;
            }
            data.hot.extend(records.iter().cloned());
        }
        drop(guard);
        let weak = Arc::downgrade(&self.0);
        let result = self.0.store.append(
            self.0.key.clone(),
            records,
            Box::new(move |result| {
                if let Some(inner) = weak.upgrade() {
                    Timeline(inner).publish(last_sequence, result);
                }
            }),
        );
        if let Err(error) = result {
            self.publish(last_sequence, Err(error.clone()));
            return Err(error);
        }
        Ok(events)
    }
    fn publish(&self, sequence: u64, result: Result<()>) {
        let mut data = self.0.data.lock().unwrap();
        if data.failure.is_some() {
            return;
        }
        if let Err(error) = result {
            data.failure = Some(error.clone());
            let published = data.published;
            data.allocated = published;
            data.last_input_sequence = data.last_input_sequence.min(published);
            let reader_active = data.reader_active;
            data.hot
                .retain(|r| reader_active && r.event.sequence <= published);
            data.closed = true;
            self.0.changed.send_replace((published, true));
            drop(data);
            self.0.faults.report(error);
            return;
        }
        data.published = sequence;
        data.closed = data.closing && data.published == data.allocated;
        if data.closed && !data.reader_active {
            data.hot.clear();
        }
        self.0.changed.send_replace((data.published, data.closed));
    }
    pub fn sequence(&self) -> u64 {
        self.0.data.lock().unwrap().published
    }
    pub fn committed(&self) -> u64 {
        self.0.data.lock().unwrap().allocated
    }
    pub fn has_pending(&self) -> bool {
        let data = self.0.data.lock().unwrap();
        data.failure.is_none() && data.allocated > data.published
    }
    pub fn failure(&self) -> Option<crate::SessionFault> {
        let data = self.0.data.lock().unwrap();
        self.failure_in(&data).map(Into::into)
    }
    fn failure_in(&self, data: &Data) -> Option<AgentError> {
        data.failure
            .clone()
            .or_else(|| self.0.faults.failure().filter(AgentError::is_storage))
    }
    fn scan_hot_submissions(
        &self,
        ids: &HashSet<&str>,
        checked_through: u64,
        matched: &mut HashMap<String, SubmissionInput>,
    ) -> Result<bool> {
        let data = self.0.data.lock().unwrap();
        if let Some(error) = self.failure_in(&data) {
            return Err(error);
        }
        if data.last_input_sequence <= checked_through {
            return Ok(true);
        }
        let Some(first) = data.hot.front().map(|record| record.event.sequence) else {
            return Ok(false);
        };
        let Some(last) = data.hot.back().map(|record| record.event.sequence) else {
            return Ok(false);
        };
        if first > checked_through + 1 || last != data.allocated {
            return Ok(false);
        }
        let start = (checked_through + 1 - first) as usize;
        for record in data.hot.iter().skip(start) {
            if let EventKind::InputMessage(message) = &record.event.kind
                && let Some(submission_id) = message.submission_id.as_deref()
                && ids.contains(submission_id)
                && matched
                    .insert(
                        submission_id.to_owned(),
                        SubmissionInput {
                            id: record.event.id.clone(),
                            sequence: record.event.sequence,
                        },
                    )
                    .is_some()
            {
                return Err(AgentError::AmbiguousSubmission(submission_id.to_owned()));
            }
        }
        Ok(true)
    }
    fn through(&self, through: Option<u64>) -> Result<u64> {
        through.map_or_else(|| Ok(self.committed()), |through| self.bound(through))
    }
    pub fn bound(&self, through: u64) -> Result<u64> {
        let data = self.0.data.lock().unwrap();
        if through > data.allocated {
            if let Some(error) = self.failure_in(&data) {
                return Err(error);
            }
            return Err(AgentError::InvalidInput(format!(
                "future timeline sequence {through}"
            )));
        }
        Ok(through)
    }
    async fn anchor(&self, branch: &str, sequence: u64) -> Result<Option<Arc<AgentEvent>>> {
        if branch == self.0.key.branch_id {
            let hot = self.0.data.lock().unwrap();
            if let Some(record) = hot.hot_get(sequence) {
                return Ok(Some(record.event.clone()));
            }
        }
        let key = TimelineKey {
            session_id: self.0.key.session_id.clone(),
            branch_id: branch.into(),
        };
        let scope = crate::TimelineReadScope {
            key,
            through: sequence,
            segments: vec![crate::TimelineReadSegment {
                branch_id: branch.into(),
                from: sequence,
                through: sequence,
                stored_through: sequence,
                tail: vec![],
            }],
        };
        let result = self
            .0
            .store
            .query(
                &scope,
                &QuerySpec {
                    filter: None,
                    select: QuerySelect::Events,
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
        let QueryOutput::Events { events } = result.result else {
            unreachable!("event selection returns events")
        };
        Ok(events.into_iter().next().map(|row| row.event))
    }

    pub async fn query(&self, query: crate::TimelineQuery) -> Result<crate::TimelineQueryReply> {
        query.query.validate(query.page.as_ref())?;
        if query.through.is_none() && query.page.as_ref().is_some_and(|page| page.after.is_some()) {
            return Err(AgentError::InvalidInput(
                "continued queries require the original through".into(),
            ));
        }
        let segment = crate::TimelineReadSegment::from_timeline(
            self,
            query.through,
            query.include_publishing,
        )?;
        let through = segment.through;
        let mut segments = Vec::new();
        if query.scope == TimelineQueryScope::Chain {
            segments.extend(self.0.ancestors.iter().filter(|(_, cut)| *cut > 0).map(
                |(branch, cut)| crate::TimelineReadSegment {
                    branch_id: branch.clone(),
                    from: 1,
                    through: *cut,
                    stored_through: *cut,
                    tail: Vec::new(),
                },
            ));
        }
        segments.push(segment);
        let mut scope = crate::TimelineReadScope {
            key: self.0.key.clone(),
            through,
            segments,
        };
        if let Some(from) = query.from {
            let index = scope
                .segments
                .iter()
                .position(|segment| segment.branch_id == from.branch_id)
                .ok_or_else(|| {
                    AgentError::InvalidInput("query start is outside its branch scope".into())
                })?;
            if from.sequence == 0 || from.sequence > scope.segments[index].through {
                return Err(AgentError::InvalidInput(
                    "query start is outside its sequence range".into(),
                ));
            }
            scope.segments.drain(..index);
            let first = &mut scope.segments[0];
            first.from = from.sequence;
            first.tail.retain(|event| event.sequence >= from.sequence);
        }
        let result = self
            .0
            .store
            .query(&scope, &query.query, query.page.as_ref())
            .await?;
        Ok(crate::TimelineQueryReply {
            through: scope.through,
            result: result.result,
            next: result.next,
        })
    }
    pub async fn batch_end(&self, sequence: u64) -> Result<()> {
        self.0.store.batch_end(&self.0.key, sequence).await
    }
    pub async fn batch_end_at(&self, sequence: u64) -> Result<u64> {
        self.bound(sequence)?;
        if sequence == 0 {
            return Ok(0);
        }
        {
            let data = self.0.data.lock().unwrap();
            if let Some(record) = data.hot_get(sequence) {
                return Ok(record.batch_end);
            }
        }
        self.0.store.batch_end_at(&self.0.key, sequence).await
    }
    pub fn segments(&self, through: u64) -> Result<Vec<(String, u64)>> {
        let through = self.through(Some(through))?;
        Ok(self
            .0
            .ancestors
            .iter()
            .cloned()
            .chain(std::iter::once((self.0.key.branch_id.clone(), through)))
            .filter(|(_, cut)| *cut > 0)
            .collect())
    }

    /// The newest recovery snapshot saved by `interpreter` on `branch` at or
    /// below `cut`, with the event it is anchored to.
    ///
    /// `branch` is this line or one of its ancestors, and `cut` lies within
    /// that segment of this line's history. A snapshot whose anchor event is
    /// missing or has another identity is not returned. Reading the
    /// snapshot's state is the interpreter's job.
    pub async fn snapshot(
        &self,
        branch: String,
        cut: u64,
        interpreter: String,
    ) -> Result<Option<AnchoredSnapshot>> {
        let limit = if branch == self.0.key.branch_id {
            self.through(Some(cut))?
        } else {
            self.0
                .ancestors
                .iter()
                .find(|(id, _)| *id == branch)
                .map(|(_, cut)| *cut)
                .ok_or_else(|| {
                    AgentError::InvalidInput(format!("{branch} is not in this line's history"))
                })?
        };
        if cut == 0 || cut > limit {
            return Ok(None);
        }
        let key = TimelineKey {
            session_id: self.0.key.session_id.clone(),
            branch_id: branch.clone(),
        };
        let Some(snapshot) = self
            .0
            .store
            .latest_snapshot(&key, cut, &interpreter)
            .await?
        else {
            return Ok(None);
        };
        if snapshot.interpreter != interpreter || snapshot.sequence == 0 || snapshot.sequence > cut
        {
            return Ok(None);
        }
        let Some(anchor) = self.anchor(&branch, snapshot.sequence).await? else {
            return Ok(None);
        };
        if anchor.id != snapshot.event_id || anchor.sequence != snapshot.sequence {
            return Ok(None);
        }
        Ok(Some(AnchoredSnapshot { snapshot, anchor }))
    }
    pub async fn save_snapshot(&self, snapshot: RecoverySnapshot) -> Result<()> {
        self.through(Some(snapshot.sequence))?;
        let mut changed = self.watch();
        loop {
            if let Some(error) = self.failure().map(AgentError::from) {
                return Err(error);
            }
            if self.sequence() >= snapshot.sequence {
                break;
            }
            changed
                .changed()
                .await
                .map_err(|_| AgentError::Closed(self.0.key.branch_id.clone()))?;
        }
        self.0.store.save_snapshot(&self.0.key, snapshot).await
    }
    pub(crate) fn read(&self, after: u64) -> EventReader {
        self.0.data.lock().unwrap().reader_active = true;
        EventReader {
            timeline: self.clone(),
            next: after.saturating_add(1),
            changed: self.0.changed.subscribe(),
        }
    }
    pub(crate) fn any_undispatched_after(
        &self,
        after: u64,
        predicate: fn(&AgentEvent) -> bool,
    ) -> bool {
        let data = self.0.data.lock().unwrap();
        data.hot
            .iter()
            .rev()
            .take_while(|record| record.event.sequence > after)
            .any(|record| predicate(&record.event))
    }
    pub(crate) fn dispatched(&self, sequence: u64) {
        let mut data = self.0.data.lock().unwrap();
        while data
            .hot
            .front()
            .is_some_and(|r| r.event.sequence <= sequence)
        {
            data.hot.pop_front();
        }
    }
    fn watch(&self) -> watch::Receiver<(u64, bool)> {
        self.0.changed.subscribe()
    }
    pub fn publication_state(&self) -> PublicationState {
        let data = self.0.data.lock().unwrap();
        PublicationState {
            published: data.published,
            closed: data.closed,
        }
    }
    pub async fn published(&self, sequence: u64) -> std::result::Result<(), crate::SessionFault> {
        let mut changed = self.watch();
        loop {
            {
                let (published, closed) = *changed.borrow_and_update();
                if published >= sequence {
                    return Ok(());
                }
                if let Some(error) = self.failure() {
                    return Err(error);
                }
                if closed {
                    return Err(AgentError::Closed("timeline closed".into()).into());
                }
            }
            if changed.changed().await.is_err() {
                return Err(crate::AgentError::Closed("timeline publication".into()).into());
            }
        }
    }
    pub(crate) fn open_tail(&self) -> Option<u64> {
        let data = self.0.data.lock().unwrap();
        data.accepts_appends().then_some(data.published)
    }
    pub(crate) fn lock_tail(&self) -> Option<TailLock<'_>> {
        let commit = self.0.commit.lock().unwrap();
        let data = self.0.data.lock().unwrap();
        if !data.accepts_appends() {
            return None;
        }
        let sequence = data.published;
        drop(data);
        Some(TailLock {
            timeline: self,
            sequence,
            _commit: commit,
        })
    }
    pub(crate) fn thaw(&self) {
        let _commit = self.0.commit.lock().unwrap();
        self.0.data.lock().unwrap().closing = false;
    }
    pub(crate) fn close(&self) -> BoxFuture<'static, Result<()>> {
        let mut changed = self.watch();
        {
            let _commit = self.0.commit.lock().unwrap();
            let mut data = self.0.data.lock().unwrap();
            data.closing = true;
            data.closed = data.failure.is_some() || data.published == data.allocated;
            if data.closed && !data.reader_active {
                data.hot.clear();
            }
            self.0.changed.send_replace((data.published, data.closed));
        }
        let this = self.clone();
        Box::pin(async move {
            loop {
                if let Some(error) = this.failure().map(AgentError::from) {
                    return Err(error);
                }
                if changed.borrow().1 {
                    return Ok(());
                }
                changed.changed().await.map_err(|_| {
                    AgentError::fault("timeline.close", "publication channel ended")
                })?;
            }
        })
    }
}

#[derive(Clone, Copy, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicationState {
    pub published: u64,
    pub closed: bool,
}

/// Registers a transform that runs on each draft inside the commit lock.
///
/// Testing only: product code changes events before writing them, not here.
/// A failing transform commits the original draft.
#[cfg(feature = "testing")]
pub fn before(
    timeline: &Timeline,
    ctx: &Ctx,
    name: impl Into<String>,
    keys: &[&str],
    handler: impl Fn(EventDraft) -> Result<EventDraft> + Send + Sync + 'static,
) -> Result<Disposer> {
    struct BeforeGuard(Arc<AtomicUsize>);
    impl Drop for BeforeGuard {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::AcqRel);
        }
    }
    let name = name.into();
    let keys = KeyFilter::new(keys)?;
    timeline.0.before_hooks.fetch_add(1, Ordering::AcqRel);
    let guard = BeforeGuard(timeline.0.before_hooks.clone());
    let middleware = move |offered: Arc<BeforeCommit>, next: SyncCall<'_, BeforeCommit>| {
        let _keep = &guard;
        let draft = next.next()?.ok_or_else(|| {
            rutis::Error::from(ErrorKind::PluginFailed(
                "the before chain returned no draft".into(),
            ))
        })?;
        let key = draft.kind.key();
        if !keys.matches(key) {
            return Ok(Some(draft));
        }
        let result = handler(draft.clone())?;
        if result.kind.key() != key {
            return Err(rutis::Error::from(ErrorKind::PluginFailed(
                format!("{name} changed the event kind").into(),
            )));
        }
        offered.steps.lock().unwrap().push(TraceStep {
            handler: name.clone(),
            result: (result != draft).then(|| result.clone()),
        });
        Ok(Some(result))
    };
    Ok(ctx
        .listen::<BeforeCommit>()
        .name(timeline.0.before_name.clone())
        .on_sync(middleware)?)
}

#[derive(Clone)]
pub struct Publication(pub(crate) Timeline);
impl Publication {
    pub fn sequence(&self) -> u64 {
        self.0.sequence()
    }
    pub fn watch(&self) -> tokio::sync::watch::Receiver<(u64, bool)> {
        self.0.watch()
    }
    pub fn failure(&self) -> Option<AgentError> {
        self.0.failure().map(AgentError::from)
    }
    pub fn has_pending(&self) -> bool {
        self.0.has_pending()
    }
}

impl crate::TimelineReadSegment {
    pub fn from_timeline(
        timeline: &Timeline,
        through: Option<u64>,
        include_publishing: bool,
    ) -> Result<Self> {
        let data = timeline.0.data.lock().unwrap();
        if let Some(error) = timeline.failure_in(&data)
            && (include_publishing || through.is_some_and(|through| through > data.published))
        {
            return Err(error);
        }
        let visible = if include_publishing {
            data.allocated
        } else {
            data.published
        };
        let through = through.unwrap_or(visible);
        if through > visible {
            return Err(AgentError::InvalidInput(format!(
                "future timeline sequence {through}"
            )));
        }
        Ok(Self {
            branch_id: timeline.0.key.branch_id.clone(),
            from: 1,
            through,
            stored_through: data.published.min(through),
            tail: data.hot_tail(data.published, through),
        })
    }
}

impl Timeline {
    pub async fn restore(
        ctx: Ctx,
        key: TimelineKey,
        ancestors: Vec<(String, u64)>,
        store: Arc<dyn TimelineStore>,
    ) -> Result<Self> {
        let sequence = store.head(&key).await?;
        Ok(Self::branch(
            ctx.instance(),
            ctx,
            key,
            ancestors,
            store,
            sequence,
            FaultReporter::default(),
        ))
    }
}

pub(crate) struct EventReader {
    timeline: Timeline,
    next: u64,
    changed: watch::Receiver<(u64, bool)>,
}
impl Drop for EventReader {
    fn drop(&mut self) {
        let mut data = self.timeline.0.data.lock().unwrap();
        data.reader_active = false;
        let published = data.published;
        data.hot.retain(|record| record.event.sequence > published);
    }
}
impl EventReader {
    pub async fn next(&mut self) -> Result<Option<Arc<AgentEvent>>> {
        loop {
            {
                let data = self.timeline.0.data.lock().unwrap();
                if let Some(error) = &data.failure {
                    return Err(error.clone());
                }
                if self.next <= data.published {
                    let event = data
                        .hot_get(self.next)
                        .expect("dispatcher event remains in hot window")
                        .event
                        .clone();
                    self.next += 1;
                    return Ok(Some(event));
                }
                if data.closed {
                    return Ok(None);
                }
            }
            if self.changed.changed().await.is_err() {
                return Ok(None);
            }
        }
    }
}

pub fn unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock before Unix epoch")
        .as_millis() as u64
}

thread_local! { static APPENDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
struct AppendGuard;
impl AppendGuard {
    fn enter() -> Result<Self> {
        APPENDING.with(|active| {
            if active.replace(true) {
                Err(AgentError::fault(
                    "timeline.before",
                    "nested append is not allowed",
                ))
            } else {
                Ok(Self)
            }
        })
    }
}
impl Drop for AppendGuard {
    fn drop(&mut self) {
        APPENDING.with(|active| active.set(false));
    }
}

pub(crate) struct TailLock<'a> {
    timeline: &'a Timeline,
    sequence: u64,
    _commit: std::sync::MutexGuard<'a, ()>,
}
impl TailLock<'_> {
    pub(crate) fn sequence(&self) -> u64 {
        self.sequence
    }
    pub(crate) fn freeze(self) {
        self.timeline.0.data.lock().unwrap().closing = true;
    }
}

pub fn try_interrupt_turn(timeline: &Timeline, reason: &str) -> Result<Option<u64>> {
    let _append = AppendGuard::enter()?;
    let _commit = timeline.0.commit.lock().unwrap();
    let data = timeline.0.data.lock().unwrap();
    if data.pending_turn_interrupt().is_some() {
        return Ok(None);
    }
    drop(data);
    let mut drafts = vec![
        EventKind::StopInterrupt(StopInterruptData {
            reason: reason.to_owned(),
            scope: InterruptScope::Turn,
        })
        .into(),
    ];
    inherit_parent(&mut drafts);
    Ok(Some(timeline.commit(drafts, None, |_| Ok(()))?[0].sequence))
}

pub fn append_turn_end(
    timeline: &Timeline,
    mut drafts: Vec<EventDraft>,
    mut end: TurnEndData,
    interrupted: Option<&str>,
) -> Result<()> {
    let _append = AppendGuard::enter()?;
    let _commit = timeline.0.commit.lock().unwrap();
    if !matches!(end.outcome, TurnOutcome::Failed { .. }) {
        let data = timeline.0.data.lock().unwrap();
        if let Some(reason) = interrupted.or_else(|| data.pending_turn_interrupt()) {
            end.outcome = TurnOutcome::Cancelled {
                reason: reason.to_owned(),
            };
        }
    }
    drafts.push(EventKind::TurnEnd(end).into());
    inherit_parent(&mut drafts);
    timeline.commit(drafts, None, |_| Ok(()))?;
    Ok(())
}

pub fn close_timeline(timeline: &Timeline) -> BoxFuture<'static, Result<()>> {
    timeline.close()
}
