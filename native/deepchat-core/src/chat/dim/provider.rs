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
    ChatMessageInput, LlmCompletionResult, LlmStreamChunk, decode_multimodal_content,
    resolve_openai_request_base_url, resolve_zenmux_anthropic_base_url,
};
use crate::oauth::StoredOAuthTokens;
use crate::providers::{
    ProviderRecord, default_base_url_for_provider, default_provider_headers,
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

pub(super) fn selection(
    provider: &str,
    model: &str,
    caps: &ModelCapabilities,
    params: &EffectiveGenerationParams,
) -> ModelSelection {
    let mut capabilities =
        types::ModelCapabilities::with_limits(params.context_length, params.max_tokens);
    capabilities.tool_calling = caps.function_call;
    capabilities.reasoning = caps.reasoning;
    capabilities.vision = caps.vision;
    if caps.vision {
        capabilities.modalities.push("image".into());
    }
    let reasoning = if params.reasoning_effort.is_some() || params.thinking_budget.is_some() {
        Some(types::ProviderReasoningConfig {
            effort: params.reasoning_effort.clone(),
            budget_tokens: params.thinking_budget.filter(|n| *n > 0).map(|n| n as f64),
            ..Default::default()
        })
    } else {
        None
    };
    ModelSelection {
        provider_id: provider.into(),
        model_id: model.into(),
        capability_snapshot: Some(ModelCapabilitySnapshot {
            target: ModelId {
                provider_id: provider.into(),
                model_id: model.into(),
            },
            capabilities,
            reasoning: None,
            service_tier: None,
        }),
        metadata: None,
        config: Some(types::ModelConfig {
            max_tokens: Some(params.max_tokens as f64),
            temperature: params.temperature,
            top_p: params.top_p,
            reasoning,
            ..Default::default()
        }),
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
        selection(&target.provider_id, &target.model_id, &caps, &params)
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
            let mut selected = self.model(&target);
            if let Some(effort) = request.reasoning_effort {
                selected
                    .config
                    .get_or_insert_default()
                    .reasoning
                    .get_or_insert_default()
                    .effort = Some(effort);
            }
            Ok(selected)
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
            let mut config = current.config;
            if let Some(update) = request.update.reasoning_effort {
                config
                    .get_or_insert_default()
                    .reasoning
                    .get_or_insert_default()
                    .effort = match update {
                    types::PreferenceUpdate::Clear(_) => None,
                    types::PreferenceUpdate::Value(effort) => Some(effort),
                };
            }
            Ok(ModelSelection {
                provider_id: current.provider_id,
                model_id: current.model_id,
                config,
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
    let Some((source, tokens)) = providers.oauth_session(provider) else {
        let secret = if provider.api_key.is_empty() {
            String::new()
        } else {
            providers
                .resolve_outbound_bearer(provider)
                .await
                .map_err(|_| HostError::failed("Provider authentication failed"))?
        };
        let connection = connection_for_provider(providers, provider, model_id, secret)?;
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
            resolve_provider_connection(&self.providers, &provider, &request.model_id, &cancel)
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
        let conn = connection_for_provider(&providers, &provider, &model_id, secret)?;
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
            timeout_ms: Some(300_000),
            proxy: proxy_url,
            ..Default::default()
        },
        headers: merged_provider_headers(p),
        auth,
    }))
}

fn aimux_preset_for_provider(p: &ProviderRecord, protocol: ModelProtocol) -> Option<String> {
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
    let proxy = providers.proxy_settings();
    let proxy_url = proxy
        .custom_url()
        .map_err(HostError::failed)?
        .map(str::to_owned);

    if !can_route_via_aimux(p, model_id) {
        return Ok(desktop_connection(p, model_id, secret));
    }

    if p.api_type == "workers-ai" || p.id == "cloudflare" {
        resolve_workers_ai_api_root(&p.base_url).map_err(HostError::failed)?;
    }

    let protocol = protocol_for_provider(p, model_id);
    if protocol == ModelProtocol::Bedrock {
        return resolve_bedrock_connection(providers, p, secret, proxy_url);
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
            timeout_ms: Some(300_000),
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
            let conn = resolve_bedrock_connection(providers, provider, secret.to_owned(), None)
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
        for (item, vec) in items.iter().zip(result.embeddings.into_iter()) {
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
    let connection = connection_for_provider(providers, provider, model_id, secret)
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

    let reasoning = if params.reasoning_effort.is_some() || params.thinking_budget.is_some() {
        Some(types::ProviderReasoningConfig {
            effort: params.reasoning_effort.clone(),
            budget_tokens: params.thinking_budget.filter(|n| *n > 0).map(|n| n as f64),
            ..Default::default()
        })
    } else {
        None
    };

    let request = Arc::new(ModelRequest {
        provider_id: provider.id.clone(),
        model_id: model_id.to_owned(),
        messages: dim_messages,
        system,
        tools: dim_tools,
        config: Some(types::ModelConfig {
            max_tokens: Some(params.max_tokens as f64),
            temperature: params.temperature,
            top_p: params.top_p,
            reasoning,
            ..Default::default()
        }),
        capability_snapshot: None,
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
}
