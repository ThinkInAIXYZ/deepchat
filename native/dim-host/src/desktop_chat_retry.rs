//! Correlate a completed reply with one unambiguous original input.
use super::*;
use dim_agent_runtime::QueryEvent;
use dim_agent_types::{AgentEvent, FinishReason, ModelOutputOutcome};
use std::collections::HashMap;

pub(super) const NOT_RETRYABLE: &str =
    "Select a completed reply to a single plain-text message that you sent.";

pub(super) async fn event_by_id(
    store: &dyn TimelineStore,
    key: &TimelineKey,
    through: u64,
    id: &str,
) -> Result<Option<QueryEvent>, &'static str> {
    Ok(events_by_id(store, key, through, vec![json!(id)])
        .await?
        .and_then(|mut events| events.pop()))
}

pub(super) async fn events_by_id(
    store: &dyn TimelineStore,
    key: &TimelineKey,
    through: u64,
    ids: Vec<Value>,
) -> Result<Option<Vec<QueryEvent>>, &'static str> {
    let limit = NonZeroU64::new(ids.len() as u64).ok_or(NOT_RETRYABLE)?;
    let query = QuerySpec {
        filter: Some(QueryFilter::In {
            value: QueryOperand::Field { path: "id".into() },
            values: ids,
        }),
        select: QuerySelect::Events,
        group_by: vec![],
        pick: None,
        order_by: vec![],
    };
    let page = QueryPage { limit, after: None };
    let result = store
        .query(&main_prefix(key, through), &query, Some(&page))
        .await
        .map_err(|_| UNAVAILABLE)?;
    if result.next.is_some() {
        return Ok(None);
    }
    match result.result {
        QueryOutput::Events { events } if events.len() as u64 <= limit.get() => Ok(Some(events)),
        _ => Err(UNAVAILABLE),
    }
}

pub(super) fn completed_reply(event: &AgentEvent) -> bool {
    event.parent_call_id.is_none()
        && matches!(
            &event.kind,
            EventKind::ModelOutputEnd(output) if matches!(
                output.outcome,
                ModelOutputOutcome::Completed {
                    finish_reason: FinishReason::EndTurn | FinishReason::StopSequence,
                }
            )
        )
}

pub(super) async fn reply_turn(
    store: &dyn TimelineStore,
    key: &TimelineKey,
    head: u64,
    reply: &QueryEvent,
    plain_turn: bool,
) -> Result<(QueryEvent, u64), &'static str> {
    let EventKind::ModelOutputEnd(output) = &reply.event.kind else {
        return Err(NOT_RETRYABLE);
    };
    let sequence = reply.position.sequence;
    if !completed_reply(&reply.event) || sequence <= 1 || sequence >= head {
        return Err(NOT_RETRYABLE);
    }

    let boundaries = &["turn/start", "turn/end"];
    let before = top_level_events(
        store,
        key,
        1,
        sequence - 1,
        boundaries,
        Some(QueryPick::Last),
    )
    .await?;
    let after = top_level_events(
        store,
        key,
        sequence + 1,
        head,
        boundaries,
        Some(QueryPick::First),
    )
    .await?;
    let ([start], [end]) = (before.as_slice(), after.as_slice()) else {
        return Err(NOT_RETRYABLE);
    };
    if !matches!(&start.event.kind, EventKind::TurnStart(turn) if turn.turn_id == output.turn_id)
        || !matches!(&end.event.kind, EventKind::TurnEnd(turn)
            if turn.turn_id == output.turn_id && matches!(turn.outcome, TurnOutcome::Completed { .. }))
    {
        return Err(NOT_RETRYABLE);
    }

    // Consumption has no turn ID, so inspect the entire bounded top-level turn.
    // Resolve each consumption against its durable input; context-only appends
    // can be consumed alongside the first user message.
    let mut kinds = vec![
        "input/consumed",
        "step/model-start",
        "step/model-output-end",
    ];
    if plain_turn {
        kinds.extend([
            "step/tool-use-start",
            "step/tool-use",
            "step/tool-call",
            "step/tool-start",
            "step/tool-completed",
            "step/tool-result",
        ]);
    }
    let events = top_level_events(
        store,
        key,
        start.position.sequence + 1,
        end.position.sequence - 1,
        &kinds,
        None,
    )
    .await?;
    let mut consumed = HashMap::new();
    let mut request_id = None;
    let mut last_output = None;
    for row in &events {
        match &row.event.kind {
            EventKind::InputConsumed(input)
                if request_id.is_none()
                    && last_output.is_none()
                    && valid_activity_field(&input.input_id) =>
            {
                if consumed
                    .insert(input.input_id.as_str(), row.position.sequence)
                    .is_some()
                {
                    return Err(NOT_RETRYABLE);
                }
            }
            EventKind::ModelStart(model)
                if !consumed.is_empty()
                    && request_id.is_none()
                    && (!plain_turn || last_output.is_none())
                    && model.turn_id == output.turn_id =>
            {
                request_id = Some(model.request_id.as_str());
            }
            EventKind::ModelOutputEnd(model)
                if model.turn_id == output.turn_id
                    && request_id == Some(model.request_id.as_str()) =>
            {
                request_id = None;
                last_output = Some(row.event.id.as_str());
            }
            _ => return Err(NOT_RETRYABLE),
        }
    }
    if request_id.is_some() || last_output != Some(reply.event.id.as_str()) {
        return Err(NOT_RETRYABLE);
    }
    let inputs = events_by_id(
        store,
        key,
        sequence - 1,
        consumed.keys().map(|id| json!(id)).collect(),
    )
    .await?
    .ok_or(NOT_RETRYABLE)?;
    let mut primary_input = None;
    for row in inputs {
        let consumed_at = consumed
            .remove(row.event.id.as_str())
            .ok_or(NOT_RETRYABLE)?;
        let EventKind::InputMessage(input) = &row.event.kind else {
            return Err(NOT_RETRYABLE);
        };
        if row.event.parent_call_id.is_some() || row.position.sequence >= consumed_at {
            return Err(NOT_RETRYABLE);
        }
        if input.effective_mode() == InputMode::Append
            && input.user.is_none()
            && input.submission_id.is_none()
            && input.handover.is_none()
        {
            continue;
        }
        if primary_input.replace(row).is_some() {
            return Err(NOT_RETRYABLE);
        }
    }
    if !consumed.is_empty()
        || request_text(store, key, sequence - 1, &output.request_id, None)
            .await?
            .trim()
            .is_empty()
    {
        return Err(NOT_RETRYABLE);
    }
    Ok((primary_input.ok_or(NOT_RETRYABLE)?, end.position.sequence))
}

pub(super) async fn top_level_events(
    store: &dyn TimelineStore,
    key: &TimelineKey,
    from: u64,
    through: u64,
    kinds: &[&str],
    pick: Option<QueryPick>,
) -> Result<Vec<QueryEvent>, &'static str> {
    const TURN_EVENT_LIMIT: u64 = 128;
    let scope = TimelineReadScope {
        key: key.clone(),
        through,
        segments: vec![TimelineReadSegment {
            branch_id: key.branch_id.clone(),
            from,
            through,
            stored_through: through,
            tail: vec![],
        }],
    };
    let query = QuerySpec {
        filter: Some(QueryFilter::And {
            conditions: vec![
                QueryFilter::In {
                    value: QueryOperand::Field {
                        path: "kind".into(),
                    },
                    values: kinds.iter().copied().map(Value::from).collect(),
                },
                QueryFilter::Not {
                    condition: Box::new(QueryFilter::Present {
                        value: QueryOperand::Field {
                            path: "parent_call_id".into(),
                        },
                    }),
                },
            ],
        }),
        select: QuerySelect::Events,
        group_by: vec![],
        pick,
        order_by: vec![],
    };
    let page = QueryPage {
        limit: if pick.is_some() {
            NonZeroU64::MIN
        } else {
            NonZeroU64::new(TURN_EVENT_LIMIT).unwrap()
        },
        after: None,
    };
    let result = store
        .query(&scope, &query, Some(&page))
        .await
        .map_err(|_| UNAVAILABLE)?;
    if result.next.is_some() {
        return Err(NOT_RETRYABLE);
    }
    match result.result {
        QueryOutput::Events { events } => Ok(events),
        _ => Err(UNAVAILABLE),
    }
}
