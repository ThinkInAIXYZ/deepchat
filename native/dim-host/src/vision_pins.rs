//! Native compaction can replace a running turn's input with a text-only excerpt.
//! Recover the original from the branch for this invocation, never in stored history.
use crate::{
    facts::{and, equal, events, one_of},
    inputs::DeepChatInputMetadata,
    media_history::{
        SYNTHETIC_USER_INDICES_EXT, VisionContext, active_user_message_index, count_message_images,
        synthetic_user_indices,
    },
};
use base64::{Engine, engine::general_purpose::STANDARD};
use dim_agent_capabilities::{context_model::ProductContextModel, host::*};
use dim_agent_runtime::{QueryOutput, Timeline};
use dim_agent_types::{
    ContentBlock, ContextCompactionResult, EventKind, ImageSourceType, InputBlock,
    InputMessageData, Message, MessageContent, MessagePart, ModelRequest,
    ProviderOutputBudgetFacts, Role,
};
use dim_app_server::AgentIndex;
use rutis::Ctx;
use serde_json::json;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

pub(crate) fn user_message(content: Vec<ContentBlock>) -> Arc<Message> {
    let parts = content
        .into_iter()
        .map(|block| match block {
            ContentBlock::Text { text } => MessagePart::Text {
                provider_metadata: None,
                text,
                start_time: None,
                end_time: None,
            },
            ContentBlock::Image { source } => MessagePart::Image { source },
        })
        .collect();
    Arc::new(Message {
        role: Role::User,
        content: MessageContent::Parts(parts),
    })
}

fn too_large() -> HostError {
    HostError::classified(
        HostErrorKind::InvalidRequest,
        "The message and its images exceed the model's input budget. Shorten the message or send fewer images.",
    )
}

// Reject an impossible input before an auxiliary summary can fail or discard it.
pub(crate) fn check_input(
    request: &ModelRequest,
    model: &dyn ContextModel,
) -> Result<(), HostError> {
    if let Some(index) = active_user_message_index(request)
        && count_message_images(&request.messages[index]) > 0
    {
        let mut current = request.clone();
        current.messages = vec![request.messages[index].clone()];
        if model.count_tokens(&current) > model.context_window() - model.output_tokens() {
            return Err(too_large());
        }
    }
    Ok(())
}

fn unavailable() -> HostError {
    HostError::classified(
        HostErrorKind::InvalidRequest,
        "Unable to restore the current message and its images after compaction.",
    )
}

pub(crate) async fn restore(
    lookup: &Ctx,
    mut request: Arc<ModelRequest>,
    cancel: &CancellationToken,
) -> Result<Arc<ModelRequest>, HostError> {
    // The marker is only a fast path. Never use user-supplied text to look up an input.
    if !request
        .capability_snapshot
        .as_ref()
        .is_some_and(|s| s.capabilities.vision)
        || !request.messages.iter().any(|m| {
            m.role == Role::User
                && matches!(&m.content, MessageContent::Text(text)
                if text.ends_with(']') && text.contains("[input "))
        })
    {
        return Ok(request);
    }
    let Some(meta) = &request.metadata else {
        return Ok(request);
    };
    let (Some(session_id), Some(turn), Some(branch)) = (
        &meta.session_id,
        &meta.turn_id,
        meta.extensions
            .get(crate::media_chat::BRANCH_EXT)
            .and_then(|v| v.as_str()),
    ) else {
        return Ok(request);
    };
    let (_, session) = lookup
        .get::<AgentIndex>()
        .and_then(|agents| agents.session(session_id))
        .ok_or_else(unavailable)?;
    let source = session
        .service::<DeepChatInputMetadata>(branch)
        .map_err(|_| unavailable())?;
    let turn = turn.clone();
    let restored = tokio::select! {
        _ = cancel.cancelled() => return Err(HostError::Cancelled("Model request cancelled".into())),
        result = restore_pins(&source.timeline, &turn, &mut request) => result?,
    };
    if restored {
        let model = VisionContext::new(
            ProductContextModel
                .resolve(request.clone(), cancel.clone())
                .await?,
        );
        let input_tokens = model.count_tokens(&request);
        let context_window = model.context_window();
        let requested_max_tokens = model.output_tokens();
        if input_tokens > context_window - requested_max_tokens {
            // Preparation counted the excerpt. Give the native loop the actual size so
            // it can compact once more on this step without repeating completed tools.
            return Err(HostError::Failed {
                kind: HostErrorKind::InvalidRequest,
                message: "The compacted history and full image message exceed the model's input budget. Shorten the message or start a new chat.".into(),
                budget: Some(ProviderOutputBudgetFacts {
                    input_tokens,
                    context_window,
                    requested_max_tokens,
                    allowed_max_tokens: (context_window - input_tokens).max(0.0),
                    ratio: 1.0,
                }),
                model: None,
                presentation: None,
            });
        }
    }
    Ok(request)
}

// The latest completed replacement leads the projection, including on tool continuations.
// Use its typed pin ids and positions, never an id parsed from an arbitrary message.
async fn restore_pins(
    timeline: &Timeline,
    turn: &str,
    request: &mut Arc<ModelRequest>,
) -> Result<bool, HostError> {
    let query = crate::scopes::latest(
        timeline.committed(),
        and(vec![
            equal("kind", json!("context/compaction")),
            equal("data.status", json!("completed")),
            equal("data.turn_id", json!(turn)),
        ]),
    )
    .map_err(|_| unavailable())?;
    let QueryOutput::Events { events: rows } = timeline
        .query(query)
        .await
        .map_err(|_| unavailable())?
        .result
    else {
        return Err(unavailable());
    };
    let Some(row) = rows.first() else {
        return Ok(false);
    };
    let EventKind::ContextCompaction(data) = &row.event.kind else {
        return Err(unavailable());
    };
    let ContextCompactionResult::Completed {
        replacement,
        replacement_parts: Some(parts),
        pinned_inputs: Some(ids),
        context_baseline,
        ..
    } = &data.outcome
    else {
        return Ok(false);
    };
    let offset = parts
        .strategy
        .checked_add(parts.digest)
        .ok_or_else(unavailable)? as usize;
    if replacement.len().checked_sub(offset) != Some(ids.len()) {
        return Err(unavailable());
    }
    let pins: Vec<_> = ids
        .iter()
        .enumerate()
        .filter_map(|(i, id)| {
            // An intact multi-message input has one id per block. An excerpt has just one.
            if (i > 0 && &ids[i - 1] == id) || ids.get(i + 1) == Some(id) {
                return None;
            }
            let index = offset + i;
            match &replacement[index].content {
                MessageContent::Text(text) if text.ends_with(&format!("[input {id}]")) => {
                    Some((index, id))
                }
                _ => None,
            }
        })
        .collect();
    if pins.is_empty() {
        return Ok(false);
    }
    let inputs = events(
        timeline,
        and(vec![
            equal("kind", json!("input/message")),
            one_of(
                "id",
                json!(pins.iter().map(|(_, id)| id).collect::<Vec<_>>()),
            ),
        ]),
    )
    .await
    .map_err(|_| unavailable())?;
    let mut restored = false;
    let mut baseline_start = replacement.len();
    for (index, id) in pins.into_iter().rev() {
        let event = inputs
            .iter()
            .find(|e| &e.id == id)
            .ok_or_else(unavailable)?;
        let EventKind::InputMessage(input) = &event.kind else {
            return Err(unavailable());
        };
        let Some(messages) = image_input(input)? else {
            continue;
        };
        if request.messages.get(index).map(Arc::as_ref) != Some(&replacement[index]) {
            return Err(unavailable());
        }
        baseline_start += messages.len() - 1;
        Arc::make_mut(request)
            .messages
            .splice(index..=index, messages);
        restored = true;
    }
    if restored && !context_baseline.is_empty() {
        // Dim replays keyed state immediately after the replacement. These user-role
        // messages must not displace the restored input during image pruning or retry.
        let mut synthetic = synthetic_user_indices(request);
        for (i, entry) in context_baseline.iter().enumerate() {
            let position = baseline_start + i;
            if request.messages.get(position) != Some(&entry.message) {
                return Err(unavailable());
            }
            synthetic.push(position);
        }
        Arc::make_mut(request)
            .metadata
            .get_or_insert_with(Default::default)
            .extensions
            .insert(SYNTHETIC_USER_INDICES_EXT.into(), json!(synthetic));
    }
    Ok(restored)
}

fn image_input(input: &InputMessageData) -> Result<Option<Vec<Arc<Message>>>, HostError> {
    let Some(user) = &input.user else {
        return Ok(None);
    };
    if !user
        .content
        .iter()
        .any(|b| matches!(b, ContentBlock::Image { .. }))
    {
        return Ok(None);
    }
    // The normal image adapter has already run. Only restore formats it accepts.
    for block in &user.content {
        if let ContentBlock::Image { source } = block
            && (source.source_type != ImageSourceType::Base64
                || !matches!(
                    source.media_type.as_str(),
                    "image/png" | "image/jpeg" | "image/webp" | "image/gif"
                )
                || !source
                    .data
                    .as_deref()
                    .is_some_and(|data| !data.is_empty() && STANDARD.decode(data).is_ok()))
        {
            return Err(unavailable());
        }
    }
    let raw = input.blocks.iter().filter_map(|block| match block {
        InputBlock::Raw {
            text, key: None, ..
        } => Some(Arc::new(Message::text(Role::User, text))),
        _ => None,
    });
    Ok(Some(
        raw.chain([user_message(user.content.clone())]).collect(),
    ))
}
