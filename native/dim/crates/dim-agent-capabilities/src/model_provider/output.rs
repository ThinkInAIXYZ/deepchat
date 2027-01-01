use crate::{
    host::*,
    model_provider::{ModelProgress, RetryProgress, ToolProgress},
};
use dim_agent_runtime::{StateCell, Timeline, core::unix_millis};
use dim_agent_types::*;
use futures_util::StreamExt;
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::Duration,
};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

const TEXT_FLUSH_BYTES: usize = 4 * 1024;
const TEXT_FLUSH_AGE: Duration = Duration::from_secs(1);

enum Handoff {
    Text(usize),
    Thinking(usize),
    Tool(String),
}

pub(crate) struct StartedCall {
    pub id: String,
    pub complete: bool,
}

pub(crate) fn closure(
    turn_id: &str,
    request_id: &str,
    started: &[StartedCall],
) -> Option<ToolResultData> {
    (!started.is_empty()).then(|| ToolResultData {
        turn_id: turn_id.to_owned(),
        request_id: request_id.to_owned(),
        call_event_id: None,
        results: started
            .iter()
            .map(|call| ToolCallResult {
                call_id: call.id.clone(),
                result: ToolResult::error(if call.complete {
                    "Tool was not executed: the model output ended"
                } else {
                    "Tool was not executed: the model output ended before its arguments were complete"
                }),
            })
            .collect(),
    })
}

enum ActivePart {
    Text {
        id: String,
        committed: bool,
    },
    Thinking {
        id: String,
        committed: bool,
        started_at_ms: u64,
    },
}

pub(crate) struct Output {
    timeline: Arc<Timeline>,
    progress: Arc<StateCell<ModelProgress>>,
    scope: ModelCallData,
    text: String,
    active_part: Option<ActivePart>,
    text_since: Option<Instant>,
    committed: bool,
    last_non_text_sequence: Option<u64>,
    retried: bool,
    pub started: Vec<StartedCall>,
    committed_text: String,
    committed_thinking: String,
    committed_calls: HashMap<String, ToolCall>,
    handoffs: VecDeque<(u64, Handoff)>,
}
impl Output {
    pub fn new(
        timeline: Arc<Timeline>,
        progress: Arc<StateCell<ModelProgress>>,
        scope: ModelCallData,
        request_start_sequence: Option<u64>,
    ) -> Self {
        progress.set(ModelProgress {
            turn_id: Some(scope.turn_id.clone()),
            request_id: Some(scope.request_id.clone()),
            ..ModelProgress::default()
        });
        Self {
            timeline,
            progress,
            scope,
            text: String::new(),
            active_part: None,
            text_since: None,
            committed: false,
            last_non_text_sequence: request_start_sequence,
            retried: false,
            started: Vec::new(),
            committed_text: String::new(),
            committed_thinking: String::new(),
            committed_calls: HashMap::new(),
            handoffs: VecDeque::new(),
        }
    }
    fn show(&mut self, change: impl FnOnce(&mut ModelProgress)) {
        let published = self.timeline.sequence();
        let mut due = Vec::new();
        while self
            .handoffs
            .front()
            .is_some_and(|(sequence, _)| *sequence <= published)
        {
            due.push(self.handoffs.pop_front().expect("checked front").1);
        }
        self.progress.update(|progress| {
            if progress.request_id.as_deref() == Some(self.scope.request_id.as_str()) {
                for handoff in due {
                    match handoff {
                        Handoff::Text(len) => {
                            progress.text_offset += progress.text.drain(..len).count() as u64
                        }
                        Handoff::Thinking(len) => {
                            progress.thinking_offset +=
                                progress.thinking.drain(..len).count() as u64
                        }
                        Handoff::Tool(id) => progress.tools.retain(|tool| tool.call_id != id),
                    }
                }
                change(progress);
            }
        });
    }
    fn handed_off(&self, thinking: bool) -> usize {
        self.handoffs
            .iter()
            .map(|(_, handoff)| match (handoff, thinking) {
                (Handoff::Text(len), false) | (Handoff::Thinking(len), true) => *len,
                _ => 0,
            })
            .sum()
    }
    fn replace_tail(&self, thinking: bool, tail: &str) {
        let earlier = self.handed_off(thinking);
        self.progress.update(|progress| {
            if progress.request_id.as_deref() == Some(self.scope.request_id.as_str()) {
                if thinking {
                    let (part_id, started_at) = match &self.active_part {
                        Some(ActivePart::Thinking {
                            id, started_at_ms, ..
                        }) => (Some(id.clone()), Some(*started_at_ms)),
                        _ => (None, None),
                    };
                    progress.text_part_id = None;
                    progress.thinking_part_id = part_id;
                    progress.thinking_started_at = started_at;
                    progress.thinking.truncate(earlier);
                    progress.thinking.push_str(tail);
                } else {
                    let part_id = match &self.active_part {
                        Some(ActivePart::Text { id, .. }) => Some(id.clone()),
                        _ => None,
                    };
                    progress.thinking_part_id = None;
                    progress.thinking_started_at = None;
                    progress.text_part_id = part_id;
                    progress.text_after_sequence = self.last_non_text_sequence;
                    progress.text.truncate(earlier);
                    progress.text.push_str(tail);
                }
            }
        });
    }
    fn hand_off(&mut self, sequence: u64, handoff: Handoff) {
        self.handoffs.push_back((sequence, handoff));
        self.show(|_| {});
    }
    pub async fn release(&mut self, unloading: &CancellationToken) {
        let target = self.timeline.committed();
        tokio::select! {
            _ = self.timeline.published(target) => {}
            _ = unloading.cancelled() => {}
        }
        self.clear_progress();
    }
    pub fn clear_progress(&mut self) {
        self.progress.update(|progress| {
            if progress.request_id.as_deref() == Some(self.scope.request_id.as_str()) {
                *progress = ModelProgress::default();
            }
        });
    }
    fn forget_attempt(&mut self) {
        debug_assert!(!self.committed, "only uncommitted output can be retried");
        self.retried = true;
        self.text.clear();
        self.active_part = None;
        self.text_since = None;
        let (turn_id, request_id) = (&self.scope.turn_id, &self.scope.request_id);
        self.progress.update(|progress| {
            if progress.request_id.as_deref() == Some(request_id.as_str()) {
                *progress = ModelProgress {
                    turn_id: Some(turn_id.clone()),
                    request_id: Some(request_id.clone()),
                    ..ModelProgress::default()
                };
            }
        });
    }
    pub(crate) fn retried(&self) -> bool {
        self.retried
    }
    pub(crate) fn committed(&self) -> bool {
        self.committed
    }
    pub(crate) fn shown_thinking_part_id(&self) -> Option<String> {
        match &self.active_part {
            Some(ActivePart::Thinking {
                id,
                committed: false,
                ..
            }) => Some(id.clone()),
            _ => None,
        }
    }
    fn commit(
        &mut self,
        kind: EventKind,
        id: Option<String>,
        create_at: Option<u64>,
    ) -> Result<Arc<AgentEvent>, HostError> {
        let mut draft = EventDraft::new(kind);
        if let Some(id) = id {
            draft = draft.with_id(id);
        }
        let event = match create_at {
            Some(create_at) => self.timeline.append_with_create_at(draft, create_at),
            None => self.timeline.append(draft),
        }
        .map_err(|error| HostError::failed(error.to_string()))?;
        self.committed = true;
        let (turn_id, request_id) = match &event.kind {
            EventKind::Text(d) | EventKind::Thinking(d) => (&d.turn_id, &d.request_id),
            EventKind::ToolUseStart(d) => (&d.turn_id, &d.request_id),
            EventKind::ToolUse(d) => (&d.turn_id, &d.request_id),
            EventKind::ProviderTool(d) => (&d.turn_id, &d.request_id),
            EventKind::Source(d) => (&d.turn_id, &d.request_id),
            _ => return Ok(event),
        };
        if *turn_id != self.scope.turn_id || *request_id != self.scope.request_id {
            return Err(HostError::failed(
                "Committed output changed request identity",
            ));
        }
        if matches!(
            event.kind,
            EventKind::Thinking(_) | EventKind::ToolUseStart(_) | EventKind::ToolUse(_)
        ) {
            self.last_non_text_sequence = Some(event.sequence);
        }
        Ok(event)
    }
    fn text(&mut self, delta: String) -> Result<(), HostError> {
        let part_id = match &self.active_part {
            Some(ActivePart::Text { id, .. }) => Some(id.clone()),
            _ => {
                let id = uuid::Uuid::now_v7().to_string();
                self.active_part = Some(ActivePart::Text {
                    id: id.clone(),
                    committed: false,
                });
                Some(id)
            }
        };
        let after_sequence = self.last_non_text_sequence;
        self.show(|progress| {
            progress.text_after_sequence = after_sequence;
            progress.text_part_id = part_id;
            progress.thinking_part_id = None;
            progress.thinking_started_at = None;
            progress.text.push_str(&delta);
        });
        self.text.push_str(&delta);
        let since = *self.text_since.get_or_insert_with(Instant::now);
        if self.text.len() >= TEXT_FLUSH_BYTES || since.elapsed() >= TEXT_FLUSH_AGE {
            self.flush_text()?;
        }
        Ok(())
    }
    fn end_text(&mut self) -> Result<(), HostError> {
        self.flush_text()
    }
    pub fn flush_text(&mut self) -> Result<(), HostError> {
        if self.text.is_empty() {
            return Ok(());
        }
        self.text_since = None;
        let delta = std::mem::take(&mut self.text);
        let event_id = match &mut self.active_part {
            Some(ActivePart::Text { id, committed }) if !*committed => {
                *committed = true;
                Some(id.clone())
            }
            _ => None,
        };
        let event = self.commit(
            EventKind::Text(TextData {
                turn_id: self.scope.turn_id.clone(),
                request_id: self.scope.request_id.clone(),
                delta,
            }),
            event_id,
            None,
        )?;
        let EventKind::Text(data) = &event.kind else {
            return Err(HostError::failed("Committed output changed its kind"));
        };
        self.committed_text.push_str(&data.delta);
        self.replace_tail(false, &data.delta);
        self.hand_off(event.sequence, Handoff::Text(data.delta.len()));
        Ok(())
    }
    fn open_thinking(&mut self) -> u64 {
        match &self.active_part {
            Some(ActivePart::Thinking { started_at_ms, .. }) => *started_at_ms,
            _ => {
                let started_at_ms = unix_millis();
                self.active_part = Some(ActivePart::Thinking {
                    id: uuid::Uuid::now_v7().to_string(),
                    committed: false,
                    started_at_ms,
                });
                started_at_ms
            }
        }
    }
    fn thinking_delta(&mut self, thinking: String) -> Result<(), HostError> {
        self.flush_text()?;
        if thinking.is_empty() {
            return Ok(());
        }
        self.open_thinking();
        let (part_id, started_at) = match &self.active_part {
            Some(ActivePart::Thinking {
                id, started_at_ms, ..
            }) => (Some(id.clone()), Some(*started_at_ms)),
            _ => (None, None),
        };
        self.show(|progress| {
            progress.text_part_id = None;
            progress.thinking_part_id = part_id;
            progress.thinking_started_at = started_at;
            progress.thinking.push_str(&thinking);
        });
        Ok(())
    }
    fn thinking(&mut self, thinking: String) -> Result<(), HostError> {
        self.flush_text()?;
        if thinking.is_empty() {
            self.active_part = None;
            self.replace_tail(true, "");
            return Ok(());
        }
        let started_at_ms = self.open_thinking();
        let (first, event_id) = match &mut self.active_part {
            Some(ActivePart::Thinking { id, committed, .. }) if !*committed => {
                *committed = true;
                (true, Some(id.clone()))
            }
            _ => (false, None),
        };
        let event = self.commit(
            EventKind::Thinking(ThinkingData {
                turn_id: self.scope.turn_id.clone(),
                request_id: self.scope.request_id.clone(),
                delta: thinking,
            }),
            event_id,
            first.then_some(started_at_ms),
        )?;
        let EventKind::Thinking(data) = &event.kind else {
            return Err(HostError::failed("Committed output changed its kind"));
        };
        self.committed_thinking.push_str(&data.delta);
        self.replace_tail(true, &data.delta);
        self.hand_off(event.sequence, Handoff::Thinking(data.delta.len()));
        Ok(())
    }
    fn tool_start(&mut self, call_id: String, name: String) -> Result<(), HostError> {
        self.flush_text()?;
        self.active_part = None;
        self.commit(
            EventKind::ToolUseStart(ToolUseStartData {
                turn_id: self.scope.turn_id.clone(),
                request_id: self.scope.request_id.clone(),
                call_id: call_id.clone(),
                name: name.clone(),
            }),
            None,
            None,
        )?;
        self.started.push(StartedCall {
            id: call_id.clone(),
            complete: false,
        });
        self.show(|progress| {
            progress.text_part_id = None;
            progress.thinking_part_id = None;
            progress.thinking_started_at = None;
            progress.tools.push(ToolProgress {
                call_id,
                name,
                arguments: String::new(),
            })
        });
        Ok(())
    }
    fn tool_use(&mut self, call: ToolCall) -> Result<(), HostError> {
        self.flush_text()?;
        self.active_part = None;
        let event = self.commit(
            EventKind::ToolUse(ToolUseData {
                turn_id: self.scope.turn_id.clone(),
                request_id: self.scope.request_id.clone(),
                call: call.clone(),
            }),
            None,
            None,
        )?;
        if let EventKind::ToolUse(data) = &event.kind {
            self.committed_calls
                .insert(data.call.id.clone(), data.call.clone());
        }
        if let Some(started) = self
            .started
            .iter_mut()
            .find(|started| started.id == call.id)
        {
            started.complete = true;
        }
        self.hand_off(event.sequence, Handoff::Tool(call.id));
        Ok(())
    }
    fn provider_tool(&mut self, tool: ProviderToolOutput) -> Result<(), HostError> {
        self.flush_text()?;
        self.active_part = None;
        self.commit(
            EventKind::ProviderTool(ProviderToolData {
                turn_id: self.scope.turn_id.clone(),
                request_id: self.scope.request_id.clone(),
                call: tool,
            }),
            None,
            None,
        )?;
        Ok(())
    }
    fn source(&mut self, source: SourceReference) -> Result<(), HostError> {
        self.commit(
            EventKind::Source(SourceData {
                turn_id: self.scope.turn_id.clone(),
                request_id: self.scope.request_id.clone(),
                source,
            }),
            None,
            None,
        )?;
        Ok(())
    }
    fn content(
        &mut self,
        content: Vec<MessagePart>,
        response_output: Option<ProviderResponseOutput>,
    ) -> Result<(), HostError> {
        self.flush_text()?;
        let text = content
            .iter()
            .filter_map(|part| match part {
                MessagePart::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect::<String>();
        let thinking = content
            .iter()
            .filter_map(|part| match part {
                MessagePart::Thinking { thinking, .. } => Some(thinking.as_str()),
                _ => None,
            })
            .collect::<String>();
        let mut seen_calls = std::collections::HashSet::new();
        let calls_match = content
            .iter()
            .filter_map(|part| match part {
                MessagePart::ToolUse {
                    id, name, input, ..
                } => Some((id, name, input)),
                _ => None,
            })
            .all(|(id, name, input)| {
                seen_calls.insert(id)
                    && self
                        .committed_calls
                        .get(id)
                        .is_some_and(|call| &call.name == name && &call.input == input)
            });
        if text != self.committed_text
            || thinking != self.committed_thinking
            || !calls_match
            || seen_calls.len() != self.committed_calls.len()
            || content.iter().any(|part| {
                !matches!(
                    part,
                    MessagePart::Text { .. }
                        | MessagePart::Thinking { .. }
                        | MessagePart::ToolUse { .. }
                )
            })
        {
            return Err(HostError::failed(
                "Complete model content differs from committed output",
            ));
        }
        let data = ModelContentData {
            turn_id: self.scope.turn_id.clone(),
            request_id: self.scope.request_id.clone(),
            content,
            response_output,
        };
        let event = self.commit(EventKind::ModelContent(data.clone()), None, None)?;
        if event.kind != EventKind::ModelContent(data) {
            return Err(HostError::failed(
                "Complete model content was changed before commit",
            ));
        }
        Ok(())
    }
}

impl crate::model_provider::RetryObserver for Output {
    fn waiting(&mut self, retry: Option<crate::model_provider::RetryWaiting<'_>>) {
        self.show(|progress| {
            progress.retry = retry.map(|retry| RetryProgress {
                attempt: retry.attempt,
                max_attempts: retry.max_attempts,
                retry_at_ms: retry.retry_at_ms,
                kind: retry.kind,
                reason: retry.reason.map(str::to_owned),
            });
        });
    }
    fn retrying(&mut self) {
        self.forget_attempt();
    }
}

pub(crate) async fn consume_output(
    stream: ModelStream,
    output: &mut Output,
    cancel: CancellationToken,
    replay_safe: &mut bool,
) -> Result<FinishReason, HostError> {
    let mut stream = stream.fuse();
    let result = parse_output(&mut stream, output, cancel.clone()).await;
    let error = match result {
        Ok(finish) => return Ok(finish),
        Err(error) => error,
    };
    cancel.cancel();
    let flushed = output.flush_text();
    *replay_safe = flushed.is_ok() && !output.committed;
    while stream.next().await.is_some() {}
    if !matches!(error, HostError::Cancelled(_))
        && let Err(storage) = flushed
    {
        return Err(storage);
    }
    let error = if *replay_safe {
        error
    } else {
        match error {
            HostError::Failed {
                message,
                kind,
                model,
                presentation,
                ..
            } => HostError::Failed {
                message,
                budget: None,
                kind,
                model,
                presentation,
            },
            other => other,
        }
    };
    Err(error)
}

async fn parse_output(
    stream: &mut (impl futures_util::Stream<Item = Result<ModelChunk, HostError>> + Unpin),
    output: &mut Output,
    cancel: CancellationToken,
) -> Result<FinishReason, HostError> {
    let mut message_id = None;
    let mut finish = None;
    let mut partial = HashMap::<String, String>::new();
    let mut content_seen = false;
    let mut response_output = None;
    let mut stop_seen = false;
    loop {
        if !stop_seen && cancel.is_cancelled() {
            stop_seen = true;
        }
        let next_handoff = output.handoffs.front().map(|(sequence, _)| *sequence);
        let next = tokio::select! {
            biased;
            _ = cancel.cancelled(), if !stop_seen => {
                stop_seen = true;
                continue;
            }
            result = output.timeline.published(next_handoff.unwrap_or(0)),
                if next_handoff.is_some() =>
            {
                if result.is_err() {
                    output.handoffs.clear();
                } else {
                    output.show(|_| {});
                }
                continue;
            }
            chunk = stream.next() => chunk,
        };
        let Some(chunk) = next else { break };
        let chunk = chunk?;
        if let ModelChunk::Usage(usage) = chunk {
            output.commit(
                EventKind::ModelUsage(ModelUsageData {
                    turn_id: output.scope.turn_id.clone(),
                    request_id: output.scope.request_id.clone(),
                    usage,
                }),
                None,
                None,
            )?;
            continue;
        }
        if finish.is_some() {
            return Err(HostError::failed(
                "Provider emitted output after message_stop",
            ));
        }
        if let ModelChunk::MessageStart { message_id: id } = chunk {
            if message_id.replace(id).is_some() {
                return Err(HostError::failed(
                    "Provider emitted duplicate message_start",
                ));
            }
            continue;
        }
        if message_id.is_none() {
            return Err(HostError::failed("Provider output preceded message_start"));
        }
        if content_seen
            && !matches!(
                chunk,
                ModelChunk::MessageStop { .. } | ModelChunk::ProviderResponse(_)
            )
        {
            return Err(HostError::failed(
                "Provider emitted output after complete content",
            ));
        }
        match chunk {
            ModelChunk::Thinking(delta) => output.thinking_delta(delta)?,
            ModelChunk::ThinkingEnd { thinking } => output.thinking(thinking)?,
            ModelChunk::Text(delta) => output.text(delta)?,
            ModelChunk::TextEnd => output.end_text()?,
            ModelChunk::ToolStart { id, name } => {
                if partial.contains_key(&id) || output.started.iter().any(|call| call.id == id) {
                    return Err(HostError::failed(
                        "Provider changed or reused a tool call identity",
                    ));
                }
                partial.insert(id.clone(), name.clone());
                output.tool_start(id, name)?;
            }
            ModelChunk::ToolArguments { id, name, delta } => {
                if partial.get(&id) != Some(&name) {
                    return Err(HostError::failed(
                        "Provider sent arguments for a tool call that is not in progress",
                    ));
                }
                output.show(|progress| {
                    if let Some(tool) = progress.tools.iter_mut().find(|tool| tool.call_id == id) {
                        tool.arguments.push_str(&delta);
                    }
                });
            }
            ModelChunk::ToolUse(call) => {
                if partial.remove(&call.id).as_ref() != Some(&call.name) {
                    return Err(HostError::failed(
                        "Provider completed a tool call that is not in progress",
                    ));
                }
                output.tool_use(call)?;
            }
            ModelChunk::ProviderTool(tool) => output.provider_tool(tool)?,
            ModelChunk::Source(source) => output.source(source)?,
            ModelChunk::ProviderResponse(record) => {
                if response_output.replace(record).is_some() {
                    return Err(HostError::failed(
                        "Provider emitted duplicate complete output",
                    ));
                }
            }
            ModelChunk::Content(content) => {
                output.content(content, response_output.take())?;
                content_seen = true;
            }
            ModelChunk::MessageStop {
                message_id: id,
                reason,
            } => {
                if message_id.as_ref() != Some(&id) {
                    return Err(HostError::failed("Provider message_stop identity mismatch"));
                }
                if reason == ModelStopReason::MaxTokens {
                    let request = &output.scope.request;
                    let message = format!(
                        "Model {}/{} stopped at max_tokens",
                        request.provider_id, request.model_id
                    );
                    return Err(HostError::Failed {
                        message: message.clone(),
                        budget: None,
                        kind: HostErrorKind::Other,
                        model: Some(Box::new(ModelFailureFacts {
                            http_rejection: false,
                            kind: ModelFailureKind::OutputLimit,
                            reason: Some(message.clone()),
                            status: None,
                            provider_code: None,
                            request_id: None,
                            cause: Vec::new(),
                            retry_after: None,
                            attempts: 1,
                            waited: Duration::ZERO,
                            retry_after_stop: None,
                            retry_forbidden: false,
                        })),
                        presentation: Some(Box::new(ProviderPresentation {
                            source: request.provider_id.clone(),
                            reason: "max_tokens".into(),
                            server_message: Some(message),
                            request_id: None,
                            action: Some("Increase the output token limit and retry.".into()),
                        })),
                    });
                }
                if !partial.is_empty() {
                    return Err(HostError::Failed {
                        message: "Provider left incomplete tool arguments".into(),
                        budget: None,
                        kind: HostErrorKind::Other,
                        model: Some(Box::new(ModelFailureFacts {
                            http_rejection: false,
                            kind: ModelFailureKind::MalformedResponse,
                            reason: Some(
                                "the model output ended before its tool arguments were complete"
                                    .into(),
                            ),
                            status: None,
                            provider_code: None,
                            request_id: None,
                            cause: Vec::new(),
                            retry_after: None,
                            attempts: 1,
                            waited: Duration::ZERO,
                            retry_after_stop: None,
                            retry_forbidden: false,
                        })),
                        presentation: None,
                    });
                }
                if (reason == ModelStopReason::ToolUse) != !output.started.is_empty() {
                    return Err(HostError::failed(
                        "Provider stop reason does not match tool output",
                    ));
                }
                output.flush_text()?;
                finish = Some(match reason {
                    ModelStopReason::EndTurn => FinishReason::EndTurn,
                    ModelStopReason::ToolUse => FinishReason::ToolUse,
                    ModelStopReason::StopSequence => FinishReason::StopSequence,
                    ModelStopReason::MaxTokens => unreachable!(),
                });
            }
            ModelChunk::MessageStart { .. } | ModelChunk::Usage(_) => unreachable!(),
        }
    }
    if let Some(finish) = finish {
        return Ok(finish);
    }
    if cancel.is_cancelled() {
        return Err(HostError::Cancelled("Model invocation cancelled".into()));
    }
    Err(HostError::failed(
        "Provider stream ended without message_stop",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dim_agent_runtime::{
        MemoryTimelineStore, SessionConfig, Timeline, TimelineKey, TimelineStore,
    };
    use dim_agent_types::{ModelFailureKind, ModelRequest};
    use futures_util::stream;
    use rutis::Ctx;
    use rutis::host::CtxHost;
    use std::time::Duration;

    fn scope() -> ModelCallData {
        ModelCallData {
            turn_id: "turn".into(),
            request_id: "request".into(),
            request: Arc::new(ModelRequest::new("provider", "model", Vec::new())),
            configuration: None,
            prompt: None,
            failure_chain: None,
        }
    }

    async fn timeline(branch: &str) -> Arc<Timeline> {
        let store = Arc::new(MemoryTimelineStore::default());
        store
            .create_session("session", &SessionConfig::default())
            .await
            .unwrap();
        Arc::new(Timeline::new(
            Ctx::root().unwrap(),
            TimelineKey {
                session_id: "session".into(),
                branch_id: branch.into(),
            },
            Vec::new(),
            store,
        ))
    }

    fn cut() -> HostError {
        HostError::Failed {
            message: "the stream ended without a finish reason".into(),
            budget: None,
            kind: HostErrorKind::Transport,
            model: Some(Box::new(ModelFailureFacts {
                http_rejection: false,
                kind: ModelFailureKind::MalformedResponse,
                reason: Some("the stream ended without a finish reason".into()),
                status: None,
                provider_code: None,
                request_id: None,
                cause: Vec::new(),
                retry_after: None,
                attempts: 1,
                waited: Duration::ZERO,
                retry_after_stop: None,
                retry_forbidden: false,
            })),
            presentation: None,
        }
    }

    #[tokio::test]
    async fn a_failed_final_flush_is_not_replayable() {
        let progress = Arc::new(StateCell::new(ModelProgress::default()));
        let mut output = Output::new(timeline("missing").await, progress, scope(), None);
        let chunks: Vec<std::result::Result<ModelChunk, HostError>> = vec![
            Ok(ModelChunk::MessageStart {
                message_id: "m".into(),
            }),
            Ok(ModelChunk::Text("shown".into())),
            Err(cut()),
        ];
        let stream: ModelStream = Box::pin(stream::iter(chunks));
        let mut replay_safe = true;
        let result = consume_output(
            stream,
            &mut output,
            CancellationToken::new(),
            &mut replay_safe,
        )
        .await;
        assert!(
            !replay_safe,
            "a failed final flush is a local failure: the attempt may not be retried"
        );
        let Err(HostError::Failed { message, model, .. }) = result else {
            panic!("a cut after a failed flush is a failure")
        };
        assert!(
            model.is_none(),
            "the local write error is returned instead of the provider's cut: {message}"
        );
    }

    #[tokio::test]
    async fn thinking_deltas_stream_directly_and_commit_once_at_block_end() {
        let progress = Arc::new(StateCell::new(ModelProgress::default()));
        let mut output = Output::new(timeline("main").await, progress.clone(), scope(), None);
        let read = progress.clone();
        let stream: ModelStream = Box::pin(stream::unfold(0u8, move |step| {
            let read = read.clone();
            async move {
                match step {
                    0 => Some((
                        Ok(ModelChunk::MessageStart {
                            message_id: "m".into(),
                        }),
                        1,
                    )),
                    1 => Some((Ok(ModelChunk::Thinking("first".into())), 2)),
                    2 => {
                        assert_eq!(
                            read.get().thinking,
                            "first",
                            "the first thinking delta updates progress directly without buffering"
                        );
                        assert!(read.get().thinking_part_id.is_some());
                        Some((Ok(ModelChunk::Thinking(" second".into())), 3))
                    }
                    3 => {
                        assert_eq!(read.get().thinking, "first second");
                        Some((
                            Ok(ModelChunk::ThinkingEnd {
                                thinking: "first second".into(),
                            }),
                            4,
                        ))
                    }
                    4 => Some((
                        Ok(ModelChunk::MessageStop {
                            message_id: "m".into(),
                            reason: ModelStopReason::EndTurn,
                        }),
                        5,
                    )),
                    _ => None,
                }
            }
        }));
        let mut replay_safe = true;
        let result = consume_output(
            stream,
            &mut output,
            CancellationToken::new(),
            &mut replay_safe,
        )
        .await;
        assert!(result.is_ok(), "the attempt completes: {result:?}");
        assert_eq!(output.committed_thinking, "first second");
    }

    #[tokio::test]
    async fn budget_facts_follow_durable_commit_not_ephemeral_thinking_progress() {
        let budget = ProviderOutputBudgetFacts {
            input_tokens: 32_768.0,
            context_window: 32_768.0,
            requested_max_tokens: 4_096.0,
            allowed_max_tokens: -1.0,
            ratio: 0.9,
        };
        let budget_error = |facts: ProviderOutputBudgetFacts| HostError::Failed {
            message: "budget".into(),
            budget: Some(facts),
            kind: HostErrorKind::Other,
            model: None,
            presentation: None,
        };

        let progress = Arc::new(StateCell::new(ModelProgress::default()));
        let mut output = Output::new(timeline("main").await, progress.clone(), scope(), None);
        let stream: ModelStream = Box::pin(stream::iter(vec![
            Ok(ModelChunk::MessageStart {
                message_id: "m1".into(),
            }),
            Ok(ModelChunk::Thinking("uncommitted thought".into())),
            Err(budget_error(budget.clone())),
        ]));
        let mut replay_safe = false;
        let result = consume_output(
            stream,
            &mut output,
            CancellationToken::new(),
            &mut replay_safe,
        )
        .await;
        assert!(replay_safe);
        assert_eq!(progress.get().thinking, "uncommitted thought");
        assert!(
            matches!(
                result,
                Err(HostError::Failed {
                    budget: Some(_),
                    ..
                })
            ),
            "uncommitted thinking progress must not drop budget facts: {result:?}"
        );

        let progress = Arc::new(StateCell::new(ModelProgress::default()));
        let mut output = Output::new(timeline("main").await, progress, scope(), None);
        let stream: ModelStream = Box::pin(stream::iter(vec![
            Ok(ModelChunk::MessageStart {
                message_id: "m2".into(),
            }),
            Ok(ModelChunk::Text("committed on flush".into())),
            Err(budget_error(budget)),
        ]));
        let mut replay_safe = true;
        let result = consume_output(
            stream,
            &mut output,
            CancellationToken::new(),
            &mut replay_safe,
        )
        .await;
        assert!(!replay_safe);
        assert!(
            matches!(result, Err(HostError::Failed { budget: None, .. })),
            "committed text must clear budget facts: {result:?}"
        );
    }
}
