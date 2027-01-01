pub(crate) mod port_faces;
pub mod session_broadcast;
use crate::file_storage::images::ImageBudgetError;
use crate::history::HistoryEntry;
use dim_agent_runtime::{AgentError, CAPABILITY_RELOADING, PromptSourceTarget};
use dim_agent_types::*;
use futures_util::Stream;
use std::{
    collections::{BTreeMap, HashMap},
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

pub(crate) use dim_agent_runtime::panic_message;

pub type HostFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, HostError>> + Send + 'a>>;
pub type ModelStream = Pin<Box<dyn Stream<Item = Result<ModelChunk, HostError>> + Send>>;

#[derive(Debug, Clone, thiserror::Error)]
pub enum HostError {
    #[error("{message}")]
    Failed {
        message: String,
        budget: Option<ProviderOutputBudgetFacts>,
        kind: HostErrorKind,
        model: Option<Box<ModelFailureFacts>>,
        presentation: Option<Box<ProviderPresentation>>,
    },
    #[error("{0}")]
    Cancelled(String),
}

impl From<ImageBudgetError> for HostError {
    fn from(error: ImageBudgetError) -> Self {
        Self::classified(HostErrorKind::InvalidRequest, error.to_string())
    }
}

impl From<rutis::host::CallError> for HostError {
    fn from(error: rutis::host::CallError) -> Self {
        let cancelled = error
            .raw()
            .and_then(|raw| raw.downcast_ref::<rutis_bridge::session::Error>())
            .and_then(|error| error.code())
            == Some("cancelled");
        if cancelled {
            HostError::Cancelled(error.message().into())
        } else {
            HostError::failed(error.to_string())
        }
    }
}
#[derive(Debug, Clone)]
pub struct ModelFailureFacts {
    pub http_rejection: bool,
    pub kind: ModelFailureKind,
    pub reason: Option<String>,
    pub status: Option<u16>,
    pub provider_code: Option<String>,
    pub request_id: Option<String>,
    pub cause: Vec<String>,
    pub retry_after: Option<std::time::Duration>,
    pub attempts: u8,
    pub waited: std::time::Duration,
    pub retry_after_stop: Option<std::time::Duration>,
    pub retry_forbidden: bool,
}
impl ModelFailureFacts {
    pub fn unknown(reason: Option<String>) -> Self {
        Self {
            http_rejection: false,
            kind: dim_agent_types::ModelFailureKind::Unknown,
            reason: reason.as_deref().and_then(|text| {
                dim_agent_types::one_line(text, dim_agent_types::FAILURE_REASON_CHARS)
            }),
            status: None,
            provider_code: None,
            request_id: None,
            cause: Vec::new(),
            retry_after: None,
            attempts: 1,
            waited: std::time::Duration::ZERO,
            retry_after_stop: None,
            retry_forbidden: false,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostErrorKind {
    Other,
    Http {
        status: Option<u16>,
        code: Option<String>,
    },
    InvalidRequest,
    RequestTooLarge,
    Unsupported,
    NoAvailableModel,
    Transport,
    OwnerClosed,
    UnknownSource,
    FileMissing,
}
impl HostError {
    pub(crate) fn is_context_window_stop(&self) -> bool {
        matches!(self, Self::Failed { model: Some(facts), .. }
            if facts.kind == ModelFailureKind::OutputLimit
                && facts.provider_code.as_deref() == Some("model_context_window_exceeded"))
    }
    pub fn failed(message: impl Into<String>) -> Self {
        Self::Failed {
            message: message.into(),
            budget: None,
            kind: HostErrorKind::Other,
            model: None,
            presentation: None,
        }
    }
    pub fn classified(kind: HostErrorKind, message: impl Into<String>) -> Self {
        Self::Failed {
            message: message.into(),
            budget: None,
            kind,
            model: None,
            presentation: None,
        }
    }
    pub(crate) fn from_agent(error: AgentError) -> Self {
        match error {
            AgentError::Reloading(_) => Self::Cancelled(CAPABILITY_RELOADING.into()),
            error => Self::failed(error.to_string()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ModelSettings {
    pub provider_id: String,
    pub model_id: String,
    pub capability_snapshot: Option<ModelCapabilitySnapshot>,
    pub tools: Option<Vec<ToolDefinition>>,
    pub system: Option<SystemPrompt>,
    pub config: Option<ModelConfig>,
    pub metadata: Option<RequestMetadata>,
}
impl ModelSettings {
    pub fn new(provider_id: impl Into<String>, model_id: impl Into<String>) -> Self {
        Self {
            provider_id: provider_id.into(),
            model_id: model_id.into(),
            capability_snapshot: None,
            tools: None,
            system: None,
            config: None,
            metadata: None,
        }
    }
    pub fn request(self, messages: Vec<Arc<Message>>) -> ModelRequest {
        ModelRequest {
            provider_id: self.provider_id,
            model_id: self.model_id,
            capability_snapshot: self.capability_snapshot,
            messages,
            tools: self.tools.map(Arc::new),
            system: self.system.map(Arc::new),
            config: self.config,
            metadata: self.metadata,
        }
    }
}

pub trait PrepareModel: Send + Sync + 'static {
    fn prepare(
        &self,
        turn_id: &str,
        request_id: &str,
        history: &[Arc<Message>],
        available_tools: &[ToolDefinition],
    ) -> Result<ModelSettings, HostError>;
}
pub struct PrepareModelHost(pub Arc<dyn PrepareModel>);

#[derive(Debug, Clone)]
pub struct ContextSource {
    pub turn_id: String,
    pub request_id: String,
    pub through: u64,
}
pub trait PrepareContext: Send + Sync + 'static {
    fn prepare(
        &self,
        request: Arc<ModelRequest>,
        source: ContextSource,
        cancel: CancellationToken,
    ) -> HostFuture<'_, Arc<ModelRequest>>;
    fn bookkeeping_extensions(&self) -> Vec<String> {
        Vec::new()
    }
}
pub struct PrepareContextHost(pub Arc<dyn PrepareContext>);

pub trait LoadPrompt: Send + Sync + 'static {
    fn load(
        &self,
        target: PromptSourceTarget,
        cancel: CancellationToken,
    ) -> HostFuture<'_, Option<PromptEntry>>;

    fn default_sources(&self) -> Vec<String> {
        vec![crate::prompt::sources::BASE.to_owned()]
    }
}

pub struct EmptyPrompt;
impl LoadPrompt for EmptyPrompt {
    fn load(
        &self,
        target: PromptSourceTarget,
        cancel: CancellationToken,
    ) -> HostFuture<'_, Option<PromptEntry>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                Err(HostError::Cancelled("Prompt loading cancelled".into()))
            } else {
                Err(HostError::classified(
                    HostErrorKind::UnknownSource,
                    format!("unknown prompt source: {}", target.source),
                ))
            }
        })
    }

    fn default_sources(&self) -> Vec<String> {
        Vec::new()
    }
}

#[derive(Debug, Clone)]
pub enum ModelChunk {
    MessageStart {
        message_id: String,
    },
    Thinking(String),
    ThinkingEnd {
        thinking: String,
    },
    Text(String),
    TextEnd,
    ToolStart {
        id: String,
        name: String,
    },
    ToolArguments {
        id: String,
        name: String,
        delta: String,
    },
    ToolUse(ToolCall),
    ProviderTool(ProviderToolOutput),
    Source(SourceReference),
    ProviderResponse(ProviderResponseOutput),
    Content(Vec<MessagePart>),
    MessageStop {
        message_id: String,
        reason: ModelStopReason,
    },
    Usage(Usage),
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelStopReason {
    EndTurn,
    ToolUse,
    StopSequence,
    MaxTokens,
}
#[derive(Clone)]
pub enum ModelConnection {
    Local,
    Http(HttpModelConnection),
    Bedrock(BedrockModelConnection),
}
pub use dim_agent_types::{ModelProtocol, ModelRequest};
pub fn reasoning_config(
    base: &ModelConfig,
    snapshot: &ModelCapabilitySnapshot,
    protocol: ModelProtocol,
    effort: &str,
) -> Result<ModelConfig, &'static str> {
    if protocol == ModelProtocol::Bedrock {
        return Err("Model preferences are not supported by Bedrock");
    }
    let mut config = base.clone();
    let reasoning = snapshot
        .reasoning
        .as_ref()
        .filter(|reasoning| reasoning.supported && snapshot.capabilities.reasoning)
        .ok_or("Model does not support reasoning preferences")?;
    let native = reasoning
        .effort_options
        .as_ref()
        .is_some_and(|options| options.iter().any(|option| option == effort));
    if let Some(previous) = &mut config.reasoning {
        previous.effort = None;
        previous.enabled = None;
        previous.budget_tokens = None;
    }
    if let Some(options) = &mut config.provider_options {
        match protocol {
            ModelProtocol::Anthropic => {
                if let Some(options) = &mut options.anthropic {
                    options.effort = None;
                    options.thinking = None;
                }
            }
            ModelProtocol::OpenaiCompatible => {
                if let Some(options) = &mut options.openai_compatible {
                    options.reasoning_effort = None;
                    options.thinking = None;
                    options.enable_thinking = None;
                }
            }
            ModelProtocol::Gemini => {
                if let Some(thinking) = options
                    .gemini
                    .as_mut()
                    .and_then(|options| options.thinking_config.as_mut())
                {
                    thinking.thinking_budget = None;
                }
            }
            ModelProtocol::OpenaiChat | ModelProtocol::OpenaiResponses => {
                if let Some(options) = &mut options.openai {
                    options.reasoning_effort = None;
                }
            }
            ModelProtocol::Bedrock | ModelProtocol::Jev => {}
            ModelProtocol::Xai | ModelProtocol::XaiResponses => {
                if let Some(options) = &mut options.xai {
                    options.reasoning_effort = None;
                }
            }
        }
    }
    if effort == "none" {
        match (&reasoning.off, protocol) {
            (Some(ReasoningOff::ThinkingType { value }), ModelProtocol::Anthropic)
                if value == "disabled" =>
            {
                config
                    .provider_options
                    .get_or_insert_default()
                    .anthropic
                    .get_or_insert_default()
                    .thinking = Some(AnthropicThinking {
                    thinking_type: Some(AnthropicThinkingType::Disabled),
                    ..Default::default()
                });
            }
            (Some(ReasoningOff::ThinkingType { value }), ModelProtocol::OpenaiCompatible)
                if value == "disabled" =>
            {
                config
                    .provider_options
                    .get_or_insert_default()
                    .openai_compatible
                    .get_or_insert_default()
                    .thinking = Some(CompatibleThinking {
                    thinking_type: Some(ThinkingType::Disabled),
                });
            }
            (Some(ReasoningOff::ThinkingBudget { value: 0 }), ModelProtocol::Gemini) => {
                config
                    .provider_options
                    .get_or_insert_default()
                    .gemini
                    .get_or_insert_default()
                    .thinking_config
                    .get_or_insert_default()
                    .thinking_budget = Some(0.);
            }
            (
                Some(ReasoningOff::EnableThinking { value: false }),
                ModelProtocol::OpenaiCompatible,
            ) => {
                config
                    .provider_options
                    .get_or_insert_default()
                    .openai_compatible
                    .get_or_insert_default()
                    .enable_thinking = Some(false);
            }
            (None, _) if native => {
                config.reasoning.get_or_insert_default().effort = Some(effort.to_owned());
            }
            _ => {
                return Err("Model reasoning-off declaration is not supported by this protocol");
            }
        }
    } else if native && !effort.is_empty() {
        config.reasoning.get_or_insert_default().effort = Some(effort.to_owned());
    } else {
        return Err("Reasoning effort is not supported by this model");
    }
    if config
        .reasoning
        .as_ref()
        .is_some_and(|reasoning| *reasoning == ProviderReasoningConfig::default())
    {
        config.reasoning = None;
    }
    Ok(config)
}
pub fn adopted_preferences(
    config: &ModelConfig,
    protocol: ModelProtocol,
) -> Option<ModelPreferences> {
    let options = config.provider_options.as_ref();
    let effort = config
        .reasoning
        .as_ref()
        .and_then(|reasoning| reasoning.effort.clone())
        .filter(|effort| !effort.is_empty() && effort != "provider-default")
        .or_else(|| match protocol {
            ModelProtocol::OpenaiChat | ModelProtocol::OpenaiResponses => options
                .and_then(|options| options.openai.as_ref())
                .and_then(|options| options.reasoning_effort.clone()),
            ModelProtocol::OpenaiCompatible => options
                .and_then(|options| options.openai_compatible.as_ref())
                .and_then(|options| options.reasoning_effort.clone()),
            ModelProtocol::Anthropic => options
                .and_then(|options| options.anthropic.as_ref())
                .and_then(|options| options.effort.clone()),
            ModelProtocol::Xai | ModelProtocol::XaiResponses => options
                .and_then(|options| options.xai.as_ref())
                .and_then(|options| options.reasoning_effort.clone()),
            ModelProtocol::Gemini | ModelProtocol::Bedrock | ModelProtocol::Jev => None,
        })
        .or_else(|| reasoning_off(options, protocol).then(|| "none".to_owned()));
    let service_tier = match protocol {
        ModelProtocol::OpenaiChat | ModelProtocol::OpenaiResponses => options
            .and_then(|options| options.openai.as_ref())
            .and_then(|options| options.service_tier.clone()),
        ModelProtocol::OpenaiCompatible => options
            .and_then(|options| options.openai_compatible.as_ref())
            .and_then(|options| options.service_tier.clone()),
        _ => None,
    };
    (effort.is_some() || service_tier.is_some()).then_some(ModelPreferences {
        reasoning_effort: effort,
        service_tier,
    })
}
fn reasoning_off(options: Option<&ProviderOptions>, protocol: ModelProtocol) -> bool {
    match protocol {
        ModelProtocol::Anthropic => options
            .and_then(|options| options.anthropic.as_ref())
            .and_then(|options| options.thinking.as_ref())
            .is_some_and(|thinking| {
                thinking.thinking_type == Some(AnthropicThinkingType::Disabled)
            }),
        ModelProtocol::OpenaiCompatible => options
            .and_then(|options| options.openai_compatible.as_ref())
            .is_some_and(|options| {
                options.enable_thinking == Some(false)
                    || options
                        .thinking
                        .as_ref()
                        .and_then(|thinking| thinking.thinking_type)
                        == Some(ThinkingType::Disabled)
            }),
        ModelProtocol::Gemini => options
            .and_then(|options| options.gemini.as_ref())
            .and_then(|options| options.thinking_config.as_ref())
            .is_some_and(|config| config.thinking_budget.is_some_and(|budget| budget == 0.)),
        _ => false,
    }
}
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelNetwork {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub proxy: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub timeout_ms: Option<u64>,
    #[serde(skip)]
    pub max_request_body_bytes: Option<std::num::NonZeroUsize>,
}
#[derive(Clone)]
pub struct HttpModelConnection {
    pub protocol: ModelProtocol,
    pub base_url: String,
    pub network: ModelNetwork,
    pub headers: std::collections::HashMap<String, String>,
    pub bearer: Option<String>,
    pub api_key: Option<String>,
    pub preset: Option<String>,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AwsCredentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub session_token: Option<String>,
}
#[derive(Clone)]
pub enum BedrockAuth {
    Bearer(String),
    SigV4 {
        credentials: AwsCredentials,
        region: String,
    },
}
#[derive(Clone)]
pub struct BedrockModelConnection {
    pub base_url: String,
    pub network: ModelNetwork,
    pub headers: HashMap<String, String>,
    pub auth: BedrockAuth,
}
pub(crate) fn optional_non_null<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}
impl ModelConnection {
    pub fn image_destination(&self) -> crate::file_storage::images::ImageDestination<'_> {
        let (protocol, preset) = match self {
            Self::Http(connection) => (Some(connection.protocol), connection.preset.as_deref()),
            Self::Bedrock(_) => (Some(ModelProtocol::Bedrock), None),
            Self::Local => (None, None),
        };
        crate::file_storage::images::ImageDestination { protocol, preset }
    }
}

#[derive(Clone)]
pub struct ResolvedModelConnection {
    pub connection: ModelConnection,
    pub failure_policy: Option<Arc<dyn ModelFailurePolicy>>,
    pub recovery: Option<Arc<dyn RecoverModelConnection>>,
}
pub struct RecoveredModelConnection {
    pub connection: ModelConnection,
    pub recovery: Arc<dyn RecoverModelConnection>,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CredentialRecoveryPhase {
    #[default]
    Initial,
    Recovered,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialRejection {
    Unrelated,
    Recoverable,
    Terminal,
}
pub trait RecoverModelConnection: Send + Sync + 'static {
    fn authorize_attempt<'a>(
        &'a self,
        _request: &'a ModelRequest,
        _cancel: CancellationToken,
    ) -> Option<HostFuture<'a, ()>> {
        None
    }
    fn rejection(&self, error: &HostError, phase: CredentialRecoveryPhase) -> CredentialRejection;
    fn recover(&self, cancel: CancellationToken) -> HostFuture<'_, RecoveredModelConnection>;
    fn finish_rejected(&self, cancel: CancellationToken) -> HostFuture<'_, ()>;
}
pub trait ModelFailurePolicy: Send + Sync + 'static {
    fn forbids_retry(&self, _error: &HostError) -> bool {
        false
    }
    fn presentation(&self, _error: &HostError) -> Option<ProviderPresentation> {
        None
    }
}
pub trait ResolveModelConnection: Send + Sync + 'static {
    fn resolve(
        &self,
        request: Arc<ModelRequest>,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ResolvedModelConnection>;
}
pub struct ProviderConnectionResolver(pub Arc<dyn ResolveModelConnection>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModalityTarget {
    pub target: ModelId,
    pub operation: String,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RealtimeDeclaration {
    pub protocol: String,
    pub path: String,
}

pub struct ModalityConnection {
    pub resolved: ResolvedModelConnection,
    pub protocol: ModelProtocol,
    pub model: String,
    pub realtime: Option<RealtimeDeclaration>,
}
impl std::fmt::Debug for ModalityConnection {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ModalityConnection")
            .field("model", &self.model)
            .field("protocol", &self.protocol)
            .field("connection", &RedactedConnection(&self.resolved.connection))
            .field("recovery", &self.resolved.recovery.is_some())
            .field("failure_policy", &self.resolved.failure_policy.is_some())
            .field("realtime", &self.realtime)
            .finish()
    }
}
struct RedactedConnection<'a>(&'a ModelConnection);
impl std::fmt::Debug for RedactedConnection<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fn header_names(headers: &HashMap<String, String>) -> Vec<&str> {
            let mut names: Vec<&str> = headers.keys().map(String::as_str).collect();
            names.sort_unstable();
            names
        }
        match self.0 {
            ModelConnection::Local => formatter.write_str("Local"),
            ModelConnection::Http(http) => formatter
                .debug_struct("Http")
                .field("protocol", &http.protocol)
                .field("base_url", &http.base_url)
                .field("header_names", &header_names(&http.headers))
                .field("bearer", &http.bearer.is_some())
                .field("api_key", &http.api_key.is_some())
                .finish(),
            ModelConnection::Bedrock(bedrock) => formatter
                .debug_struct("Bedrock")
                .field("base_url", &bedrock.base_url)
                .field("header_names", &header_names(&bedrock.headers))
                .finish(),
        }
    }
}

pub trait ResolveModalityConnection: Send + Sync + 'static {
    fn resolve_for_modality(
        &self,
        target: ModalityTarget,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModalityConnection>;
}
pub struct ModalityConnectionHost(pub Arc<dyn ResolveModalityConnection>);

pub fn undeclared_modality_operation(operation: &str) -> HostError {
    HostError::classified(
        HostErrorKind::InvalidRequest,
        format!("Model does not declare the {operation} operation"),
    )
}

#[derive(Debug, Clone, serde::Serialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum ModelPortError {
    #[error("{message}")]
    InvalidRequest { message: String },
    #[error("{message}")]
    ModelUnavailable { message: String },
    #[error("{message}")]
    Cancelled { message: String },
    #[error("{message}")]
    OwnerClosed { message: String },
    #[error("{message}")]
    Failed { message: String },
}
impl From<HostError> for ModelPortError {
    fn from(error: HostError) -> Self {
        let message = error.to_string();
        match error {
            HostError::Cancelled(_) => Self::Cancelled { message },
            HostError::Failed {
                kind: HostErrorKind::OwnerClosed,
                ..
            } => Self::OwnerClosed { message },
            HostError::Failed {
                kind: HostErrorKind::InvalidRequest | HostErrorKind::RequestTooLarge,
                ..
            } => Self::InvalidRequest { message },
            HostError::Failed {
                kind: HostErrorKind::Unsupported | HostErrorKind::NoAvailableModel,
                ..
            } => Self::ModelUnavailable { message },
            HostError::Failed { .. } => Self::Failed { message },
        }
    }
}

impl From<rutis::host::CallError> for ModelPortError {
    fn from(error: rutis::host::CallError) -> Self {
        let code = error
            .raw()
            .and_then(|raw| raw.downcast_ref::<rutis_bridge::session::Error>())
            .and_then(|thrown| thrown.code());
        let message = error.message().to_owned();
        match code {
            Some("cancelled") => Self::Cancelled { message },
            Some("owner_closed") => Self::OwnerClosed { message },
            Some("invalid_request") => Self::InvalidRequest { message },
            Some("model_unavailable") => Self::ModelUnavailable { message },
            _ => Self::Failed { message },
        }
    }
}

pub type CredentialVariableNames =
    Arc<dyn Fn() -> std::collections::BTreeSet<String> + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CredentialVariablesReply {
    pub variables: std::collections::BTreeSet<String>,
}

pub struct CredentialVariables(CredentialVariableNames);

impl CredentialVariables {
    pub fn new(variables: CredentialVariableNames) -> Self {
        Self(variables)
    }
}

#[rutis::service]
impl CredentialVariables {
    pub fn variables(&self) -> CredentialVariablesReply {
        CredentialVariablesReply {
            variables: (self.0)(),
        }
    }
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AuxiliaryRequest {
    pub system: Option<String>,
    pub messages: Vec<Message>,
    pub max_output_tokens: Option<u32>,
}
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuxiliaryReply {
    pub text: String,
    pub stop_reason: ModelStopReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuxiliaryErrorCode {
    InvalidRequest,
    ModelUnavailable,
    Failed,
    Cancelled,
}
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct AuxiliaryError {
    pub code: AuxiliaryErrorCode,
    pub message: String,
}
impl From<HostError> for AuxiliaryError {
    fn from(error: HostError) -> Self {
        match error {
            HostError::Cancelled(message) => Self {
                code: AuxiliaryErrorCode::Cancelled,
                message,
            },
            HostError::Failed {
                kind: HostErrorKind::OwnerClosed,
                message,
                ..
            } => Self {
                code: AuxiliaryErrorCode::Cancelled,
                message,
            },
            error => Self {
                code: AuxiliaryErrorCode::Failed,
                message: error.to_string(),
            },
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DecisionOption {
    pub id: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DecisionQuestionSpec {
    pub id: String,
    pub instructions: String,
    pub options: Vec<DecisionOption>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelDecisionRequest {
    pub provider_id: String,
    pub model_id: String,
    pub state: String,
    pub questions: Vec<DecisionQuestionSpec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageSource>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionChoiceAnswer {
    pub choice: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probabilities: Option<BTreeMap<String, f64>>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelDecisionReply {
    pub answers: BTreeMap<String, DecisionChoiceAnswer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}

pub trait ModelDriver: Send + Sync + 'static {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream>;

    fn decide(
        &self,
        request: Arc<ModelDecisionRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelDecisionReply> {
        let _ = (request, connection, cancel);
        Box::pin(async {
            Err(HostError::classified(
                HostErrorKind::Unsupported,
                "Decision models are not supported by this driver",
            ))
        })
    }
}
pub struct ModelHost(pub Arc<dyn ModelDriver>);

pub use dim_agent_runtime::{
    CancelledFn, call_until_cancelled, cancelled_on, read_until_cancelled,
};

#[allow(
    clippy::type_complexity,
    reason = "matches the callback shape generated by rutis::service"
)]
pub(crate) async fn observe_cell<T: Clone + Send + Sync + 'static>(
    cell: &dim_agent_runtime::StateCell<T>,
    unloading: &CancellationToken,
    listener: Arc<
        dyn Fn(T) -> rutis::host::BoxFuture<'static, std::result::Result<(), rutis::Error>>
            + Send
            + Sync,
    >,
    cancelled: CancelledFn,
) {
    if unloading.is_cancelled() {
        return;
    }
    let cancel = CancellationToken::new();
    let _dropped = cancel.clone().drop_guard();
    let mut rx = cell.subscribe();
    let unloading = unloading.clone();
    let _ = call_until_cancelled(cancelled, cancel.clone(), async move {
        loop {
            let value = rx.borrow_and_update().clone();
            let delivered = tokio::select! {
                biased;
                _ = cancel.cancelled() => return Ok::<(), ()>(()),
                _ = unloading.cancelled() => return Ok(()),
                result = listener(value) => result,
            };
            if delivered.is_err() {
                return Ok(());
            }
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Ok(()),
                _ = unloading.cancelled() => return Ok(()),
                changed = rx.changed() => {
                    if changed.is_err() {
                        return Ok(());
                    }
                }
            }
        }
    })
    .await;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolConcurrency {
    Concurrent,
    Exclusive,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ToolExecutionContext {
    pub turn_id: String,
    pub request_id: String,
    pub branch_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_cwd: Option<String>,
}
pub trait ToolDriver: Send + Sync + 'static {
    fn definitions(&self) -> Vec<ToolDefinition> {
        Vec::new()
    }
    fn resolve_write(&self, call: ToolCall, _: CancellationToken) -> HostFuture<'_, ToolCall> {
        Box::pin(async move { Ok(call) })
    }
    fn concurrency(&self, _: &ToolCall) -> ToolConcurrency {
        ToolConcurrency::Exclusive
    }
    fn execute(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolResult>;
}
pub struct ToolHost(Arc<dyn ToolDriver>);

impl ToolHost {
    pub fn new(driver: Arc<dyn ToolDriver>) -> Self {
        Self(driver)
    }
}

#[rutis::service]
impl ToolHost {
    pub async fn execute(
        &self,
        call: ToolCall,
        caller: ToolExecutionContext,
        cancelled: CancelledFn,
    ) -> Result<ToolResult, HostError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        call_until_cancelled(
            cancelled,
            cancel.clone(),
            self.0.execute(call, caller, cancel),
        )
        .await
    }

    pub fn declarations(&self) -> Vec<dim_agent_types::ToolDefinition> {
        self.0.definitions()
    }

    pub async fn resolve_write(
        &self,
        call: ToolCall,
        cancelled: CancelledFn,
    ) -> Result<ToolCall, HostError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        call_until_cancelled(
            cancelled,
            cancel.clone(),
            self.0.resolve_write(call, cancel),
        )
        .await
    }

    pub fn ordering(&self, call: ToolCall) -> ToolConcurrency {
        self.0.concurrency(&call)
    }
}

#[derive(Clone)]
pub struct CompactionInput {
    pub replacement_limit: f64,
    pub history: Vec<HistoryEntry>,
    pub checkpoint: Option<CompactionCheckpoint>,
    pub request: Arc<ModelRequest>,
    pub model: Arc<dyn ContextModel>,
    pub retain_limit: Option<String>,
    pub cuts: Vec<CompactionCut>,
    pub trigger: CompactionTrigger,
    pub estimated_input_tokens: f64,
    pub baseline_source: BaselineSource,
    pub baseline_prompt_tokens: Option<f64>,
    pub delta_tokens: Option<f64>,
    pub provider_budget: Option<ProviderOutputBudgetFacts>,
    pub prior: Option<StrategyDiagnostics>,
    pub tool_effects: Vec<(usize, ToolEffect)>,
    pub summary_prompt: Arc<std::sync::OnceLock<Option<Arc<str>>>>,
    pub replan_chunk_tokens: Arc<std::sync::OnceLock<f64>>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactionCut {
    pub retain_from: String,
    pub entry: usize,
    pub within_limit: bool,
}
impl CompactionInput {
    pub fn cut(&self) -> Option<&CompactionCut> {
        self.cuts
            .iter()
            .rev()
            .find(|cut| cut.within_limit)
            .or_else(|| {
                self.cuts
                    .iter()
                    .rev()
                    .find(|cut| self.may_fall_back_to(cut))
            })
    }
    pub fn may_fall_back_to(&self, cut: &CompactionCut) -> bool {
        self.provider_budget.is_some() || cut.entry < self.history.len()
    }
}
#[derive(Debug, Clone)]
pub struct CompactionCheckpoint {
    pub retain_from: String,
    pub replacement: Arc<[Message]>,
    pub context_baseline: Arc<[ContextBaselineEntry]>,
    pub replacement_parts: Option<ReplacementParts>,
}
pub trait ContextModel: Send + Sync + 'static {
    fn context_window(&self) -> f64;
    fn output_tokens(&self) -> f64;
    fn threshold_tokens(&self) -> f64;
    fn compaction_budget(&self) -> f64 {
        (self.context_window() - self.output_tokens()).max(0.)
    }
    fn count_tokens(&self, request: &ModelRequest) -> f64;
    fn contribution_counter(&self) -> Option<&dyn ContextCounter> {
        None
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextContribution {
    pub serialized_bytes: u64,
    pub images: u64,
}

pub trait ContextCounter: Send + Sync {
    fn algorithm(&self) -> &str;
    fn fixed(
        &self,
        system: Option<&SystemPrompt>,
        tools: Option<&[ToolDefinition]>,
    ) -> ContextContribution;
    fn message(&self, message: &Message) -> ContextContribution;
    fn message_parts(&self, message: &Message) -> (ContextContribution, u64) {
        (self.message(message), 0)
    }
    fn replays_provider_output(&self) -> bool {
        false
    }
    fn replay_ratio(&self) -> f64 {
        self.estimate(ContextContribution {
            serialized_bytes: 1,
            images: 0,
        })
    }
    fn estimate(&self, contribution: ContextContribution) -> f64;
}
#[derive(Debug, Clone)]
pub struct StrategyDiagnostics {
    pub model_call_count: u64,
    pub model_usage: Option<Usage>,
    pub record: CompactionStrategyRecord,
}
impl StrategyDiagnostics {
    pub fn sum(&self, next: &Self) -> Self {
        let mut model_usage = self.model_usage.clone();
        if let Some(next) = next.model_usage.clone() {
            add_usage(&mut model_usage, next);
        }
        Self {
            model_call_count: self.model_call_count + next.model_call_count,
            model_usage,
            record: next.record.clone(),
        }
    }
}

pub(crate) fn add_usage(total: &mut Option<Usage>, usage: Usage) {
    match total {
        None => *total = Some(usage),
        Some(sum) => {
            sum.prompt_tokens += usage.prompt_tokens;
            sum.completion_tokens += usage.completion_tokens;
            sum.total_tokens += usage.total_tokens;
            let cache = |a: Option<f64>, b: Option<f64>| match (a, b) {
                (None, None) => None,
                (a, b) => Some(a.unwrap_or(0.) + b.unwrap_or(0.)),
            };
            sum.cache_read_tokens = cache(sum.cache_read_tokens, usage.cache_read_tokens);
            sum.cache_write_tokens = cache(sum.cache_write_tokens, usage.cache_write_tokens);
            sum.reasoning_tokens = cache(sum.reasoning_tokens, usage.reasoning_tokens);
        }
    }
}
#[derive(Debug, Clone)]
pub enum StrategyOutcome {
    Completed {
        retain_from: String,
        replacement: Vec<Message>,
        diagnostics: StrategyDiagnostics,
    },
    Skipped {
        reason: String,
        diagnostics: StrategyDiagnostics,
    },
    Failed {
        error: String,
        diagnostics: StrategyDiagnostics,
    },
}
pub trait CompactionStrategy: Send + Sync + 'static {
    fn name(&self) -> &str;
    fn replacement_size(&self, model: &dyn ContextModel, budget: f64) -> f64;
    fn compact(
        &self,
        input: CompactionInput,
        cancel: CancellationToken,
    ) -> HostFuture<'_, StrategyOutcome>;
}
pub struct CompactionStrategyHost(pub Option<Arc<dyn CompactionStrategy>>);
pub trait ResolveContextModel: Send + Sync + 'static {
    fn resolve(
        &self,
        request: Arc<ModelRequest>,
        cancel: CancellationToken,
    ) -> HostFuture<'_, Arc<dyn ContextModel>>;
}
pub struct ContextModelHost(pub Option<Arc<dyn ResolveContextModel>>);

pub const BLOB_REF_PREFIX: &str = "blob:";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputBlobRange {
    pub bytes: Vec<u8>,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredSessionFile {
    pub file_id: String,
    pub path: PathBuf,
    pub bytes: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionFileErrorCode {
    NotFound,
    Missing,
    Disappeared,
    Invalid,
    TooLarge,
    NodeUnavailable,
    Cancelled,
    Storage,
}
#[derive(Debug, Clone, thiserror::Error, serde::Serialize)]
#[error("{message}")]
pub struct SessionFileError {
    pub code: SessionFileErrorCode,
    pub message: String,
}
pub trait SessionFilesService: Send + Sync + 'static {
    fn uses_blob_store(&self) -> bool {
        false
    }

    fn reserve_output(
        &self,
        session_id: String,
        name: String,
    ) -> Pin<Box<dyn Future<Output = Result<Option<String>, SessionFileError>> + Send + '_>> {
        let _ = (session_id, name);
        Box::pin(async { Ok(None) })
    }

    fn store_output(
        &self,
        session_id: String,
        name: String,
        source: PathBuf,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Option<String>, SessionFileError>> + Send + '_>> {
        let _ = (session_id, name, source, cancel);
        Box::pin(async { Ok(None) })
    }

    fn read_output_range(
        &self,
        session_id: String,
        output_ref: String,
        offset: u64,
        length: u64,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<OutputBlobRange, SessionFileError>> + Send + '_>> {
        let _ = (session_id, output_ref, offset, length, cancel);
        Box::pin(async {
            Err(SessionFileError {
                code: SessionFileErrorCode::Missing,
                message: "Output blob reading is unavailable".into(),
            })
        })
    }

    fn import(
        &self,
        session_id: String,
        name: String,
        source: String,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<StoredSessionFile, SessionFileError>> + Send + '_>>
    {
        let _ = (session_id, name, source, cancel);
        Box::pin(async {
            Err(SessionFileError {
                code: SessionFileErrorCode::Invalid,
                message: "File import is unavailable".into(),
            })
        })
    }
    fn size(
        &self,
        session_id: String,
        file_id: String,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<u64, SessionFileError>> + Send + '_>> {
        Box::pin(async move {
            let mut offset = 0;
            loop {
                let chunk = self
                    .read(session_id.clone(), file_id.clone(), offset, cancel.clone())
                    .await?;
                if chunk.is_empty() {
                    return Ok(offset);
                }
                offset += chunk.len() as u64;
            }
        })
    }

    fn read(
        &self,
        session_id: String,
        file_id: String,
        offset: u64,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, SessionFileError>> + Send + '_>> {
        let _ = (session_id, file_id, offset, cancel);
        Box::pin(async {
            Err(SessionFileError {
                code: SessionFileErrorCode::Invalid,
                message: "File reading is unavailable".into(),
            })
        })
    }

    fn put(
        &self,
        session_id: String,
        name: String,
        content: Vec<u8>,
        cancel: CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<StoredSessionFile, SessionFileError>> + Send + '_>>;
    fn register(
        &self,
        session_id: String,
        path: PathBuf,
    ) -> Pin<Box<dyn Future<Output = Result<(), SessionFileError>> + Send + '_>>;
    fn owns(
        &self,
        session_id: String,
        path: PathBuf,
    ) -> Pin<Box<dyn Future<Output = Result<bool, SessionFileError>> + Send + '_>>;
    fn owned_paths(
        &self,
        session_id: String,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<PathBuf>, SessionFileError>> + Send + '_>>;
}
#[derive(Debug, Clone, thiserror::Error, serde::Serialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum SessionFileFailure {
    #[error("{message}")]
    NotFound { message: String },
    #[error("{message}")]
    Invalid { message: String },
    #[error("{message}")]
    TooLarge { message: String },
    #[error("{message}")]
    NodeUnavailable { message: String },
    #[error("{message}")]
    Cancelled { message: String },
    #[error("{message}")]
    Storage { message: String },
}
impl From<SessionFileError> for SessionFileFailure {
    fn from(error: SessionFileError) -> Self {
        let message = error.message;
        match error.code {
            SessionFileErrorCode::NotFound | SessionFileErrorCode::Disappeared => {
                Self::NotFound { message }
            }
            SessionFileErrorCode::Missing => Self::Storage { message },
            SessionFileErrorCode::Invalid => Self::Invalid { message },
            SessionFileErrorCode::TooLarge => Self::TooLarge { message },
            SessionFileErrorCode::NodeUnavailable => Self::NodeUnavailable { message },
            SessionFileErrorCode::Cancelled => Self::Cancelled { message },
            SessionFileErrorCode::Storage => Self::Storage { message },
        }
    }
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PutSessionFile {
    pub session_id: String,
    pub name: String,
    pub content: String,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportSessionFile {
    pub session_id: String,
    pub name: String,
    pub source: String,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionFileRef {
    pub session_id: String,
    pub file_id: String,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadSessionFile {
    pub session_id: String,
    pub file_id: String,
    pub offset: u64,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionFilePage {
    pub data: String,
    pub eof: bool,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionFilePath {
    pub session_id: String,
    pub path: String,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionFileSession {
    pub session_id: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SessionFileRegistered {}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SessionFileOwns {
    pub owned: bool,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SessionFilePaths {
    pub paths: Vec<PathBuf>,
}

pub struct SessionFiles(Arc<dyn SessionFilesService>);

impl AsRef<dyn SessionFilesService> for SessionFiles {
    fn as_ref(&self) -> &dyn SessionFilesService {
        self.0.as_ref()
    }
}

#[derive(Debug, Clone)]
pub enum InputFileError {
    Missing { file_id: String, image: bool },
    Storage(String),
    Invalid(String),
    Cancelled(String),
}

impl SessionFiles {
    pub fn new(service: Arc<dyn SessionFilesService>) -> Self {
        Self(service)
    }

    async fn file_size(
        files: Option<&Self>,
        session: &str,
        file_id: &str,
        image: bool,
        cancel: &CancellationToken,
    ) -> Result<u64, InputFileError> {
        let files = files
            .ok_or_else(|| InputFileError::Invalid("Session file service is unavailable".into()))?;
        files
            .0
            .size(session.into(), file_id.to_owned(), cancel.clone())
            .await
            .map_err(|error| match error.code {
                SessionFileErrorCode::Cancelled => InputFileError::Cancelled(error.message),
                SessionFileErrorCode::NodeUnavailable | SessionFileErrorCode::Storage => {
                    InputFileError::Storage(error.message)
                }
                SessionFileErrorCode::Missing => InputFileError::Missing {
                    file_id: file_id.to_owned(),
                    image,
                },
                _ => InputFileError::Invalid(error.message),
            })
    }

    pub async fn image_sizes(
        files: Option<&Self>,
        session: &str,
        blocks: &[ContentBlock],
        cancel: &CancellationToken,
    ) -> Result<Vec<(String, u64)>, InputFileError> {
        let mut images = Vec::new();
        for block in blocks {
            let ContentBlock::Image { source } = block else {
                continue;
            };
            if source.source_type != ImageSourceType::File {
                return Err(InputFileError::Invalid(
                    "Import images before submitting their file references".into(),
                ));
            }
            let file_id = source
                .file_id
                .clone()
                .ok_or_else(|| InputFileError::Invalid("Image file id is missing".into()))?;
            if source.data.is_some() || source.url.is_some() {
                return Err(InputFileError::Invalid(
                    "A file image carries only a file reference".into(),
                ));
            }
            let bytes = Self::file_size(files, session, &file_id, true, cancel).await?;
            images.push((source.media_type.clone(), bytes));
        }
        Ok(images)
    }
    pub async fn validate_uploads(
        files: Option<&Self>,
        session: &str,
        blocks: &[ContentBlock],
        cancel: &CancellationToken,
    ) -> Result<(), InputFileError> {
        for block in blocks {
            let ContentBlock::Attachment {
                text,
                file_id,
                name,
                media_type,
                bytes,
            } = block
            else {
                continue;
            };
            if name.is_empty()
                || name.len() > 255
                || name.contains(['/', '\\'])
                || name.chars().any(char::is_control)
                || text.is_empty()
                || media_type.as_ref().is_some_and(|mime| mime.len() > 255)
            {
                return Err(InputFileError::Invalid(
                    "Invalid attachment display fields".into(),
                ));
            }
            let size = Self::file_size(files, session, file_id, false, cancel).await?;
            if *bytes != size {
                return Err(InputFileError::Invalid(
                    "Attachment byte count differs from the Session file".into(),
                ));
            }
        }
        Ok(())
    }

    pub async fn validate_images(
        files: Option<&Self>,
        session: &str,
        blocks: &[ContentBlock],
        cancel: &CancellationToken,
    ) -> Result<(), InputFileError> {
        const MAX_IMAGES: usize = 20;
        let count = blocks
            .iter()
            .filter(|block| matches!(block, ContentBlock::Image { .. }))
            .count();
        if count > MAX_IMAGES {
            return Err(InputFileError::Invalid(
                "At most 20 images may be submitted".into(),
            ));
        }
        for block in blocks {
            if let ContentBlock::Image { source } = block
                && source.file_id.as_deref() == Some("")
            {
                return Err(InputFileError::Invalid("Image file id is missing".into()));
            }
        }
        let images = Self::image_sizes(files, session, blocks, cancel).await?;
        let images: Vec<(&str, u64)> = images
            .iter()
            .map(|(media_type, bytes)| (media_type.as_str(), *bytes))
            .collect();
        crate::file_storage::images::RequestImageBudget::new(None)
            .check_submission(
                &images,
                crate::file_storage::images::ImageDestination {
                    protocol: None,
                    preset: None,
                },
            )
            .map_err(|error| InputFileError::Invalid(error.to_string()))?;
        Ok(())
    }
}

pub struct IdentityContext;
impl PrepareContext for IdentityContext {
    fn prepare(
        &self,
        request: Arc<ModelRequest>,
        _: ContextSource,
        cancel: CancellationToken,
    ) -> HostFuture<'_, Arc<ModelRequest>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                Err(HostError::Cancelled("Context preparation cancelled".into()))
            } else {
                Ok(request)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lost_and_foreign_files_keep_their_public_codes_on_the_plugin_face() {
        use serde_json::json;
        let lost = SessionFileFailure::from(SessionFileError {
            code: SessionFileErrorCode::Missing,
            message: "Session file is missing".into(),
        });
        assert_eq!(
            serde_json::to_value(lost).unwrap(),
            json!({"code": "storage", "message": "Session file is missing"})
        );
        for code in [
            SessionFileErrorCode::NotFound,
            SessionFileErrorCode::Disappeared,
        ] {
            let failure = SessionFileFailure::from(SessionFileError {
                code,
                message: "Session file not found".into(),
            });
            assert_eq!(
                serde_json::to_value(failure).unwrap(),
                json!({"code": "not_found", "message": "Session file not found"})
            );
        }
    }
}
