//! TimelineStore backed by the desktop's single SQLCipher writer. A proposed
//! retry prefix stays private until its input commits. Release drops the cache.
use super::*;
use runtime::{
    AgentError, BoxFuture, PublishCallback, QueryPage, QueryResult, QuerySpec, Result,
    StoredBranch, StoredEvent, TimelineKey, TimelineReadScope, TimelineStore, TimelineTrace,
};
use rusqlite::{Connection, OptionalExtension, params};

pub(super) struct Store {
    sessions: Arc<SessionService>,
    registry: Arc<Registry>,
    cache: Mutex<HashMap<String, Vec<StoredEvent>>>,
}

fn storage(error: impl std::fmt::Display) -> AgentError {
    AgentError::Storage(error.to_string())
}

fn error(error: impl std::fmt::Display) -> String {
    error.to_string()
}

impl Store {
    pub fn new(sessions: Arc<SessionService>, registry: Arc<Registry>) -> Self {
        Self {
            sessions,
            registry,
            cache: Mutex::new(HashMap::new()),
        }
    }

    // A desktop fork has its own session identity. This profile does not install
    // the model-facing branch tool. Never alias an unknown branch to main.
    fn main(key: &TimelineKey) -> Result<()> {
        if key.branch_id != types::ROOT_BRANCH_ID {
            return Err(storage("Unknown desktop branch"));
        }
        Ok(())
    }

    fn records<'a>(
        &self,
        cache: &'a mut HashMap<String, Vec<StoredEvent>>,
        id: &str,
    ) -> Result<&'a mut Vec<StoredEvent>> {
        if !cache.contains_key(id) {
            let records = self
                .sessions
                .database(|db| read_events(db, id))
                .map_err(storage)?
                .ok_or_else(|| storage("Corrupt Dim timeline"))?;
            cache.insert(id.to_owned(), records);
        }
        Ok(cache.get_mut(id).unwrap())
    }

    pub(super) fn read<T>(
        &self,
        id: &str,
        f: impl FnOnce(&[StoredEvent]) -> Result<T>,
    ) -> Result<T> {
        let mut cache = self.cache.lock().unwrap();
        f(self.records(&mut cache, id)?)
    }

    pub fn forget(&self, id: &str) {
        self.cache.lock().unwrap().remove(id);
    }

    pub fn stage(&self, id: &str, rows: Vec<StoredEvent>) {
        self.cache.lock().unwrap().insert(id.into(), rows);
    }

    fn commit(&self, key: &TimelineKey, records: Vec<StoredEvent>) -> Result<()> {
        Self::main(key)?;
        let mut cache = self.cache.lock().unwrap();
        let id = &key.session_id;
        let product = self.registry.current(id).ok();
        // Dim can refresh prompt sources while the session is idle. The
        // accompanying append inputs contain runtime blocks, never an operator
        // submission. Model, tool and operator events still require a live run.
        let maintenance = records.iter().all(|r| match &r.event.kind {
            EventKind::StopInterrupt(_)
            | EventKind::BranchResume(_)
            | EventKind::BranchStart(_)
            | EventKind::PromptConfigureRequest(_)
            | EventKind::PromptConfigureResult(_)
            | EventKind::PromptChanged(_)
            | EventKind::PermissionChanged(_)
            | EventKind::ContextConfigured(_) => true,
            EventKind::InputApplied(data) => data.mode == Some(InputMode::Append),
            EventKind::InputMessage(data) => {
                data.effective_mode() == InputMode::Append
                    && data.user.is_none()
                    && data.handover.is_none()
            }
            // Store opaque plugin facts even while idle. Only desktop tool receipts
            // need a live run to attest to their dispatch or result.
            EventKind::Extension(e) => {
                !matches!(e.key(), "deepchat/tool-dispatch" | "deepchat/tool-display")
            }
            _ => false,
        });
        let rows = self.records(&mut cache, id)?;
        let head = rows.len() as u64;
        if let Some(p) = product.as_ref()
            && let Some(live) = p.live.as_ref()
            && let Some(retry) = live.turn.pending_retry()
            && let Some(staged) = retry.staged.get()
        {
            let admitted = records.iter().any(|record| {
                matches!(&record.event.kind, EventKind::InputMessage(data)
                if data.submission_id == live.turn.submission_id
                && if matches!(live.task_input, Some(TaskInput::Report { .. })) {
                    data.user.is_none() && data.effective_mode() == InputMode::Steer
                } else {
                    data.user.is_some() && data.effective_mode() == InputMode::Queue
                })
            });
            if !admitted {
                if !maintenance {
                    let kinds = records
                        .iter()
                        .map(|r| r.event.kind.key())
                        .collect::<Vec<_>>();
                    return Err(storage(format!(
                        "Unexpected Dim events before retry admission: {kinds:?}"
                    )));
                }
                rows.extend(records.into_iter().filter(|r| r.event.sequence > head));
                return Ok(());
            }
            let turn = self
                .sessions
                .database(|db| {
                    let tx = db.unchecked_transaction().map_err(error)?;
                    if live.turn.cancel.is_cancelled() {
                        return Err("Retry cancelled".into());
                    }
                    let encoded = serde_json::to_string(&staged.config).map_err(error)?;
                    p.bind_history(
                        &tx,
                        id,
                        &encoded,
                        Some((&staged.history, rows)),
                        staged.retained,
                    )?;
                    let turn = SessionService::prepare_turn(
                        &tx,
                        &p.sid,
                        &live.turn.first_assistant,
                        Some(&retry.input),
                        &Value::Null,
                        None,
                        &retry.meta,
                    )?;
                    write_batch(&tx, id, Write::Retry(&live.turn.request_id), rows, &records)?;
                    tx.commit().map_err(error)?;
                    Ok(turn)
                })
                .map_err(storage)?;
            rows.extend(records.into_iter().filter(|r| r.event.sequence > head));
            drop(cache);
            self.sessions.publish_turn(&p.sid, &turn);
            retry.respond(Ok(()));
            return Ok(());
        }
        self.sessions
            .database(|db| {
                let tx = db.unchecked_transaction().map_err(error)?;
                let run: Option<String> = tx
                    .query_row(
                        "SELECT open_run FROM deepchat_dim_sessions
                         WHERE dim_id = ?1 AND invalidated = 0",
                        [id],
                        |r| r.get(0),
                    )
                    .map_err(|_| "Dim session was changed or removed")?;
                if !maintenance
                    && product
                        .as_ref()
                        .is_none_or(|p| run.as_deref() != Some(&p.op_id))
                {
                    return Err("Dim run was superseded".into());
                }
                write_batch(&tx, id, Write::Live(run.as_deref()), rows, &records)?;
                tx.commit().map_err(error)
            })
            .map_err(storage)?;
        rows.extend(records.into_iter().filter(|r| r.event.sequence > head));
        if let Some(product) = product {
            product.panel_calls().observe(rows, head as usize);
        }
        Ok(())
    }
}

// Context preparation and model calls both contain the full request. Store
// their shared prefix once, including large images and stable tool catalogs.
// The TimelineStore always exposes complete, immutable Dim events.
#[derive(serde::Serialize, serde::Deserialize)]
struct RequestBase {
    sequence: u64,
    messages: usize,
    tools: bool,
    system: bool,
}

fn request(row: &StoredEvent) -> Option<&types::ModelRequest> {
    match &row.event.kind {
        EventKind::ContextPrepare(d) => Some(&d.request),
        EventKind::ModelCall(d) => Some(&d.request),
        _ => None,
    }
}

fn request_mut(row: &mut StoredEvent) -> Option<&mut types::ModelRequest> {
    let request = match &mut Arc::make_mut(&mut row.event).kind {
        EventKind::ContextPrepare(d) => &mut d.request,
        EventKind::ModelCall(d) => &mut d.request,
        _ => return None,
    };
    Some(Arc::make_mut(request))
}

impl RequestBase {
    fn split(row: &mut StoredEvent, previous: &StoredEvent) -> Option<Self> {
        let base = request(previous)?;
        let data = request_mut(row)?;
        let messages = base
            .messages
            .iter()
            .zip(&data.messages)
            .take_while(|(a, b)| a == b)
            .count();
        let tools = data.tools.is_some() && base.tools == data.tools;
        let system = data.system.is_some() && base.system == data.system;
        if messages == 0 && !tools && !system {
            return None;
        }
        data.messages.drain(..messages);
        if tools {
            data.tools = None;
        }
        if system {
            data.system = None;
        }
        Some(Self {
            sequence: previous.event.sequence,
            messages,
            tools,
            system,
        })
    }

    fn restore(self, row: &mut StoredEvent, history: &[StoredEvent]) -> Option<()> {
        let index = usize::try_from(self.sequence.checked_sub(1)?).ok()?;
        let base = request(history.get(index)?)?;
        let data = request_mut(row)?;
        data.messages
            .splice(0..0, base.messages.get(..self.messages)?.iter().cloned());
        if self.tools {
            data.tools = Some(base.tools.clone()?);
        }
        if self.system {
            data.system = Some(base.system.clone()?);
        }
        Some(())
    }
}

// Missing or malformed facts are quarantinable. A database I/O error must
// propagate instead of reclassifying otherwise intact records as corrupt.
pub(super) fn read_events(
    db: &Connection,
    id: &str,
) -> std::result::Result<Option<Vec<StoredEvent>>, String> {
    let mut stmt = db
        .prepare(
            "SELECT sequence, event_id, record, request_base FROM deepchat_dim_events
         WHERE dim_id = ?1 AND branch = ?2 ORDER BY sequence",
        )
        .map_err(error)?;
    let mut rows = stmt
        .query(params![id, types::ROOT_BRANCH_ID])
        .map_err(error)?;
    let mut events = Vec::new();
    let mut end = 0;
    while let Some(row) = rows.next().map_err(error)? {
        let Ok(data) = row.get_ref(2).map_err(error)?.as_blob() else {
            return Ok(None);
        };
        let Ok(mut record) = serde_json::from_slice::<StoredEvent>(data) else {
            return Ok(None);
        };
        // Dim rejects a recovered estimate produced by a different counter.
        // Retain its identity and payload for audit, but omit it from the
        // recovery index so Dim rebuilds usage from the original events.
        // The stored bytes, model usage and timeline positions stay intact.
        if let EventKind::Extension(ext) = &record.event.kind
            && ext.key() == "context-usage/recovered"
            && let Some(algorithm) = ext
                .data()
                .pointer("/current/totals/configuration/counter/algorithm")
                .and_then(Value::as_str)
            && algorithm != model::COUNTER
        {
            Arc::make_mut(&mut record.event).kind =
                EventKind::Extension(types::ExtensionEvent::new(
                    "deepchat",
                    "archived-context-usage",
                    ext.data().clone(),
                )?);
        }
        match row.get_ref(3).map_err(error)? {
            rusqlite::types::ValueRef::Null => {}
            rusqlite::types::ValueRef::Text(bytes) => {
                if serde_json::from_slice::<RequestBase>(bytes)
                    .ok()
                    .and_then(|base| base.restore(&mut record, &events))
                    .is_none()
                {
                    return Ok(None);
                }
            }
            _ => return Ok(None),
        }
        let seq = events.len() as u64 + 1;
        if record.event.sequence != seq
            || row.get_ref(0).map_err(error)?.as_i64().ok() != Some(seq as i64)
            || row.get_ref(1).map_err(error)?.as_str().ok() != Some(record.event.id.as_str())
            || record.batch_end < seq
            || (seq <= end && end != record.batch_end)
        {
            return Ok(None);
        }
        end = record.batch_end;
        events.push(record);
    }
    let head = db
        .query_row(
            "SELECT head FROM deepchat_dim_sessions WHERE dim_id=?1",
            [id],
            |r| Ok(r.get_ref(0)?.as_i64().ok()),
        )
        .map_err(error)?;
    if end != events.len() as u64 || Some(end as i64) != head {
        return Ok(None);
    }
    Ok(Some(events))
}

pub(super) enum Write<'a> {
    Import,
    Live(Option<&'a str>),
    Retry(&'a str),
}

pub(super) fn write_batch(
    db: &Connection,
    id: &str,
    write: Write<'_>,
    history: &[StoredEvent],
    records: &[StoredEvent],
) -> std::result::Result<(), String> {
    let run = match write {
        Write::Import => None,
        Write::Live(run) => run,
        Write::Retry(run) => Some(run),
    };
    let mut head: i64 = db.query_row(
        "SELECT COALESCE(MAX(sequence), 0) FROM deepchat_dim_events WHERE dim_id = ?1 AND branch = ?2",
        params![id, types::ROOT_BRANCH_ID], |r| r.get(0)
    ).map_err(error)?;
    let (known, through, sid): (i64, i64, String) = db
        .query_row(
            "SELECT head,through_order,session_id FROM deepchat_dim_sessions WHERE dim_id=?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(error)?;
    if known != head || head != history.len() as i64 {
        return Err("Incomplete Dim timeline".into());
    }
    let mut insert = db
        .prepare_cached(
            "INSERT INTO deepchat_dim_events(dim_id, branch, sequence, event_id, run_id, record, input_order, request_base)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )
        .map_err(error)?;
    for (i, record) in records.iter().enumerate() {
        let sequence = record.event.sequence;
        if sequence as i64 <= head {
            let prior = sequence
                .checked_sub(1)
                .and_then(|pos| history.get(pos as usize))
                .ok_or("Invalid Dim timeline sequence")?;
            if serde_json::to_vec(prior).map_err(error)?
                != serde_json::to_vec(record).map_err(error)?
            {
                return Err("Conflicting Dim event identity".into());
            }
            continue;
        }
        let mut stored = record.clone();
        let base = if request(record).is_some() {
            history
                .iter()
                .chain(&records[..i])
                .rev()
                .find(|r| request(r).is_some())
                .and_then(|r| RequestBase::split(&mut stored, r))
                .map(|b| serde_json::to_string(&b))
                .transpose()
                .map_err(error)?
        } else {
            None
        };
        let bytes = serde_json::to_vec(&stored).map_err(error)?;
        if sequence as i64 != head + 1
            || record.batch_end < sequence
            || record.batch_end > records.last().unwrap().event.sequence
        {
            return Err("Invalid Dim timeline batch".into());
        }
        let input_order = match &record.event.kind {
            EventKind::InputMessage(data)
                if data.user.is_none() && !matches!(write, Write::Import) =>
            {
                // Idle appends can precede a fork without a subsequent turn.
                // A live run records its exact display position at consumption.
                if run.is_none()
                    && let Some(saved) = history::SavedContext::from_input(data)
                {
                    saved.save_tail(db, &sid, through)?;
                }
                if let Some(event) = history::report_event(data) {
                    if !matches!(write, Write::Retry(_)) {
                        let changed = db.execute(
                            "UPDATE live_delegation_events SET consumed_by_dim_run=?1
                             WHERE event_id=?2 AND parent_session_id=?3 AND direction='child_to_parent'
                               AND consumed_by_dim_run IS NULL",
                            params![run.ok_or("Missing report run")?, event, sid],
                        ).map_err(error)?;
                        if changed != 1 {
                            return Err("Delegation result no longer pending".into());
                        }
                    }
                    // Only an idle wake owns a reply boundary. Persist its
                    // retry input atomically, without reopening an inbox receipt.
                    let target: Option<String> = db
                        .query_row(
                            "SELECT id FROM deepchat_messages
                         WHERE session_id=?1 AND order_seq=?2 AND role='assistant'
                           AND json_extract(metadata,'$.delegationEvent')=?3",
                            params![sid, through + 1, event],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(error)?;
                    if let Some(id) = target {
                        history::SavedContext::from_input(data)
                            .ok_or("Missing report content")?
                            .save(db, &id, Some(0))?;
                        Some(through + 1)
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
            EventKind::InputMessage(data) if data.user.is_some() => {
                match data.effective_mode() {
                    InputMode::Queue if run.is_some() => {
                        // A retry references an existing message. Preserve its
                        // metadata unless it was still awaiting admission.
                        db.execute(
                            "UPDATE deepchat_messages SET metadata = json_remove(metadata,'$.dimInputPending')
                             WHERE session_id=?1 AND order_seq=?2 AND role='user'
                               AND json_valid(metadata) AND json_extract(metadata,'$.dimInputPending')=1",
                            params![sid, through + 1],
                        ).map_err(error)?;
                        Some(through + 1)
                    }
                    _ => db
                        .query_row(
                            "SELECT order_seq FROM deepchat_messages
                         WHERE session_id=?1 AND id=?2 AND role='user'",
                            params![sid, data.submission_id],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(error)?,
                }
            }
            _ => None,
        };
        insert
            .execute(params![
                id,
                types::ROOT_BRANCH_ID,
                sequence as i64,
                record.event.id,
                run,
                bytes,
                input_order,
                base
            ])
            .map_err(error)?;
        head = sequence as i64;
    }
    db.execute(
        "UPDATE deepchat_dim_sessions SET head=?1 WHERE dim_id=?2",
        params![head, id],
    )
    .map_err(error)?;
    Ok(())
}

impl TimelineStore for Store {
    fn query<'a>(
        &'a self,
        scope: &'a TimelineReadScope,
        query: &'a QuerySpec,
        page: Option<&'a QueryPage>,
    ) -> BoxFuture<'a, Result<QueryResult>> {
        Box::pin(async move {
            Self::main(&scope.key)?;
            self.read(&scope.key.session_id, |events| {
                for segment in &scope.segments {
                    if segment.branch_id != types::ROOT_BRANCH_ID
                        || segment.stored_through.min(segment.through) > events.len() as u64
                    {
                        return Err(storage("Invalid Dim timeline read"));
                    }
                }
                runtime::evaluate_timeline_query(
                    &vec![events; scope.segments.len()],
                    scope,
                    query,
                    page,
                )
            })
        })
    }
    fn create_session<'a>(
        &'a self,
        id: &'a str,
        config: &'a SessionConfig,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let p = self.registry.current(id).map_err(storage)?;
            self.sessions
                .database(|db| {
                    db.execute(
                        "INSERT INTO deepchat_dim_sessions(session_id, dim_id, config, open_run)
                     VALUES (?1, ?2, ?3, ?4)",
                        params![
                            p.sid,
                            id,
                            serde_json::to_string(config).map_err(error)?,
                            p.op_id
                        ],
                    )
                    .map_err(error)?;
                    Ok(())
                })
                .map_err(storage)
        })
    }
    fn rollback_session<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            self.forget(id);
            self.sessions
                .database(|db| {
                    let tx = db.unchecked_transaction().map_err(error)?;
                    tx.execute("DELETE FROM deepchat_dim_events WHERE dim_id=?1", [id])
                        .map_err(error)?;
                    tx.execute("DELETE FROM deepchat_dim_sessions WHERE dim_id=?1", [id])
                        .map_err(error)?;
                    tx.commit().map_err(error)
                })
                .map_err(storage)
        })
    }
    fn release_session<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            self.forget(id);
            Ok(())
        })
    }
    fn session_config<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<SessionConfig>>> {
        Box::pin(async move {
            if let Ok(p) = self.registry.current(id)
                && let Some(retry) = p.pending_retry()
                && let Some(staged) = retry.staged.get()
            {
                return Ok(Some(staged.config.clone()));
            }
            self.sessions
                .database(|db| {
                    let config: Option<String> = db
                        .query_row(
                            "SELECT config FROM deepchat_dim_sessions WHERE dim_id=?1",
                            [id],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(error)?;
                    config
                        .map(|s| serde_json::from_str(&s).map_err(error))
                        .transpose()
                })
                .map_err(storage)
        })
    }
    fn branches<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Vec<StoredBranch>>> {
        Box::pin(async move {
            self.read(id, |rows| {
                Ok(vec![StoredBranch {
                    info: runtime::BranchRecord {
                        id: types::ROOT_BRANCH_ID.into(),
                        parent: None,
                        branch_point: None,
                        create_anchor: None,
                        title: None,
                    },
                    sequence: rows.len() as u64,
                }])
            })
        })
    }
    fn head<'a>(&'a self, key: &'a TimelineKey) -> BoxFuture<'a, Result<u64>> {
        Box::pin(async move {
            Self::main(key)?;
            self.read(&key.session_id, |rows| Ok(rows.len() as u64))
        })
    }
    fn batch_end<'a>(&'a self, key: &'a TimelineKey, sequence: u64) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            if self.batch_end_at(key, sequence).await? != sequence {
                return Err(AgentError::InvalidInput("Cannot split a Dim batch".into()));
            }
            Ok(())
        })
    }
    fn batch_end_at<'a>(
        &'a self,
        key: &'a TimelineKey,
        sequence: u64,
    ) -> BoxFuture<'a, Result<u64>> {
        Box::pin(async move {
            Self::main(key)?;
            if sequence == 0 {
                return Ok(0);
            }
            self.read(&key.session_id, |rows| {
                rows.get((sequence - 1) as usize)
                    .map(|r| r.batch_end)
                    .ok_or_else(|| storage("Missing Dim batch"))
            })
        })
    }
    fn trace<'a>(
        &'a self,
        key: &'a TimelineKey,
        sequence: u64,
    ) -> BoxFuture<'a, Result<Option<TimelineTrace>>> {
        Box::pin(async move {
            Self::main(key)?;
            self.read(&key.session_id, |rows| {
                Ok(sequence
                    .checked_sub(1)
                    .and_then(|i| rows.get(i as usize))
                    .and_then(|r| r.trace.clone()))
            })
        })
    }
    fn append(
        &self,
        key: TimelineKey,
        records: Vec<StoredEvent>,
        publish: PublishCallback,
    ) -> Result<()> {
        self.commit(&key, records)?;
        publish(Ok(()));
        Ok(())
    }
}
