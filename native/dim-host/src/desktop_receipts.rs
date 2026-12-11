//! A fork copies prior events, not the operations that produced them.
use dim_agent_runtime::{
    QueryEvent, QueryFilter, QueryOperand, QueryOutput, QueryPage, QueryPick, QuerySelect,
    QuerySpec, TimelineKey, TimelineReadScope, TimelineReadSegment, TimelineStore,
};
use serde_json::{Value, json};
use std::num::NonZeroU64;

const UNAVAILABLE: &str = "Could not check the saved message receipt.";
const INHERITED: &str =
    "This operation belongs to the original conversation. Use a new operation ID.";

/// Read the copied prefix boundary at the same fixed cutoff as the receipt.
/// A fork at zero copies no events, so it needs no marker.
pub(crate) async fn fork_boundary(
    store: &dyn TimelineStore,
    key: &TimelineKey,
    through: u64,
) -> Result<u64, &'static str> {
    Ok(find(
        store,
        key,
        through,
        vec![equal("kind", "session/forked")],
        Some(QueryPick::Last),
    )
    .await?
    .map_or(0, |row| row.position.sequence))
}

pub(crate) async fn submission_receipt(
    store: &dyn TimelineStore,
    key: &TimelineKey,
    submission_id: &str,
) -> Result<Value, &'static str> {
    let head = store.head(key).await.map_err(|_| UNAVAILABLE)?;
    store.batch_end(key, head).await.map_err(|_| UNAVAILABLE)?;
    let Some(row) = submission(store, key, head, submission_id).await? else {
        return Ok(json!({"status":"unknown"}));
    };
    if row.event.id.is_empty() || row.position.sequence == 0 {
        return Err(UNAVAILABLE);
    }
    if row.position.sequence <= fork_boundary(store, key, head).await? {
        return Ok(json!({"status":"unknown"}));
    }
    Ok(json!({"status":"accepted","inputId":row.event.id,"sequence":row.position.sequence}))
}

/// Runtime deduplication still sees the inherited submission ID. Reject an
/// explicit reuse without calling it a submission in the new conversation.
pub(crate) async fn reject_inherited_submission(
    store: &dyn TimelineStore,
    key: &TimelineKey,
    submission_id: &str,
) -> Result<(), &'static str> {
    let head = store.head(key).await.map_err(|_| UNAVAILABLE)?;
    let boundary = fork_boundary(store, key, head).await?;
    if submission(store, key, boundary, submission_id)
        .await?
        .is_some()
    {
        return Err(INHERITED);
    }
    Ok(())
}

async fn submission(
    store: &dyn TimelineStore,
    key: &TimelineKey,
    through: u64,
    id: &str,
) -> Result<Option<QueryEvent>, &'static str> {
    find(
        store,
        key,
        through,
        vec![
            equal("kind", "input/message"),
            equal("data.submission_id", id),
        ],
        None,
    )
    .await
}

fn equal(path: &str, value: &str) -> QueryFilter {
    QueryFilter::In {
        value: QueryOperand::Field { path: path.into() },
        values: vec![json!(value)],
    }
}

async fn find(
    store: &dyn TimelineStore,
    key: &TimelineKey,
    through: u64,
    mut conditions: Vec<QueryFilter>,
    pick: Option<QueryPick>,
) -> Result<Option<QueryEvent>, &'static str> {
    if through == 0 {
        return Ok(None);
    }
    let scope = TimelineReadScope {
        key: key.clone(),
        through,
        segments: vec![TimelineReadSegment {
            branch_id: key.branch_id.clone(),
            from: 1,
            through,
            stored_through: through,
            tail: vec![],
        }],
    };
    conditions.push(QueryFilter::Not {
        condition: Box::new(QueryFilter::Present {
            value: QueryOperand::Field {
                path: "parent_call_id".into(),
            },
        }),
    });
    let result = store
        .query(
            &scope,
            &QuerySpec {
                filter: Some(QueryFilter::And { conditions }),
                select: QuerySelect::Events,
                group_by: vec![],
                pick,
                order_by: vec![],
            },
            Some(&QueryPage {
                limit: NonZeroU64::MIN,
                after: None,
            }),
        )
        .await
        .map_err(|_| UNAVAILABLE)?;
    match result.result {
        QueryOutput::Events { mut events } if events.len() <= 1 && result.next.is_none() => {
            Ok(events.pop())
        }
        _ => Err(UNAVAILABLE),
    }
}
