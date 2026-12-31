use dim_agent_runtime::{AgentError, Dispatcher, Result, Timeline};
use dim_agent_types::{AgentEvent, EventDraft, EventKind, InputMessageData};
use std::sync::Arc;

pub(crate) fn append_own(
    timeline: &Timeline,
    data: InputMessageData,
    tags: Vec<String>,
) -> Result<Arc<AgentEvent>> {
    let mut draft = EventDraft::from(EventKind::InputMessage(data));
    if !tags.is_empty() {
        draft.tags = Some(tags);
    }
    timeline.append(draft)
}

pub(crate) async fn append_own_dispatched(
    timeline: &Timeline,
    dispatcher: &Dispatcher,
    data: InputMessageData,
) -> Result<Arc<AgentEvent>> {
    let event = append_own(timeline, data, Vec::new())?;
    dispatcher
        .reached(event.sequence)
        .await
        .map_err(AgentError::from)?;
    Ok(event)
}
