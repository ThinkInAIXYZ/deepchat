//! Read only the usage measurements from existing product memory manifests.
use dim_agent_runtime::{
    QueryFilter, QueryOperand, QueryOrder, QueryOrderKey, QueryOutput, QueryPage, QuerySelect,
    QuerySpec, QueryValue, TimelineKey, TimelineQueryDirection, TimelineReadScope,
    TimelineReadSegment, TimelineStore,
};
use serde_json::{Value, json};
use std::num::NonZeroU64;

const UNAVAILABLE: &str = "Could not read the conversation's memory usage.";
const LIMIT: u64 = 10;

pub(super) async fn list(store: &dyn TimelineStore, key: &TimelineKey) -> super::ChatResult {
    let head = store.head(key).await.map_err(|_| UNAVAILABLE)?;
    // A fork may contain a copy of the source conversation's audit records.
    let inherited = crate::desktop_receipts::fork_boundary(store, key, head)
        .await
        .map_err(|_| UNAVAILABLE)?;
    if head <= inherited {
        return Ok(json!([]));
    }
    let scope = TimelineReadScope {
        key: key.clone(),
        through: head,
        segments: vec![TimelineReadSegment {
            branch_id: key.branch_id.clone(),
            from: inherited + 1,
            through: head,
            stored_through: head,
            tail: vec![],
        }],
    };
    let equal = |field: &str, expected: &str| QueryFilter::In {
        value: QueryOperand::Field { path: field.into() },
        values: vec![json!(expected)],
    };
    let query = QuerySpec {
        filter: Some(QueryFilter::And {
            conditions: vec![
                equal("kind", "deepchat/memory-audit"),
                equal("data.name", "memory/view_assembled"),
                QueryFilter::Not {
                    condition: Box::new(QueryFilter::Present {
                        value: QueryOperand::Field {
                            path: "parent_call_id".into(),
                        },
                    }),
                },
            ],
        }),
        select: QuerySelect::Fields {
            fields: [
                "position.sequence",
                "create_at",
                "data.state.selected",
                "data.state.dropped",
                "data.state.estimatedTokens",
                "data.state.tokenBudget",
            ]
            .map(str::to_owned)
            .into(),
        },
        group_by: vec![],
        pick: None,
        order_by: vec![QueryOrder {
            key: QueryOrderKey::Position,
            direction: TimelineQueryDirection::Descending,
        }],
    };
    let page = QueryPage {
        limit: NonZeroU64::new(LIMIT).unwrap(),
        after: None,
    };
    let result = store
        .query(&scope, &query, Some(&page))
        .await
        .map_err(|_| UNAVAILABLE)?;
    let QueryOutput::Rows { rows } = result.result else {
        return Err(UNAVAILABLE);
    };
    let mut views = Vec::with_capacity(rows.len());
    for row in rows {
        let [sequence, created_at, selected, dropped, estimate, budget] = row.values.as_slice()
        else {
            return Err(UNAVAILABLE);
        };
        views.push(json!({
            "sequence": number(sequence).ok_or(UNAVAILABLE)?,
            "createdAt": number(created_at).ok_or(UNAVAILABLE)?,
            "selectedCount": count(selected), "droppedCount": count(dropped),
            "estimatedTokens": number(estimate), "tokenBudget": number(budget),
        }));
    }
    Ok(Value::Array(views))
}

fn number(property: &QueryValue) -> Option<u64> {
    match property {
        QueryValue::Value { value } => value.as_u64(),
        _ => None,
    }
}

fn count(property: &QueryValue) -> Option<usize> {
    match property {
        QueryValue::Value {
            value: Value::Array(items),
        } => Some(items.len()),
        _ => None,
    }
}
