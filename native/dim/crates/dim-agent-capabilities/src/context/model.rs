use crate::host::*;
use dim_agent_types::*;
use std::{io, sync::Arc};
use tokio_util::sync::CancellationToken;

const RESERVE_RATIO: f64 = 0.10;
const RESERVE_MIN_TOKENS: f64 = 16_000.;
const RESERVE_MAX_RATIO: f64 = 0.20;
const ANSWER_SHARE: f64 = 0.25;
const ANSWER_MIN_TOKENS: f64 = 4_096.;
const BYTES_PER_TOKEN: f64 = 4.;
const IMAGE_TOKENS: f64 = 1_600.;

pub fn output_allowance(context_window: u64, declared_max_output: u64) -> u64 {
    declared_max_output.min(context_window / 2).max(1)
}

pub fn answer_tokens(allowance: u64) -> u64 {
    let allowance_f = allowance as f64;
    (1_u64)
        .max((ANSWER_SHARE * allowance_f).round() as u64)
        .max(ANSWER_MIN_TOKENS.min(allowance_f / 2.) as u64)
        .min(allowance)
}

pub fn thinking_tokens(allowance: u64) -> u64 {
    allowance.saturating_sub(answer_tokens(allowance))
}

pub fn adopted_config(
    snapshot: Option<&ModelCapabilitySnapshot>,
    config: Option<&ModelConfig>,
) -> Option<ModelConfig> {
    let Some(capabilities) = snapshot.map(|snapshot| &snapshot.capabilities) else {
        return config.cloned();
    };
    let allowance =
        output_allowance(capabilities.context_window, capabilities.max_output_tokens) as f64;
    let mut config = config.cloned().unwrap_or_default();
    config.max_tokens = Some(
        config
            .max_tokens
            .filter(|stored| *stored > 0.)
            .map_or(allowance, |stored| stored.min(allowance)),
    );
    Some(config)
}

pub struct ProductContextModel;
impl ResolveContextModel for ProductContextModel {
    fn resolve(
        &self,
        request: Arc<ModelRequest>,
        _: CancellationToken,
    ) -> HostFuture<'_, Arc<dyn ContextModel>> {
        Box::pin(
            async move { window_facts_for_request(&request, request_official_route(&request)) },
        )
    }
}

pub fn window_facts_for_request(
    request: &ModelRequest,
    official_route: bool,
) -> std::result::Result<Arc<dyn ContextModel>, HostError> {
    let snapshot = request.capability_snapshot.as_ref().ok_or_else(|| {
        HostError::classified(
            HostErrorKind::InvalidRequest,
            "Model capabilities are not adopted; select the model again",
        )
    })?;
    snapshot
        .validate_for(&request.provider_id, &request.model_id)
        .map_err(|message| HostError::classified(HostErrorKind::InvalidRequest, message))?;
    let allowance = request
        .config
        .as_ref()
        .and_then(|config| config.max_tokens)
        .ok_or_else(|| {
            HostError::classified(
                HostErrorKind::InvalidRequest,
                "Model output allowance is not adopted; select the model again",
            )
        })?;
    Ok(window_facts_for_route(
        snapshot.capabilities.context_window,
        allowance,
        request,
        official_route,
    ))
}

pub fn window_facts(
    context_window: u64,
    output_tokens: f64,
    request: &ModelRequest,
) -> Arc<dyn ContextModel> {
    window_facts_for_route(
        context_window,
        output_tokens,
        request,
        request_official_route(request),
    )
}

fn request_official_route(request: &ModelRequest) -> bool {
    let Some(source) = request
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.startup.as_ref())
        .and_then(|startup| startup.connection.as_ref())
    else {
        return request
            .capability_snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.capabilities.provider_web_search);
    };
    deepseek_responses_base_url(
        source.api_format,
        &source.base_url,
        &request.model_id,
        source
            .header_names
            .iter()
            .any(|name| name.eq_ignore_ascii_case("host")),
    )
    .is_some()
}

pub fn window_facts_for_route(
    context_window: u64,
    output_tokens: f64,
    request: &ModelRequest,
    official_route: bool,
) -> Arc<dyn ContextModel> {
    Arc::new(WindowFacts {
        context_window: context_window as f64,
        output_tokens,
        auto_compact_window: request
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.startup.as_ref())
            .and_then(|startup| startup.auto_compact_window),
        official_route,
        model_id: request.model_id.clone(),
    })
}

struct WindowFacts {
    context_window: f64,
    output_tokens: f64,
    auto_compact_window: Option<u64>,
    official_route: bool,
    model_id: String,
}
impl ContextModel for WindowFacts {
    fn context_window(&self) -> f64 {
        self.context_window
    }
    fn output_tokens(&self) -> f64 {
        self.output_tokens
    }
    fn threshold_tokens(&self) -> f64 {
        let budget = self.compaction_budget();
        budget
            - (RESERVE_RATIO * budget)
                .max(RESERVE_MIN_TOKENS)
                .min(RESERVE_MAX_RATIO * budget)
    }
    fn compaction_budget(&self) -> f64 {
        let budget = (self.context_window - self.output_tokens).max(0.);
        self.auto_compact_window.map_or(budget, |window| {
            let reserve = self.output_tokens.min(window as f64 / 2.);
            budget.min((window as f64 - reserve).max(0.))
        })
    }
    fn count_tokens(&self, request: &ModelRequest) -> f64 {
        let mut contribution = self.fixed(
            request.system.as_deref(),
            request.tools.as_deref().map(Vec::as_slice),
        );
        for message in &request.messages {
            let next = self.message(message);
            contribution.serialized_bytes += next.serialized_bytes;
            contribution.images += next.images;
        }
        self.estimate(contribution)
    }
    fn contribution_counter(&self) -> Option<&dyn ContextCounter> {
        Some(self)
    }
}

impl ContextCounter for WindowFacts {
    fn algorithm(&self) -> &str {
        "dim/window-facts/v1"
    }

    fn fixed(
        &self,
        system: Option<&SystemPrompt>,
        tools: Option<&[ToolDefinition]>,
    ) -> ContextContribution {
        ContextContribution {
            serialized_bytes: size(&system) + size(&tools),
            images: 0,
        }
    }

    fn message(&self, message: &Message) -> ContextContribution {
        let mut contribution = self.content(message);
        if let Some(output) = &message.response_output
            && output.replays_on(self.official_route, &self.model_id)
            && let Ok(bytes) = serde_json::to_vec(output)
        {
            contribution.serialized_bytes = contribution.serialized_bytes.max(bytes.len() as u64);
        }
        contribution
    }

    fn message_parts(&self, message: &Message) -> (ContextContribution, u64) {
        let contribution = self.content(message);
        let replay = message
            .response_output
            .as_ref()
            .filter(|output| output.replays_on(true, &self.model_id))
            .and_then(|output| serde_json::to_vec(output).ok())
            .map_or(0, |bytes| {
                (bytes.len() as u64).saturating_sub(contribution.serialized_bytes)
            });
        (contribution, replay)
    }

    fn replays_provider_output(&self) -> bool {
        self.official_route && self.model_id == DEEPSEEK_RESPONSES_MODEL
    }

    fn estimate(&self, contribution: ContextContribution) -> f64 {
        contribution.serialized_bytes as f64 / BYTES_PER_TOKEN
            + contribution.images as f64 * IMAGE_TOKENS
    }
}

impl WindowFacts {
    fn content(&self, message: &Message) -> ContextContribution {
        let mut contribution = ContextContribution::default();
        match &message.content {
            MessageContent::Text(_) => contribution.serialized_bytes += size(message),
            MessageContent::Parts(parts) => {
                for part in parts {
                    match part {
                        MessagePart::Image { .. } => contribution.images += 1,
                        MessagePart::ToolResult {
                            content: ToolContent::Blocks(blocks),
                            ..
                        } => {
                            for block in blocks {
                                match block {
                                    ToolContentBlock::Image { .. } => contribution.images += 1,
                                    block => contribution.serialized_bytes += size(block),
                                }
                            }
                        }
                        part => contribution.serialized_bytes += size(part),
                    }
                }
            }
        }
        contribution
    }
}

struct SerializedSize(u64);

impl io::Write for SerializedSize {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_add(bytes.len() as u64)
            .expect("serialized context size fits u64");
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(crate) fn size(value: &impl serde::Serialize) -> u64 {
    let mut size = SerializedSize(0);
    serde_json::to_writer(&mut size, value).expect("JSON value serializes");
    size.0
}
