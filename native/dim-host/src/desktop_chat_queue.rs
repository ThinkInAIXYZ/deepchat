//! Desktop text queue. Pending and committed rows follow native input facts.
use super::*;
use dim_agent_runtime::{QueryComparison, QueryEvent};
use std::collections::HashMap;

const SUBMISSION_PREFIX: &str = "native-queue:";
pub(super) const CAPACITY: u64 = 10;
const QUEUE_CHANGED: &str = "This queued message already started or was removed.";

impl Chat {
    pub(super) async fn queue_text(&self, session_id: &str, text: String) -> ChatResult {
        check_main(session_id, "main")?;
        if text.trim() == "/compact" {
            return Err("Use /compact on its own to compact an existing conversation.");
        }
        if text.len() > 256 * 1024 || text.trim().is_empty() {
            return Err("Enter a non-empty message under 256 KB.");
        }
        let _mutation = self.chat_mutations.lock().await;
        self.chat_config(session_id).await?;
        self.compactions.check_idle(session_id)?;
        if self.is_archived(session_id)? {
            return Err("Restore this conversation before queuing a message.");
        }
        let store = self.store.timeline_store();
        let key = main_key(session_id);
        let head = store.head(&key).await.map_err(|_| UNAVAILABLE)?;
        let rows = queued_inputs(&*store, &key, head).await?;
        if rows.len() as u64 >= CAPACITY {
            return Err("The conversation already has 10 queued messages.");
        }
        let input = InputMessageData {
            submission_id: Some(format!("{SUBMISSION_PREFIX}{}", uuid::Uuid::new_v4())),
            user: Some(UserInput {
                content: vec![ContentBlock::Text { text }],
            }),
            mode: Some(InputMode::Queue),
            ..Default::default()
        };
        // Use the existing fixed product submit path without requireIdle. This
        // either parks the text or runs it if the preceding turn already ended.
        Runtime::connect(&self.runtime_socket)
            .await?
            .call(
                Method::SubmitProductInput,
                json!({"sessionId":session_id,"branchId":"main","input":input}),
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
        if self.is_archived(session_id)? {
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
        let reply = Runtime::connect(&self.runtime_socket)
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

fn queued_text(input: &InputMessageData) -> Option<&str> {
    if input.effective_mode() != InputMode::Queue
        || input.handover.is_some()
        || !input.blocks.is_empty()
        || !input
            .submission_id
            .as_deref()
            .and_then(|id| id.strip_prefix(SUBMISSION_PREFIX))
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
    {
        return None;
    }
    match input.user.as_ref()?.content.as_slice() {
        [ContentBlock::Text { text }] => Some(text),
        _ => None,
    }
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
            QueryFilter::Prefix {
                value: field("data.submission_id"),
                prefix: SUBMISSION_PREFIX.into(),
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
            let text = bounded_text(std::iter::once(queued_text(input)?));
            Some(
                json!({"id":row.event.id,"sequence":row.position.sequence,"text":text,
            "isRemovable":!applied.contains(row.event.id.as_str())}),
            )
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
