//! Desktop text queue. Pending and committed rows follow native input facts.
#[path = "desktop_chat_queue_move.rs"]
mod queue_move;
#[path = "desktop_chat_queue_steer.rs"]
mod queue_steer;
pub(super) use queue_move::QueueMove;
pub(super) use queue_steer::QueueSteer;
use super::*;
pub(super) use crate::queue::DESKTOP_CAPACITY as CAPACITY;
use crate::queue::{
    DESKTOP_EDIT_PREFIX as EDIT_PREFIX, DESKTOP_TEXT_PREFIX as SUBMISSION_PREFIX,
    desktop_queued_text as queued_text, desktop_text as submitted_text,
};
use dim_agent_capabilities::{
    input_queue::{InputQueue, SubmitCheckRequest, SubmitChecks, SubmitDecision, SubmitEntry},
    timeline_tree::TreeCommands,
};
use dim_agent_runtime::{QueryComparison, QueryEvent};
use dim_agent_types::AgentEvent;
use std::collections::HashMap;
use uuid::Uuid;
const QUEUED_TEXT_BYTES: usize = 256 * 1024;
const QUEUE_CHANGED: &str = "This queued message already started or was removed.";

pub(super) fn submission_id(id: uuid::Uuid) -> String {
    format!("{SUBMISSION_PREFIX}{id}")
}

impl Chat {
    pub(super) async fn queue_text(
        &self,
        session_id: &str,
        text: String,
        request_id: Option<&str>,
    ) -> ChatResult {
        // Only report a definitive rejection before sending a runtime mutation.
        // Older clients expect these failures on the error channel.
        let reject = |message| match request_id {
            Some(_) => Ok(json!({"status":"rejected","message":message})),
            None => Err(message),
        };
        if let Err(message) = check_main(session_id, "main") {
            return reject(message);
        }
        let id = match request_id {
            Some(id) => match uuid::Uuid::parse_str(id) {
                Ok(uuid) if uuid.to_string() == id => uuid,
                _ => return reject("Invalid submission identity."),
            },
            None => uuid::Uuid::new_v4(),
        };
        if text.trim() == "/compact" {
            return reject("Use /compact on its own to compact an existing conversation.");
        }
        if text.len() > QUEUED_TEXT_BYTES || text.trim().is_empty() {
            return reject("Enter a non-empty message under 256 KB.");
        }
        let _mutation = self.chat_mutations.lock().await;
        self.chat_config(session_id).await?;
        let store = self.store.timeline_store();
        let key = main_key(session_id);
        let head = store.head(&key).await.map_err(|_| UNAVAILABLE)?;
        let submission = submission_id(id);
        if request_id.is_some() && head > 0 {
            let existing = query_rows(
                &*store,
                &key,
                head,
                QueryFilter::And {
                    conditions: vec![
                        marked_input(),
                        ids_filter("data.submission_id", vec![json!(&submission)]),
                    ],
                },
                2,
            )
            .await?;
            if let [row] = existing.as_slice() {
                if row.position.sequence <= crate::desktop_receipts::fork_boundary(&*store, &key, head).await? {
                    return reject("This operation belongs to the original conversation. Use a new operation ID.");
                }
                return if matches!(&row.event.kind, EventKind::InputMessage(input) if submitted_text(input) == Some(text.as_str()))
                {
                    Ok(Value::Null)
                } else {
                    reject("Submission identity already belongs to a different queued message.")
                };
            }
            if !existing.is_empty() {
                return Err(UNAVAILABLE);
            }
        }
        if let Err(message) = self.compactions.check_idle(session_id) {
            return reject(message);
        }
        if self.is_archived(session_id).await? {
            return reject("Restore this conversation before queuing a message.");
        }
        let rows = queued_inputs(&*store, &key, head).await?;
        if rows.len() as u64 >= CAPACITY {
            return reject("The conversation already has 10 queued messages.");
        }
        let input = InputMessageData {
            submission_id: Some(submission),
            user: Some(UserInput {
                content: vec![ContentBlock::Text { text }],
            }),
            mode: Some(InputMode::Queue),
            ..Default::default()
        };
        // Use the existing fixed product submit path without requireIdle. This
        // either parks the text or runs it if the preceding turn already ended.
        Runtime::connect(&self.runtime)
            .await?
            .call(
                Method::SubmitProductInput,
                json!({"sessionId":session_id,"branchId":"main","input":input,"requirePublished":true}),
            )
            .await?;
        Ok(Value::Null)
    }

    pub(super) async fn remove_queued_input(&self, session_id: &str, input_id: &str) -> ChatResult {
        check_main(session_id, "main")?;
        if input_id.is_empty() || input_id.len() > 128 {
            return Err(QUEUE_CHANGED);
        }
        let _mutation = self.chat_mutations.lock().await;
        self.chat_config(session_id).await?;
        self.compactions.check_idle(session_id)?;
        if self.is_archived(session_id).await? {
            return Err("Restore this conversation before changing the queue.");
        }
        let store = self.store.timeline_store();
        let key = main_key(session_id);
        let head = store.head(&key).await.map_err(|_| UNAVAILABLE)?;
        let inputs = queued_inputs(&*store, &key, head).await?;
        if !inputs.iter().any(|row| {
            row["id"].as_str() == Some(input_id) && row["isRemovable"].as_bool() == Some(true)
        }) {
            return Err(QUEUE_CHANGED);
        }
        // Delete only an unapplied operator input. The runtime revalidates
        // under the input lane and does not stop a turn that may have started.
        let reply = Runtime::connect(&self.runtime)
            .await?
            .call(
                Method::RemoveQueuedInput,
                json!({ "sessionId":session_id, "branchId":"main", "plan": {
                    "operationId":uuid::Uuid::new_v4().to_string(), "sources":[input_id],
                    "order":[], "replacement":null,
                }}),
            )
            .await?;
        if reply["conflicted"].as_bool() != Some(false) {
            return Err(QUEUE_CHANGED);
        }
        Ok(Value::Null)
    }

    pub(super) async fn edit_queued_text(
        &self,
        session_id: &str,
        input_id: &str,
        request_id: &str,
        text: String,
        cancel: &CancellationToken,
    ) -> ChatResult {
        check_main(session_id, "main")?;
        let operation = EditIdentity::new(input_id, request_id)?;
        let conflicted = || Ok(json!({"status":"conflicted"}));
        if !editable_text(&text) {
            return conflicted();
        }
        let _mutation = self.chat_mutations.lock().await;
        self.chat_config(session_id).await?;
        let store = self.store.timeline_store();
        let key = main_key(session_id);
        let head = store.head(&key).await.map_err(|_| UNAVAILABLE)?;
        // Repeated requests can be confirmed even after the replacement was consumed,
        // the conversation was archived, or the runtime unloaded it.
        if let Some(receipt) = operation.read(&*store, &key, head).await? {
            return Ok(receipt.status(input_id, &text));
        }
        if self.is_archived(session_id).await? || self.compactions.check_idle(session_id).is_err() {
            return conflicted();
        }
        let Some((owner, session)) = self.index.session(session_id) else {
            return conflicted();
        };
        if owner.owner.is_some() || !supported_chat(session.config()) || session.is_closing() {
            return conflicted();
        }
        let tree = session
            .session_service::<TreeCommands>()
            .map_err(|_| UNAVAILABLE)?;
        let checks = session
            .session_service::<SubmitChecks>()
            .map_err(|_| UNAVAILABLE)?;
        let branch = tree.get("main").map_err(|_| UNAVAILABLE)?;
        let metadata = branch
            .service::<DeepChatInputMetadata>()
            .map_err(|_| UNAVAILABLE)?;
        let _lane = metadata.lane.lock().await;
        // The previous call may have committed but not published when the outer
        // task timed out. Wait for the fixed tip, then confirm that exact operation.
        let committed = metadata.timeline.committed();
        if committed < head {
            return Err(UNAVAILABLE);
        }
        if committed > head {
            crate::facts::published(&metadata.timeline, committed)
                .await
                .map_err(|_| UNAVAILABLE)?;
            if let Some(receipt) = operation.read(&*store, &key, committed).await? {
                return Ok(receipt.status(input_id, &text));
            }
        }
        crate::inputs::ensure_active(&metadata)
            .await
            .map_err(|_| UNAVAILABLE)?;
        crate::migration::check_ready(&metadata)
            .await
            .map_err(|_| UNAVAILABLE)?;
        // Never restore imported context for an edit or let an independently
        // journaled queue edit interleave with this one.
        if !crate::facts::events(&metadata.timeline, crate::facts::extension("history-begin"))
            .await
            .map_err(|_| UNAVAILABLE)?
            .is_empty()
        {
            return conflicted();
        }
        crate::queue::recover(&tree, "main", &metadata)
            .await
            .map_err(|_| UNAVAILABLE)?;
        let replacement = InputMessageData {
            submission_id: Some(operation.submission_id),
            user: Some(UserInput {
                content: vec![ContentBlock::Text { text }],
            }),
            mode: Some(InputMode::Queue),
            ..Default::default()
        };
        replacement.validate().map_err(|_| UNAVAILABLE)?;
        let head = metadata.timeline.committed();
        let agent_loop = branch.service::<AgentLoop>().map_err(|_| UNAVAILABLE)?;
        agent_loop
            .wait_dispatched(head)
            .await
            .map_err(|_| UNAVAILABLE)?;
        let rows = queued_inputs(&*store, &key, head).await?;
        if !rows.last().is_some_and(|row| {
            row["id"].as_str() == Some(input_id) && row["isEditable"].as_bool() == Some(true)
        }) || agent_loop.state().phase != LoopPhase::Running
        {
            return conflicted();
        }
        let decision = checks
            .check(
                &SubmitCheckRequest {
                    entry: SubmitEntry::Submit,
                    branch_id: "main".into(),
                    user: replacement.user.clone(),
                    mode: InputMode::Queue,
                },
                cancel,
            )
            .await;
        if !matches!(decision, Ok(SubmitDecision::Proceed { blocks, warnings }) if blocks.is_empty() && warnings.is_empty())
            || cancel.is_cancelled()
            || branch.is_closing()
            || session.is_closing()
        {
            return conflicted();
        }
        let queue = branch.service::<InputQueue>().map_err(|_| UNAVAILABLE)?;
        let Some(written) = queue
            .replace_held_tail(head, input_id, &operation.deletion_id, replacement)
            .map_err(|_| UNAVAILABLE)?
        else {
            return conflicted();
        };
        crate::facts::published(&metadata.timeline, written.sequence)
            .await
            .map_err(|_| UNAVAILABLE)?;
        Ok(json!({"status":"applied"}))
    }

    pub(super) async fn queued_edit_status(
        &self,
        session_id: &str,
        input_id: &str,
        operation_id: &str,
    ) -> ChatResult {
        check_main(session_id, "main")?;
        let operation = EditIdentity::new(input_id, operation_id)?;
        self.chat_config(session_id).await?;
        let store = self.store.timeline_store();
        let key = main_key(session_id);
        let head = store.head(&key).await.map_err(|_| UNAVAILABLE)?;
        let applied = operation
            .read(&*store, &key, head)
            .await?
            .is_some_and(|receipt| matches!(receipt, EditReceipt::Local { source, .. } if source == input_id));
        Ok(json!({"status": if applied { "applied" } else { "unknown" }}))
    }
}

fn editable_text(text: &str) -> bool {
    text.len() <= MAX_MESSAGE_BYTES && !text.trim().is_empty() && text.trim() != "/compact"
}

struct EditIdentity {
    submission_id: String,
    deletion_id: String,
}

impl EditIdentity {
    fn new(input_id: &str, operation_id: &str) -> Result<Self, &'static str> {
        let uuid = Uuid::parse_str(operation_id).map_err(|_| "Invalid queue edit identity.")?;
        if uuid.to_string() != operation_id || input_id.is_empty() || input_id.len() > 128 {
            return Err("Invalid queue edit identity.");
        }
        Ok(Self {
            submission_id: format!("{EDIT_PREFIX}{uuid}"),
            deletion_id: format!("native-queue-edit-delete:{uuid}"),
        })
    }

    /// Read the durable pair only. A marker unaccompanied by its deletion is
    /// never evidence of a successful replacement.
    async fn read(
        &self,
        store: &dyn TimelineStore,
        key: &TimelineKey,
        through: u64,
    ) -> Result<Option<EditReceipt>, &'static str> {
        if through == 0 {
            return Ok(None);
        }
        let rows = query_rows(
            store,
            key,
            through,
            QueryFilter::Or {
                conditions: vec![
                    ids_filter("id", vec![json!(&self.deletion_id)]),
                    ids_filter("data.submission_id", vec![json!(&self.submission_id)]),
                ],
            },
            2,
        )
        .await?;
        match rows.as_slice() {
            [] => Ok(None),
            [deleted, replacement] => {
                if replacement.position.sequence <= crate::desktop_receipts::fork_boundary(store, key, through).await? {
                    return Ok(Some(EditReceipt::Inherited));
                }
                let (source, text) = self.pair(&deleted.event, &replacement.event)?;
                let start = deleted.event.sequence;
                let end = replacement.event.sequence;
                store
                    .batch_end(key, start.checked_sub(1).ok_or(UNAVAILABLE)?)
                    .await
                    .map_err(|_| UNAVAILABLE)?;
                let batch = store
                    .read(key, start..=end)
                    .await
                    .map_err(|_| UNAVAILABLE)?;
                if batch.len() != 2 || batch.iter().any(|row| row.batch_end != end) {
                    return Err(UNAVAILABLE);
                }
                Ok(Some(EditReceipt::Local { source, text }))
            }
            _ => Err(UNAVAILABLE),
        }
    }

    fn pair(
        &self,
        deleted: &AgentEvent,
        replacement: &AgentEvent,
    ) -> Result<(String, String), &'static str> {
        if deleted.id != self.deletion_id
            || deleted.sequence.checked_add(1) != Some(replacement.sequence)
            || deleted.parent_call_id.is_some()
            || replacement.parent_call_id.is_some()
        {
            return Err(UNAVAILABLE);
        }
        let (EventKind::InputDeleted(deleted), EventKind::InputMessage(input)) =
            (&deleted.kind, &replacement.kind)
        else {
            return Err(UNAVAILABLE);
        };
        if input.submission_id.as_deref() != Some(&self.submission_id) {
            return Err(UNAVAILABLE);
        }
        let text = queued_text(input)
            .filter(|text| editable_text(text))
            .ok_or(UNAVAILABLE)?;
        Ok((deleted.input_id.clone(), text.to_owned()))
    }
}

#[derive(Debug, PartialEq, Eq)]
enum EditReceipt {
    Local { source: String, text: String },
    Inherited,
}

impl EditReceipt {
    fn status(&self, input_id: &str, text: &str) -> Value {
        let matches = matches!(self, Self::Local { source, text: saved } if source == input_id && saved == text);
        json!({"status": if matches { "applied" } else { "conflicted" }})
    }
}

fn main_key(session_id: &str) -> TimelineKey {
    TimelineKey {
        session_id: session_id.into(),
        branch_id: "main".into(),
    }
}

pub(super) fn is_queued_input(input: &InputMessageData) -> bool {
    queued_text(input).is_some()
}

fn field(path: &str) -> QueryOperand {
    QueryOperand::Field { path: path.into() }
}

fn kind_filter(kinds: &[&str]) -> QueryFilter {
    QueryFilter::In {
        value: field("kind"),
        values: kinds.iter().copied().map(Value::from).collect(),
    }
}

fn ids_filter(path: &str, ids: Vec<Value>) -> QueryFilter {
    QueryFilter::In {
        value: field(path),
        values: ids,
    }
}

fn marked_input() -> QueryFilter {
    QueryFilter::And {
        conditions: vec![
            kind_filter(&["input/message"]),
            QueryFilter::Or {
                conditions: [SUBMISSION_PREFIX, EDIT_PREFIX, crate::queue::DESKTOP_MOVE_PREFIX]
                    .into_iter()
                    .map(|prefix| QueryFilter::Prefix {
                        value: field("data.submission_id"),
                        prefix: prefix.into(),
                    })
                    .collect(),
            },
            QueryFilter::Not {
                condition: Box::new(QueryFilter::Present {
                    value: field("parent_call_id"),
                }),
            },
        ],
    }
}

async fn query_rows(
    store: &dyn TimelineStore,
    key: &TimelineKey,
    through: u64,
    filter: QueryFilter,
    limit: u64,
) -> Result<Vec<QueryEvent>, &'static str> {
    let reply = store
        .query(
            &main_prefix(key, through),
            &QuerySpec {
                filter: Some(filter),
                select: QuerySelect::Events,
                group_by: vec![],
                pick: None,
                order_by: vec![QueryOrder {
                    key: QueryOrderKey::Position,
                    direction: TimelineQueryDirection::Ascending,
                }],
            },
            Some(&QueryPage {
                limit: NonZeroU64::new(limit).unwrap(),
                after: None,
            }),
        )
        .await
        .map_err(|_| UNAVAILABLE)?;
    match reply.result {
        QueryOutput::Events { events } if reply.next.is_none() => Ok(events),
        _ => Err(UNAVAILABLE),
    }
}

/// Snapshot at the same stored cutoff as History, even for an unloaded session.
/// Raw input blocks never cross the desktop wire.
pub(super) async fn queued_inputs(
    store: &dyn TimelineStore,
    key: &TimelineKey,
    through: u64,
) -> Result<Vec<Value>, &'static str> {
    let pending = QueryFilter::And {
        conditions: vec![
            marked_input(),
            QueryFilter::Not {
                condition: Box::new(QueryFilter::Exists {
                    condition: Box::new(QueryFilter::And {
                        conditions: vec![
                            kind_filter(&["input/consumed", "input/deleted"]),
                            QueryFilter::Compare {
                                left: field("data.input_id"),
                                comparison: QueryComparison::Eq,
                                right: QueryOperand::Outer { path: "id".into() },
                            },
                        ],
                    }),
                }),
            },
        ],
    };
    let rows = query_rows(store, key, through, pending, CAPACITY + 1).await?;
    if rows.is_empty() {
        return Ok(vec![]);
    }
    let ids = rows.iter().map(|row| json!(row.event.id)).collect();
    let applied = query_rows(
        store,
        key,
        through,
        QueryFilter::And {
            conditions: vec![
                kind_filter(&["input/applied"]),
                ids_filter("data.input_id", ids),
            ],
        },
        CAPACITY + 1,
    )
    .await?;
    let applied: std::collections::HashSet<_> = applied
        .iter()
        .filter_map(|row| match &row.event.kind {
            EventKind::InputApplied(data) => Some(data.input_id.as_str()),
            _ => None,
        })
        .collect();
    Ok(rows
        .iter()
        .filter_map(|row| {
            let EventKind::InputMessage(input) = &row.event.kind else {
                return None;
            };
            let raw = queued_text(input)?;
            let removable = !applied.contains(row.event.id.as_str());
            let mut result = json!({
                "id":row.event.id,"sequence":row.position.sequence,
                "text":bounded_text(std::iter::once(raw)),"isRemovable":removable,
            });
            if removable
                && editable_text(raw)
                && rows
                    .last()
                    .is_some_and(|last| last.event.id == row.event.id)
            {
                result["isEditable"] = json!(true);
            }
            Some(result)
        })
        .collect())
}

/// Render marked inputs at consumption, not admission. Batch the lookup for a
/// history page; the view never has to retract a deleted queued message.
pub(super) async fn consumed_inputs(
    store: &dyn TimelineStore,
    key: &TimelineKey,
    through: u64,
    ids: Vec<Value>,
) -> Result<HashMap<String, String>, &'static str> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let matches = QueryFilter::And {
        conditions: vec![marked_input(), ids_filter("id", ids)],
    };
    Ok(query_rows(store, key, through, matches, PAGE_SIZE)
        .await?
        .iter()
        .filter_map(|row| {
            let EventKind::InputMessage(input) = &row.event.kind else {
                return None;
            };
            let text = bounded_text(std::iter::once(queued_text(input)?));
            Some((row.event.id.clone(), text))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dim_agent_runtime::{MemoryTimelineStore, StoredEvent};
    use dim_agent_types::InputDeletedData;

    #[tokio::test]
    async fn only_the_atomic_edit_batch_proves_a_replacement() {
        let store = MemoryTimelineStore::default();
        let operation = EditIdentity::new("old", &Uuid::new_v4().to_string()).unwrap();
        let make = |id, sequence, kind| {
            Arc::new(AgentEvent {
                id,
                sequence,
                create_at: 1,
                tags: None,
                parent_call_id: None,
                kind,
            })
        };
        let deleted = make(
            operation.deletion_id.clone(),
            1,
            EventKind::InputDeleted(InputDeletedData {
                input_id: "old".into(),
            }),
        );
        let replacement = make(
            "new".into(),
            2,
            EventKind::InputMessage(InputMessageData {
                submission_id: Some(operation.submission_id.clone()),
                user: Some(UserInput {
                    content: vec![ContentBlock::Text {
                        text: "revised".into(),
                    }],
                }),
                mode: Some(InputMode::Queue),
                ..Default::default()
            }),
        );
        for atomic in [false, true] {
            let key = main_key(if atomic { "atomic" } else { "split" });
            store
                .create_session(&key.session_id, &SessionConfig::default())
                .await
                .unwrap();
            let record = |event: &Arc<AgentEvent>, batch_end| StoredEvent {
                event: event.clone(),
                trace: None,
                batch_end,
            };
            let append = |batch| {
                store
                    .append(key.clone(), batch, Box::new(|result| result.unwrap()))
                    .unwrap()
            };
            if atomic {
                append(vec![record(&deleted, 2), record(&replacement, 2)]);
                let receipt = operation.read(&store, &key, 2).await.unwrap().unwrap();
                assert_eq!(receipt.status("old", "revised")["status"], "applied");
                assert_eq!(receipt.status("another", "revised")["status"], "conflicted");
                assert_eq!(receipt.status("old", "different")["status"], "conflicted");
            } else {
                append(vec![record(&deleted, 1)]);
                assert!(operation.read(&store, &key, 1).await.is_err());
                append(vec![record(&replacement, 2)]);
                assert!(operation.read(&store, &key, 2).await.is_err());
            }
        }
    }
}
