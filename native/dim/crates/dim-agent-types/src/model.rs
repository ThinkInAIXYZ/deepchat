use crate::*;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::sync::Arc;

pub fn in_word_family(model_id: &str, word: &str) -> bool {
    model_id
        .to_ascii_lowercase()
        .split(['.', '/', '_', '-'])
        .any(|part| part == word)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModelProtocol {
    #[serde(rename = "openai-chat")]
    OpenaiChat,
    #[serde(rename = "openai-compatible")]
    OpenaiCompatible,
    #[serde(rename = "openai-responses")]
    OpenaiResponses,
    #[serde(rename = "xai")]
    Xai,
    #[serde(rename = "xai-responses")]
    XaiResponses,
    #[serde(rename = "anthropic")]
    Anthropic,
    #[serde(rename = "gemini")]
    Gemini,
    #[serde(rename = "bedrock")]
    Bedrock,
    #[serde(rename = "jev")]
    Jev,
}

impl ModelProtocol {
    pub fn supports_decision_model(self, preset: Option<&str>) -> bool {
        match self {
            Self::Jev
            | Self::OpenaiChat
            | Self::OpenaiResponses
            | Self::Anthropic
            | Self::Gemini => true,
            Self::OpenaiCompatible => matches!(
                preset,
                Some(
                    "ollama"
                        | "llamacpp"
                        | "localai"
                        | "laya"
                        | "vllm"
                        | "sglang"
                        | "cloudflare"
                        | "cloudflare_workers_ai"
                )
            ),
            Self::Xai | Self::XaiResponses | Self::Bedrock => false,
        }
    }
}

pub const DEEPSEEK_RESPONSES_ENDPOINT: &str = "https://api.deepseek.com/responses";
pub const DEEPSEEK_RESPONSES_MODEL: &str = "deepseek-flash";

pub fn deepseek_responses_base_url(
    protocol: ModelProtocol,
    base_url: &str,
    model_id: &str,
    has_host_header: bool,
) -> Option<String> {
    if protocol != ModelProtocol::OpenaiResponses
        || model_id != DEEPSEEK_RESPONSES_MODEL
        || has_host_header
    {
        return None;
    }
    let base = base_url.split(['?', '#']).next().unwrap_or_default();
    let base = base.trim_end_matches('/');
    let base = base.strip_suffix("/responses").unwrap_or(base);
    (base == "https://api.deepseek.com").then(|| base.to_owned())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartupConnectionSource {
    pub id: String,
    pub api_format: ModelProtocol,
    pub base_url: String,
    pub auth: StartupAuth,
    pub header_names: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StartupAuth {
    Anonymous,
    ApiKey,
    Bearer,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelStartup {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<StartupConnectionSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_compact_window: Option<u64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub auto_compact_window_explicit: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelInputLimits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_images: Option<std::num::NonZeroU32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_request_bytes: Option<std::num::NonZeroU32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCapabilities {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_limits: Option<ModelInputLimits>,
    pub modalities: Vec<String>,
    pub tool_calling: bool,
    pub streaming: bool,
    pub structured_output: bool,
    pub vision: bool,
    pub audio: bool,
    pub reasoning: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub provider_web_search: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub decision: bool,
    pub context_window: u64,
    pub max_output_tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_state: Option<JsonObject>,
}

impl ModelCapabilities {
    pub fn with_limits(context_window: u64, max_output_tokens: u64) -> Self {
        Self {
            input_limits: None,
            modalities: vec!["text".into()],
            tool_calling: true,
            streaming: true,
            structured_output: true,
            vision: false,
            audio: false,
            reasoning: false,
            provider_web_search: false,
            decision: false,
            context_window,
            max_output_tokens,
            provider_state: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogCapabilities {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_limits: Option<ModelInputLimits>,
    pub modalities: Vec<String>,
    pub tool_calling: bool,
    pub streaming: bool,
    pub structured_output: bool,
    pub vision: bool,
    pub audio: bool,
    pub reasoning: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub provider_web_search: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub decision: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_state: Option<JsonObject>,
}

impl Default for CatalogCapabilities {
    fn default() -> Self {
        Self {
            input_limits: None,
            modalities: vec!["text".into()],
            tool_calling: true,
            streaming: true,
            structured_output: true,
            vision: false,
            audio: false,
            reasoning: false,
            provider_web_search: false,
            decision: false,
            context_window: None,
            max_output_tokens: None,
            provider_state: None,
        }
    }
}

impl CatalogCapabilities {
    pub fn with_limits(context_window: u64, max_output_tokens: u64) -> Self {
        Self {
            context_window: Some(context_window),
            max_output_tokens: Some(max_output_tokens),
            ..Self::default()
        }
    }

    pub fn missing_limits(&self) -> Vec<String> {
        let mut missing = Vec::new();
        if self.context_window.is_none() {
            missing.push("contextWindow".into());
        }
        if self.max_output_tokens.is_none() {
            missing.push("maxOutputTokens".into());
        }
        missing
    }

    pub fn declared(&self) -> Option<ModelCapabilities> {
        Some(ModelCapabilities {
            input_limits: self.input_limits,
            modalities: self.modalities.clone(),
            tool_calling: self.tool_calling,
            streaming: self.streaming,
            structured_output: self.structured_output,
            vision: self.vision,
            audio: self.audio,
            reasoning: self.reasoning,
            provider_web_search: self.provider_web_search,
            decision: self.decision,
            context_window: self.context_window?,
            max_output_tokens: self.max_output_tokens?,
            provider_state: self.provider_state.clone(),
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelReasoning {
    pub supported: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort_options: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level_options: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verbosity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verbosity_options: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interleaved: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summaries: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visibility: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget: Option<ReasoningBudget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub off: Option<ReasoningOff>,
}

impl ModelReasoning {
    pub fn offered_efforts(&self) -> Vec<String> {
        let mut efforts = self.effort_options.clone().unwrap_or_default();
        if self.off.is_some() && !efforts.iter().any(|effort| effort == "none") {
            efforts.push("none".into());
        }
        efforts
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReasoningBudget {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub default: Option<f64>,
    pub unit: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReasoningOff {
    ThinkingType { value: String },
    ThinkingBudget { value: u64 },
    EnableThinking { value: bool },
    ChatTemplateKwargs { keys: Vec<String> },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelServiceTier {
    pub supported: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
}

impl ModelServiceTier {
    pub fn unavailable() -> Self {
        Self {
            supported: false,
            default: None,
            options: Vec::new(),
        }
    }

    pub fn usable(self) -> Self {
        let Self {
            supported,
            default,
            options,
        } = self;
        let mut seen = HashSet::new();
        let options: Vec<String> = options
            .into_iter()
            .map(|option| option.trim().to_owned())
            .filter(|option| !option.is_empty() && seen.insert(option.clone()))
            .collect();
        if !supported || options.is_empty() {
            return Self::unavailable();
        }
        let default = default.map(|default| default.trim().to_owned());
        Self {
            supported: true,
            default: default.filter(|default| options.contains(default)),
            options,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelCapabilitySnapshot {
    pub target: ModelId,
    pub capabilities: ModelCapabilities,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub reasoning: Option<ModelReasoning>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub service_tier: Option<ModelServiceTier>,
}

impl ModelCapabilitySnapshot {
    pub fn validate_for(&self, provider_id: &str, model_id: &str) -> Result<(), &'static str> {
        if provider_id.is_empty()
            || model_id.is_empty()
            || self.target.provider_id.is_empty()
            || self.target.model_id.is_empty()
        {
            return Err("model identity must be nonempty");
        }
        if self.target.provider_id != provider_id || self.target.model_id != model_id {
            return Err("capability snapshot target does not match request");
        }
        if self.capabilities.context_window == 0
            || self.capabilities.max_output_tokens == 0
            || self.capabilities.context_window > crate::JS_MAX_SAFE_INTEGER
            || self.capabilities.max_output_tokens > crate::JS_MAX_SAFE_INTEGER
        {
            return Err("model limits must be positive safe JSON integers");
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModalityModelSnapshot {
    pub target: ModelId,
    pub operations: Vec<String>,
    pub protocol: ModelProtocol,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SummaryStyle {
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "concise")]
    Concise,
    #[serde(rename = "detailed")]
    Detailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThinkingType {
    #[serde(rename = "enabled")]
    Enabled,
    #[serde(rename = "disabled")]
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnthropicThinkingType {
    #[serde(rename = "adaptive")]
    Adaptive,
    #[serde(rename = "enabled")]
    Enabled,
    #[serde(rename = "disabled")]
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BaselineSource {
    #[serde(rename = "provider_baseline")]
    ProviderBaseline,
    #[serde(rename = "full_estimate")]
    FullEstimate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompactionReason {
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "manual")]
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompactionTrigger {
    #[serde(rename = "threshold")]
    Threshold,
    #[serde(rename = "provider_output_budget_exhausted")]
    ProviderOutputBudgetExhausted,
    #[serde(rename = "manual")]
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompactionCoverage {
    #[serde(rename = "full")]
    Full,
    #[serde(rename = "partial_recent")]
    PartialRecent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BudgetEstimateSource {
    #[serde(rename = "actual")]
    Actual,
    #[serde(rename = "estimated")]
    Estimated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CompactionFallbackReason {
    #[serde(rename = "chunk_overflow")]
    ChunkOverflow,
    #[serde(rename = "empty_summary")]
    EmptySummary,
    #[serde(rename = "budget_preflight_empty")]
    BudgetPreflightEmpty,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderOutputBudgetFacts {
    #[serde(with = "crate::finite_number")]
    pub input_tokens: f64,
    #[serde(with = "crate::finite_number")]
    pub context_window: f64,
    #[serde(with = "crate::finite_number")]
    pub requested_max_tokens: f64,
    #[serde(with = "crate::finite_number")]
    pub allowed_max_tokens: f64,
    #[serde(with = "crate::finite_number")]
    pub ratio: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Usage {
    #[serde(with = "crate::finite_number")]
    pub prompt_tokens: f64,
    #[serde(with = "crate::finite_number")]
    pub completion_tokens: f64,
    #[serde(with = "crate::finite_number")]
    pub total_tokens: f64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    #[serde(serialize_with = "crate::finite_number::serialize_optional")]
    pub cache_read_tokens: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    #[serde(serialize_with = "crate::finite_number::serialize_optional")]
    pub cache_write_tokens: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    #[serde(serialize_with = "crate::finite_number::serialize_optional")]
    pub reasoning_tokens: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    #[serde(serialize_with = "crate::finite_number::serialize_optional")]
    pub cost: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub currency: Option<String>,
}

impl Usage {
    pub fn from_token_counts(
        prompt_including_cache_reads_and_writes: f64,
        completion_including_reasoning: f64,
        reported_cache_read_tokens: Option<f64>,
        reported_cache_write_tokens: Option<f64>,
        reported_reasoning_tokens: Option<f64>,
    ) -> Self {
        Self {
            prompt_tokens: prompt_including_cache_reads_and_writes,
            completion_tokens: completion_including_reasoning,
            total_tokens: prompt_including_cache_reads_and_writes + completion_including_reasoning,
            cache_read_tokens: reported_cache_read_tokens,
            cache_write_tokens: reported_cache_write_tokens,
            reasoning_tokens: reported_reasoning_tokens,
            cost: None,
            currency: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpenAiProviderOptions {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub reasoning_effort: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub service_tier: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub summary: Option<SummaryStyle>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub interleaved_thinking: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompatibleThinking {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    #[serde(rename = "type")]
    pub thinking_type: Option<ThinkingType>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpenAiCompatibleProviderOptions {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub reasoning_effort: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub service_tier: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub interleaved_thinking: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub thinking: Option<CompatibleThinking>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    #[serde(rename = "enable_thinking")]
    pub enable_thinking: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AnthropicThinking {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    #[serde(rename = "type")]
    pub thinking_type: Option<AnthropicThinkingType>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    #[serde(serialize_with = "crate::finite_number::serialize_optional")]
    pub budget_tokens: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AnthropicProviderOptions {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub effort: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub thinking: Option<AnthropicThinking>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub send_reasoning: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub interleaved_thinking: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EffortProviderOptions {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub reasoning_effort: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub interleaved_thinking: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GeminiThinkingConfig {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    #[serde(serialize_with = "crate::finite_number::serialize_optional")]
    pub thinking_budget: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub include_thoughts: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GeminiProviderOptions {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub thinking_config: Option<GeminiThinkingConfig>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderOptions {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub openai: Option<OpenAiProviderOptions>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    #[serde(rename = "openai-compatible")]
    pub openai_compatible: Option<OpenAiCompatibleProviderOptions>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub anthropic: Option<AnthropicProviderOptions>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub gemini: Option<GeminiProviderOptions>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub deepseek: Option<EffortProviderOptions>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub moonshotai: Option<EffortProviderOptions>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub xai: Option<EffortProviderOptions>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub zenmux: Option<EffortProviderOptions>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub aihubmix: Option<EffortProviderOptions>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelPreferences {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub reasoning_effort: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub service_tier: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PreferenceUpdate {
    Value(String),
    Clear(ClearPreference),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClearPreference {
    action: ClearAction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ClearAction {
    Clear,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelPreferenceUpdate {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub reasoning_effort: Option<PreferenceUpdate>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub service_tier: Option<PreferenceUpdate>,
}

impl ModelPreferenceUpdate {
    pub fn is_empty(&self) -> bool {
        self.reasoning_effort.is_none() && self.service_tier.is_none()
    }

    pub fn values(&self) -> ModelPreferences {
        ModelPreferences {
            reasoning_effort: self
                .reasoning_effort
                .as_ref()
                .and_then(PreferenceUpdate::value)
                .cloned(),
            service_tier: self
                .service_tier
                .as_ref()
                .and_then(PreferenceUpdate::value)
                .cloned(),
        }
    }

    pub fn clears_reasoning(&self) -> bool {
        self.reasoning_effort
            .as_ref()
            .is_some_and(PreferenceUpdate::is_clear)
    }

    pub fn clears_service_tier(&self) -> bool {
        self.service_tier
            .as_ref()
            .is_some_and(PreferenceUpdate::is_clear)
    }
}

impl PreferenceUpdate {
    pub const CLEAR: Self = Self::Clear(ClearPreference {
        action: ClearAction::Clear,
    });

    pub fn value(&self) -> Option<&String> {
        match self {
            Self::Value(value) => Some(value),
            Self::Clear(_) => None,
        }
    }

    fn is_clear(&self) -> bool {
        matches!(self, Self::Clear(_))
    }
}

impl From<ModelPreferences> for ModelPreferenceUpdate {
    fn from(preferences: ModelPreferences) -> Self {
        Self {
            reasoning_effort: preferences.reasoning_effort.map(PreferenceUpdate::Value),
            service_tier: preferences.service_tier.map(PreferenceUpdate::Value),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionConfigExpectation {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub model_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub permission_preset: Option<crate::PermissionPreset>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub reasoning_effort: Option<PreferenceUpdate>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderReasoningConfig {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub enabled: Option<EnabledReasoning>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub effort: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    #[serde(serialize_with = "crate::finite_number::serialize_optional")]
    pub budget_tokens: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub summary: Option<SummaryStyle>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub include_thoughts: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub interleaved_thinking: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnabledReasoning;
impl Serialize for EnabledReasoning {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(true)
    }
}
impl<'de> Deserialize<'de> for EnabledReasoning {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if bool::deserialize(deserializer)? {
            Ok(Self)
        } else {
            Err(serde::de::Error::custom(
                "reasoning.enabled must be true when present",
            ))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelConfig {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    #[serde(serialize_with = "crate::finite_number::serialize_optional")]
    pub temperature: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    #[serde(serialize_with = "crate::finite_number::serialize_optional")]
    pub max_tokens: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    #[serde(serialize_with = "crate::finite_number::serialize_optional")]
    pub top_p: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    #[serde(serialize_with = "crate::finite_number::serialize_optional")]
    pub top_k: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub stop_sequences: Option<Vec<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub reasoning: Option<ProviderReasoningConfig>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub provider_options: Option<ProviderOptions>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum CacheControl {
    #[serde(rename = "ephemeral")]
    Ephemeral,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum SystemPromptPart {
    #[serde(rename = "text")]
    Text {
        text: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "crate::optional_non_null"
        )]
        cache_control: Option<CacheControl>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SystemPrompt {
    Text(String),
    Parts(Vec<SystemPromptPart>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TurnInput {
    Background,
    Operator(usize),
}

impl From<Option<usize>> for TurnInput {
    fn from(index: Option<usize>) -> Self {
        index.map_or(Self::Background, Self::Operator)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RequestMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_input: Option<TurnInput>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub web_search: NonNullBool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub session_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub run_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub trace_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup: Option<ModelStartup>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub agent_id: Option<String>,
    #[serde(flatten)]
    pub extensions: JsonObject,
}

impl RequestMetadata {
    pub const SCOPED_ROUTE_PROVIDER: &str = "scopedRouteProvider";

    pub fn logical_provider(&self) -> Option<&str> {
        self.extensions.get(Self::SCOPED_ROUTE_PROVIDER)?.as_str()
    }

    pub fn provider_protocol(&self) -> Option<ModelProtocol> {
        serde_json::from_value(self.extensions.get("providerProtocol")?.clone()).ok()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelRequest {
    pub provider_id: String,
    pub model_id: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub capability_snapshot: Option<ModelCapabilitySnapshot>,
    pub messages: Vec<Arc<Message>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub tools: Option<Arc<Vec<ToolDefinition>>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub system: Option<Arc<SystemPrompt>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub config: Option<ModelConfig>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub metadata: Option<RequestMetadata>,
}

impl ModelRequest {
    pub fn operator_message(&self) -> Option<usize> {
        match self
            .metadata
            .as_ref()
            .and_then(|metadata| metadata.turn_input)
        {
            Some(TurnInput::Background) => None,
            Some(TurnInput::Operator(index)) => Some(index),
            None => self
                .messages
                .iter()
                .rposition(|message| message.role == crate::Role::User),
        }
    }

    pub fn new(
        provider_id: impl Into<String>,
        model_id: impl Into<String>,
        messages: Vec<Message>,
    ) -> Self {
        Self {
            provider_id: provider_id.into(),
            model_id: model_id.into(),
            capability_snapshot: None,
            messages: messages.into_iter().map(Arc::new).collect(),
            tools: None,
            system: None,
            config: None,
            metadata: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompactionUsage {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    #[serde(serialize_with = "crate::finite_number::serialize_optional")]
    pub input_tokens: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    #[serde(serialize_with = "crate::finite_number::serialize_optional")]
    pub output_tokens: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompactionDiagnosticsRecord {
    pub reason: CompactionReason,
    pub trigger: CompactionTrigger,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub retain_from: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub retain_limit: Option<String>,
    #[serde(with = "crate::finite_number")]
    pub estimated_input_tokens: f64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    #[serde(serialize_with = "crate::finite_number::serialize_optional")]
    pub estimated_output_tokens: Option<f64>,
    #[serde(with = "crate::safe_integer")]
    pub entries_replaced: u64,
    #[serde(with = "crate::safe_integer")]
    pub model_call_count: u64,
    #[serde(with = "crate::safe_integer")]
    pub duration_ms: u64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub model_usage: Option<Usage>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub insufficient_space: Option<InsufficientSpace>,
    pub strategy: CompactionStrategyRecord,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InsufficientSpace {
    pub parts: Vec<InsufficientSpacePart>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InsufficientSpacePart {
    pub part: InsufficientSpacePartName,
    #[serde(with = "crate::finite_number")]
    pub tokens: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InsufficientSpacePartName {
    SystemPrompt,
    Tools,
    AppendedMessages,
    KeyedBaseline,
    PinnedInputs,
    Digest,
    Summary,
}

impl InsufficientSpacePartName {
    pub fn name(self) -> &'static str {
        match self {
            Self::SystemPrompt => "systemPrompt",
            Self::Tools => "tools",
            Self::AppendedMessages => "appendedMessages",
            Self::KeyedBaseline => "keyedBaseline",
            Self::PinnedInputs => "pinnedInputs",
            Self::Digest => "digest",
            Self::Summary => "summary",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompactionStrategyRecord {
    pub kind: String,
    #[serde(flatten)]
    pub details: JsonObject,
}

impl CompactionStrategyRecord {
    pub fn missing_sections(&self) -> Vec<String> {
        self.details
            .get("missingSections")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_owned)
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompactionSummary {
    #[serde(skip)]
    pub missing_sections: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::optional_safe_integer"
    )]
    pub start: Option<u64>,
    pub strategy: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub insufficient_space: Option<InsufficientSpace>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompactionDetail {
    pub event_id: String,
    #[serde(with = "crate::safe_integer")]
    pub sequence: u64,
    pub data: ContextCompactionData,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UsageTotals {
    #[serde(with = "crate::safe_integer")]
    pub calls: u64,
    #[serde(with = "crate::finite_number")]
    pub prompt_tokens: f64,
    #[serde(with = "crate::finite_number")]
    pub completion_tokens: f64,
    #[serde(with = "crate::finite_number")]
    pub total_tokens: f64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null",
        serialize_with = "crate::finite_number::serialize_optional"
    )]
    pub cache_read_tokens: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null",
        serialize_with = "crate::finite_number::serialize_optional"
    )]
    pub cache_write_tokens: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null",
        serialize_with = "crate::finite_number::serialize_optional"
    )]
    pub cost: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub currency: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
enum CostAccumulation {
    #[default]
    Empty,
    Single {
        amount: f64,
        currency: Option<String>,
    },
    Mixed,
}

impl CostAccumulation {
    fn add(&mut self, amount: f64, currency: Option<&str>) {
        if !amount.is_finite() {
            return;
        }
        match self {
            Self::Empty => {
                *self = Self::Single {
                    amount,
                    currency: currency.map(str::to_owned),
                };
            }
            Self::Single {
                amount: existing,
                currency: existing_currency,
            } if existing_currency.as_deref() == currency => {
                *existing += amount;
            }
            Self::Single { .. } | Self::Mixed => {
                *self = Self::Mixed;
            }
        }
    }

    fn merge(&mut self, other: &Self) {
        match other {
            Self::Empty => {}
            Self::Single { amount, currency } => self.add(*amount, currency.as_deref()),
            Self::Mixed => *self = Self::Mixed,
        }
    }

    fn finish(&self) -> (Option<f64>, Option<String>) {
        match self {
            Self::Single { amount, currency } => (Some(*amount), currency.clone()),
            Self::Empty | Self::Mixed => (None, None),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageAccumulator {
    calls: u64,
    prompt_tokens: f64,
    completion_tokens: f64,
    total_tokens: f64,
    cache_read_tokens: Option<f64>,
    cache_write_tokens: Option<f64>,
    reasoning_tokens: Option<f64>,
    cost: CostAccumulation,
}

impl UsageAccumulator {
    pub fn add(&mut self, usage: &Usage) {
        self.calls = self.calls.saturating_add(1);
        if usage.prompt_tokens.is_finite() {
            self.prompt_tokens += usage.prompt_tokens;
        }
        if usage.completion_tokens.is_finite() {
            self.completion_tokens += usage.completion_tokens;
        }
        if usage.total_tokens.is_finite() {
            self.total_tokens += usage.total_tokens;
        }
        if let Some(value) = usage.cache_read_tokens.filter(|value| value.is_finite()) {
            *self.cache_read_tokens.get_or_insert(0.0) += value;
        }
        if let Some(value) = usage.cache_write_tokens.filter(|value| value.is_finite()) {
            *self.cache_write_tokens.get_or_insert(0.0) += value;
        }
        if let Some(value) = usage.reasoning_tokens.filter(|value| value.is_finite()) {
            *self.reasoning_tokens.get_or_insert(0.0) += value;
        }
        if let Some(cost) = usage.cost {
            self.cost.add(cost, usage.currency.as_deref());
        }
    }

    pub fn merge(&mut self, other: &Self) {
        if other.calls == 0 {
            return;
        }
        self.calls = self.calls.saturating_add(other.calls);
        self.prompt_tokens += other.prompt_tokens;
        self.completion_tokens += other.completion_tokens;
        self.total_tokens += other.total_tokens;
        if let Some(value) = other.cache_read_tokens {
            *self.cache_read_tokens.get_or_insert(0.0) += value;
        }
        if let Some(value) = other.cache_write_tokens {
            *self.cache_write_tokens.get_or_insert(0.0) += value;
        }
        if let Some(value) = other.reasoning_tokens {
            *self.reasoning_tokens.get_or_insert(0.0) += value;
        }
        self.cost.merge(&other.cost);
    }

    pub fn totals(&self) -> UsageTotals {
        let (cost, currency) = self.cost.finish();
        UsageTotals {
            calls: self.calls,
            prompt_tokens: self.prompt_tokens,
            completion_tokens: self.completion_tokens,
            total_tokens: self.total_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
            cost,
            currency,
        }
    }

    pub fn to_usage(&self) -> Option<Usage> {
        if self.calls == 0 {
            return None;
        }
        let (cost, currency) = self.cost.finish();
        Some(Usage {
            prompt_tokens: self.prompt_tokens,
            completion_tokens: self.completion_tokens,
            total_tokens: self.total_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
            reasoning_tokens: self.reasoning_tokens,
            cost,
            currency,
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionUsageSummary {
    pub total: UsageTotals,
    pub conversation: UsageTotals,
    pub compaction: UsageTotals,
    pub approval_review: UsageTotals,
}
