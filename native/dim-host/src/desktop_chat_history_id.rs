//! The runtime keeps a fresh event ID and deduplicates on the submission ID.
//! A desktop history replacement carries the original public message ID in
//! that durable submission ID so copied prefixes retain the same projection.
use super::*;
use dim_agent_runtime::QueryEvent;
use uuid::Uuid;

const PREFIX: &str = "deepchat-native-history:";

fn submission_prefix(message: Uuid) -> String {
    format!("{PREFIX}{message}:")
}

pub(super) fn submission_id(message: Uuid, operation: Uuid) -> String {
    format!("{}{operation}", submission_prefix(message))
}

fn parse(id: &str) -> Option<(&str, Uuid)> {
    let (message, operation) = id.strip_prefix(PREFIX)?.split_once(':')?;
    conversation_uuid(message)?;
    Some((message, conversation_uuid(operation)?))
}

pub(super) fn public_id<'a>(input: &'a InputMessageData, event_id: &'a str) -> &'a str {
    if input.effective_mode() != InputMode::Queue
        || input.handover.is_some()
        || !input.blocks.is_empty()
        || !matches!(
            input.user.as_ref().map(|user| user.content.as_slice()),
            Some([ContentBlock::Text { .. }])
        )
    {
        return event_id;
    }
    input
        .submission_id
        .as_deref()
        .and_then(parse)
        .map_or(event_id, |(id, _)| id)
}

/// Resolve a displayed user row. Generic event IDs and product message IDs
/// share one namespace: ambiguity must fail rather than edit the wrong row.
pub(super) async fn user_message(
    store: &dyn TimelineStore,
    key: &TimelineKey,
    through: u64,
    id: &str,
) -> Result<Option<QueryEvent>, &'static str> {
    let original = desktop_chat_retry::event_by_id(store, key, through, id).await?;
    let Some(id_uuid) = conversation_uuid(id) else {
        return Ok(original);
    };
    let query = QuerySpec {
        filter: Some(QueryFilter::And {
            conditions: vec![
                QueryFilter::In {
                    value: QueryOperand::Field { path: "kind".into() },
                    values: vec![json!("input/message")],
                },
                QueryFilter::Prefix {
                    value: QueryOperand::Field {
                        path: "data.submission_id".into(),
                    },
                    prefix: submission_prefix(id_uuid),
                },
            ],
        }),
        select: QuerySelect::Events,
        group_by: vec![],
        pick: None,
        order_by: vec![],
    };
    let result = store
        .query(
            &main_prefix(key, through),
            &query,
            Some(&QueryPage {
                limit: NonZeroU64::MIN,
                after: None,
            }),
        )
        .await
        .map_err(|_| UNAVAILABLE)?;
    let QueryOutput::Events { mut events } = result.result else {
        return Err(UNAVAILABLE);
    };
    if result.next.is_some() || events.len() > 1 {
        return Err(UNAVAILABLE);
    }
    let replacement = events.pop().filter(|row| {
        row.event.parent_call_id.is_none()
            && matches!(&row.event.kind, EventKind::InputMessage(input) if public_id(input, &row.event.id) == id)
    });
    match (original, replacement) {
        (None, replacement) => Ok(replacement),
        (Some(original), None)
            if matches!(&original.event.kind,
            EventKind::InputMessage(input) if public_id(input, &original.event.id) == id) =>
        {
            Ok(Some(original))
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_ids_keep_the_original_message_and_a_distinct_submission() {
        let original = Uuid::new_v4();
        let event = Uuid::new_v4().to_string();
        let operation = Uuid::new_v4();
        let mut input = InputMessageData::text("replacement", Some(InputMode::Queue));
        input.submission_id = Some(submission_id(original, operation));
        assert_eq!(public_id(&input, &event), original.to_string());
        assert_ne!(
            input.submission_id,
            Some(submission_id(original, Uuid::new_v4()))
        );
        input.submission_id = Some(format!("{}{operation}:extra", submission_prefix(original)));
        assert_eq!(public_id(&input, &event), event);
    }
}
