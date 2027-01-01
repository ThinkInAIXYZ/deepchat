//! Select a transport at the request boundary. Credentials never enter a
//! ModelSelection, SessionConfig, prompt, or timeline event.
//!
//! All standard Aimux-supported protocols (OpenAI Chat & Responses, ChatGPT,
//! OpenAI-compatible gateways including custom & no-proxy endpoints, Anthropic,
//! Gemini, xAI/Grok, AWS Bedrock, TypeSafe/JEV decision models, and Aimux
//! embeddings) route through `dim-agent-aimux` / `aimux-providers`.
use super::ports::DimModelHost;
use super::*;
use crate::llm::{
    AnthropicThinkingMode, ChatMessageInput, LlmCompletionResult, LlmStreamChunk,
    decode_multimodal_content, effort_to_thinking_budget, resolve_anthropic_thinking_with_portrait,
    resolve_openai_request_base_url, resolve_zenmux_anthropic_base_url,
};
use crate::oauth::StoredOAuthTokens;
use crate::providers::{
    ModelRequestPolicy, ProviderRecord, ResolvedReasoningPortrait, default_base_url_for_provider,
    default_provider_headers, get_unqualified_model_id, is_anthropic_rejects_sampling_parameters,
    is_apimart_responses_route, is_opencode_go_anthropic_route, is_text_only_input_provider,
    is_zenmux_anthropic_route, resolve_workers_ai_api_root,
};
use aimux_provider::embedding_model::{EmbeddingCallOptions, EmbeddingModel};
use aimux_provider_utils::{FetchFunction, HeaderMapOpt, ProxyConfig, ReqwestFetch, Resolvable};
use aimux_providers::{
    bedrock::{AmazonBedrockProviderSettings, create_amazon_bedrock},
    google::{GoogleProviderSettings, create_google},
    openai::{OpenAIProviderSettings, create_openai},
    openai_compatible::{OpenAICompatibleProviderSettings, create_openai_compatible},
};
use capabilities::model_provider::{RecoveryContext, auxiliary, invoke_with_recovery, service::*};
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use std::time::Instant;
use tokio::sync::OnceCell;
use types::{
    Message, MessageContent, MessagePart, ModelCapabilitySnapshot, ModelId, ModelRequest,
    ModelSelection, Role, SystemPrompt, ToolContent,
};

#[derive(Clone)]
pub(super) struct Catalog {
    pub registry: Arc<Registry>,
    pub sessions: Arc<SessionService>,
    pub providers: Arc<ProviderCatalogService>,
    pub llm: Arc<NativeLlmEngine>,
    pub aimux: Arc<ModelHost>,
    assistant_agent: Option<String>,
}

pub(super) async fn install(
    builder: &mut AgentBuilder,
    root: &Ctx,
    rt: &Runtime,
) -> Result<Arc<Catalog>, String> {
    // Aimux and the desktop fallback share the same Dim retry, output and
    // permission pipeline. Isolate Aimux's driver so there is only one ModelHost.
    let wire = root.isolate(Key::<ModelHost>::of(), "Aimux");
    (&wire.plugin(dim_agent_aimux::AimuxPlugin::default()))
        .await
        .map_err(|e| e.to_string())?;
    let aimux = wire
        .get::<ModelHost>()
        .ok_or("Aimux transport not installed")?;
    rt.ports.llm.set_aimux_host(aimux.clone());
    rt.ports.permission_host.jev.set_driver(aimux.0.clone());
    let models = Arc::new(Catalog {
        registry: rt.registry.clone(),
        sessions: rt.ports.sessions.clone(),
        providers: rt.ports.providers.clone(),
        llm: rt.ports.llm.clone(),
        aimux,
        assistant_agent: None,
    });
    builder
        .process_value(Arc::new(ModelHost(models.clone())))
        .process_value(Arc::new(ProviderConnectionResolver(models.clone())));
    Ok(models)
}

/// Lazily initialized standalone `AimuxPlugin` driver used when `NativeLlmEngine`
/// is invoked directly (e.g. `llm.complete` or unit tests) before Dim's agent runtime starts.
static STANDALONE_AIMUX: OnceCell<Arc<ModelHost>> = OnceCell::const_new();

pub(crate) async fn standalone_aimux_host() -> Result<Arc<ModelHost>, String> {
    STANDALONE_AIMUX
        .get_or_try_init(|| async {
            let root = Ctx::root_with_sink(tokio::runtime::Handle::current(), Arc::new(|_| {}));
            (&root.plugin(dim_agent_aimux::AimuxPlugin::default()))
                .await
                .map_err(|e| e.to_string())?;
            root.get::<ModelHost>()
                .ok_or_else(|| "Standalone Aimux transport not installed".to_owned())
        })
        .await
        .cloned()
}

pub(crate) const DEEPCHAT_TIMEOUT_MS_EXT: &str = "deepchatTimeoutMs";

pub(crate) fn is_chatgpt_provider_record(p: &ProviderRecord) -> bool {
    p.id == "chatgpt" || p.api_type == "chatgpt"
}

fn infer_protocol_without_record(provider_id: &str, model_id: &str) -> ModelProtocol {
    if is_zenmux_anthropic_route(provider_id, model_id)
        || is_opencode_go_anthropic_route(provider_id, model_id)
    {
        return ModelProtocol::Anthropic;
    }
    if provider_id == "infer" {
        return ModelProtocol::OpenaiResponses;
    }
    if provider_id == "typesafe" {
        return ModelProtocol::Jev;
    }
    match provider_id {
        "aws-bedrock" | "bedrock" => ModelProtocol::Bedrock,
        "anthropic" => ModelProtocol::Anthropic,
        "gemini" | "google" | "vertex" => ModelProtocol::Gemini,
        "openai-responses" | "chatgpt" => ModelProtocol::OpenaiResponses,
        "grok" | "xai-grok" | "xai" => ModelProtocol::Xai,
        "openai" => ModelProtocol::OpenaiChat,
        _ => ModelProtocol::OpenaiCompatible,
    }
}

fn is_enable_thinking_compatible_model(provider_id: &str, model_id: &str) -> bool {
    let pid = provider_id.trim().to_ascii_lowercase();
    let mid = get_unqualified_model_id(model_id);
    matches!(
        pid.as_str(),
        "dashscope" | "qwen" | "aliyun" | "bailian" | "modelscope"
    ) || mid.starts_with("qwen3")
        || mid.starts_with("qwq")
}

fn is_thinking_type_compatible_model(provider_id: &str, model_id: &str) -> bool {
    let pid = provider_id.trim().to_ascii_lowercase();
    let mid = get_unqualified_model_id(model_id);
    matches!(
        pid.as_str(),
        "zhipu" | "glm" | "bigmodel" | "doubao" | "volcengine" | "ark" | "deepseek"
    ) || mid.starts_with("glm-4.5")
        || mid.starts_with("glm-4.6")
        || mid.starts_with("glm-4.7")
        || mid.starts_with("glm-5")
        || mid.starts_with("doubao-seed")
}

fn normalize_effort_for_portrait(
    effort: &str,
    portrait: Option<&ResolvedReasoningPortrait>,
) -> Option<String> {
    let Some(portrait) = portrait else {
        return Some(effort.to_string());
    };
    let options = portrait.effective_effort_options();
    if options.is_empty() {
        return if matches!(portrait.mode.as_deref(), Some("budget" | "fixed" | "level")) {
            None
        } else {
            Some(effort.to_string())
        };
    }
    if options.iter().any(|opt| opt == effort) {
        return Some(effort.to_string());
    }
    let fallback = match effort {
        "minimal" => ["low", "medium"]
            .iter()
            .find(|c| options.iter().any(|o| o == *c)),
        "max" => ["xhigh", "high"]
            .iter()
            .find(|c| options.iter().any(|o| o == *c)),
        "xhigh" => ["high", "medium"]
            .iter()
            .find(|c| options.iter().any(|o| o == *c)),
        _ => None,
    };
    if let Some(matched) = fallback {
        return Some((*matched).to_string());
    }
    portrait
        .default_effort()
        .filter(|def| options.iter().any(|opt| opt == def))
}

fn map_summary_style(visibility: &str) -> Option<types::SummaryStyle> {
    match visibility {
        "summary" | "summarized" | "mixed" => Some(types::SummaryStyle::Auto),
        "full" => Some(types::SummaryStyle::Detailed),
        "concise" => Some(types::SummaryStyle::Concise),
        "hidden" | "omitted" => None,
        _ => None,
    }
}

pub(crate) struct ModelConfigInput<'a> {
    pub provider_id: &'a str,
    pub model_id: &'a str,
    pub protocol: ModelProtocol,
    pub is_chatgpt: bool,
    pub caps: &'a ModelCapabilities,
    pub portrait: Option<&'a ResolvedReasoningPortrait>,
    pub params: &'a EffectiveGenerationParams,
    pub request_policy: &'a ModelRequestPolicy,
}

fn guard_openai_supported_effort(model_id: &str, effort: String) -> Option<String> {
    let lower = get_unqualified_model_id(model_id);
    let Some(supported) =
        aimux_providers::openai::language_model_capabilities::get_model_capabilities(&lower)
            .supported_reasoning_efforts
    else {
        return Some(effort);
    };
    if supported.contains(&effort.as_str()) {
        return Some(effort);
    }
    match effort.as_str() {
        "none" => None,
        "minimal" if supported.contains(&"low") => Some("low".to_string()),
        _ => supported.first().map(|s| (*s).to_string()),
    }
}

pub(crate) fn build_model_config(input: &ModelConfigInput<'_>) -> types::ModelConfig {
    let mut temperature = if input.is_chatgpt {
        None
    } else {
        input
            .request_policy
            .temperature
            .apply(input.params.temperature)
    };
    let mut top_p = if input.is_chatgpt {
        None
    } else {
        input.request_policy.top_p.apply(input.params.top_p)
    };
    let max_tokens = if input.is_chatgpt {
        None
    } else {
        let cap = if input.caps.max_tokens > 0 {
            input.params.max_tokens.min(input.caps.max_tokens)
        } else {
            input.params.max_tokens
        };
        Some(cap as f64)
    };
    let top_k: Option<f64> = None;

    let raw_effort = input
        .params
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let raw_budget = input.params.thinking_budget;
    let raw_vis = input
        .params
        .reasoning_visibility
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let supports_reasoning = input.caps.reasoning || input.portrait.is_some();

    let mut reasoning: Option<types::ProviderReasoningConfig> = None;
    let mut provider_options: Option<types::ProviderOptions> = None;

    match input.protocol {
        ModelProtocol::Anthropic => {
            let resolved = resolve_anthropic_thinking_with_portrait(
                input.model_id,
                input.portrait,
                input.params,
            );
            let thinking_active = matches!(
                resolved.thinking,
                Some(AnthropicThinkingMode::Adaptive | AnthropicThinkingMode::Enabled { .. })
            );
            let mut r_cfg = types::ProviderReasoningConfig::default();
            match resolved.thinking {
                Some(AnthropicThinkingMode::Adaptive) => {
                    provider_options = Some(types::ProviderOptions {
                        anthropic: Some(types::AnthropicProviderOptions {
                            thinking: Some(types::AnthropicThinking {
                                thinking_type: Some(types::AnthropicThinkingType::Adaptive),
                                budget_tokens: None,
                            }),
                            ..Default::default()
                        }),
                        ..Default::default()
                    });
                }
                Some(AnthropicThinkingMode::Disabled) => {
                    provider_options = Some(types::ProviderOptions {
                        anthropic: Some(types::AnthropicProviderOptions {
                            thinking: Some(types::AnthropicThinking {
                                thinking_type: Some(types::AnthropicThinkingType::Disabled),
                                budget_tokens: None,
                            }),
                            ..Default::default()
                        }),
                        ..Default::default()
                    });
                }
                Some(AnthropicThinkingMode::Enabled { budget_tokens }) => {
                    // Use config.reasoning.budget_tokens (NOT provider_options.anthropic.thinking)
                    // so dim-agent-aimux runs answered_budget() and deducts budget from max_output_tokens,
                    // preventing aimux-providers from emitting fatal Warning::Unsupported("maxOutputTokens").
                    r_cfg.budget_tokens = Some(budget_tokens as f64);
                }
                None => {}
            }
            if let Some(effort) = resolved.effort.filter(|e| e != "none")
                && let Some(valid_effort) = normalize_effort_for_portrait(&effort, input.portrait)
            {
                r_cfg.effort = Some(valid_effort);
            }
            if r_cfg.effort.is_some() || r_cfg.budget_tokens.is_some() {
                reasoning = Some(r_cfg);
            }
            if thinking_active || is_anthropic_rejects_sampling_parameters(input.model_id) {
                temperature = None;
                top_p = None;
            } else {
                temperature = temperature.map(|t| t.clamp(0.0, 1.0));
                if temperature.is_some() {
                    // Anthropic (and aimux-providers) rejects topP whenever temperature is set.
                    top_p = None;
                }
            }
        }
        ModelProtocol::Bedrock => {
            // Bedrock strictly rejects config.reasoning.effort and config.providerOptions.
            let lower_id = get_unqualified_model_id(input.model_id);
            let is_bedrock_openai_non_oss =
                lower_id.split('.').any(|p| p == "openai") && !lower_id.contains("-oss-");
            let mut thinking_active = false;
            if supports_reasoning && raw_effort != Some("none") && raw_budget != Some(0) {
                let budget_opt = if let Some(b) = raw_budget.filter(|&b| b > 0) {
                    Some((b as u64).max(1024))
                } else {
                    raw_effort.map(|eff| {
                        effort_to_thinking_budget(
                            eff,
                            input.portrait,
                            input.params.max_tokens,
                            1024,
                        )
                    })
                };
                if let Some(budget) = budget_opt {
                    reasoning = Some(types::ProviderReasoningConfig {
                        budget_tokens: Some(budget as f64),
                        ..Default::default()
                    });
                    thinking_active = lower_id.contains("claude");
                }
            }
            if thinking_active
                || is_anthropic_rejects_sampling_parameters(input.model_id)
                || is_bedrock_openai_non_oss
            {
                temperature = None;
                top_p = None;
            } else {
                temperature = temperature.map(|t| t.clamp(0.0, 1.0));
            }
        }
        ModelProtocol::Gemini => {
            if supports_reasoning {
                let include_thoughts = raw_vis.map(|v| !matches!(v, "hidden" | "omitted"));
                let mode = input.portrait.and_then(|p| p.mode.as_deref());
                let mut cfg = types::ProviderReasoningConfig {
                    include_thoughts,
                    ..Default::default()
                };
                let can_disable = match (mode, input.portrait) {
                    (Some("level"), Some(p)) => p.allows_level_off(),
                    (_, Some(p)) => p.allows_budget_off(),
                    _ => true,
                };
                if raw_effort == Some("none") || raw_budget == Some(0) {
                    if can_disable {
                        cfg.budget_tokens = Some(0.0);
                    }
                } else if mode == Some("level") {
                    if let Some(eff) = raw_effort
                        && let Some(valid) = normalize_effort_for_portrait(eff, input.portrait)
                        && valid != "none"
                    {
                        cfg.effort = Some(valid);
                    }
                } else if mode == Some("budget") {
                    if let Some(b) = raw_budget.filter(|&b| b >= -1) {
                        cfg.budget_tokens = Some(b as f64);
                    } else if let Some(eff) = raw_effort {
                        let b = effort_to_thinking_budget(
                            eff,
                            input.portrait,
                            input.params.max_tokens,
                            512,
                        );
                        cfg.budget_tokens = Some(b as f64);
                    }
                } else if let Some(b) = raw_budget.filter(|&b| b >= -1)
                    && raw_effort.is_none()
                {
                    cfg.budget_tokens = Some(b as f64);
                } else if let Some(eff) = raw_effort
                    && let Some(valid) = normalize_effort_for_portrait(eff, input.portrait)
                {
                    if valid == "none" {
                        if can_disable {
                            cfg.budget_tokens = Some(0.0);
                        }
                    } else {
                        cfg.effort = Some(valid);
                    }
                }
                if cfg.effort.is_some()
                    || cfg.budget_tokens.is_some()
                    || cfg.include_thoughts.is_some()
                {
                    reasoning = Some(cfg);
                }
            }
        }
        ModelProtocol::OpenaiResponses | ModelProtocol::Xai | ModelProtocol::XaiResponses => {
            let lower_id = get_unqualified_model_id(input.model_id);
            let oai_caps =
                aimux_providers::openai::language_model_capabilities::get_model_capabilities(
                    &lower_id,
                );
            if supports_reasoning {
                let summary = if matches!(
                    input.protocol,
                    ModelProtocol::OpenaiResponses | ModelProtocol::XaiResponses
                ) {
                    raw_vis.and_then(map_summary_style)
                } else {
                    None
                };
                let effort = raw_effort
                    .and_then(|eff| normalize_effort_for_portrait(eff, input.portrait))
                    .filter(|eff| {
                        eff != "none"
                            || input.portrait.is_none_or(|p| {
                                p.effective_effort_options().iter().any(|o| o == "none")
                            })
                    })
                    .and_then(|eff| {
                        if input.protocol == ModelProtocol::OpenaiResponses {
                            guard_openai_supported_effort(input.model_id, eff)
                        } else {
                            Some(eff)
                        }
                    });
                if effort.is_some() || summary.is_some() {
                    reasoning = Some(types::ProviderReasoningConfig {
                        effort,
                        summary,
                        ..Default::default()
                    });
                }
            }
            if input.protocol == ModelProtocol::OpenaiResponses {
                let has_reasoning_fields = reasoning
                    .as_ref()
                    .is_some_and(|r| r.effort.is_some() || r.summary.is_some());
                let resolved_effort = reasoning.as_ref().and_then(|r| r.effort.as_deref());
                if oai_caps.is_reasoning_model || has_reasoning_fields {
                    let allow_non_reasoning = resolved_effort == Some("none")
                        && oai_caps.supports_non_reasoning_parameters;
                    if !allow_non_reasoning {
                        temperature = None;
                        top_p = None;
                    }
                }
            }
        }
        ModelProtocol::OpenaiChat => {
            let lower_id = get_unqualified_model_id(input.model_id);
            let oai_caps =
                aimux_providers::openai::language_model_capabilities::get_model_capabilities(
                    &lower_id,
                );
            if supports_reasoning
                && let Some(eff) = raw_effort
                    .and_then(|e| normalize_effort_for_portrait(e, input.portrait))
                    .and_then(|e| guard_openai_supported_effort(input.model_id, e))
            {
                reasoning = Some(types::ProviderReasoningConfig {
                    effort: Some(eff),
                    ..Default::default()
                });
            }
            let resolved_effort = reasoning.as_ref().and_then(|r| r.effort.as_deref());
            if oai_caps.is_reasoning_model {
                let allow_non_reasoning =
                    resolved_effort == Some("none") && oai_caps.supports_non_reasoning_parameters;
                if !allow_non_reasoning {
                    temperature = None;
                    top_p = None;
                }
            } else if lower_id.starts_with("gpt-4o-search-preview")
                || lower_id.starts_with("gpt-4o-mini-search-preview")
            {
                temperature = None;
            }
        }
        ModelProtocol::OpenaiCompatible => {
            if supports_reasoning {
                let wants_disable = raw_effort == Some("none") || raw_budget == Some(0);
                let wants_enable =
                    !wants_disable && (raw_effort.is_some() || raw_budget.is_some_and(|b| b > 0));
                let portrait_has_efforts = input
                    .portrait
                    .is_some_and(|p| !p.effective_effort_options().is_empty());

                let mut compat_opts = types::OpenAiCompatibleProviderOptions::default();
                if is_enable_thinking_compatible_model(input.provider_id, input.model_id) {
                    if wants_disable {
                        compat_opts.enable_thinking = Some(false);
                    } else if wants_enable {
                        compat_opts.enable_thinking = Some(true);
                    }
                } else if is_thinking_type_compatible_model(input.provider_id, input.model_id) {
                    if wants_disable {
                        compat_opts.thinking = Some(types::CompatibleThinking {
                            thinking_type: Some(types::ThinkingType::Disabled),
                        });
                    } else if wants_enable {
                        compat_opts.thinking = Some(types::CompatibleThinking {
                            thinking_type: Some(types::ThinkingType::Enabled),
                        });
                    }
                }

                let has_compat_toggle =
                    compat_opts.enable_thinking.is_some() || compat_opts.thinking.is_some();
                if has_compat_toggle {
                    provider_options = Some(types::ProviderOptions {
                        openai_compatible: Some(compat_opts),
                        ..Default::default()
                    });
                }

                // Pass effort when not conflicting with a disable toggle and supported by the model.
                if !wants_disable || !has_compat_toggle {
                    let eff_opt = raw_effort.and_then(|e| {
                        if portrait_has_efforts || !has_compat_toggle {
                            normalize_effort_for_portrait(e, input.portrait)
                        } else {
                            None
                        }
                    });
                    if let Some(eff) = eff_opt {
                        reasoning = Some(types::ProviderReasoningConfig {
                            effort: Some(eff),
                            ..Default::default()
                        });
                    }
                }
            }
        }
        ModelProtocol::Jev => {}
    }

    types::ModelConfig {
        max_tokens,
        temperature,
        top_p,
        top_k,
        reasoning,
        provider_options,
        ..Default::default()
    }
}

pub(crate) fn build_capability_snapshot(
    provider: &str,
    model: &str,
    caps: &ModelCapabilities,
    params: &EffectiveGenerationParams,
    portrait: Option<&ResolvedReasoningPortrait>,
    supports_audio: bool,
) -> ModelCapabilitySnapshot {
    // Use real model caps for max_output_tokens so Dim's adopted_config clamps stale
    // overrides accurately; allow session context_length to narrow (but never exceed) model cap.
    let context_window = params.context_length.min(caps.context_length).max(1);
    let max_output_tokens = caps.max_tokens.max(1);
    let mut capabilities = types::ModelCapabilities::with_limits(context_window, max_output_tokens);
    capabilities.tool_calling = caps.function_call;
    capabilities.reasoning = caps.reasoning || portrait.is_some();
    capabilities.vision = caps.vision;
    capabilities.audio = supports_audio;
    capabilities.provider_web_search = caps.enable_search;
    if caps.vision {
        capabilities.modalities.push("image".into());
    }
    if supports_audio {
        capabilities.modalities.push("audio".into());
    }
    ModelCapabilitySnapshot {
        target: ModelId {
            provider_id: provider.into(),
            model_id: model.into(),
        },
        capabilities,
        reasoning: portrait.map(ResolvedReasoningPortrait::to_dim_model_reasoning),
        service_tier: None,
    }
}

pub(super) fn selection_for_provider(
    providers: &ProviderCatalogService,
    provider: &str,
    model: &str,
    caps: &ModelCapabilities,
    params: &EffectiveGenerationParams,
) -> ModelSelection {
    let record = providers.get_provider(provider).ok().flatten();
    let protocol = record
        .as_ref()
        .map(|rec| protocol_for_provider(rec, model))
        .unwrap_or_else(|| infer_protocol_without_record(provider, model));
    let is_chatgpt = record
        .as_ref()
        .map(is_chatgpt_provider_record)
        .unwrap_or_else(|| provider == "chatgpt");
    let portrait = providers.resolve_reasoning_portrait(provider, model);
    let supports_reasoning = caps.reasoning || portrait.is_some();
    let reasoning_enabled = if !supports_reasoning
        || params.reasoning_effort.as_deref() == Some("none")
        || params.thinking_budget == Some(0)
    {
        Some(false)
    } else if params.reasoning_effort.is_some() || params.thinking_budget.is_some_and(|b| b != 0) {
        Some(true)
    } else {
        portrait.as_ref().and_then(|p| p.default_enabled)
    };
    let request_policy = providers.resolve_request_policy(
        provider,
        model,
        reasoning_enabled,
        None,
        supports_reasoning,
    );
    let supports_audio = providers.supports_audio_input(provider, model);

    let config = build_model_config(&ModelConfigInput {
        provider_id: provider,
        model_id: model,
        protocol,
        is_chatgpt,
        caps,
        portrait: portrait.as_ref(),
        params,
        request_policy: &request_policy,
    });
    let capability_snapshot = build_capability_snapshot(
        provider,
        model,
        caps,
        params,
        portrait.as_ref(),
        supports_audio,
    );

    let mut metadata = types::RequestMetadata::default();
    if let Some(timeout_ms) = params.timeout_ms.filter(|&ms| ms > 0) {
        metadata
            .extensions
            .insert(DEEPCHAT_TIMEOUT_MS_EXT.into(), json!(timeout_ms));
    }
    let metadata = (!metadata.extensions.is_empty()).then_some(metadata);

    ModelSelection {
        provider_id: provider.into(),
        model_id: model.into(),
        capability_snapshot: Some(capability_snapshot),
        metadata,
        config: Some(config),
    }
}

impl Catalog {
    pub(super) fn session(&self, agent_id: String) -> ProviderService {
        let mut scoped = self.clone();
        scoped.assistant_agent = Some(agent_id);
        ProviderService::new(Arc::new(scoped))
    }

    pub(super) fn model(&self, target: &ModelId) -> ModelSelection {
        let (caps, params) =
            self.providers
                .generation_profile(&target.provider_id, &target.model_id, &Value::Null);
        selection_for_provider(
            &self.providers,
            &target.provider_id,
            &target.model_id,
            &caps,
            &params,
        )
    }
}

impl DimModelHost for Catalog {
    fn model_selection(&self, target: &ModelId) -> ModelSelection {
        self.model(target)
    }

    fn resolve_connection<'a>(
        &'a self,
        request: Arc<ModelRequest>,
        cancel: CancellationToken,
    ) -> HostFuture<'a, ResolvedModelConnection> {
        ResolveModelConnection::resolve(self, request, cancel)
    }

    fn resolve_modality_connection<'a>(
        &'a self,
        target: ModalityTarget,
        cancel: CancellationToken,
    ) -> HostFuture<'a, ModalityConnection> {
        let providers = self.providers.clone();
        Box::pin(async move {
            let connections = modality::DesktopModalityConnections::new(providers);
            ResolveModalityConnection::resolve_for_modality(&connections, target, cancel).await
        })
    }

    fn selectable_models<'a>(
        &'a self,
        request: SelectableRequest,
        cancel: CancellationToken,
    ) -> HostFuture<'a, SelectableReply> {
        ProviderOperations::selectable(self, request, cancel)
    }

    fn agent_title_model(&self, agent_id: &str) -> Option<ModelId> {
        title::agent_model(&self.sessions, agent_id)
    }

    fn resolve_decision_connection<'a>(
        &'a self,
        provider_id: &'a str,
        model_id: &'a str,
        _cancel: CancellationToken,
    ) -> HostFuture<'a, ModelConnection> {
        Box::pin(async move {
            resolve_decision_connection(&self.providers, provider_id, model_id).await
        })
    }
}

fn unsupported(message: &str) -> HostError {
    HostError::classified(HostErrorKind::Unsupported, message)
}

struct Once;
impl ModelFailurePolicy for Once {
    fn forbids_retry(&self, _: &HostError) -> bool {
        true
    }
}

impl ProviderOperations for Catalog {
    fn resolve(
        &self,
        request: ResolveRequest,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelSelection> {
        Box::pin(async move {
            let target = request
                .explicit
                .ok_or_else(|| unsupported("Choose a desktop model"))?;
            let saved = request
                .reasoning_effort
                .map(|effort| json!({ "reasoningEffort": effort }))
                .unwrap_or(Value::Null);
            let (caps, params) =
                self.providers
                    .generation_profile(&target.provider_id, &target.model_id, &saved);
            Ok(selection_for_provider(
                &self.providers,
                &target.provider_id,
                &target.model_id,
                &caps,
                &params,
            ))
        })
    }

    fn preferences(
        &self,
        request: PreferencesRequest,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelSelection> {
        Box::pin(async move {
            let current = request.current;
            if request.update.service_tier.is_some() {
                return Err(unsupported(
                    "Service tier is controlled by desktop settings",
                ));
            }
            if let Some(update) = request.update.reasoning_effort {
                let saved = match update {
                    types::PreferenceUpdate::Clear(_) => Value::Null,
                    types::PreferenceUpdate::Value(effort) => json!({ "reasoningEffort": effort }),
                };
                let (caps, params) = self.providers.generation_profile(
                    &current.provider_id,
                    &current.model_id,
                    &saved,
                );
                let mut rebuilt = selection_for_provider(
                    &self.providers,
                    &current.provider_id,
                    &current.model_id,
                    &caps,
                    &params,
                );
                rebuilt.metadata = current.metadata;
                return Ok(rebuilt);
            }
            Ok(ModelSelection {
                provider_id: current.provider_id,
                model_id: current.model_id,
                config: current.config,
                capability_snapshot: current.capability_snapshot,
                metadata: current.metadata,
            })
        })
    }

    fn selectable(
        &self,
        _: SelectableRequest,
        cancel: CancellationToken,
    ) -> HostFuture<'_, SelectableReply> {
        Box::pin(async move {
            let mut models = Vec::new();
            for p in self
                .providers
                .list_providers_raw()
                .map_err(HostError::failed)?
            {
                if cancel.is_cancelled() {
                    return Err(HostError::Cancelled("Stopped".into()));
                }
                if !p.enable || p.id == "acp" {
                    continue;
                }
                let (preset, custom) = self
                    .providers
                    .list_models_for_provider(&p.id)
                    .map_err(HostError::failed)?;
                for item in preset.into_iter().chain(custom) {
                    if item["enabled"] == false
                        || item["type"].as_str().is_some_and(|kind| kind != "chat")
                    {
                        continue;
                    }
                    if let Some(model) = item["id"].as_str()
                        && let Some(snapshot) = self
                            .model(&ModelId {
                                provider_id: p.id.clone(),
                                model_id: model.into(),
                            })
                            .capability_snapshot
                    {
                        models.push(snapshot);
                    }
                }
            }
            Ok(SelectableReply {
                models,
                default: None,
                modality: Vec::new(),
            })
        })
    }

    fn invoke(
        &self,
        input: InvokeRequest,
        cancel: CancellationToken,
    ) -> HostFuture<'_, InvokeReply> {
        Box::pin(async move {
            let InvokeRequest { mut request, mode } = input;
            // The session-title plugin uses the one-shot service. Keep the
            // per-agent override out of dialogue and compaction requests.
            if mode == InvokeMode::Once
                && let Some(agent) = &self.assistant_agent
                && let Some(model) = title::agent_model(&self.sessions, agent)
            {
                request.provider_id = model.provider_id;
                request.model_id = model.model_id;
            }
            let selected = self.model(&ModelId {
                provider_id: request.provider_id.clone(),
                model_id: request.model_id.clone(),
            });
            request.capability_snapshot = selected.capability_snapshot;
            if request.config.is_none() {
                request.config = selected.config;
            }
            let request = Arc::new(request);
            let mut resolved =
                ResolveModelConnection::resolve(self, request.clone(), cancel.clone()).await?;
            if mode == InvokeMode::Once {
                resolved.failure_policy = Some(Arc::new(Once));
            }
            let host = ModelHost(Arc::new(self.clone()));
            let reply = invoke_with_recovery(
                &host,
                &request,
                RecoveryContext::Standalone,
                resolved,
                &cancel,
                &mut (),
                |stream, _, _, _| Box::pin(auxiliary::collect(stream)),
            )
            .await?;
            Ok(InvokeReply {
                text: reply.text,
                stop_reason: reply.stop_reason,
                usage: reply.usage,
            })
        })
    }
}

/// Resolves a provider connection (including OAuth session lease & recovery when applicable)
/// for both conversational turns and Dim modality jobs.
pub(crate) async fn resolve_provider_connection(
    providers: &Arc<ProviderCatalogService>,
    provider: &ProviderRecord,
    model_id: &str,
    cancel: &CancellationToken,
) -> Result<ResolvedModelConnection, HostError> {
    resolve_provider_connection_with_timeout(providers, provider, model_id, None, cancel).await
}

pub(crate) async fn resolve_provider_connection_with_timeout(
    providers: &Arc<ProviderCatalogService>,
    provider: &ProviderRecord,
    model_id: &str,
    timeout_ms: Option<u64>,
    cancel: &CancellationToken,
) -> Result<ResolvedModelConnection, HostError> {
    let Some((source, tokens)) = providers.oauth_session(provider) else {
        let secret = if provider.api_key.is_empty() && provider.id != "trace-engine" {
            String::new()
        } else {
            providers
                .resolve_outbound_bearer(provider)
                .await
                .map_err(|_| HostError::failed("Provider authentication failed"))?
        };
        let connection = connection_for_provider_with_timeout(
            providers, provider, model_id, secret, timeout_ms,
        )?;
        return Ok(ResolvedModelConnection {
            connection,
            failure_policy: None,
            recovery: None,
        });
    };
    let lease = Lease::bind(
        providers.clone(),
        provider.clone(),
        model_id.to_owned(),
        source,
        tokens,
        timeout_ms,
        cancel,
    )
    .await?;
    Ok(ResolvedModelConnection {
        connection: lease.connection,
        failure_policy: None,
        recovery: Some(lease.recovery),
    })
}

/// Resolves an Aimux `ModelConnection` specifically for `ModelDriver::decide` (JEV / judgment).
pub(crate) async fn resolve_decision_connection(
    providers: &Arc<ProviderCatalogService>,
    provider_id: &str,
    model_id: &str,
) -> Result<ModelConnection, HostError> {
    let provider = providers
        .get_provider(provider_id)
        .map_err(HostError::failed)?
        .ok_or_else(|| {
            HostError::classified(
                HostErrorKind::NoAvailableModel,
                format!("Judgment provider not found: {provider_id}"),
            )
        })?;
    if !provider.enable {
        return Err(HostError::classified(
            HostErrorKind::NoAvailableModel,
            format!("Judgment provider '{provider_id}' is disabled"),
        ));
    }
    let secret = if provider.api_key.is_empty() {
        providers
            .resolve_outbound_bearer(&provider)
            .await
            .unwrap_or_default()
    } else {
        providers
            .resolve_outbound_bearer(&provider)
            .await
            .map_err(|_| HostError::failed("Judgment provider authentication failed"))?
    };
    connection_for_provider(providers, &provider, model_id, secret)
}

impl ResolveModelConnection for Catalog {
    fn resolve(
        &self,
        request: Arc<ModelRequest>,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ResolvedModelConnection> {
        Box::pin(async move {
            let provider = self
                .providers
                .get_provider(&request.provider_id)
                .map_err(HostError::failed)?
                .ok_or_else(|| {
                    HostError::classified(HostErrorKind::NoAvailableModel, "Provider not found")
                })?;
            if !provider.enable {
                return Err(HostError::classified(
                    HostErrorKind::NoAvailableModel,
                    "Provider is disabled",
                ));
            }
            let timeout_ms = request
                .metadata
                .as_ref()
                .and_then(|m| m.extensions.get(DEEPCHAT_TIMEOUT_MS_EXT))
                .and_then(Value::as_u64)
                .filter(|&ms| ms > 0);
            resolve_provider_connection_with_timeout(
                &self.providers,
                &provider,
                &request.model_id,
                timeout_ms,
                &cancel,
            )
            .await
        })
    }
}

// A lease belongs to a single resolved request. Only compare opaque
// fingerprints. Never attach credentials to request or session metadata.
struct Lease {
    providers: Arc<ProviderCatalogService>,
    provider: ProviderRecord,
    model_id: String,
    source: &'static str,
    account: Option<String>,
    access: [u8; 32],
    bearer: [u8; 32],
    timeout_ms: Option<u64>,
}

fn account(tokens: &StoredOAuthTokens) -> Option<String> {
    tokens
        .account_id
        .as_ref()
        .or(tokens.email.as_ref())
        .filter(|v| !v.is_empty())
        .cloned()
}

fn changed() -> HostError {
    HostError::classified(HostErrorKind::InvalidRequest, "OAuth account changed")
}

impl Lease {
    async fn bind(
        providers: Arc<ProviderCatalogService>,
        provider: ProviderRecord,
        model_id: String,
        source: &'static str,
        tokens: StoredOAuthTokens,
        timeout_ms: Option<u64>,
        cancel: &CancellationToken,
    ) -> Result<RecoveredModelConnection, HostError> {
        let account = account(&tokens);
        let access = Sha256::digest(&tokens.access_token).into();
        let secret = if source == "github-copilot" {
            tokio::select! {
                _ = cancel.cancelled() => return Err(HostError::Cancelled("Stopped".into())),
                result = providers.oauth.exchange_copilot_session_token(&tokens.access_token) =>
                    result.map_err(|_| HostError::failed("GitHub Copilot authentication failed"))?,
            }
        } else {
            tokens.access_token
        };
        let bearer = Sha256::digest(&secret).into();
        let conn = connection_for_provider_with_timeout(
            &providers, &provider, &model_id, secret, timeout_ms,
        )?;
        Ok(RecoveredModelConnection {
            connection: conn,
            recovery: Arc::new(Self {
                providers,
                provider,
                model_id,
                source,
                account,
                access,
                bearer,
                timeout_ms,
            }),
        })
    }

    fn current(&self) -> Result<StoredOAuthTokens, HostError> {
        let p = self
            .providers
            .get_provider(&self.provider.id)
            .map_err(|_| changed())?
            .ok_or_else(changed)?;
        if !p.enable
            || p.base_url != self.provider.base_url
            || p.api_type != self.provider.api_type
            || p.custom_headers != self.provider.custom_headers
        {
            return Err(changed());
        }
        let (source, tokens) = self.providers.oauth_session(&p).ok_or_else(changed)?;
        if self.source != source || self.account != account(&tokens) {
            return Err(changed());
        }
        Ok(tokens)
    }
}

impl RecoverModelConnection for Lease {
    fn authorize_attempt<'a>(
        &'a self,
        _: &'a ModelRequest,
        _: CancellationToken,
    ) -> Option<HostFuture<'a, ()>> {
        Some(Box::pin(async move {
            let current = self.current()?;
            if self.account.is_none()
                && self.access != <[u8; 32]>::from(Sha256::digest(&current.access_token))
            {
                return Err(changed());
            }
            Ok(())
        }))
    }

    fn rejection(&self, error: &HostError, phase: CredentialRecoveryPhase) -> CredentialRejection {
        if !matches!(
            error,
            HostError::Failed {
                kind: HostErrorKind::Http {
                    status: Some(401),
                    ..
                },
                ..
            }
        ) {
            return CredentialRejection::Unrelated;
        }
        match phase {
            CredentialRecoveryPhase::Initial => CredentialRejection::Recoverable,
            CredentialRecoveryPhase::Recovered => CredentialRejection::Terminal,
        }
    }

    fn recover(&self, cancel: CancellationToken) -> HostFuture<'_, RecoveredModelConnection> {
        Box::pin(async move {
            let mut tokens = self.current()?;
            if self.access == <[u8; 32]>::from(Sha256::digest(&tokens.access_token)) {
                if self.source == "github-copilot" {
                    self.providers.oauth.reject_copilot_session(&self.bearer);
                } else {
                    let refreshed = tokio::select! {
                        _ = cancel.cancelled() => return Err(HostError::Cancelled("Stopped".into())),
                        result = self.providers.oauth.refresh_access(self.source, &self.access) => result,
                    };
                    tokens = self.current()?;
                    if refreshed.as_ref().ok() != Some(&tokens.access_token)
                        && (self.account.is_none()
                            || self.access
                                == <[u8; 32]>::from(Sha256::digest(&tokens.access_token)))
                    {
                        return Err(HostError::failed("OAuth sign-in required"));
                    }
                }
            } else if self.account.is_none() {
                return Err(changed());
            }
            Self::bind(
                self.providers.clone(),
                self.provider.clone(),
                self.model_id.clone(),
                self.source,
                tokens,
                self.timeout_ms,
                &cancel,
            )
            .await
        })
    }

    fn finish_rejected(&self, _: CancellationToken) -> HostFuture<'_, ()> {
        Box::pin(async move {
            if self.source == "github-copilot" {
                self.providers.oauth.reject_copilot_session(&self.bearer);
            }
            Ok(())
        })
    }
}

/// Marker prefix for the small set of non-Aimux wire fallbacks kept in `llm.rs`
/// (native Ollama `/api/chat` NDJSON, Azure deployment URLs, GCP Vertex regional routes, Voice.ai).
pub(super) const DESKTOP_PRESET: &str = "deepchat/";

/// Maps a DeepChat provider + model onto Dim's canonical `ModelProtocol`.
pub(crate) fn protocol_for_provider(p: &ProviderRecord, model_id: &str) -> ModelProtocol {
    if is_zenmux_anthropic_route(&p.id, model_id) || is_opencode_go_anthropic_route(&p.id, model_id)
    {
        return ModelProtocol::Anthropic;
    }
    if p.id == "deepseek" && !p.custom && model_id == types::DEEPSEEK_RESPONSES_MODEL {
        return ModelProtocol::OpenaiResponses;
    }
    if is_apimart_responses_route(&p.id, &p.api_type, model_id) || p.id == "infer" {
        return ModelProtocol::OpenaiResponses;
    }
    if p.api_type == "jev" || p.id == "typesafe" {
        return ModelProtocol::Jev;
    }
    match p.api_type.as_str() {
        "aws-bedrock" => ModelProtocol::Bedrock,
        "anthropic" => ModelProtocol::Anthropic,
        "gemini" | "vertex" => ModelProtocol::Gemini,
        "openai-responses" | "chatgpt" => ModelProtocol::OpenaiResponses,
        _ if matches!(p.id.as_str(), "grok" | "xai-grok") => ModelProtocol::Xai,
        "openai" | "openai-completions" if p.id == "openai" && !p.custom => {
            ModelProtocol::OpenaiChat
        }
        _ => ModelProtocol::OpenaiCompatible,
    }
}

pub(crate) fn is_official_deepseek_responses_route(p: &ProviderRecord, model_id: &str) -> bool {
    let protocol = protocol_for_provider(p, model_id);
    if protocol != ModelProtocol::OpenaiResponses || model_id != types::DEEPSEEK_RESPONSES_MODEL {
        return false;
    }
    let raw_base = resolve_openai_request_base_url(p).unwrap_or_else(|_| p.base_url.trim().into());
    let base = raw_base.trim_end_matches('/');
    let normalized = if base == "https://api.deepseek.com/v1" {
        "https://api.deepseek.com"
    } else {
        base
    };
    let has_host_header = merged_provider_headers(p)
        .keys()
        .any(|k| k.eq_ignore_ascii_case("host"));
    types::deepseek_responses_base_url(protocol, normalized, model_id, has_host_header).is_some()
}

/// Returns `true` when the provider + model should route directly through `dim-agent-aimux`
/// (`AimuxPlugin`) rather than the desktop wire fallback in `llm.rs`.
pub(crate) fn can_route_via_aimux(p: &ProviderRecord, model_id: &str) -> bool {
    let _ = model_id;
    // Truly non-Aimux wire protocols remain on the thin desktop fallback:
    // - Native Ollama `/api/chat` NDJSON (endpoints without `/v1` OpenAI-compat suffix)
    // - Azure OpenAI deployment path `?api-version=...` with `api-key` header
    // - Vertex AI regional endpoints
    // - Voice.ai (TTS-only)
    if p.api_type == "azure-openai"
        || p.id == "azure-openai"
        || p.api_type == "vertex"
        || p.api_type == "voiceai"
        || p.id == "voiceai"
    {
        return false;
    }
    if p.api_type == "ollama" {
        let trimmed = p.base_url.trim().trim_end_matches('/');
        return trimmed.ends_with("/v1");
    }
    true
}

fn desktop_connection(p: &ProviderRecord, model_id: &str, secret: String) -> ModelConnection {
    let protocol = protocol_for_provider(p, model_id);
    ModelConnection::Http(HttpModelConnection {
        protocol,
        preset: Some(format!("{DESKTOP_PRESET}{}", p.api_type)),
        base_url: p.base_url.clone(),
        network: Default::default(),
        headers: p.custom_headers.clone(),
        api_key: None,
        bearer: (!secret.is_empty()).then_some(secret),
    })
}

fn merged_provider_headers(p: &ProviderRecord) -> HashMap<String, String> {
    let mut headers = HashMap::new();
    for (k, v) in default_provider_headers(&p.id) {
        headers.insert((*k).to_owned(), (*v).to_owned());
    }
    if p.id == "github-copilot" || p.api_type == "github-copilot" {
        headers.insert("Editor-Version".into(), "vscode/1.96.0".into());
        headers.insert("Copilot-Integration-Id".into(), "vscode-chat".into());
    }
    for (k, v) in &p.custom_headers {
        headers.insert(k.clone(), v.clone());
    }
    headers
}

fn resolve_bedrock_connection(
    providers: &ProviderCatalogService,
    p: &ProviderRecord,
    secret: String,
    proxy_url: Option<String>,
    timeout_ms: Option<u64>,
) -> Result<ModelConnection, HostError> {
    let cred = p.extra.get("credential").filter(|v| v.is_object());
    let access_key = cred
        .and_then(|c| c.get("accessKeyId").and_then(Value::as_str))
        .or_else(|| p.extra.get("accessKeyId").and_then(Value::as_str))
        .unwrap_or("")
        .to_owned();
    let raw_secret = cred
        .and_then(|c| c.get("secretAccessKey").and_then(Value::as_str))
        .or_else(|| p.extra.get("secretAccessKey").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| secret.clone());
    let region = cred
        .and_then(|c| c.get("region").and_then(Value::as_str))
        .or_else(|| p.extra.get("region").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .unwrap_or("us-east-1")
        .to_owned();
    let session_token = cred
        .and_then(|c| c.get("sessionToken").and_then(Value::as_str))
        .or_else(|| p.extra.get("sessionToken").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    let secret_key = providers.decrypt_provider_secret(&raw_secret);
    let session_token = session_token.map(|t| providers.decrypt_provider_secret(&t));

    let base_url = if p.base_url.trim().is_empty() {
        format!("https://bedrock-runtime.{region}.amazonaws.com")
    } else {
        p.base_url.trim().trim_end_matches('/').to_owned()
    };
    let auth = if !access_key.is_empty() && !secret_key.is_empty() {
        BedrockAuth::SigV4 {
            credentials: AwsCredentials {
                access_key_id: access_key,
                secret_access_key: secret_key,
                session_token,
            },
            region,
        }
    } else if !secret.is_empty() {
        BedrockAuth::Bearer(secret)
    } else {
        return Err(HostError::failed("Missing AWS Bedrock credentials"));
    };

    Ok(ModelConnection::Bedrock(BedrockModelConnection {
        base_url,
        network: ModelNetwork {
            timeout_ms: Some(timeout_ms.unwrap_or(300_000)),
            proxy: proxy_url,
            ..Default::default()
        },
        headers: merged_provider_headers(p),
        auth,
    }))
}

fn aimux_preset_for_provider(p: &ProviderRecord, protocol: ModelProtocol) -> Option<String> {
    if protocol == ModelProtocol::OpenaiResponses && is_chatgpt_provider_record(p) {
        return Some("openai-chatgpt".to_owned());
    }
    if protocol != ModelProtocol::OpenaiCompatible {
        return None;
    }
    let candidate = match p.id.as_str() {
        "deepseek" => "deepseek",
        "openrouter" => "openrouter",
        "groq" => "groq",
        "together" => "togetherai",
        "fireworks" => "fireworks",
        "mistral" => "mistral",
        "perplexity" => "perplexity",
        "cloudflare" => "cloudflare",
        "silicon" => "siliconflow",
        "ollama" => "ollama",
        other => other,
    };
    if aimux_providers::preset::lookup(candidate).is_some() {
        Some(candidate.to_owned())
    } else {
        None
    }
}

/// Builds a resolved Dim `ModelConnection` for `p` + `model_id`.
/// Routes ALL Aimux-compatible protocols — including `p.custom == true` and `proxy.mode == "none"` —
/// directly through `dim-agent-aimux`!
pub(crate) fn connection_for_provider(
    providers: &ProviderCatalogService,
    p: &ProviderRecord,
    model_id: &str,
    secret: String,
) -> Result<ModelConnection, HostError> {
    connection_for_provider_with_timeout(providers, p, model_id, secret, None)
}

pub(crate) fn connection_for_provider_with_timeout(
    providers: &ProviderCatalogService,
    p: &ProviderRecord,
    model_id: &str,
    secret: String,
    timeout_ms: Option<u64>,
) -> Result<ModelConnection, HostError> {
    let proxy = providers.proxy_settings();
    let proxy_url = if p.id == "trace-engine" && crate::providers::is_loopback_http_url(&p.base_url)
    {
        None
    } else {
        proxy
            .custom_url()
            .map_err(HostError::failed)?
            .map(str::to_owned)
    };

    if !can_route_via_aimux(p, model_id) {
        return Ok(desktop_connection(p, model_id, secret));
    }

    if p.api_type == "workers-ai" || p.id == "cloudflare" {
        resolve_workers_ai_api_root(&p.base_url).map_err(HostError::failed)?;
    }

    let protocol = protocol_for_provider(p, model_id);
    if protocol == ModelProtocol::Bedrock {
        return resolve_bedrock_connection(providers, p, secret, proxy_url, timeout_ms);
    }

    let raw_base = if is_zenmux_anthropic_route(&p.id, model_id) {
        resolve_zenmux_anthropic_base_url(&p.base_url)
    } else if matches!(
        protocol,
        ModelProtocol::OpenaiChat
            | ModelProtocol::OpenaiCompatible
            | ModelProtocol::OpenaiResponses
    ) {
        resolve_openai_request_base_url(p).map_err(HostError::failed)?
    } else if p.base_url.trim().is_empty() {
        default_base_url_for_provider(&p.id)
            .unwrap_or_default()
            .to_owned()
    } else {
        p.base_url.trim().to_owned()
    };

    let mut base = raw_base.trim_end_matches('/').to_owned();
    if protocol == ModelProtocol::OpenaiResponses
        && p.id == "deepseek"
        && !p.custom
        && model_id == types::DEEPSEEK_RESPONSES_MODEL
        && base == "https://api.deepseek.com/v1"
    {
        base = "https://api.deepseek.com".to_owned();
    }
    if url::Url::parse(&base).is_err() {
        return Err(HostError::failed("Invalid model endpoint"));
    }

    match protocol {
        ModelProtocol::Anthropic if !base.ends_with("/v1") => base.push_str("/v1"),
        ModelProtocol::Gemini
            if !base.ends_with("/v1beta")
                && !base.ends_with("/v1")
                && !base.ends_with("/v1alpha")
                && !base.ends_with("/v1beta1") =>
        {
            base.push_str("/v1beta");
        }
        _ => {}
    }

    let key_header = matches!(protocol, ModelProtocol::Anthropic | ModelProtocol::Gemini);
    let (api_key, bearer) = if secret.is_empty() {
        (None, None)
    } else if key_header {
        (Some(secret), None)
    } else {
        (None, Some(secret))
    };

    Ok(ModelConnection::Http(HttpModelConnection {
        protocol,
        base_url: base,
        network: ModelNetwork {
            timeout_ms: Some(timeout_ms.unwrap_or(300_000)),
            proxy: proxy_url,
            ..Default::default()
        },
        headers: merged_provider_headers(p),
        api_key,
        bearer,
        preset: aimux_preset_for_provider(p, protocol),
    }))
}

fn aimux_fetch_for_proxy(proxy_url: Option<String>) -> FetchFunction {
    let transport = match proxy_url {
        Some(proxy) => ReqwestFetch::new(ProxyConfig {
            all_url: Some(proxy),
            ..ProxyConfig::default()
        }),
        None => ReqwestFetch::default(),
    };
    Arc::new(transport)
}

fn to_header_map_opt(headers: HashMap<String, String>) -> Option<HeaderMapOpt> {
    if headers.is_empty() {
        return None;
    }
    Some(
        headers
            .into_iter()
            .map(|(k, v)| (k, Some(v)))
            .collect::<HeaderMapOpt>(),
    )
}

/// Executes text embeddings through `aimux-core::embed::embed` + `aimux-providers`.
/// Returns `Ok(None)` for native Ollama `/api/embed` endpoints (without `/v1`) so the
/// caller falls back cleanly to Ollama's native embedding endpoint.
pub(crate) async fn embed_with_aimux(
    providers: &ProviderCatalogService,
    provider: &ProviderRecord,
    secret: &str,
    model_id: &str,
    texts: &[String],
    dimensions: Option<usize>,
) -> Result<Option<Vec<Vec<f32>>>, String> {
    if provider.api_type == "ollama"
        && !provider
            .base_url
            .trim()
            .trim_end_matches('/')
            .ends_with("/v1")
    {
        return Ok(None);
    }

    let proxy = providers.proxy_settings();
    let proxy_url = proxy.custom_url()?.map(str::to_owned);
    let fetch = aimux_fetch_for_proxy(proxy_url);
    let headers = merged_provider_headers(provider);

    let mut options = EmbeddingCallOptions {
        values: texts.to_vec(),
        // Aimux 0.9 reads dimensions from each provider's options below.
        dimensions: None,
        abort_signal: None,
        max_retries: Some(0),
        timeout: None,
        provider_options: None,
        headers: None,
    };

    let model: Box<dyn EmbeddingModel> = match provider.api_type.as_str() {
        "gemini" => {
            let mut base = if provider.base_url.trim().is_empty() {
                "https://generativelanguage.googleapis.com/v1beta".to_owned()
            } else {
                provider.base_url.trim().trim_end_matches('/').to_owned()
            };
            if !base.ends_with("/v1beta") && !base.ends_with("/v1") {
                base.push_str("/v1beta");
            }
            if let Some(dim) = dimensions {
                let mut google_opts = serde_json::Map::new();
                google_opts.insert("outputDimensionality".into(), json!(dim));
                options
                    .provider_options
                    .get_or_insert_default()
                    .insert("google".into(), google_opts);
            }
            let p = create_google(GoogleProviderSettings {
                base_url: Some(base),
                api_key: Some(secret.to_owned()),
                headers: to_header_map_opt(headers),
                fetch: Some(fetch),
                ..GoogleProviderSettings::default()
            })
            .map_err(|e| format!("Google embedding setup failed: {e}"))?;
            Box::new(p.embedding(model_id))
        }
        "aws-bedrock" => {
            let conn =
                resolve_bedrock_connection(providers, provider, secret.to_owned(), None, None)
                    .map_err(|e| e.to_string())?;
            let ModelConnection::Bedrock(b) = conn else {
                return Err("Invalid Bedrock embedding connection".into());
            };
            let (api_key, access_key, secret_key, session_token, region) = match b.auth {
                BedrockAuth::Bearer(tok) => (Some(Resolvable::Value(tok)), None, None, None, None),
                BedrockAuth::SigV4 {
                    credentials,
                    region,
                } => (
                    None,
                    Some(credentials.access_key_id),
                    Some(credentials.secret_access_key),
                    credentials.session_token,
                    Some(region),
                ),
            };
            let p = create_amazon_bedrock(AmazonBedrockProviderSettings {
                region,
                api_key,
                access_key_id: access_key,
                secret_access_key: secret_key,
                session_token,
                base_url: Some(b.base_url),
                headers: to_header_map_opt(b.headers),
                fetch: Some(fetch),
                ..AmazonBedrockProviderSettings::default()
            })
            .map_err(|e| format!("Bedrock embedding setup failed: {e}"))?;
            Box::new(p.embedding(model_id))
        }
        _ => {
            let base = resolve_openai_request_base_url(provider)?;
            if base.is_empty() || model_id.trim().is_empty() {
                return Err("Missing embedding endpoint or model".into());
            }
            if let Some(dim) = dimensions
                && model_id.starts_with("text-embedding-3-")
            {
                let mut opts = serde_json::Map::new();
                opts.insert("dimensions".into(), json!(dim));
                let ns = if provider.id == "openai" && !provider.custom {
                    "openai"
                } else {
                    "openaiCompatible"
                };
                options
                    .provider_options
                    .get_or_insert_default()
                    .insert(ns.into(), opts);
            }
            if provider.id == "openai" && !provider.custom {
                let p = create_openai(OpenAIProviderSettings {
                    base_url: Some(base),
                    api_key: Some(secret.to_owned()),
                    headers: to_header_map_opt(headers),
                    fetch: Some(fetch),
                    ..OpenAIProviderSettings::default()
                })
                .map_err(|e| format!("OpenAI embedding setup failed: {e}"))?;
                Box::new(p.embedding(model_id))
            } else {
                let p = create_openai_compatible(OpenAICompatibleProviderSettings {
                    name: provider.id.clone(),
                    base_url: base,
                    api_key: (!secret.is_empty()).then_some(secret.to_owned()),
                    headers: to_header_map_opt(headers),
                    fetch: Some(fetch),
                    ..OpenAICompatibleProviderSettings::default()
                })
                .map_err(|e| format!("OpenAI-compatible embedding setup failed: {e}"))?;
                Box::new(p.embedding(model_id))
            }
        }
    };

    let result = aimux_core::embed::embed(model.as_ref(), options)
        .await
        .map_err(|e| format!("Embedding request failed: {e}"))?;

    if result.embeddings.len() != texts.len() || result.embeddings.is_empty() {
        return Err("Incomplete embedding response".into());
    }
    // Reconcile explicit OpenAI `data[*].index` ordering and reject duplicate/invalid indices
    // when the raw provider response body carries `index` fields.
    let embeddings = if let Some(items) = result
        .response
        .as_ref()
        .and_then(|r| r.body.as_ref())
        .and_then(|b| b.get("data"))
        .and_then(Value::as_array)
        .filter(|items| {
            items.len() == result.embeddings.len()
                && items.iter().any(|item| item.get("index").is_some())
        }) {
        let mut ordered = vec![Vec::new(); result.embeddings.len()];
        for (item, vec) in items.iter().zip(result.embeddings) {
            let index = item["index"]
                .as_u64()
                .and_then(|v| usize::try_from(v).ok())
                .ok_or("Missing embedding index")?;
            let slot = ordered
                .get_mut(index)
                .filter(|v| v.is_empty())
                .ok_or("Invalid or duplicate embedding index")?;
            *slot = vec;
        }
        ordered
    } else {
        result.embeddings
    };

    let mut expected = dimensions;
    for vec in &embeddings {
        if vec.is_empty() || vec.len() != *expected.get_or_insert(vec.len()) {
            return Err(format!(
                "Unexpected embedding size {} (expected {}). Check the knowledge base dimensions.",
                vec.len(),
                expected.unwrap_or_default()
            ));
        }
        if vec.iter().any(|n| !n.is_finite()) {
            return Err("Invalid embedding value".into());
        }
        if vec.iter().all(|n| *n == 0.0) {
            return Err("Empty embedding vector".into());
        }
    }
    Ok(Some(embeddings))
}

/// Converts `ChatMessageInput` + `ToolDefinition` slices into a Dim `ModelRequest` and
/// streams it through `dim-agent-aimux` (`AimuxPlugin`) for standalone `NativeLlmEngine` calls.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn stream_via_aimux<F>(
    providers: &ProviderCatalogService,
    aimux_host: Option<Arc<ModelHost>>,
    provider: &ProviderRecord,
    secret: String,
    model_id: &str,
    messages: &[ChatMessageInput],
    tools: &[ToolDefinition],
    params: &EffectiveGenerationParams,
    cancel: CancellationToken,
    mut on_chunk: F,
) -> Result<LlmCompletionResult, String>
where
    F: FnMut(LlmStreamChunk),
{
    let started = Instant::now();
    let host = match aimux_host {
        Some(h) => h,
        None => standalone_aimux_host().await?,
    };
    let connection = connection_for_provider_with_timeout(
        providers,
        provider,
        model_id,
        secret,
        params.timeout_ms,
    )
    .map_err(|e| e.to_string())?;
    let protocol = match &connection {
        ModelConnection::Http(h) => h.protocol,
        ModelConnection::Bedrock(_) => ModelProtocol::Bedrock,
        ModelConnection::Local => ModelProtocol::OpenaiCompatible,
    };

    let text_only = is_text_only_input_provider(&provider.id);
    let system_parts: Vec<String> = messages
        .iter()
        .filter(|m| m.role == "system")
        .map(ChatMessageInput::plain_text)
        .filter(|s| !s.trim().is_empty())
        .collect();
    let system = if system_parts.is_empty() {
        None
    } else {
        Some(Arc::new(SystemPrompt::Text(system_parts.join("\n\n"))))
    };

    let mut dim_messages: Vec<Arc<Message>> = Vec::new();
    for m in messages.iter().filter(|m| m.role != "system") {
        match m.role.as_str() {
            "tool" => {
                let (txt, parts) = decode_multimodal_content(&m.content);
                let content = if !text_only && !parts.is_empty() {
                    let mut blocks = vec![types::ToolContentBlock::Text { text: txt }];
                    for p in &parts {
                        if matches!(
                            p.get("type").and_then(Value::as_str),
                            Some("image" | "image_url")
                        ) && let Some((mime, b64)) = crate::llm::parse_image_part(p)
                        {
                            blocks.push(types::ToolContentBlock::Image {
                                source: types::ImageSource {
                                    source_type: types::ImageSourceType::Base64,
                                    media_type: mime,
                                    data: Some(b64),
                                    url: None,
                                    file_id: None,
                                },
                            });
                        }
                    }
                    ToolContent::Blocks(blocks)
                } else {
                    ToolContent::Text(txt)
                };
                dim_messages.push(Arc::new(Message {
                    role: Role::ToolResult,
                    content: MessageContent::Parts(vec![MessagePart::ToolResult {
                        tool_use_id: m.tool_call_id.clone().unwrap_or_default(),
                        content,
                        is_error: None,
                        structured_content: None,
                    }]),
                    response_output: None,
                }));
            }
            "assistant" => {
                let mut parts = Vec::new();
                let txt = m.plain_text();
                if !txt.is_empty() {
                    parts.push(MessagePart::Text {
                        text: txt,
                        provider_metadata: None,
                        start_time: None,
                        end_time: None,
                    });
                }
                for tc in &m.tool_calls {
                    let input: types::JsonObject =
                        serde_json::from_str(&tc.arguments).unwrap_or_default();
                    parts.push(MessagePart::ToolUse {
                        id: tc.id.clone(),
                        name: tc.name.clone(),
                        input,
                        provider_metadata: None,
                        start_time: None,
                    });
                }
                if !parts.is_empty() {
                    dim_messages.push(Arc::new(Message {
                        role: Role::Assistant,
                        content: MessageContent::Parts(parts),
                        response_output: None,
                    }));
                }
            }
            _ => {
                if text_only {
                    dim_messages.push(Arc::new(Message::text(Role::User, m.plain_text())));
                } else {
                    let (txt, raw_parts) = decode_multimodal_content(&m.content);
                    if raw_parts.is_empty() {
                        dim_messages.push(Arc::new(Message::text(Role::User, txt)));
                    } else {
                        let mut parts = Vec::new();
                        if !txt.is_empty() {
                            parts.push(MessagePart::Text {
                                text: txt,
                                provider_metadata: None,
                                start_time: None,
                                end_time: None,
                            });
                        }
                        for p in &raw_parts {
                            match p.get("type").and_then(Value::as_str).unwrap_or("") {
                                "image" | "image_url" => {
                                    if let Some((mime, b64)) = crate::llm::parse_image_part(p) {
                                        parts.push(MessagePart::Image {
                                            source: types::ImageSource {
                                                source_type: types::ImageSourceType::Base64,
                                                media_type: mime,
                                                data: Some(b64),
                                                url: None,
                                                file_id: None,
                                            },
                                        });
                                    }
                                }
                                "document" => {
                                    let name = p
                                        .get("name")
                                        .and_then(Value::as_str)
                                        .unwrap_or("attachment");
                                    if let Some(t) = p.get("text").and_then(Value::as_str)
                                        && !t.is_empty()
                                    {
                                        parts.push(MessagePart::Text {
                                            text: format!("[Attachment: {name}]\n{t}"),
                                            provider_metadata: None,
                                            start_time: None,
                                            end_time: None,
                                        });
                                    }
                                }
                                "text" => {
                                    if let Some(t) = p.get("text").and_then(Value::as_str)
                                        && !t.is_empty()
                                    {
                                        parts.push(MessagePart::Text {
                                            text: t.to_owned(),
                                            provider_metadata: None,
                                            start_time: None,
                                            end_time: None,
                                        });
                                    }
                                }
                                _ => {}
                            }
                        }
                        dim_messages.push(Arc::new(Message {
                            role: Role::User,
                            content: MessageContent::Parts(parts),
                            response_output: None,
                        }));
                    }
                }
            }
        }
    }

    let dim_tools = if tools.is_empty() {
        None
    } else {
        Some(Arc::new(
            tools
                .iter()
                .map(|t| types::ToolDefinition {
                    name: t.name.clone(),
                    description: t.description.clone(),
                    input_schema: serde_json::from_value(t.parameters.clone()).unwrap_or_else(
                        |_| serde_json::from_value(json!({"type":"object"})).unwrap(),
                    ),
                    source: types::ToolSource::Extension,
                    risk: None,
                    metadata: None,
                    file_changes: None,
                })
                .collect::<Vec<_>>(),
        ))
    };

    let caps = providers.resolve_model_capabilities(&provider.id, model_id);
    let portrait = providers.resolve_reasoning_portrait(&provider.id, model_id);
    let supports_reasoning = caps.reasoning || portrait.is_some();
    let reasoning_enabled = if !supports_reasoning
        || params.reasoning_effort.as_deref() == Some("none")
        || params.thinking_budget == Some(0)
    {
        Some(false)
    } else if params.reasoning_effort.is_some() || params.thinking_budget.is_some_and(|b| b != 0) {
        Some(true)
    } else {
        portrait.as_ref().and_then(|p| p.default_enabled)
    };
    let request_policy = providers.resolve_request_policy(
        &provider.id,
        model_id,
        reasoning_enabled,
        None,
        supports_reasoning,
    );
    let supports_audio = providers.supports_audio_input(&provider.id, model_id);
    let model_config = build_model_config(&ModelConfigInput {
        provider_id: &provider.id,
        model_id,
        protocol,
        is_chatgpt: is_chatgpt_provider_record(provider),
        caps: &caps,
        portrait: portrait.as_ref(),
        params,
        request_policy: &request_policy,
    });
    let capability_snapshot = build_capability_snapshot(
        &provider.id,
        model_id,
        &caps,
        params,
        portrait.as_ref(),
        supports_audio,
    );

    let request = Arc::new(ModelRequest {
        provider_id: provider.id.clone(),
        model_id: model_id.to_owned(),
        messages: dim_messages,
        system,
        tools: dim_tools,
        config: Some(model_config),
        capability_snapshot: Some(capability_snapshot),
        metadata: None,
    });

    let mut stream = host
        .0
        .invoke(request, connection, cancel.clone())
        .await
        .map_err(|e| e.to_string())?;

    let mut text = String::new();
    let mut reasoning_text = String::new();
    let mut tool_calls: Vec<ToolCallPayload> = Vec::new();
    let mut usage = TokenUsage::default();
    let mut finish_reason: Option<String> = None;
    let mut first_event_ms: Option<u64> = None;
    let mut first_text_ms: Option<u64> = None;

    while let Some(item) = stream.next().await {
        let chunk = item.map_err(|e| {
            let msg = e.to_string();
            if protocol == ModelProtocol::Anthropic
                && (msg.contains("ended")
                    || msg.contains("incomplete")
                    || msg.contains("terminal")
                    || msg.contains("malformed"))
            {
                format!("{msg} (missing message_stop)")
            } else {
                msg
            }
        })?;
        if first_event_ms.is_none() {
            first_event_ms = Some(started.elapsed().as_millis() as u64);
        }
        match chunk {
            ModelChunk::Text(delta) if !delta.is_empty() => {
                if first_text_ms.is_none() {
                    first_text_ms = Some(started.elapsed().as_millis() as u64);
                }
                text.push_str(&delta);
                on_chunk(LlmStreamChunk::TextDelta(delta));
            }
            ModelChunk::Thinking(delta) if !delta.is_empty() => {
                reasoning_text.push_str(&delta);
                on_chunk(LlmStreamChunk::ReasoningDelta(delta));
            }
            ModelChunk::ToolUse(call) => {
                // Buffer tool calls until terminal MessageStop so truncated streams never publish them.
                tool_calls.push(ToolCallPayload {
                    id: call.id,
                    name: call.name,
                    arguments: json!(call.input).to_string(),
                });
            }
            ModelChunk::Usage(u) => {
                usage.prompt_tokens = u.prompt_tokens as u64;
                usage.completion_tokens = u.completion_tokens as u64;
                usage.total_tokens = u.total_tokens as u64;
                usage.cached_tokens = u.cache_read_tokens.map(|v| v as u64);
                usage.cache_write_tokens = u.cache_write_tokens.map(|v| v as u64);
                on_chunk(LlmStreamChunk::Usage(usage.clone()));
            }
            ModelChunk::MessageStop { reason, .. } => {
                finish_reason = Some(match reason {
                    ModelStopReason::ToolUse => "tool_use".into(),
                    ModelStopReason::MaxTokens => "max_tokens".into(),
                    ModelStopReason::EndTurn | ModelStopReason::StopSequence => "complete".into(),
                });
            }
            _ => {}
        }
    }

    let Some(mut final_reason) = finish_reason else {
        if protocol == ModelProtocol::Anthropic {
            return Err("Provider stream ended without a terminal message_stop event".into());
        }
        return Err("Provider stream ended without a terminal event".into());
    };
    if final_reason == "content_filter" {
        return Err("Provider rejected the response by content filter".into());
    }
    if final_reason == "max_tokens" && !tool_calls.is_empty() {
        return Err("Provider truncated a tool call".into());
    }
    for call in &tool_calls {
        on_chunk(LlmStreamChunk::ToolCall(call.clone()));
    }
    if !tool_calls.is_empty() && final_reason == "complete" {
        final_reason = "tool_use".into();
    }
    on_chunk(LlmStreamChunk::Finish(final_reason.clone()));

    Ok(LlmCompletionResult {
        text,
        reasoning: reasoning_text,
        tool_calls,
        usage,
        finish_reason: final_reason,
        first_event_ms,
        first_text_ms,
        total_ms: started.elapsed().as_millis() as u64,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::post;

    fn sample_provider(id: &str, api_type: &str, base_url: &str, custom: bool) -> ProviderRecord {
        ProviderRecord {
            id: id.into(),
            name: id.into(),
            api_type: api_type.into(),
            api_key: "sk-test".into(),
            base_url: base_url.into(),
            enable: true,
            custom,
            capability_provider_id: None,
            custom_headers: HashMap::new(),
            extra: json!({}),
        }
    }

    #[tokio::test]
    async fn aimux_routes_custom_and_no_proxy_providers_and_embeds_via_aimux() {
        let tmp = tempfile::tempdir().unwrap();
        let (core, _) = crate::tests::make_test_core(tmp.path());
        // Explicit `proxy.mode = "none"` must STILL route via dim-agent-aimux (not desktop fallback).
        core.handle_route("config.setProxyMode", &json!({"mode": "none"}), 1)
            .await
            .unwrap();
        assert_eq!(core.providers.proxy_settings().mode, "none");

        let custom_compat = sample_provider(
            "custom-gw",
            "openai-compatible",
            "https://gw.example.com/v1",
            true,
        );
        assert!(can_route_via_aimux(&custom_compat, "my-model"));
        let conn = connection_for_provider(
            &core.providers,
            &custom_compat,
            "my-model",
            "sk-test".into(),
        )
        .unwrap();
        match conn {
            ModelConnection::Http(http) => {
                assert_eq!(http.protocol, ModelProtocol::OpenaiCompatible);
                assert!(
                    http.preset.is_none(),
                    "must not fall back to DESKTOP_PRESET"
                );
                assert!(http.network.proxy.is_none());
            }
            _ => panic!("expected Http connection for custom openai-compatible provider"),
        }

        let custom_anthropic = sample_provider(
            "my-claude",
            "anthropic",
            "https://claude-gw.example.com",
            true,
        );
        assert!(can_route_via_aimux(&custom_anthropic, "claude-sonnet-4"));
        let ModelConnection::Http(http) = connection_for_provider(
            &core.providers,
            &custom_anthropic,
            "claude-sonnet-4",
            "sk-ant".into(),
        )
        .unwrap() else {
            panic!("expected Http");
        };
        assert_eq!(http.protocol, ModelProtocol::Anthropic);
        assert!(http.preset.is_none());

        let custom_gemini = sample_provider(
            "my-gemini",
            "gemini",
            "https://generativelanguage.googleapis.com/v1beta",
            true,
        );
        assert!(can_route_via_aimux(&custom_gemini, "gemini-2.5-pro"));
        let ModelConnection::Http(http) = connection_for_provider(
            &core.providers,
            &custom_gemini,
            "gemini-2.5-pro",
            "gm-key".into(),
        )
        .unwrap() else {
            panic!("expected Http");
        };
        assert_eq!(http.protocol, ModelProtocol::Gemini);
        assert!(http.preset.is_none());

        let jev_provider = sample_provider(
            "typesafe",
            "jev",
            "https://api.typesafe.ai/v1/systemone",
            false,
        );
        assert!(can_route_via_aimux(&jev_provider, "jev-latest"));
        let ModelConnection::Http(http) = connection_for_provider(
            &core.providers,
            &jev_provider,
            "jev-latest",
            "jev-key".into(),
        )
        .unwrap() else {
            panic!("expected Http");
        };
        assert_eq!(http.protocol, ModelProtocol::Jev);
        assert!(http.preset.is_none());

        // Non-Aimux fallbacks stay on DESKTOP_PRESET
        let azure = sample_provider(
            "azure-openai",
            "azure-openai",
            "https://az.example.com",
            false,
        );
        assert!(!can_route_via_aimux(&azure, "gpt-4o"));
        let native_ollama = sample_provider("ollama", "ollama", "http://127.0.0.1:11434", false);
        assert!(!can_route_via_aimux(&native_ollama, "llama3"));
        let v1_ollama = sample_provider("ollama", "ollama", "http://127.0.0.1:11434/v1", false);
        assert!(can_route_via_aimux(&v1_ollama, "llama3"));

        // Live Aimux embeddings against a loopback OpenAI-compatible server with out-of-order indices
        let app = axum::Router::new().route(
            "/v1/embeddings",
            post(|body: String| async move {
                let parsed: Value = serde_json::from_str(&body).unwrap();
                assert_eq!(parsed["model"], "text-embedding-3-small");
                axum::Json(json!({
                    "object": "list",
                    "data": [
                        { "object": "embedding", "index": 1, "embedding": [2.0, 2.5] },
                        { "object": "embedding", "index": 0, "embedding": [1.0, 1.5] }
                    ],
                    "model": "text-embedding-3-small",
                    "usage": { "prompt_tokens": 4, "total_tokens": 4 }
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let embed_prov = sample_provider(
            "custom-embed",
            "openai-compatible",
            &format!("http://127.0.0.1:{port}/v1"),
            true,
        );
        let vectors = embed_with_aimux(
            &core.providers,
            &embed_prov,
            "sk-embed",
            "text-embedding-3-small",
            &["first".into(), "second".into()],
            None,
        )
        .await
        .unwrap()
        .expect("custom openai-compatible provider must embed via Aimux");
        assert_eq!(vectors, vec![vec![1.0_f32, 1.5], vec![2.0_f32, 2.5]]);
        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn protocol_aware_reasoning_mapping_handles_all_protocols_timeout_and_fallbacks() {
        let tmp = tempfile::tempdir().unwrap();
        let (core, _) = crate::tests::make_test_core(tmp.path());

        // 1. Anthropic adaptive model (Claude Opus 4.7): sets thinking=adaptive + effort, strips temp/topP,
        //    and puts real model caps.max_tokens (not stale session max_tokens) in capability_snapshot.
        let mut caps_anth = core
            .providers
            .resolve_model_capabilities("anthropic", "claude-opus-4-7");
        caps_anth.max_tokens = 16_384;
        let params_anth = EffectiveGenerationParams {
            temperature: Some(0.6),
            top_p: Some(0.9),
            max_tokens: 65_536, // stale higher session value
            context_length: 200_000,
            thinking_budget: None,
            reasoning_effort: Some("high".into()),
            reasoning_visibility: Some("summarized".into()),
            verbosity: None,
            timeout_ms: Some(45_000),
        };
        let sel_anth = selection_for_provider(
            &core.providers,
            "anthropic",
            "claude-opus-4-7",
            &caps_anth,
            &params_anth,
        );
        let snap_anth = sel_anth.capability_snapshot.as_ref().unwrap();
        assert_eq!(snap_anth.capabilities.max_output_tokens, 16_384);
        assert!(snap_anth.reasoning.is_some());
        let cfg_anth = sel_anth.config.as_ref().unwrap();
        assert_eq!(cfg_anth.temperature, None);
        assert_eq!(cfg_anth.top_p, None);
        assert_eq!(
            cfg_anth
                .provider_options
                .as_ref()
                .and_then(|o| o.anthropic.as_ref())
                .and_then(|a| a.thinking.as_ref())
                .and_then(|t| t.thinking_type),
            Some(types::AnthropicThinkingType::Adaptive)
        );
        assert_eq!(
            cfg_anth
                .reasoning
                .as_ref()
                .and_then(|r| r.effort.as_deref()),
            Some("high")
        );
        assert_eq!(
            sel_anth
                .metadata
                .as_ref()
                .and_then(|m| m.extensions.get(DEEPCHAT_TIMEOUT_MS_EXT))
                .and_then(Value::as_u64),
            Some(45_000)
        );

        // 2. Anthropic budget model (Claude Haiku 4.5): budget -> config.reasoning.budget_tokens
        //    (so dim-agent-aimux deducts budget from max_output_tokens), no effort, temp/topP omitted;
        //    effort="none" -> Disabled (keeps temperature, drops topP because Anthropic rejects both).
        let caps_haiku = core
            .providers
            .resolve_model_capabilities("anthropic", "claude-haiku-4-5");
        let params_haiku_on = EffectiveGenerationParams {
            temperature: Some(0.6),
            top_p: Some(0.95),
            max_tokens: 8192,
            context_length: 200_000,
            thinking_budget: Some(4096),
            reasoning_effort: Some("high".into()),
            reasoning_visibility: None,
            verbosity: None,
            timeout_ms: None,
        };
        let sel_haiku_on = selection_for_provider(
            &core.providers,
            "anthropic",
            "claude-haiku-4-5",
            &caps_haiku,
            &params_haiku_on,
        );
        let cfg_haiku_on = sel_haiku_on.config.as_ref().unwrap();
        assert_eq!(cfg_haiku_on.temperature, None);
        assert_eq!(cfg_haiku_on.top_p, None);
        assert!(cfg_haiku_on.provider_options.is_none());
        let haiku_reasoning = cfg_haiku_on.reasoning.as_ref().unwrap();
        assert_eq!(haiku_reasoning.effort, None);
        assert_eq!(haiku_reasoning.budget_tokens, Some(4096.0));

        let mut params_haiku_off = params_haiku_on.clone();
        params_haiku_off.reasoning_effort = Some("none".into());
        params_haiku_off.thinking_budget = Some(0);
        let sel_haiku_off = selection_for_provider(
            &core.providers,
            "anthropic",
            "claude-haiku-4-5",
            &caps_haiku,
            &params_haiku_off,
        );
        let cfg_haiku_off = sel_haiku_off.config.as_ref().unwrap();
        assert_eq!(cfg_haiku_off.temperature, Some(0.6));
        assert_eq!(cfg_haiku_off.top_p, None);
        assert_eq!(
            cfg_haiku_off
                .provider_options
                .as_ref()
                .and_then(|o| o.anthropic.as_ref())
                .and_then(|a| a.thinking.as_ref())
                .and_then(|t| t.thinking_type),
            Some(types::AnthropicThinkingType::Disabled)
        );

        // 3. Bedrock: NEVER sets config.reasoning.effort or provider_options; maps budget or effort->budget, omits on "none".
        let caps_bedrock = ModelCapabilities {
            reasoning: true,
            max_tokens: 16_384,
            ..Default::default()
        };
        let params_bedrock_effort = EffectiveGenerationParams {
            temperature: Some(0.6),
            top_p: None,
            max_tokens: 16_384,
            context_length: 200_000,
            thinking_budget: None,
            reasoning_effort: Some("high".into()),
            reasoning_visibility: None,
            verbosity: None,
            timeout_ms: None,
        };
        let sel_br = selection_for_provider(
            &core.providers,
            "aws-bedrock",
            "anthropic.claude-3-7-sonnet",
            &caps_bedrock,
            &params_bedrock_effort,
        );
        let cfg_br = sel_br.config.as_ref().unwrap();
        assert!(cfg_br.provider_options.is_none());
        assert_eq!(
            cfg_br.reasoning.as_ref().and_then(|r| r.effort.as_deref()),
            None
        );
        assert!(
            cfg_br
                .reasoning
                .as_ref()
                .and_then(|r| r.budget_tokens)
                .is_some_and(|b| b >= 1024.0)
        );

        let mut params_br_off = params_bedrock_effort.clone();
        params_br_off.reasoning_effort = Some("none".into());
        let sel_br_off = selection_for_provider(
            &core.providers,
            "aws-bedrock",
            "anthropic.claude-3-7-sonnet",
            &caps_bedrock,
            &params_br_off,
        );
        assert!(sel_br_off.config.as_ref().unwrap().reasoning.is_none());

        // 4. Gemini level mode (gemini-3-pro-image): effort ONLY, no budget_tokens, include_thoughts mapped.
        let caps_g3 = core
            .providers
            .resolve_model_capabilities("google", "gemini-3-pro-image");
        let params_g3 = EffectiveGenerationParams {
            temperature: Some(0.6),
            top_p: None,
            max_tokens: 8192,
            context_length: 1_000_000,
            thinking_budget: Some(4096),
            reasoning_effort: Some("high".into()),
            reasoning_visibility: Some("summary".into()),
            verbosity: None,
            timeout_ms: None,
        };
        let sel_g3 = selection_for_provider(
            &core.providers,
            "google",
            "gemini-3-pro-image",
            &caps_g3,
            &params_g3,
        );
        let r_g3 = sel_g3.config.as_ref().unwrap().reasoning.as_ref().unwrap();
        assert_eq!(r_g3.effort.as_deref(), Some("high"));
        assert_eq!(r_g3.budget_tokens, None);
        assert_eq!(r_g3.include_thoughts, Some(true));
        assert_eq!(
            sel_g3
                .capability_snapshot
                .as_ref()
                .and_then(|s| s.reasoning.as_ref())
                .and_then(|r| r.mode.as_deref()),
            Some("level")
        );

        // 5. Gemini budget mode (gemini-2.5-flash-lite): preserves -1 and 0, never combines effort+budget.
        let caps_g25 = core
            .providers
            .resolve_model_capabilities("google", "gemini-2.5-flash-lite");
        for (budget, effort, expected_budget) in [
            (Some(-1), Some("high"), Some(-1.0)),
            (Some(0), None, Some(0.0)),
            (None, Some("none"), Some(0.0)),
            (Some(4096), Some("high"), Some(4096.0)),
        ] {
            let p = EffectiveGenerationParams {
                temperature: Some(0.6),
                top_p: None,
                max_tokens: 8192,
                context_length: 1_000_000,
                thinking_budget: budget,
                reasoning_effort: effort.map(String::from),
                reasoning_visibility: Some("hidden".into()),
                verbosity: None,
                timeout_ms: None,
            };
            let sel = selection_for_provider(
                &core.providers,
                "google",
                "gemini-2.5-flash-lite",
                &caps_g25,
                &p,
            );
            let r = sel.config.as_ref().unwrap().reasoning.as_ref().unwrap();
            assert_eq!(r.effort, None, "budget-mode Gemini must never send effort");
            assert_eq!(r.budget_tokens, expected_budget);
            assert_eq!(r.include_thoughts, Some(false));
        }

        // 6. OpenAI Responses & Chat: NEVER sets budget_tokens; Responses maps reasoning_visibility -> summary.
        let caps_oai = core
            .providers
            .resolve_model_capabilities("openai", "gpt-5.6");
        let params_oai = EffectiveGenerationParams {
            temperature: Some(0.6),
            top_p: None,
            max_tokens: 16_384,
            context_length: 200_000,
            thinking_budget: Some(8192),
            reasoning_effort: Some("max".into()),
            reasoning_visibility: Some("full".into()),
            verbosity: None,
            timeout_ms: None,
        };
        let cfg_resp = build_model_config(&ModelConfigInput {
            provider_id: "openai",
            model_id: "gpt-5.6",
            protocol: ModelProtocol::OpenaiResponses,
            is_chatgpt: false,
            caps: &caps_oai,
            portrait: core
                .providers
                .resolve_reasoning_portrait("openai", "gpt-5.6")
                .as_ref(),
            params: &params_oai,
            request_policy: &ModelRequestPolicy::passthrough(),
        });
        let r_resp = cfg_resp.reasoning.as_ref().unwrap();
        assert_eq!(r_resp.effort.as_deref(), Some("max"));
        assert_eq!(r_resp.budget_tokens, None);
        assert_eq!(r_resp.summary, Some(types::SummaryStyle::Detailed));

        // 7. OpenAI-compatible Qwen enable_thinking & Zhipu thinking.type
        let caps_qwen = ModelCapabilities {
            reasoning: true,
            ..Default::default()
        };
        let cfg_qwen_off = build_model_config(&ModelConfigInput {
            provider_id: "dashscope",
            model_id: "qwen3-32b",
            protocol: ModelProtocol::OpenaiCompatible,
            is_chatgpt: false,
            caps: &caps_qwen,
            portrait: None,
            params: &EffectiveGenerationParams {
                temperature: Some(0.6),
                top_p: None,
                max_tokens: 8192,
                context_length: 32_768,
                thinking_budget: None,
                reasoning_effort: Some("none".into()),
                reasoning_visibility: None,
                verbosity: None,
                timeout_ms: None,
            },
            request_policy: &ModelRequestPolicy::passthrough(),
        });
        assert!(cfg_qwen_off.reasoning.is_none());
        assert_eq!(
            cfg_qwen_off
                .provider_options
                .as_ref()
                .and_then(|o| o.openai_compatible.as_ref())
                .and_then(|c| c.enable_thinking),
            Some(false)
        );

        // 8. ChatGPT OAuth preset + parameter stripping + timeout propagation + DeepSeek Responses route
        let chatgpt = sample_provider("chatgpt", "chatgpt", "https://api.openai.com/v1", false);
        let ModelConnection::Http(cg_http) = connection_for_provider_with_timeout(
            &core.providers,
            &chatgpt,
            "gpt-5.6",
            "tok".into(),
            Some(42_000),
        )
        .unwrap() else {
            panic!("expected Http for chatgpt");
        };
        assert_eq!(cg_http.protocol, ModelProtocol::OpenaiResponses);
        assert_eq!(cg_http.preset.as_deref(), Some("openai-chatgpt"));
        assert_eq!(cg_http.network.timeout_ms, Some(42_000));
        let sel_cg = selection_for_provider(
            &core.providers,
            "chatgpt",
            "gpt-5.6",
            &caps_oai,
            &params_oai,
        );
        let cfg_cg = sel_cg.config.as_ref().unwrap();
        assert_eq!(cfg_cg.temperature, None);
        assert_eq!(cfg_cg.top_p, None);
        assert_eq!(cfg_cg.max_tokens, None);

        let ds = sample_provider("deepseek", "deepseek", "https://api.deepseek.com/v1", false);
        assert!(is_official_deepseek_responses_route(&ds, "deepseek-flash"));
        let ModelConnection::Http(ds_http) =
            connection_for_provider(&core.providers, &ds, "deepseek-flash", "ds-key".into())
                .unwrap()
        else {
            panic!("expected Http for deepseek-flash");
        };
        assert_eq!(ds_http.protocol, ModelProtocol::OpenaiResponses);
        assert_eq!(ds_http.base_url, "https://api.deepseek.com");
        assert!(
            sel_g3
                .capability_snapshot
                .as_ref()
                .unwrap()
                .capabilities
                .provider_web_search
                == caps_g3.enable_search
        );

        // 9. llm.rs fallback request bodies: Ollama think, Azure reasoning/topP/max_completion_tokens, Vertex system/temp/topP/thinkingConfig
        let sample_msgs = vec![
            ChatMessageInput {
                role: "system".into(),
                content: "Be concise".into(),
                tool_call_id: None,
                tool_calls: vec![],
            },
            ChatMessageInput {
                role: "user".into(),
                content: "Hi".into(),
                tool_call_id: None,
                tool_calls: vec![],
            },
        ];
        let ollama_on =
            crate::llm::build_ollama_chat_body("qwen3:8b", &sample_msgs, &[], &params_oai);
        assert_eq!(ollama_on["think"], json!(true));
        let mut params_off = params_oai.clone();
        params_off.reasoning_effort = Some("none".into());
        let ollama_off =
            crate::llm::build_ollama_chat_body("qwen3:8b", &sample_msgs, &[], &params_off);
        assert_eq!(ollama_off["think"], json!(false));

        let mut azure_params = params_oai.clone();
        azure_params.top_p = Some(0.8);
        let azure_reasoning =
            crate::llm::build_azure_openai_chat_body("o3-mini", &sample_msgs, &[], &azure_params);
        assert_eq!(azure_reasoning["max_completion_tokens"], json!(16_384));
        assert!(azure_reasoning.get("max_tokens").is_none());
        assert!(azure_reasoning.get("temperature").is_none());
        assert!(azure_reasoning.get("top_p").is_none());
        assert_eq!(azure_reasoning["reasoning_effort"], json!("max"));
        let mut azure_non_reasoning_params = azure_params.clone();
        azure_non_reasoning_params.reasoning_effort = None;
        let azure_chat = crate::llm::build_azure_openai_chat_body(
            "gpt-4o",
            &sample_msgs,
            &[],
            &azure_non_reasoning_params,
        );
        assert_eq!(azure_chat["temperature"], json!(0.6));
        assert_eq!(azure_chat["top_p"], json!(0.8));

        let g25_portrait = core
            .providers
            .resolve_reasoning_portrait("google", "gemini-2.5-flash-lite");
        let mut vtx_params = params_oai.clone();
        vtx_params.top_p = Some(0.9);
        vtx_params.thinking_budget = Some(-1);
        let vertex_body = crate::llm::build_vertex_generate_body(
            &sample_msgs,
            &vtx_params,
            g25_portrait.as_ref(),
        );
        assert_eq!(
            vertex_body["systemInstruction"]["parts"][0]["text"],
            json!("Be concise")
        );
        assert_eq!(vertex_body["generationConfig"]["temperature"], json!(0.6));
        assert_eq!(vertex_body["generationConfig"]["topP"], json!(0.9));
        assert_eq!(
            vertex_body["generationConfig"]["thinkingConfig"]["thinkingBudget"],
            json!(-1)
        );
        assert_eq!(
            vertex_body["generationConfig"]["thinkingConfig"]["includeThoughts"],
            json!(true)
        );
        assert!(
            vertex_body["generationConfig"]["thinkingConfig"]
                .get("thinkingLevel")
                .is_none()
        );

        let g25_pro_portrait = core
            .providers
            .resolve_reasoning_portrait("google", "gemini-2.5-pro");
        let mut vtx_pro_off = vtx_params.clone();
        vtx_pro_off.thinking_budget = Some(0);
        vtx_pro_off.reasoning_effort = Some("none".into());
        let vertex_pro_body = crate::llm::build_vertex_generate_body(
            &sample_msgs,
            &vtx_pro_off,
            g25_pro_portrait.as_ref(),
        );
        assert_ne!(
            vertex_pro_body
                .pointer("/generationConfig/thinkingConfig/thinkingBudget")
                .and_then(Value::as_i64),
            Some(0),
            "gemini-2.5-pro must not emit thinkingBudget: 0"
        );

        core.shutdown_async().await;
    }

    #[tokio::test]
    async fn aimux_wire_zero_unsupported_warnings_across_protocols() {
        use axum::http::{HeaderValue, header};
        use axum::response::IntoResponse;
        use std::sync::Mutex;

        let tmp = tempfile::tempdir().unwrap();
        let (core, _) = crate::tests::make_test_core(tmp.path());
        let host = standalone_aimux_host().await.unwrap();
        let captured: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));

        let cap_anth = Arc::clone(&captured);
        let cap_resp = Arc::clone(&captured);
        let cap_chat = Arc::clone(&captured);
        let cap_gem = Arc::clone(&captured);
        let cap_bed = Arc::clone(&captured);

        let app = axum::Router::new()
            .route(
                "/v1/messages",
                post(move |body: String| {
                    let cap = Arc::clone(&cap_anth);
                    async move {
                        let parsed: Value = serde_json::from_str(&body).unwrap();
                        cap.lock().unwrap().push(("anthropic".into(), parsed));
                        let sse = concat!(
                            "event: message_start\n",
                            "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"claude\",\"stop_reason\":null,\"stop_sequence\":null,\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}}\n\n",
                            "event: content_block_start\n",
                            "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                            "event: content_block_delta\n",
                            "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n",
                            "event: content_block_stop\n",
                            "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                            "event: message_delta\n",
                            "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":2}}\n\n",
                            "event: message_stop\n",
                            "data: {\"type\":\"message_stop\"}\n\n"
                        );
                        ([(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"))], sse)
                            .into_response()
                    }
                }),
            )
            .route(
                "/v1/responses",
                post(move |body: String| {
                    let cap = Arc::clone(&cap_resp);
                    async move {
                        let parsed: Value = serde_json::from_str(&body).unwrap();
                        cap.lock().unwrap().push(("responses".into(), parsed));
                        let sse = concat!(
                            "data: {\"type\":\"response.output_item.added\",\"output_index\":0,\"item\":{\"type\":\"message\",\"id\":\"i1\",\"role\":\"assistant\",\"status\":\"in_progress\",\"content\":[]}}\n\n",
                            "data: {\"type\":\"response.output_text.delta\",\"delta\":\"ok\",\"item_id\":\"i1\",\"output_index\":0,\"content_index\":0}\n\n",
                            "data: {\"type\":\"response.output_item.done\",\"output_index\":0,\"item\":{\"type\":\"message\",\"id\":\"i1\",\"role\":\"assistant\",\"status\":\"completed\",\"content\":[{\"type\":\"output_text\",\"text\":\"ok\"}]}}\n\n",
                            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":1,\"output_tokens\":1,\"total_tokens\":2}}}\n\n"
                        );
                        ([(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"))], sse)
                            .into_response()
                    }
                }),
            )
            .route(
                "/v1/chat/completions",
                post(move |body: String| {
                    let cap = Arc::clone(&cap_chat);
                    async move {
                        let parsed: Value = serde_json::from_str(&body).unwrap();
                        cap.lock().unwrap().push(("chat".into(), parsed));
                        let sse = concat!(
                            "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"ok\"},\"finish_reason\":null}]}\n\n",
                            "data: {\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                            "data: [DONE]\n\n"
                        );
                        ([(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"))], sse)
                            .into_response()
                    }
                }),
            )
            .route(
                "/v1beta/models/{model_action}",
                post(move |body: String| {
                    let cap = Arc::clone(&cap_gem);
                    async move {
                        let parsed: Value = serde_json::from_str(&body).unwrap();
                        cap.lock().unwrap().push(("gemini".into(), parsed));
                        let sse = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"ok\"}],\"role\":\"model\"},\"finishReason\":\"STOP\",\"index\":0}],\"usageMetadata\":{\"promptTokenCount\":1,\"candidatesTokenCount\":1,\"totalTokenCount\":2}}\n\n";
                        ([(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"))], sse)
                            .into_response()
                    }
                }),
            )
            .route(
                "/model/{model_id}/converse-stream",
                post(move |body: String| {
                    let cap = Arc::clone(&cap_bed);
                    async move {
                        let parsed: Value = serde_json::from_str(&body).unwrap();
                        cap.lock().unwrap().push(("bedrock".into(), parsed));
                        let bytes = aimux_providers::bedrock::event_stream_decoder::encode_messages(&[
                            (
                                "event",
                                "contentBlockDelta",
                                "{\"contentBlockIndex\":0,\"delta\":{\"text\":\"ok\"}}",
                            ),
                            ("event", "contentBlockStop", "{\"contentBlockIndex\":0}"),
                            ("event", "messageStop", "{\"stopReason\":\"end_turn\"}"),
                            (
                                "event",
                                "metadata",
                                "{\"usage\":{\"inputTokens\":1,\"outputTokens\":1,\"totalTokens\":2}}",
                            ),
                        ]);
                        (
                            [(
                                header::CONTENT_TYPE,
                                HeaderValue::from_static("application/vnd.amazon.eventstream"),
                            )],
                            bytes,
                        )
                            .into_response()
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let msgs = vec![ChatMessageInput {
            role: "user".into(),
            content: "hello".into(),
            tool_call_id: None,
            tool_calls: vec![],
        }];

        let take_last = |expected_tag: &str| -> Value {
            let guard = captured.lock().unwrap();
            let (tag, body) = guard.last().expect("expected captured HTTP request");
            assert_eq!(tag, expected_tag);
            body.clone()
        };

        // 1. Anthropic claude-haiku-4-5 budget=4096 at max_tokens=64000:
        //    must succeed with ZERO Warning::Unsupported("maxOutputTokens") and wire max_tokens <= 64000.
        let anth_prov = sample_provider(
            "anthropic",
            "anthropic",
            &format!("http://127.0.0.1:{port}/v1"),
            false,
        );
        let p_haiku_on = EffectiveGenerationParams {
            temperature: Some(0.6),
            top_p: Some(0.95),
            max_tokens: 64_000,
            context_length: 200_000,
            thinking_budget: Some(4096),
            reasoning_effort: None,
            reasoning_visibility: None,
            verbosity: None,
            timeout_ms: Some(15_000),
        };
        let res = stream_via_aimux(
            &core.providers,
            Some(Arc::clone(&host)),
            &anth_prov,
            "sk-ant".into(),
            "claude-haiku-4-5",
            &msgs,
            &[],
            &p_haiku_on,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .expect("Anthropic haiku-4-5 with max_tokens=64000 + budget=4096 must not fail");
        assert_eq!(res.text, "ok");
        let body = take_last("anthropic");
        assert!(
            body["max_tokens"].as_u64().unwrap() <= 64_000,
            "wire max_tokens must stay within 64000: {body}"
        );
        assert_eq!(body["thinking"]["type"], json!("enabled"));
        assert_eq!(body["thinking"]["budget_tokens"], json!(4096));
        assert!(body.get("temperature").is_none(), "{body}");
        assert!(body.get("top_p").is_none(), "{body}");

        // 2. Anthropic claude-opus-4-5 (mixed mode, effort-only): must send enabled+budget_tokens (NOT adaptive).
        let p_opus45 = EffectiveGenerationParams {
            temperature: Some(0.6),
            top_p: Some(0.9),
            max_tokens: 2048,
            context_length: 200_000,
            thinking_budget: None,
            reasoning_effort: Some("high".into()),
            reasoning_visibility: None,
            verbosity: None,
            timeout_ms: Some(15_000),
        };
        stream_via_aimux(
            &core.providers,
            Some(Arc::clone(&host)),
            &anth_prov,
            "sk-ant".into(),
            "claude-opus-4-5",
            &msgs,
            &[],
            &p_opus45,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .expect("Anthropic opus-4-5 effort-only must not emit adaptive warning");
        let body = take_last("anthropic");
        assert_eq!(body["thinking"]["type"], json!("enabled"), "{body}");
        assert!(
            body["thinking"]["budget_tokens"]
                .as_u64()
                .is_some_and(|b| b >= 1024),
            "{body}"
        );
        assert_eq!(body["max_tokens"], 2048, "{body}");

        // 3. Anthropic claude-haiku-4-5 thinking OFF with temp=1.8 & top_p=0.95:
        //    must clamp temp to 1.0 and drop top_p so zero Warning::Unsupported fires.
        let p_haiku_off = EffectiveGenerationParams {
            temperature: Some(1.8),
            top_p: Some(0.95),
            max_tokens: 8192,
            context_length: 200_000,
            thinking_budget: Some(0),
            reasoning_effort: Some("none".into()),
            reasoning_visibility: None,
            verbosity: None,
            timeout_ms: Some(15_000),
        };
        stream_via_aimux(
            &core.providers,
            Some(Arc::clone(&host)),
            &anth_prov,
            "sk-ant".into(),
            "claude-haiku-4-5",
            &msgs,
            &[],
            &p_haiku_off,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .expect("Anthropic haiku-4-5 thinking off with temp=1.8 must clamp and drop top_p");
        let body = take_last("anthropic");
        assert_eq!(body["temperature"], json!(1.0), "{body}");
        assert!(body.get("top_p").is_none(), "{body}");
        assert_eq!(body["thinking"]["type"], json!("disabled"), "{body}");

        // 4. Anthropic claude-opus-4-7 thinking OFF with temp=0.8 & top_p=0.9:
        //    must omit BOTH temp & top_p because opus-4-7 rejects sampling params even when thinking is off.
        let p_opus47_off = EffectiveGenerationParams {
            temperature: Some(0.8),
            top_p: Some(0.9),
            max_tokens: 16_384,
            context_length: 1_000_000,
            thinking_budget: None,
            reasoning_effort: Some("none".into()),
            reasoning_visibility: None,
            verbosity: None,
            timeout_ms: Some(15_000),
        };
        stream_via_aimux(
            &core.providers,
            Some(Arc::clone(&host)),
            &anth_prov,
            "sk-ant".into(),
            "claude-opus-4-7",
            &msgs,
            &[],
            &p_opus47_off,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .expect("Anthropic opus-4-7 thinking off must omit sampling params");
        let body = take_last("anthropic");
        assert!(body.get("temperature").is_none(), "{body}");
        assert!(body.get("top_p").is_none(), "{body}");

        // 5. OpenAI Responses gpt-5.6 (non-ChatGPT): effort="high" omits temp/topP;
        //    effort="none" keeps temp/topP; gpt-6.3-astra guards "minimal" -> "low".
        let oai_prov = sample_provider(
            "openai",
            "openai-responses",
            &format!("http://127.0.0.1:{port}/v1"),
            false,
        );
        let p_gpt56_high = EffectiveGenerationParams {
            temperature: Some(0.6),
            top_p: Some(0.9),
            max_tokens: 16_384,
            context_length: 200_000,
            thinking_budget: None,
            reasoning_effort: Some("high".into()),
            reasoning_visibility: Some("summary".into()),
            verbosity: None,
            timeout_ms: Some(15_000),
        };
        stream_via_aimux(
            &core.providers,
            Some(Arc::clone(&host)),
            &oai_prov,
            "sk-oai".into(),
            "gpt-5.6",
            &msgs,
            &[],
            &p_gpt56_high,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .expect("OpenAI Responses gpt-5.6 effort=high must omit temp/topP");
        let body = take_last("responses");
        assert_eq!(body["reasoning"]["effort"], json!("high"), "{body}");
        assert!(body.get("temperature").is_none(), "{body}");
        assert!(body.get("top_p").is_none(), "{body}");

        let mut p_gpt56_none = p_gpt56_high.clone();
        p_gpt56_none.reasoning_effort = Some("none".into());
        p_gpt56_none.reasoning_visibility = None;
        stream_via_aimux(
            &core.providers,
            Some(Arc::clone(&host)),
            &oai_prov,
            "sk-oai".into(),
            "gpt-5.6",
            &msgs,
            &[],
            &p_gpt56_none,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .expect("OpenAI Responses gpt-5.6 effort=none must allow temp/topP");
        let body = take_last("responses");
        assert_eq!(body["reasoning"]["effort"], json!("none"), "{body}");
        assert_eq!(body["temperature"], json!(0.6), "{body}");
        assert_eq!(body["top_p"], json!(0.9), "{body}");

        let mut p_gpt6_min = p_gpt56_high.clone();
        p_gpt6_min.reasoning_effort = Some("minimal".into());
        stream_via_aimux(
            &core.providers,
            Some(Arc::clone(&host)),
            &oai_prov,
            "sk-oai".into(),
            "gpt-6.3-astra",
            &msgs,
            &[],
            &p_gpt6_min,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .expect("OpenAI Responses gpt-6.3-astra must guard minimal effort");
        let body = take_last("responses");
        assert_eq!(body["reasoning"]["effort"], json!("low"), "{body}");
        assert!(body.get("temperature").is_none(), "{body}");

        // 6. Bedrock Converse: temp clamped to 1.0 when thinking off, omitted when thinking on or on opus-4-7.
        let br_prov = sample_provider(
            "aws-bedrock",
            "aws-bedrock",
            &format!("http://127.0.0.1:{port}"),
            false,
        );
        let p_br_off = EffectiveGenerationParams {
            temperature: Some(1.8),
            top_p: None,
            max_tokens: 8192,
            context_length: 200_000,
            thinking_budget: None,
            reasoning_effort: Some("none".into()),
            reasoning_visibility: None,
            verbosity: None,
            timeout_ms: Some(15_000),
        };
        stream_via_aimux(
            &core.providers,
            Some(Arc::clone(&host)),
            &br_prov,
            "br-bearer-tok".into(),
            "anthropic.claude-sonnet-4-5-20250929-v1:0",
            &msgs,
            &[],
            &p_br_off,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .expect("Bedrock claude-sonnet-4-5 thinking off with temp=1.8 must clamp to 1.0");
        let body = take_last("bedrock");
        assert_eq!(body["inferenceConfig"]["temperature"], json!(1.0), "{body}");

        let p_br_on = EffectiveGenerationParams {
            temperature: Some(0.6),
            top_p: Some(0.9),
            max_tokens: 16_384,
            context_length: 200_000,
            thinking_budget: None,
            reasoning_effort: Some("high".into()),
            reasoning_visibility: None,
            verbosity: None,
            timeout_ms: Some(15_000),
        };
        stream_via_aimux(
            &core.providers,
            Some(Arc::clone(&host)),
            &br_prov,
            "br-bearer-tok".into(),
            "anthropic.claude-sonnet-4-5-20250929-v1:0",
            &msgs,
            &[],
            &p_br_on,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .expect("Bedrock claude-sonnet-4-5 thinking on must omit sampling and set budget");
        let body = take_last("bedrock");
        assert_eq!(
            body["additionalModelRequestFields"]["thinking"]["type"],
            json!("enabled"),
            "{body}"
        );
        assert!(
            body["additionalModelRequestFields"]["thinking"]["budget_tokens"]
                .as_u64()
                .is_some_and(|b| b >= 1024),
            "{body}"
        );
        assert!(
            body["inferenceConfig"].get("temperature").is_none(),
            "{body}"
        );
        assert!(body["inferenceConfig"].get("topP").is_none(), "{body}");

        let p_br_opus47 = EffectiveGenerationParams {
            temperature: Some(0.6),
            top_p: Some(0.9),
            max_tokens: 16_384,
            context_length: 200_000,
            thinking_budget: None,
            reasoning_effort: Some("none".into()),
            reasoning_visibility: None,
            verbosity: None,
            timeout_ms: Some(15_000),
        };
        stream_via_aimux(
            &core.providers,
            Some(Arc::clone(&host)),
            &br_prov,
            "br-bearer-tok".into(),
            "anthropic.claude-opus-4-7",
            &msgs,
            &[],
            &p_br_opus47,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .expect("Bedrock claude-opus-4-7 thinking off must omit sampling params");
        let body = take_last("bedrock");
        assert!(
            body["inferenceConfig"].get("temperature").is_none(),
            "{body}"
        );
        assert!(body["inferenceConfig"].get("topP").is_none(), "{body}");

        // 7. Gemini gemini-2.5-pro (cannot disable thinking) vs gemini-2.5-flash (can disable).
        let gem_prov = sample_provider(
            "google",
            "gemini",
            &format!("http://127.0.0.1:{port}/v1beta"),
            false,
        );
        let p_gem_off = EffectiveGenerationParams {
            temperature: Some(0.6),
            top_p: None,
            max_tokens: 8192,
            context_length: 1_000_000,
            thinking_budget: Some(0),
            reasoning_effort: Some("none".into()),
            reasoning_visibility: None,
            verbosity: None,
            timeout_ms: Some(15_000),
        };
        stream_via_aimux(
            &core.providers,
            Some(Arc::clone(&host)),
            &gem_prov,
            "gm-key".into(),
            "gemini-2.5-pro",
            &msgs,
            &[],
            &p_gem_off,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .expect("Gemini 2.5 Pro must succeed without sending thinkingBudget: 0");
        let body = take_last("gemini");
        assert_ne!(
            body.pointer("/generationConfig/thinkingConfig/thinkingBudget")
                .and_then(Value::as_i64),
            Some(0),
            "gemini-2.5-pro wire body must never send thinkingBudget=0: {body}"
        );

        stream_via_aimux(
            &core.providers,
            Some(Arc::clone(&host)),
            &gem_prov,
            "gm-key".into(),
            "gemini-2.5-flash",
            &msgs,
            &[],
            &p_gem_off,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .expect("Gemini 2.5 Flash must allow thinkingBudget: 0");
        let body = take_last("gemini");
        assert_eq!(
            body.pointer("/generationConfig/thinkingConfig/thinkingBudget")
                .and_then(Value::as_i64),
            Some(0),
            "gemini-2.5-flash wire body must preserve thinkingBudget=0: {body}"
        );

        // 8. OpenAI Chat o3-mini (reasoning model): must omit temp & top_p to prevent Warning::Unsupported.
        let oai_chat_prov = sample_provider(
            "openai",
            "openai",
            &format!("http://127.0.0.1:{port}/v1"),
            false,
        );
        let p_o3 = EffectiveGenerationParams {
            temperature: Some(0.6),
            top_p: Some(0.9),
            max_tokens: 8192,
            context_length: 200_000,
            thinking_budget: None,
            reasoning_effort: Some("high".into()),
            reasoning_visibility: None,
            verbosity: None,
            timeout_ms: Some(15_000),
        };
        stream_via_aimux(
            &core.providers,
            Some(Arc::clone(&host)),
            &oai_chat_prov,
            "sk-oai".into(),
            "o3-mini",
            &msgs,
            &[],
            &p_o3,
            CancellationToken::new(),
            |_| {},
        )
        .await
        .expect("OpenAI Chat o3-mini must omit temp/topP");
        let body = take_last("chat");
        assert!(body.get("temperature").is_none(), "{body}");
        assert!(body.get("top_p").is_none(), "{body}");

        core.shutdown_async().await;
    }
}
