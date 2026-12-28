//! Native compaction can replace a running turn's input with a text-only excerpt.
//! Recover the original from the branch for this invocation, never in stored history.
use crate::{
    facts::{and, equal, one_of},
    inputs::DeepChatInputMetadata,
    media_history::{
        SYNTHETIC_USER_INDICES_EXT, VisionContext, active_user_message_index, count_message_images,
        synthetic_user_indices, trailing_context_message_count,
    },
};
use base64::{Engine, engine::general_purpose::STANDARD};
use dim_agent_capabilities::{context_model::ProductContextModel, host::*};
use dim_agent_runtime::{QueryEvent, QueryOutput, Session, Timeline, TimelineQueryScope};
use dim_agent_types::{
    ContentBlock, ContextBaselineEntry, ContextCompactionResult, EventKind, ImageSourceType,
    InputBlock, InputMessageData, Message, MessageContent, MessagePart, ModelRequest,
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

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Projection {
    Measure,
    Send,
}

fn needs_projection(request: &ModelRequest, projection: Projection) -> bool {
    // An image followed by another user-role message may precede replayed state.
    // The excerpt marker is only a fast path, never an input identifier.
    let prior_image = active_user_message_index(request).is_some_and(|last| {
        request.messages[..last]
            .iter()
            .any(|m| m.role == Role::User && count_message_images(m) > 0)
    });
    let excerpt = projection == Projection::Send
        && request.messages.iter().any(|m| {
            m.role == Role::User
                && matches!(&m.content,
            MessageContent::Text(text) if text.ends_with(']') && text.contains("[input "))
        });
    prior_image || excerpt
}

// The policy measures excerpts. Only expand them at dispatch, but use the same
// ownership for complete images when applying learned limits and retrying a 400.
pub(crate) async fn project(
    lookup: &Ctx,
    mut request: Arc<ModelRequest>,
    cancel: &CancellationToken,
    projection: Projection,
) -> Result<Arc<ModelRequest>, HostError> {
    if !request
        .capability_snapshot
        .as_ref()
        .is_some_and(|s| s.capabilities.vision)
    {
        return Ok(request);
    }
    let Some(meta) = &request.metadata else {
        return Ok(request);
    };
    let (Some(session_id), Some(turn), Some(id)) = (
        &meta.session_id,
        &meta.turn_id,
        meta.extensions.get("requestId").and_then(|v| v.as_str()),
    ) else {
        return Ok(request);
    };
    if !needs_projection(&request, projection) {
        return Ok(request);
    }
    let (_, session) = lookup
        .get::<AgentIndex>()
        .and_then(|agents| agents.session(session_id))
        .ok_or_else(unavailable)?;
    let turn = turn.clone();
    let branch = meta
        .extensions
        .get(crate::media_chat::BRANCH_EXT)
        .and_then(|v| v.as_str());
    let source = tokio::select! {
        _ = cancel.cancelled() => return Err(HostError::Cancelled("Model request cancelled".into())),
        result = frame_source(&session, branch, &turn, id) => result?,
    };
    let restored = tokio::select! {
        _ = cancel.cancelled() => return Err(HostError::Cancelled("Model request cancelled".into())),
        result = project_pins(&source.timeline, &turn, &mut request, projection) => result?,
    };
    if let Some(restored) = restored {
        let model = VisionContext::new(
            ProductContextModel
                .resolve(request.clone(), cancel.clone())
                .await?,
        );
        let input_tokens = model.count_tokens(&request);
        let context_window = model.context_window();
        let requested_max_tokens = model.output_tokens();
        if input_tokens > context_window - requested_max_tokens {
            // With no history left to cut, a recovery attempt would replace the
            // actionable failure with "nothing_to_compact".
            let can_compact = restored.can_compact(&request, &model);
            return Err(HostError::Failed {
                kind: HostErrorKind::InvalidRequest,
                message: "The compacted history and full image message exceed the model's input budget. Shorten the message or start a new chat.".into(),
                budget: can_compact.then_some(ProviderOutputBudgetFacts {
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

async fn read(
    timeline: &Timeline,
    through: u64,
    scope: TimelineQueryScope,
    filter: serde_json::Value,
    limit: usize,
) -> Result<Vec<QueryEvent>, HostError> {
    let mut query = crate::scopes::latest(through, filter).map_err(|_| unavailable())?;
    query.scope = scope;
    query.page.as_mut().ok_or_else(unavailable)?.limit =
        std::num::NonZeroU64::new(limit as u64).ok_or_else(unavailable)?;
    match timeline
        .query(query)
        .await
        .map_err(|_| unavailable())?
        .result
    {
        QueryOutput::Events { events } => Ok(events),
        _ => Err(unavailable()),
    }
}

async fn frame_source(
    session: &Session,
    branch: Option<&str>,
    turn: &str,
    request_id: &str,
) -> Result<Arc<DeepChatInputMetadata>, HostError> {
    if let Some(branch) = branch {
        return session
            .service::<DeepChatInputMetadata>(branch)
            .map_err(|_| unavailable());
    }
    // Without desktop context there is no branch stamp. Match the live
    // model frame on its own branch, including in forked sessions.
    for branch in session.branches() {
        let Ok(source) = session.service::<DeepChatInputMetadata>(&branch.id) else {
            continue;
        };
        let rows = read(
            &source.timeline,
            source.timeline.committed(),
            TimelineQueryScope::Branch,
            equal("kind", json!("step/model-start")),
            1,
        )
        .await?;
        if let Some(row) = rows.first()
            && let EventKind::ModelStart(start) = &row.event.kind
            && start.request_id == request_id
            && start.turn_id == turn
        {
            return Ok(source);
        }
    }
    Err(unavailable())
}

struct Restored {
    strategy: usize,
    history_start: usize,
}

impl Restored {
    fn can_compact(&self, request: &ModelRequest, model: &dyn ContextModel) -> bool {
        let end = request.messages.len() - trailing_context_message_count(request);
        if self.history_start >= end {
            return false;
        }
        // Even a zero-length summary cannot shrink the pins, digest, replayed
        // state or desktop context. Keep the original tools and system prompt.
        let mut minimum = request.clone();
        minimum.messages.drain(self.history_start..end);
        minimum.messages.drain(..self.strategy);
        model.count_tokens(&minimum) <= model.context_window() - model.output_tokens()
    }
}

// A completed replacement leads the projection, followed by the keyed baseline,
// retained history and desktop context. Read only this turn's visible ancestry.
async fn project_pins(
    timeline: &Timeline,
    turn: &str,
    request: &mut Arc<ModelRequest>,
    projection: Projection,
) -> Result<Option<Restored>, HostError> {
    let through = timeline.committed();
    let rows = read(
        timeline,
        through,
        TimelineQueryScope::Chain,
        and(vec![
            equal("kind", json!("context/compaction")),
            equal("data.status", json!("completed")),
            equal("data.turn_id", json!(turn)),
        ]),
        1,
    )
    .await?;
    let Some(row) = rows.first() else {
        return Ok(None);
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
        return Ok(None);
    };
    let offset = parts
        .strategy
        .checked_add(parts.digest)
        .ok_or_else(unavailable)? as usize;
    if replacement.len().checked_sub(offset) != Some(ids.len()) {
        return Err(unavailable());
    }
    restore_pins(
        timeline,
        through,
        request,
        projection,
        replacement,
        context_baseline,
        ids,
    )
    .await
    .map(|position| {
        position.map(|history_start| Restored {
            strategy: parts.strategy as usize,
            history_start,
        })
    })
}

// A proposed replacement is not yet visible on the timeline. Use its own
// IDs and baseline, with the same ancestry and ownership checks as Send.
pub(crate) async fn recovery_input(
    timeline: &Timeline,
    mut request: Arc<ModelRequest>,
    replacement: &[Message],
    baseline: &[ContextBaselineEntry],
    ids: &[String],
) -> Result<Arc<ModelRequest>, HostError> {
    if needs_projection(&request, Projection::Send) {
        restore_pins(
            timeline,
            timeline.committed(),
            &mut request,
            Projection::Send,
            replacement,
            baseline,
            ids,
        )
        .await?;
    }
    Ok(request)
}

async fn restore_pins(
    timeline: &Timeline,
    through: u64,
    request: &mut Arc<ModelRequest>,
    projection: Projection,
    replacement: &[Message],
    context_baseline: &[ContextBaselineEntry],
    ids: &[String],
) -> Result<Option<usize>, HostError> {
    let offset = replacement
        .len()
        .checked_sub(ids.len())
        .ok_or_else(unavailable)?;
    if ids.is_empty() {
        return Ok(None);
    }
    // Image adaptation may replace unsupported image parts before dispatch.
    // Verify the unchanged strategy and digest before using positional data.
    if !request
        .messages
        .iter()
        .map(Arc::as_ref)
        .take(offset)
        .eq(&replacement[..offset])
    {
        return Err(unavailable());
    }
    let inputs = read(
        timeline,
        through,
        TimelineQueryScope::Chain,
        and(vec![
            equal("kind", json!("input/message")),
            one_of("id", json!(ids)),
        ]),
        ids.len(),
    )
    .await?;
    let mut restored = false;
    let mut synthetic = synthetic_user_indices(request);
    synthetic.extend(0..offset);
    let mut position = offset;
    let mut original = offset;
    // Intact multi-block inputs have repeated ids. Only a single-message
    // excerpt can need expansion. The final message in each group is the user.
    for group in ids.chunk_by(|a, b| a == b) {
        let id = &group[0];
        let event = inputs
            .iter()
            .find(|e| &e.event.id == id)
            .ok_or_else(unavailable)?;
        let EventKind::InputMessage(input) = &event.event.kind else {
            return Err(unavailable());
        };
        let mut len = group.len();
        if projection == Projection::Send
            && len == 1
            && matches!(&replacement[original].content, MessageContent::Text(text) if text.ends_with(&format!("[input {id}]")))
            && let Some(messages) = image_input(input)?
        {
            if request.messages.get(position).map(Arc::as_ref) != Some(&replacement[original]) {
                return Err(unavailable());
            }
            len = messages.len();
            Arc::make_mut(request)
                .messages
                .splice(position..=position, messages);
            restored = true;
        }
        let end = position + len;
        let raw_end = if crate::scopes::is_operator_input(input) {
            end - 1
        } else {
            end
        };
        synthetic.extend(position..raw_end);
        position = end;
        original += group.len();
    }
    for entry in context_baseline {
        if request.messages.get(position) != Some(&entry.message) {
            return Err(unavailable());
        }
        synthetic.push(position);
        position += 1;
    }
    // Tools can append user-role context of their own. Only exclude it if
    // no newer operator input has been consumed since the pinned message.
    let end = request.messages.len() - trailing_context_message_count(request);
    let retained = request
        .messages
        .get(position..end)
        .ok_or_else(unavailable)?;
    if retained.iter().any(|message| message.role == Role::User)
        && crate::scopes::latest_operator_is_pinned(timeline, through, ids)
            .await
            .map_err(|_| unavailable())?
    {
        synthetic.extend((position..end).filter(|&i| request.messages[i].role == Role::User));
    }
    if !synthetic.is_empty() {
        Arc::make_mut(request)
            .metadata
            .get_or_insert_with(Default::default)
            .extensions
            .insert(SYNTHETIC_USER_INDICES_EXT.into(), json!(synthetic));
    }
    Ok(restored.then_some(position))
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
