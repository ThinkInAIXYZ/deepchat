use crate::file_storage::images::takes_image_format;
use crate::host::{HostError, HostErrorKind, ModelChunk, ModelStopReason, ModelStream};
use dim_agent_types::Usage;
use dim_agent_types::{
    ImageSource, MessageContent, MessagePart, ModelCapabilitySnapshot, ModelConfig, ModelId,
    ModelProtocol, ModelRequest, ToolContent, ToolContentBlock,
};
use futures_util::StreamExt;
use std::time::Instant;

pub struct AuxiliaryTarget {
    pub model: ModelId,
    pub config: ModelConfig,
    pub capability_snapshot: Option<ModelCapabilitySnapshot>,
}

#[derive(Clone, Default)]
pub struct FirstChunkTiming(std::sync::Arc<std::sync::Mutex<Option<u64>>>);

impl FirstChunkTiming {
    pub fn record(&self, started: Instant) {
        let elapsed = started.elapsed().as_millis() as u64;
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert(elapsed);
    }

    pub fn get(&self) -> Option<u64> {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub struct FirstChunkObserver {
    pub started: Instant,
    pub first_chunk: FirstChunkTiming,
}

impl crate::model_provider::RetryObserver for FirstChunkObserver {}

pub struct Collected {
    pub text: String,
    pub stop_reason: ModelStopReason,
    pub usage: Option<Usage>,
}

pub async fn collect(stream: ModelStream) -> Result<Collected, HostError> {
    collect_observed(stream, Instant::now(), &FirstChunkTiming::default()).await
}

pub async fn collect_observed(
    mut stream: ModelStream,
    started: Instant,
    first_chunk: &FirstChunkTiming,
) -> Result<Collected, HostError> {
    let (mut text, mut usage, mut stop_reason) = (String::new(), None, None);
    while let Some(chunk) = stream.next().await {
        if matches!(&chunk, Err(error) if error.is_context_window_stop()) {
            stop_reason = Some(ModelStopReason::MaxTokens);
            break;
        }
        match chunk? {
            ModelChunk::Text(delta) => {
                if !delta.is_empty() {
                    first_chunk.record(started);
                }
                text.push_str(&delta);
            }
            ModelChunk::Thinking(delta) => {
                if !delta.is_empty() {
                    first_chunk.record(started);
                }
            }
            ModelChunk::Usage(value) => usage = Some(value),
            ModelChunk::MessageStop { reason, .. } => stop_reason = Some(reason),
            _ => {}
        }
    }
    let stop_reason =
        stop_reason.ok_or_else(|| HostError::failed("Model stream ended without a stop"))?;
    if stop_reason == ModelStopReason::ToolUse {
        return Err(HostError::failed(
            "Model stopped for a tool it was not offered",
        ));
    }
    Ok(Collected {
        text,
        stop_reason,
        usage,
    })
}

pub fn explicit_images<'a>(request: &'a ModelRequest) -> Result<Vec<&'a ImageSource>, HostError> {
    let mut images = Vec::new();
    let mut budget = crate::file_storage::images::RequestImageBudget::new(
        request
            .capability_snapshot
            .as_ref()
            .and_then(|s| s.capabilities.input_limits),
    );
    let mut include = |source: &'a ImageSource| -> Result<(), HostError> {
        budget.include(source.data.as_ref().map_or(0, String::len))?;
        images.push(source);
        Ok(())
    };
    for message in &request.messages {
        let MessageContent::Parts(parts) = &message.content else {
            continue;
        };
        for part in parts {
            match part {
                MessagePart::Image { source } => include(source)?,
                MessagePart::ToolResult {
                    content: ToolContent::Blocks(blocks),
                    ..
                } => {
                    for block in blocks {
                        if let ToolContentBlock::Image { source } = block {
                            include(source)?;
                        }
                    }
                }
                _ => {}
            }
        }
    }
    Ok(images)
}

pub fn require_sendable_image(
    protocol: Option<ModelProtocol>,
    preset: Option<&str>,
    media_type: &str,
) -> Result<(), HostError> {
    if takes_image_format(protocol, preset, media_type) {
        return Ok(());
    }
    Err(HostError::classified(
        HostErrorKind::InvalidRequest,
        format!("The image model does not accept {media_type}"),
    ))
}

pub fn record(model: &ModelId, started: Instant, result: Result<&Collected, &HostError>) {
    let outcome = match result {
        Ok(_) => "completed",
        Err(HostError::Cancelled(_)) => "cancelled",
        Err(_) => "failed",
    };
    let usage = result.ok().and_then(|reply| reply.usage.as_ref());
    tracing::info!(
        target: "provider.invoke",
        provider_id = %model.provider_id,
        model_id = %model.model_id,
        outcome,
        duration_ms = started.elapsed().as_millis() as u64,
        prompt_tokens = usage.map(|usage| usage.prompt_tokens),
        completion_tokens = usage.map(|usage| usage.completion_tokens),
    );
}
