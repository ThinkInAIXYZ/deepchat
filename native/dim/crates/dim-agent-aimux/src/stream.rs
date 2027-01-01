mod content;

use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use aimux_core::parse_tool_call::parse_json_input;
use aimux_provider::{
    AbortSignal, AiMuxError, ApiCallErrorOrigin, ErrorCause,
    result::{Source, StreamResult},
    shared::SharedProviderMetadata,
    stream_part::StreamPart,
    tool::RawToolCall,
    types::{FinishReasonUnified, Usage as NativeUsage, Warning},
};
use dim_agent_capabilities::host::{
    HostError, HostErrorKind, ModelChunk, ModelFailureFacts, ModelProtocol, ModelStopReason,
    ModelStream,
};
use dim_agent_types::{
    FAILURE_CAUSE_CHARS, FAILURE_CAUSE_FRAMES, FAILURE_REASON_CHARS, MessagePart, ModelFailureKind,
    ProviderToolOutput, ToolCall, Usage, one_line,
};
use futures_util::{StreamExt, future::poll_immediate};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::request::ToolNames;

pub(crate) const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

const RESPONSE_OUTPUT_LIMIT_BYTES: usize = 4 * 1024 * 1024;

type ProviderCall = (String, serde_json::Map<String, serde_json::Value>);

pub(crate) struct StreamStops {
    pub cancel: CancellationToken,
    pub abort: AbortSignal,
    pub recording: Option<crate::recording::Capture>,
}

#[cfg(test)]
pub(crate) fn convert(
    result: StreamResult,
    tool_names: ToolNames,
    protocol: ModelProtocol,
    cancel: CancellationToken,
    abort: AbortSignal,
    generation: CancellationToken,
    lease: tokio_util::task::task_tracker::TaskTrackerToken,
) -> ModelStream {
    convert_on_route(
        result,
        tool_names,
        protocol,
        StreamStops {
            cancel,
            abort,
            recording: None,
        },
        generation,
        lease,
        StreamRoute::Standard,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum StreamRoute {
    Standard,
    DeepseekWebSearch,
    Alibaba,
}

pub(crate) fn convert_on_route(
    result: StreamResult,
    tool_names: ToolNames,
    protocol: ModelProtocol,
    stops: StreamStops,
    generation: CancellationToken,
    lease: tokio_util::task::task_tracker::TaskTrackerToken,
    route: StreamRoute,
) -> ModelStream {
    let deepseek_web_search = route == StreamRoute::DeepseekWebSearch;
    let StreamStops {
        cancel,
        abort,
        mut recording,
    } = stops;
    let mut stream = result
        .stream
        .filter(|part| std::future::ready(!matches!(part, Ok(StreamPart::Ping))));
    Box::pin(async_stream::stream! {
        let lease = lease;
        let message_id = uuid::Uuid::new_v4().to_string();
        let mut calls = HashMap::<String, String>::new();
        let mut provider_calls = HashMap::<String, ProviderCall>::new();
        let mut response_output = None;
        let preserve = !matches!(
            protocol,
            ModelProtocol::OpenaiChat | ModelProtocol::OpenaiCompatible
        );
        let mut parts = Vec::new();
        let mut blocks = HashMap::new();
        let mut tool_blocks = HashMap::new();
        let mut block_active = HashSet::new();
        let mut ended_inputs = HashSet::new();
        let mut completed_calls = HashSet::new();
        let mut thinking = HashMap::<String, String>::new();
        let mut answered = false;
        let mut unfinished_call = None;
        let terminal = loop {
            let next = if unfinished_call.is_some() {
                let next = poll_immediate(stream.next());
                tokio::select! {
                    biased;
                    _ = generation.cancelled() => {
                        break Some(Err(HostError::classified(HostErrorKind::OwnerClosed, "Aimux owner is closed")));
                    }
                    _ = cancel.cancelled() => {
                        break Some(Err(HostError::Cancelled("Model request cancelled".into())));
                    }
                    next = next => next.flatten(),
                }
            } else {
                tokio::select! {
                    biased;
                    _ = generation.cancelled() => {
                        break Some(Err(HostError::classified(HostErrorKind::OwnerClosed, "Aimux owner is closed")));
                    }
                    _ = cancel.cancelled() => {
                        break Some(Err(HostError::Cancelled("Model request cancelled".into())));
                    }
                    _ = tokio::time::sleep(STREAM_IDLE_TIMEOUT) => {
                        break Some(Err(idle_failure(format!(
                            "the stream delivered nothing for {} seconds",
                            STREAM_IDLE_TIMEOUT.as_secs()
                        ))));
                    }
                    next = stream.next() => next,
                }
            };
            let Some(next) = next else {
                break unfinished_call.take().map(Err);
            };
            let part = match next {
                Ok(StreamPart::Finish { finish_reason, usage, .. })
                    if finish_reason.raw.as_deref() == Some("model_context_window_exceeded") =>
                {
                    if let Some(usage) = usage_chunk(protocol, route, usage) {
                        yield Ok(ModelChunk::Usage(usage));
                    }
                    break Some(Err(HostError::Failed {
                        message: format!(
                            "The context window is full. {}",
                            ModelFailureKind::ContextTooLong.action()
                        ),
                        budget: None,
                        kind: HostErrorKind::Other,
                        model: Some(Box::new(ModelFailureFacts {
                            kind: ModelFailureKind::OutputLimit,
                            provider_code: finish_reason.raw,
                            ..ModelFailureFacts::unknown(None)
                        })),
                        presentation: None,
                    }));
                }
                Ok(part) => part,
                Err(failure) => {
                    break Some(Err(match unfinished_call.take() {
                        Some(unfinished) => unfinished,
                        None => error(failure, &cancel),
                    }));
                }
            };
            if let Some(failure) = unfinished_call.take() {
                match &part {
                    StreamPart::Finish { finish_reason, .. }
                        if protocol == ModelProtocol::Anthropic
                            && finish_reason.unified == FinishReasonUnified::Length => {}
                    StreamPart::Finish { finish_reason, .. } => {
                        if finish_reason.unified == FinishReasonUnified::ContentFilter {
                            break Some(Err(content_filter_failure()));
                        }
                        break Some(Err(failure));
                    }
                    StreamPart::Error { .. } => break Some(Err(failure)),
                    _ => {
                        unfinished_call = Some(failure);
                        continue;
                    }
                }
            }
            match part {
                StreamPart::StreamStart { warnings } => {
                    let mut unsupported = None;
                    for warning in warnings {
                        match warning {
                            Warning::Unsupported { feature, .. } => {
                                unsupported = Some(HostError::classified(
                                    HostErrorKind::Unsupported,
                                    format!("Unsupported model parameter: {feature}"),
                                ));
                                break;
                            }
                            Warning::Compatibility { .. } => {
                                tracing::debug!(warning_kind = "compatibility", "aimux warning");
                            }
                            Warning::Deprecated { .. } => {
                                tracing::debug!(warning_kind = "deprecated", "aimux warning");
                            }
                            Warning::Other { .. } => {
                                tracing::debug!(warning_kind = "other", "aimux warning");
                            }
                        }
                    }
                    if let Some(failure) = unsupported {
                        break Some(Err(failure));
                    }
                    yield Ok(ModelChunk::MessageStart { message_id: message_id.clone() });
                }
                StreamPart::TextStart { id, provider_metadata } => {
                    block_active.insert((false, id.clone()));
                    if preserve {
                        let metadata =
                            match content::metadata(protocol, provider_metadata.as_ref()) {
                                Ok(metadata) => metadata,
                                Err(error) => break Some(Err(error)),
                            };
                        blocks.insert((false, id), parts.len());
                        parts.push(MessagePart::Text {
                            text: String::new(),
                            start_time: None,
                            end_time: None,
                            provider_metadata: metadata,
                        });
                    }
                }
                StreamPart::ReasoningStart { id, provider_metadata } => {
                    block_active.insert((true, id.clone()));
                    thinking.insert(id.clone(), String::new());
                    if preserve {
                        let metadata =
                            match reasoning_metadata(protocol, provider_metadata.as_ref()) {
                                Ok(metadata) => metadata,
                                Err(error) => break Some(Err(error)),
                            };
                        blocks.insert((true, id), parts.len());
                        parts.push(MessagePart::Thinking {
                            thinking: String::new(),
                            start_time: None,
                            end_time: None,
                            provider_metadata: metadata,
                        });
                    }
                }
                StreamPart::TextDelta { id, delta, provider_metadata } => {
                    if preserve {
                        let metadata =
                            match content::metadata(protocol, provider_metadata.as_ref()) {
                                Ok(metadata) => metadata,
                                Err(error) => break Some(Err(error)),
                            };
                        let Some(part) = blocks
                            .get(&(false, id))
                            .and_then(|index| parts.get_mut(*index))
                        else {
                            break Some(Err(error(
                                AiMuxError::invalid_response_data("Missing text block"),
                                &cancel,
                            )));
                        };
                        if let MessagePart::Text { text, .. } = part {
                            text.push_str(&delta);
                        }
                        content::update(part, metadata);
                    }
                    if !delta.trim().is_empty() { answered = true; }
                    if !delta.is_empty() { yield Ok(ModelChunk::Text(delta)); }
                }
                StreamPart::ReasoningDelta { id, delta, provider_metadata } => {
                    let Some(thought) = thinking.get_mut(&id) else {
                        break Some(Err(error(AiMuxError::invalid_response_data("Missing reasoning block"), &cancel)));
                    };
                    thought.push_str(&delta);
                    if preserve {
                        let metadata =
                            match content::metadata(protocol, provider_metadata.as_ref()) {
                                Ok(metadata) => metadata,
                                Err(error) => break Some(Err(error)),
                            };
                        let Some(part) = blocks
                            .get(&(true, id))
                            .and_then(|index| parts.get_mut(*index))
                        else {
                            break Some(Err(error(
                                AiMuxError::invalid_response_data("Missing reasoning content"),
                                &cancel,
                            )));
                        };
                        if let MessagePart::Thinking { thinking, .. } = part {
                            thinking.push_str(&delta);
                        }
                        content::update(part, metadata);
                    }
                    if !delta.is_empty() { yield Ok(ModelChunk::Thinking(delta)); }
                }
                end @ (StreamPart::TextEnd { .. } | StreamPart::ReasoningEnd { .. }) => {
                    let reasoning = matches!(&end, StreamPart::ReasoningEnd { .. });
                    let (id, provider_metadata) = match end {
                        StreamPart::TextEnd { id, provider_metadata }
                        | StreamPart::ReasoningEnd {
                            id,
                            provider_metadata,
                        } => (id, provider_metadata),
                        _ => unreachable!(),
                    };
                    block_active.remove(&(reasoning, id.clone()));
                    if preserve {
                        let metadata =
                            match content::metadata(protocol, provider_metadata.as_ref()) {
                                Ok(metadata) => metadata,
                                Err(error) => break Some(Err(error)),
                            };
                        let Some(part) = blocks
                            .remove(&(reasoning, id.clone()))
                            .and_then(|index| parts.get_mut(index))
                        else {
                            break Some(Err(error(
                                AiMuxError::invalid_response_data("Missing ended block"),
                                &cancel,
                            )));
                        };
                        content::update(part, metadata);
                    }
                    if reasoning {
                        yield Ok(ModelChunk::ThinkingEnd {
                            thinking: thinking.remove(&id).unwrap_or_default(),
                        });
                    } else {
                        yield Ok(ModelChunk::TextEnd);
                    }
                }
                StreamPart::ToolInputStart {
                    id,
                    tool_name,
                    provider_executed,
                    provider_metadata,
                    ..
                } => {
                    if provider_executed == Some(true) {
                        break Some(Err(HostError::failed("Provider-executed tools are not supported")));
                    }
                    let name = tool_names.original(&tool_name).to_owned();
                    calls.insert(id.clone(), name.clone());
                    if preserve {
                        let metadata = match content::metadata(protocol, provider_metadata.as_ref())
                        {
                            Ok(metadata) => metadata,
                            Err(error) => break Some(Err(error)),
                        };
                        tool_blocks.insert(id.clone(), parts.len());
                        parts.push(MessagePart::ToolUse {
                            id: id.clone(),
                            name: name.clone(),
                            input: Default::default(),
                            start_time: None,
                            provider_metadata: metadata,
                        });
                    }
                    yield Ok(ModelChunk::ToolStart { id, name });
                }
                StreamPart::ToolInputDelta { id, delta, .. } => {
                    let Some(name) = calls.get(&id).cloned() else {
                        continue;
                    };
                    yield Ok(ModelChunk::ToolArguments { id, name, delta });
                }
                StreamPart::ToolInputEnd { id, .. } => {
                    ended_inputs.insert(id);
                }
                StreamPart::ToolCall(raw) => {
                    let RawToolCall {
                        tool_call_id,
                        tool_name,
                        input,
                        provider_executed,
                        dynamic,
                        provider_metadata,
                    } = raw;
                    let name = tool_names.original(&tool_name).to_owned();
                    if completed_calls.contains(&tool_call_id)
                        || calls
                            .get(&tool_call_id)
                            .is_some_and(|started| started != &name)
                    {
                        break Some(Err(error(
                            AiMuxError::invalid_response_data("Duplicate or mismatched tool call"),
                            &cancel,
                        )));
                    }
                    if provider_executed == Some(true) {
                        if !deepseek_web_search {
                            break Some(Err(HostError::failed("Provider-executed tools are not supported")));
                        }
                        let raw = RawToolCall {
                            tool_call_id: tool_call_id.clone(),
                            tool_name: tool_name.clone(),
                            input,
                            provider_executed,
                            dynamic,
                            provider_metadata,
                        };
                        let input = match parse_json_input(&raw) {
                            Ok(Value::Object(input)) => input,
                            Ok(_) => {
                                unfinished_call = Some(HostError::failed("Tool arguments must be a JSON object"));
                                continue;
                            }
                            Err(failure) => {
                                unfinished_call = Some(error(failure, &cancel));
                                continue;
                            }
                        };
                        if provider_calls
                            .insert(tool_call_id, (tool_name, input))
                            .is_some()
                        {
                            break Some(Err(error(
                                AiMuxError::invalid_response_data("Duplicate provider tool call"),
                                &cancel,
                            )));
                        }
                        continue;
                    }
                    let raw = RawToolCall {
                        tool_call_id, tool_name, input, provider_executed, dynamic,
                        provider_metadata,
                    };
                    let input = match parse_json_input(&raw) {
                        Ok(Value::Object(input)) => input,
                        Ok(_) => {
                            unfinished_call = Some(HostError::failed("Tool arguments must be a JSON object"));
                            continue;
                        }
                        Err(failure) => {
                            unfinished_call = Some(error(failure, &cancel));
                            continue;
                        }
                    };
                    let name = tool_names.original(&raw.tool_name).to_owned();
                    let started = calls.remove(&raw.tool_call_id).is_some();
                    let id = raw.tool_call_id.clone();
                    ended_inputs.remove(&id);
                    completed_calls.insert(id.clone());
                    if preserve {
                        let metadata =
                            match content::metadata(protocol, raw.provider_metadata.as_ref()) {
                                Ok(metadata) => metadata,
                                Err(error) => break Some(Err(error)),
                            };
                        if let Some(index) = tool_blocks.remove(&id) {
                            let part = &mut parts[index];
                            if let MessagePart::ToolUse {
                                input: arguments, ..
                            } = part
                            {
                                *arguments = input.clone();
                            }
                            content::update(part, metadata);
                        } else {
                            parts.push(MessagePart::ToolUse {
                                id: id.clone(),
                                name: name.clone(),
                                input: input.clone(),
                                start_time: None,
                                provider_metadata: metadata,
                            });
                        }
                    }
                    drop(raw);
                    if !started {
                        yield Ok(ModelChunk::ToolStart { id: id.clone(), name: name.clone() });
                    }
                    yield Ok(ModelChunk::ToolUse(ToolCall { id, name, input }));
                }
                StreamPart::Finish { finish_reason, usage, provider_metadata } => {
                    let reason = match finish_reason.unified {
                        FinishReasonUnified::Stop => ModelStopReason::EndTurn,
                        FinishReasonUnified::ToolCalls => ModelStopReason::ToolUse,
                        FinishReasonUnified::Length => ModelStopReason::MaxTokens,
                        FinishReasonUnified::ContentFilter => {
                            break Some(Err(content_filter_failure()));
                        }
                        FinishReasonUnified::Error => {
                            break Some(Err(reply_failure(
                                ModelFailureKind::Unknown,
                                "the provider reported a generation error",
                            )));
                        }
                        FinishReasonUnified::Interrupted => {
                            break Some(Err(error(AiMuxError::invalid_response_data(
                                "Strict stream: the stream ended without a finish_reason",
                            ), &cancel)));
                        }
                        FinishReasonUnified::Other => {
                            break Some(Err(reply_failure(
                                ModelFailureKind::Unknown,
                                "the stream ended on an unsupported finish reason",
                            )));
                        }
                    };
                    if reason != ModelStopReason::MaxTokens
                        && (!block_active.is_empty()
                            || !calls.is_empty()
                            || !ended_inputs.is_empty()
                            || !provider_calls.is_empty())
                    {
                        break Some(Err(error(
                            AiMuxError::invalid_response_data(
                                "Model finished with incomplete blocks or tool calls",
                            ),
                            &cancel,
                        )));
                    }
                    if reason == ModelStopReason::EndTurn
                        && !answered
                        && completed_calls.is_empty()
                    {
                        break Some(Err(empty_reply()));
                    }
                    if deepseek_web_search {
                        match provider_response(provider_metadata.as_ref()) {
                            Ok(output) => response_output = output,
                            Err(failure) => break Some(Err(failure)),
                        }
                    }
                    if let Some(capture) = &mut recording {
                        capture.success(finish_reason.unified, &usage);
                    }
                    break Some(Ok((usage_chunk(protocol, route, usage), reason)));
                }
                StreamPart::Error { error: failure } => break Some(Err(error(failure, &cancel))),
                StreamPart::ToolResult(result) => {
                    if !deepseek_web_search {
                        break Some(Err(HostError::failed("Provider-executed tool results are not supported")));
                    }
                    let Some((name, input)) = provider_calls.remove(&result.tool_call_id) else {
                        break Some(Err(error(
                            AiMuxError::invalid_response_data("Provider tool result has no call"),
                            &cancel,
                        )));
                    };
                    let Value::Object(output) = result.result else {
                        break Some(Err(error(
                            AiMuxError::invalid_response_data("Provider tool result is not an object"),
                            &cancel,
                        )));
                    };
                    if name != result.tool_name {
                        break Some(Err(error(
                            AiMuxError::invalid_response_data("Provider tool result changed its call"),
                            &cancel,
                        )));
                    }
                    answered = true;
                    yield Ok(ModelChunk::ProviderTool(ProviderToolOutput {
                        call_id: result.tool_call_id,
                        name,
                        input,
                        output,
                        is_error: result.is_error.unwrap_or(false),
                    }));
                }
                StreamPart::ToolApprovalRequest(_) => {
                    break Some(Err(HostError::failed("Provider-executed tool results are not supported")));
                }
                StreamPart::File(_) | StreamPart::ReasoningFile(_) => {
                    break Some(Err(HostError::failed("Generated files are not supported")));
                }
                StreamPart::Source(source) => {
                    if !deepseek_web_search {
                        break Some(Err(HostError::failed("Model source results are not supported")));
                    }
                    let Some(source) = source_reference(source) else {
                        break Some(Err(HostError::failed("Model source results are not supported")));
                    };
                    answered = true;
                    yield Ok(ModelChunk::Source(source));
                }
                StreamPart::Ping | StreamPart::ResponseMetadata(_)
                | StreamPart::Raw { .. }
                | StreamPart::Custom { .. } => {}
            }
        };

        if matches!(terminal, Some(Err(_))) {
            abort.abort();
        }
        drop(stream);
        if let Some(capture) = &mut recording
            && !generation.is_cancelled()
        {
            match &terminal {
                Some(Ok(_)) | Some(Err(HostError::Cancelled(_))) => {}
                Some(Err(error)) => capture.failed(crate::recording::failure_kind(error)),
                None => capture.failed(ModelFailureKind::MalformedResponse),
            }
        }
        drop(recording);
        drop(calls);
        drop(thinking);
        drop(tool_names);
        drop(abort);
        drop(lease);

        match terminal {
            Some(Ok((usage, reason))) => {
                if let Some(output) = response_output.take() {
                    yield Ok(ModelChunk::ProviderResponse(output));
                }
                if preserve && reason != ModelStopReason::MaxTokens {
                    yield Ok(ModelChunk::Content(parts));
                }
                if let Some(usage) = usage {
                    yield Ok(ModelChunk::Usage(usage));
                }
                yield Ok(ModelChunk::MessageStop { message_id, reason });
            }
            Some(Err(failure)) => yield Err(failure),
            None => {}
        }
    })
}

fn provider_response(
    metadata: Option<&SharedProviderMetadata>,
) -> Result<Option<dim_agent_types::ProviderResponseOutput>, HostError> {
    let Some(value) = metadata
        .and_then(|metadata| metadata.get("deepseek"))
        .and_then(|fields| fields.get("responseOutput"))
    else {
        return Ok(None);
    };
    let output: dim_agent_types::ProviderResponseOutput = serde_json::from_value(value.clone())
        .map_err(|_| {
            HostError::failed("deepseek.responseOutput is not a provider response record")
        })?;
    let bytes = serde_json::to_vec(&output)
        .map_err(|_| HostError::failed("deepseek.responseOutput cannot be measured"))?;
    if bytes.len() > RESPONSE_OUTPUT_LIMIT_BYTES {
        return Err(HostError::classified(
            HostErrorKind::RequestTooLarge,
            format!("deepseek.responseOutput exceeds {RESPONSE_OUTPUT_LIMIT_BYTES} bytes"),
        ));
    }
    Ok(Some(output))
}

fn source_reference(source: Source) -> Option<dim_agent_types::SourceReference> {
    match source {
        Source::Url {
            id,
            url,
            title,
            provider_metadata,
        } => Some(dim_agent_types::SourceReference {
            id,
            url,
            title,
            provider_metadata: provider_metadata.map(|metadata| {
                metadata
                    .into_iter()
                    .map(|(name, fields)| (name, Value::Object(fields)))
                    .collect()
            }),
        }),
        Source::Document { .. } => None,
    }
}

fn reasoning_metadata(
    protocol: ModelProtocol,
    value: Option<&SharedProviderMetadata>,
) -> Result<Option<dim_agent_types::ContentMetadata>, HostError> {
    let metadata = content::metadata(protocol, value)?;
    if metadata.is_none() && protocol == ModelProtocol::Bedrock {
        return Ok(Some(dim_agent_types::ContentMetadata::Bedrock {
            signature: None,
        }));
    }
    Ok(metadata)
}

fn usage_chunk(
    protocol: ModelProtocol,
    route: StreamRoute,
    mut usage: NativeUsage,
) -> Option<Usage> {
    let prompt = usage.input_tokens.total?;
    let mut completion = usage.output_tokens.total?;
    let raw = usage.raw.as_ref();
    let field = |key: &str| raw.and_then(|raw| raw.get(key));
    let reported = |count: Option<u64>, field: Option<&Value>| {
        count.filter(|&n| n != 0 || field.is_some_and(Value::is_number))
    };
    match protocol {
        ModelProtocol::XaiResponses | ModelProtocol::Anthropic | ModelProtocol::Bedrock
            if raw.is_none_or(|raw| raw.is_empty()) =>
        {
            return None;
        }
        ModelProtocol::OpenaiResponses | ModelProtocol::XaiResponses => {
            usage.input_tokens.cache_read = reported(
                usage.input_tokens.cache_read,
                field("input_tokens_details").and_then(|v| v.get("cached_tokens")),
            );
            usage.output_tokens.reasoning = reported(
                usage.output_tokens.reasoning,
                field("output_tokens_details").and_then(|v| v.get("reasoning_tokens")),
            );
        }
        ModelProtocol::Xai | ModelProtocol::OpenaiCompatible if route != StreamRoute::Alibaba => {
            usage.input_tokens.cache_write = None;
        }
        ModelProtocol::OpenaiCompatible if usage.input_tokens.cache_write == Some(0) => {
            let details = field("prompt_tokens_details");
            let reported_zero = ["cache_creation_input_tokens", "cache_write_tokens"]
                .into_iter()
                .any(|key| details.and_then(|d| d.get(key)).and_then(Value::as_u64) == Some(0));
            usage.input_tokens.cache_write = reported_zero.then_some(0);
        }
        ModelProtocol::Anthropic => {
            usage.input_tokens.cache_read =
                field("cache_read_input_tokens").and(usage.input_tokens.cache_read);
            usage.input_tokens.cache_write =
                field("cache_creation_input_tokens").and(usage.input_tokens.cache_write);
        }
        ModelProtocol::Bedrock => {
            usage.input_tokens.cache_read =
                reported(usage.input_tokens.cache_read, field("cacheReadInputTokens"));
            usage.input_tokens.cache_write = reported(
                usage.input_tokens.cache_write,
                field("cacheWriteInputTokens"),
            );
        }
        _ => {}
    }
    if let Some(reasoning) = usage.output_tokens.reasoning
        && reasoning > 0
        && let Some(total) = field("total_tokens").and_then(Value::as_u64)
        && let Some(inclusive) = completion.checked_add(reasoning)
        && prompt.checked_add(inclusive) == Some(total)
    {
        completion = inclusive;
    }
    Some(Usage::from_token_counts(
        prompt as f64,
        completion as f64,
        usage.input_tokens.cache_read.map(|count| count as f64),
        usage.input_tokens.cache_write.map(|count| count as f64),
        usage.output_tokens.reasoning.map(|count| count as f64),
    ))
}

fn reply_failure(kind: ModelFailureKind, reason: &str) -> HostError {
    HostError::Failed {
        message: kind.line(Some(reason)),
        budget: None,
        kind: HostErrorKind::Other,
        model: Some(Box::new(ModelFailureFacts {
            http_rejection: false,
            kind,
            reason: Some(reason.to_owned()),
            status: None,
            provider_code: None,
            request_id: None,
            cause: Vec::new(),
            retry_after: None,
            attempts: 1,
            waited: std::time::Duration::ZERO,
            retry_after_stop: None,
            retry_forbidden: false,
        })),
        presentation: None,
    }
}

fn empty_reply() -> HostError {
    reply_failure(
        ModelFailureKind::MalformedResponse,
        "the response had no text and no tool call",
    )
}

pub(crate) fn idle_failure(reason: String) -> HostError {
    HostError::Failed {
        message: ModelFailureKind::Network.line(Some(&reason)),
        budget: None,
        kind: HostErrorKind::Transport,
        model: Some(Box::new(ModelFailureFacts {
            http_rejection: false,
            kind: ModelFailureKind::Network,
            reason: Some(reason),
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

fn content_filter_failure() -> HostError {
    reply_failure(
        ModelFailureKind::ContentFiltered,
        "the stream ended on a content-filter finish reason",
    )
}

pub(crate) fn error(failure: AiMuxError, cancel: &CancellationToken) -> HostError {
    if matches!(failure, AiMuxError::Aborted(_)) && cancel.is_cancelled() {
        return HostError::Cancelled("Model request cancelled".into());
    }
    let failure = unwrap_failure(failure);
    let locally_refused = matches!(&failure, AiMuxError::ApiCall(detail)
        if detail.origin == ApiCallErrorOrigin::Transport
            && !detail.is_retryable
            && detail.status_code.is_none()
            && detail.response_headers.is_none());
    let (classification, facts) = classify(&failure, locally_refused);
    tracing::debug!(
        failure_kind = ?facts.kind,
        status = facts.status,
        provider_code = facts.provider_code.as_deref(),
        "aimux request failed"
    );
    let message = match &facts.reason {
        Some(reason) if locally_refused => reason.clone(),
        reason => facts.kind.line(reason.as_deref()),
    };
    HostError::Failed {
        kind: classification,
        message,
        budget: None,
        model: Some(Box::new(facts)),
        presentation: None,
    }
}

fn unwrap_failure(failure: AiMuxError) -> AiMuxError {
    match failure {
        AiMuxError::Other {
            cause: Some(ErrorCause::AiMux(inner)),
            ..
        } => unwrap_failure(*inner),
        AiMuxError::ToolCallRepair { cause, .. } => unwrap_failure(*cause),
        AiMuxError::Retry(mut retry) => match retry.errors.pop() {
            Some(error) => unwrap_failure(error),
            None => AiMuxError::Retry(retry),
        },
        failure => failure,
    }
}

fn classify(failure: &AiMuxError, locally_refused: bool) -> (HostErrorKind, ModelFailureFacts) {
    match failure {
        AiMuxError::ApiCall(detail) => {
            let view = detail.data.as_ref().map(error_view);
            let normalize = |value: &str| {
                let value = value.trim();
                (!value.is_empty()).then(|| value.to_ascii_lowercase())
            };
            let origin = detail.origin;
            let raw_code = view.and_then(|value| value.get("code"));
            let code_status = (origin == ApiCallErrorOrigin::StreamEvent)
                .then(|| raw_code.and_then(stream_event_status))
                .flatten();
            let code = match raw_code {
                Some(Value::String(text)) => normalize(text),
                _ => code_status.map(|code| code.to_string()),
            };
            let numeric_code = raw_code.and_then(Value::as_u64).map(|n| n.to_string());
            let error_type = view.and_then(|value| normalize(value.get("type")?.as_str()?));
            let typed_code = detail.data.as_ref().and_then(|data| {
                error_types(data, view?).find_map(|value| normalize(value.as_str()?))
            });
            let provider_code = detail
                .provider_code
                .as_deref()
                .and_then(normalize)
                .and_then(|code| one_line(&code, FAILURE_CAUSE_CHARS));
            let codes = [
                code.as_deref().or(numeric_code.as_deref()),
                error_type.as_deref(),
                provider_code.as_deref(),
                typed_code.as_deref(),
            ];
            let kind = if locally_refused {
                ModelFailureKind::InvalidRequest
            } else if reports_overflow(detail) {
                ModelFailureKind::ContextTooLong
            } else {
                classify_kind(origin, detail.status_code, code_status, &codes)
            };
            let chain = cause_chain(detail);
            let reason = if codes.contains(&Some("subscription_sharing_usage_limit_exceeded")) {
                Some("ChatGPT plan usage limit reached. Manage usage at https://chatgpt.com/settings/usage".into())
            } else if origin == ApiCallErrorOrigin::Transport {
                chain
                    .innermost
                    .clone()
                    .or_else(|| one_line(&detail.message, FAILURE_REASON_CHARS))
            } else {
                one_line(&detail.message, FAILURE_REASON_CHARS).or_else(|| chain.innermost.clone())
            };
            let request_id = detail.response_headers.as_ref().and_then(|headers| {
                ["x-request-id", "request-id", "x-amzn-requestid"]
                    .iter()
                    .find_map(|name| headers.get(*name))
                    .and_then(|id| one_line(id, FAILURE_CAUSE_CHARS))
            });
            let facts = ModelFailureFacts {
                http_rejection: origin == ApiCallErrorOrigin::HttpResponse
                    && detail
                        .status_code
                        .is_some_and(|status| (400..600).contains(&status)),
                kind,
                reason,
                status: detail.status_code,
                provider_code,
                request_id,
                cause: chain.frames,
                retry_after: failure
                    .retry_after_hint()
                    .map(|ms| std::time::Duration::from_millis(ms as u64)),
                attempts: 1,
                waited: std::time::Duration::ZERO,
                retry_after_stop: None,
                retry_forbidden: false,
            };
            let classification = if locally_refused {
                HostErrorKind::InvalidRequest
            } else {
                HostErrorKind::Http {
                    status: detail.status_code,
                    code,
                }
            };
            (classification, facts)
        }
        failure => {
            let (kind, classification) = match failure {
                AiMuxError::InvalidArgument { .. } | AiMuxError::InvalidPrompt { .. } => (
                    ModelFailureKind::InvalidRequest,
                    HostErrorKind::InvalidRequest,
                ),
                AiMuxError::UnsupportedFunctionality(_) => {
                    (ModelFailureKind::InvalidRequest, HostErrorKind::Unsupported)
                }
                AiMuxError::InvalidResponseData { .. }
                | AiMuxError::JsonParse { .. }
                | AiMuxError::InvalidToolInput { .. }
                | AiMuxError::NoSuchTool { .. }
                | AiMuxError::TypeValidation { .. } => {
                    (ModelFailureKind::MalformedResponse, HostErrorKind::Other)
                }
                AiMuxError::NoSuchModel { .. } | AiMuxError::NoSuchProvider { .. } => {
                    (ModelFailureKind::NotFound, HostErrorKind::Other)
                }
                AiMuxError::TokenExpired(_) => (
                    ModelFailureKind::AuthRejected,
                    HostErrorKind::Http {
                        status: Some(401),
                        code: None,
                    },
                ),
                AiMuxError::Timeout(_) => (ModelFailureKind::Unknown, HostErrorKind::Transport),
                AiMuxError::Other { .. } => (ModelFailureKind::Unknown, HostErrorKind::Transport),
                _ => (ModelFailureKind::Unknown, HostErrorKind::Other),
            };
            let http_401 = matches!(failure, AiMuxError::TokenExpired(_));
            let facts = ModelFailureFacts {
                http_rejection: http_401,
                kind,
                reason: reason_of(failure),
                status: failure.status_code(),
                provider_code: None,
                request_id: None,
                cause: Vec::new(),
                retry_after: None,
                attempts: 1,
                waited: std::time::Duration::ZERO,
                retry_after_stop: None,
                retry_forbidden: false,
            };
            (classification, facts)
        }
    }
}

fn error_view(data: &Value) -> &Value {
    data.pointer("/response/error")
        .or_else(|| data.get("error"))
        .unwrap_or(data)
}

fn error_types<'a>(data: &'a Value, error: &'a Value) -> impl Iterator<Item = &'a Value> {
    [
        error.pointer("/metadata/error_type"),
        error.get("error_type"),
        data.pointer("/response/error_type"),
        data.get("error_type"),
    ]
    .into_iter()
    .flatten()
}

fn generic_code(code: &str) -> bool {
    matches!(
        code.trim().to_ascii_lowercase().as_str(),
        "" | "400"
            | "1210"
            | "invalid_request_error"
            | "invalid_argument"
            | "invalid_parameter_error"
            | "validationexception"
            | "badrequesterror"
    )
}

fn generic_rejection(data: &Value) -> Option<&Value> {
    let error = error_view(data);
    let codes = ["code", "__type", "status", "statusCode", "status_code"]
        .into_iter()
        .flat_map(|key| [data.get(key), error.get(key)])
        .flatten();
    let outer_type = data
        .get("type")
        .filter(|kind| !matches!(kind.as_str(), Some("error" | "response.failed")));
    error_types(data, error)
        .chain(codes)
        .chain(error.get("type"))
        .chain(outer_type)
        .chain(error.pointer("/metadata/provider_code"))
        .all(|code| match code {
            Value::Null => true,
            Value::String(text) => generic_code(text),
            _ => matches!(code.as_u64(), Some(400 | 1210)),
        })
        .then_some(error)
}

fn rejection_message(error: &Value) -> Option<&str> {
    error
        .get("message")
        .or_else(|| error.pointer("/validationException/message"))
        .or_else(|| error.pointer("/ValidationException/message"))
        .and_then(Value::as_str)
}

fn carries_provider_code(error: &Value, code: &str) -> bool {
    if matches!(code, "validationException" | "ValidationException") && error.get(code).is_some() {
        return true;
    }
    ["type", "code", "status"]
        .into_iter()
        .any(|key| match error.get(key) {
            Some(Value::String(text)) => text == code,
            Some(Value::Number(number)) => number.to_string() == code,
            _ => false,
        })
}

fn reports_overflow(detail: &aimux_provider::ApiCallError) -> bool {
    let status = detail.status_code;
    let eligible = match detail.origin {
        ApiCallErrorOrigin::HttpResponse => status == Some(400),
        ApiCallErrorOrigin::StreamEvent => matches!(status, None | Some(200..=299 | 400 | 500)),
        _ => false,
    };
    let aws_code = detail
        .response_headers
        .as_ref()
        .and_then(|h| h.get("x-amzn-errortype"));
    if !eligible
        || [detail.provider_code.as_ref(), aws_code]
            .into_iter()
            .flatten()
            .any(|code| !generic_code(code))
    {
        return false;
    }
    let event;
    let data = match (detail.origin, detail.response_body.as_deref()) {
        (ApiCallErrorOrigin::StreamEvent, Some(body)) => {
            event = serde_json::from_str::<Value>(body).ok();
            event.as_ref()
        }
        _ => detail.data.as_ref(),
    };
    let Some(error) = data.and_then(generic_rejection) else {
        return false;
    };
    let message = rejection_message(error);
    if detail.origin == ApiCallErrorOrigin::StreamEvent
        && (message != Some(detail.message.as_str())
            || detail
                .provider_code
                .as_deref()
                .is_some_and(|code| !code.trim().is_empty() && !carries_provider_code(error, code)))
    {
        return false;
    }
    let direct = message.is_some_and(overflow_message);
    if let Some(raw) = error.pointer("/metadata/raw").and_then(Value::as_str) {
        return serde_json::from_str::<Value>(raw)
            .ok()
            .as_ref()
            .and_then(generic_rejection)
            .is_some_and(|inner| direct || rejection_message(inner).is_some_and(overflow_message));
    }
    direct
}

fn overflow_message(message: &str) -> bool {
    const REQUESTED: &str = concat!(
        "Requested token count exceeds the model's maximum context length of # tokens. ",
        "You requested a total of # tokens: # tokens from the input messages and # tokens ",
        "for the completion. Please reduce the number of tokens in the input messages or ",
        "the completion to fit within the limit."
    );
    let patterns = [
        "prompt is too long",
        "prompt is too long: # tokens > # maximum",
        "The input token count (#) exceeds the maximum number of tokens allowed (#).",
        concat!(
            "This model's maximum context length is # tokens. However, you requested # tokens ",
            "(# in the messages, # in the completion). Please reduce the length of the messages ",
            "or completion."
        ),
        "Input token length too long",
        "Invalid request: Your request exceeded model token limit: # (requested: #)",
        "<400> InternalError.Algo.InvalidParameter: Range of input length should be [1, #]",
        "Input is too long for requested model.",
        "The model returned the following errors: Input is too long for requested model.",
        REQUESTED,
    ];
    if let Some(text) = message.strip_prefix("API 调用参数有误，请检查文档。") {
        return matches_token_counts(text, REQUESTED);
    }
    patterns
        .iter()
        .any(|pattern| matches_token_counts(message, pattern))
}

fn matches_token_counts(mut message: &str, mut pattern: &str) -> bool {
    let mut counts = Vec::new();
    while let Some((prefix, rest)) = pattern.split_once('#') {
        let Some(tail) = message.strip_prefix(prefix) else {
            return false;
        };
        message = tail.trim_start_matches(|c: char| c.is_ascii_digit());
        let Ok(count) = tail[..tail.len() - message.len()].parse::<u64>() else {
            return false;
        };
        counts.push(count);
        pattern = rest;
    }
    message == pattern
        && !matches!(counts.as_slice(), [window, _, _, completion] if completion >= window)
}

fn stream_event_status(code: &Value) -> Option<u16> {
    let status = match code {
        Value::Number(_) => code.as_u64().and_then(|code| u16::try_from(code).ok()),
        Value::String(text)
            if text.len() == 3 && text.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            text.parse::<u16>().ok()
        }
        _ => None,
    }?;
    (400..=599).contains(&status).then_some(status)
}

fn reason_of(failure: &AiMuxError) -> Option<String> {
    match failure {
        AiMuxError::JsonParse { message, cause } => cause
            .as_ref()
            .and_then(source_diagnosis)
            .or_else(|| error_message_detail(message)),
        AiMuxError::InvalidToolInput { tool_name, .. } => one_line(
            &format!("invalid arguments for tool '{tool_name}'"),
            FAILURE_REASON_CHARS,
        ),
        AiMuxError::NoSuchTool { tool_name, .. } => one_line(
            &format!("the model called an unknown tool '{tool_name}'"),
            FAILURE_REASON_CHARS,
        ),
        AiMuxError::TypeValidation { message, cause, .. } => {
            error_message_detail(message).or_else(|| cause.as_ref().and_then(source_diagnosis))
        }
        AiMuxError::TokenExpired(message) | AiMuxError::Timeout(message) => {
            one_line(message, FAILURE_REASON_CHARS)
        }
        AiMuxError::Other {
            cause: Some(ErrorCause::AiMux(error)),
            ..
        }
        | AiMuxError::ToolCallRepair { cause: error, .. } => reason_of(error),
        AiMuxError::Retry(retry) => retry.errors.last().and_then(reason_of),
        _ => one_line(&failure.to_string(), FAILURE_REASON_CHARS),
    }
}

fn error_message_detail(message: &str) -> Option<String> {
    message
        .rsplit_once("\nError message: ")
        .and_then(|(_, detail)| one_line(detail, FAILURE_REASON_CHARS))
}

fn source_diagnosis(cause: &ErrorCause) -> Option<String> {
    match cause {
        ErrorCause::Source(source) => one_line(&source.message, FAILURE_REASON_CHARS),
        ErrorCause::AiMux(error) => reason_of(error),
    }
}

fn classify_kind(
    origin: ApiCallErrorOrigin,
    status: Option<u16>,
    code_status: Option<u16>,
    codes: &[Option<&str>],
) -> ModelFailureKind {
    use ModelFailureKind as Kind;
    // Interpret secondary signals only for an explicit overflow. A numeric
    // provider code on an unrelated HTTP rejection is not its HTTP status.
    let signals = codes.iter().flatten().copied();
    if signals.clone().any(|code| {
        matches!(
            code_role(code),
            Some(CodeRole::Condition(Kind::ContextTooLong))
        )
    }) {
        let mut kind = Kind::ContextTooLong;
        for signal in signals {
            match signal {
                "401" | "403" | "permission_denied" => return Kind::AuthRejected,
                "402" => return Kind::QuotaExhausted,
                "content_filter" | "content_filter_error" => return Kind::ContentFiltered,
                "image_too_large"
                | "image_limit_exceeded"
                | "max_output_tokens_exceeded"
                | "output_limit_exceeded" => return Kind::InvalidRequest,
                "429" => kind = Kind::RateLimited,
                _ => match code_role(signal) {
                    Some(CodeRole::Condition(Kind::ContextTooLong)) => {}
                    Some(CodeRole::Condition(other)) if !other.retried() => return other,
                    Some(CodeRole::Condition(other)) if kind != Kind::RateLimited => kind = other,
                    Some(CodeRole::ClassLabel(Kind::AuthRejected)) => return Kind::AuthRejected,
                    _ => {}
                },
            }
        }
        if origin == ApiCallErrorOrigin::Transport {
            return Kind::Network;
        }
        if let Some(status) = status
            && !matches!(status, 200..=299 | 400 | 413 | 422)
        {
            return status_kind(status).unwrap_or(Kind::Unknown);
        }
        return kind;
    }
    let mut condition = None;
    let mut label = code_status.and_then(status_kind);
    for role in codes.iter().flatten().filter_map(|code| code_role(code)) {
        match role {
            CodeRole::Condition(kind) if !kind.retried() => return kind,
            CodeRole::Condition(kind) => {
                condition.get_or_insert(kind);
            }
            CodeRole::ClassLabel(kind) => {
                label.get_or_insert(kind);
            }
        }
    }
    if let Some(kind) = condition {
        return kind;
    }
    if origin == ApiCallErrorOrigin::Transport {
        return ModelFailureKind::Network;
    }
    if origin != ApiCallErrorOrigin::StreamEvent
        && let Some(kind) = status.and_then(status_kind)
    {
        return kind;
    }
    label.unwrap_or(ModelFailureKind::Unknown)
}

enum CodeRole {
    Condition(ModelFailureKind),
    ClassLabel(ModelFailureKind),
}

fn code_role(code: &str) -> Option<CodeRole> {
    Some(match code {
        "insufficient_quota"
        | "quota_exceeded"
        | "billing_error"
        | "credit_exhausted"
        | "subscription_sharing_usage_limit_exceeded" => {
            CodeRole::Condition(ModelFailureKind::QuotaExhausted)
        }
        "invalid_api_key" => CodeRole::Condition(ModelFailureKind::AuthRejected),
        "context_length_exceeded"
        | "context_window_exceeded"
        | "context_too_long"
        | "1261"
        | "exceed_context_size_error" => CodeRole::Condition(ModelFailureKind::ContextTooLong),
        "content_policy_violation" | "safety_block" | "moderation_block" => {
            CodeRole::Condition(ModelFailureKind::ContentFiltered)
        }
        "too_many_images"
        | "request_too_large"
        | "request_too_large_error"
        | "max_tokens_exceeded" => CodeRole::Condition(ModelFailureKind::InvalidRequest),
        "rate_limit_exceeded" | "rate_limit_error" => {
            CodeRole::Condition(ModelFailureKind::RateLimited)
        }
        "engine_overloaded"
        | "model_overloaded"
        | "server_busy"
        | "overloaded_error"
        | "subscription_sharing_usage_unavailable"
        | "subscription_sharing_user_unavailable" => {
            CodeRole::Condition(ModelFailureKind::ServerError)
        }
        "api_error" | "server_error" | "service_unavailable" | "request_timeout" | "timeout" => {
            CodeRole::ClassLabel(ModelFailureKind::ServerError)
        }
        "invalid_request_error" => CodeRole::ClassLabel(ModelFailureKind::InvalidRequest),
        "authentication_error" => CodeRole::ClassLabel(ModelFailureKind::AuthRejected),
        _ => return None,
    })
}

fn status_kind(status: u16) -> Option<ModelFailureKind> {
    Some(match status {
        401 | 403 => ModelFailureKind::AuthRejected,
        402 => ModelFailureKind::QuotaExhausted,
        404 => ModelFailureKind::NotFound,
        408 => ModelFailureKind::ServerError,
        413 => ModelFailureKind::InvalidRequest,
        429 => ModelFailureKind::RateLimited,
        501 | 505 => ModelFailureKind::InvalidRequest,
        500..=599 => ModelFailureKind::ServerError,
        400..=499 => ModelFailureKind::InvalidRequest,
        _ => return None,
    })
}

struct CauseChain {
    frames: Vec<String>,
    innermost: Option<String>,
}

fn cause_chain(detail: &aimux_provider::ApiCallError) -> CauseChain {
    let mut chain = CauseChain {
        frames: Vec::new(),
        innermost: None,
    };
    chain.push(&detail.message);
    if let Some(cause) = &detail.cause {
        chain.push_cause(cause);
    }
    chain
}

impl CauseChain {
    fn push(&mut self, text: &str) {
        if let Some(line) = one_line(text, FAILURE_CAUSE_CHARS) {
            self.innermost = Some(line.clone());
            if self.frames.len() < FAILURE_CAUSE_FRAMES {
                self.frames.push(line);
            }
        }
    }

    fn push_cause(&mut self, cause: &ErrorCause) {
        match cause {
            ErrorCause::Source(source) => self.push_source(source),
            ErrorCause::AiMux(error) => self.push(&error.to_string()),
        }
    }

    fn push_source(&mut self, source: &aimux_provider::SourceError) {
        self.push(&source.message);
        if let Some(cause) = &source.cause {
            self.push_source(cause);
        }
    }
}

#[cfg(test)]
mod tests;
