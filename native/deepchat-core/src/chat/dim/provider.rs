//! Select a transport at the request boundary. Credentials never enter a
//! ModelSelection, SessionConfig, prompt, or timeline event.
use super::*;
use crate::oauth::StoredOAuthTokens;
use crate::providers::{ProviderRecord, default_base_url_for_provider};
use capabilities::model_provider::{RecoveryContext, auxiliary, invoke_with_recovery, service::*};
use sha2::{Digest, Sha256};
use types::{ModelCapabilitySnapshot, ModelId, ModelRequest, ModelSelection};

#[derive(Clone)]
pub(super) struct Catalog {
    pub registry: Arc<Registry>,
    pub providers: Arc<ProviderCatalogService>,
    pub llm: Arc<NativeLlmEngine>,
    pub aimux: Arc<ModelHost>,
    assistant: Option<(Arc<SessionService>, String)>,
}

pub(super) async fn install(
    builder: &mut AgentBuilder,
    root: &Ctx,
    rt: &Runtime,
) -> Result<Arc<Catalog>, String> {
    // Aimux and the desktop transport share the same Dim retry, output and
    // permission pipeline. Isolate its driver so there is only one ModelHost.
    let wire = root.isolate(Key::<ModelHost>::of(), "Aimux");
    (&wire.plugin(dim_agent_aimux::AimuxPlugin::default()))
        .await
        .map_err(|e| e.to_string())?;
    let models = Arc::new(Catalog {
        registry: rt.registry.clone(),
        assistant: None,
        providers: rt.providers.clone(),
        llm: rt.llm.clone(),
        aimux: wire
            .get::<ModelHost>()
            .ok_or("Aimux transport not installed")?,
    });
    builder
        .process_value(Arc::new(ModelHost(models.clone())))
        .process_value(Arc::new(ProviderConnectionResolver(models.clone())));
    Ok(models)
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
    pub(super) fn session(&self, p: &Product) -> ProviderService {
        let mut scoped = self.clone();
        scoped.assistant = Some((p.sessions.clone(), p.agent_id.clone()));
        ProviderService::new(Arc::new(scoped))
    }

    fn model(&self, target: &ModelId) -> ModelSelection {
        let caps = self
            .providers
            .resolve_model_capabilities(&target.provider_id, &target.model_id);
        let params = self.providers.resolve_effective_generation_params(
            &target.provider_id,
            &target.model_id,
            &Value::Null,
        );
        selection(&target.provider_id, &target.model_id, &caps, &params)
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
                && let Some((sessions, agent)) = &self.assistant
                && let Some(model) = title::agent_model(sessions, agent)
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
            let Some((source, tokens)) = self.providers.oauth_session(&provider) else {
                let secret = if provider.api_key.is_empty() {
                    String::new()
                } else {
                    self.providers
                        .resolve_outbound_bearer(&provider)
                        .await
                        .map_err(|_| HostError::failed("Provider authentication failed"))?
                };
                let connection = connection(&self.providers, &provider, secret)?;
                return Ok(ResolvedModelConnection {
                    connection,
                    failure_policy: None,
                    recovery: None,
                });
            };
            let lease =
                Lease::bind(self.providers.clone(), provider, source, tokens, &cancel).await?;
            Ok(ResolvedModelConnection {
                connection: lease.connection,
                failure_policy: None,
                recovery: Some(lease.recovery),
            })
        })
    }
}

// A lease belongs to a single resolved request. Only compare opaque
// fingerprints. Never attach credentials to request or session metadata.
struct Lease {
    providers: Arc<ProviderCatalogService>,
    provider: ProviderRecord,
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
        Ok(RecoveredModelConnection {
            connection: connection(&providers, &provider, secret)?,
            recovery: Arc::new(Self {
                providers,
                provider,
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

// The desktop transport still receives a request-scoped connection. In
// particular, a Copilot exchange must not be repeated during stream startup.
pub(super) const DESKTOP_PRESET: &str = "deepchat/";

fn desktop_connection(p: &ProviderRecord, secret: String) -> ModelConnection {
    let protocol = match p.api_type.as_str() {
        "anthropic" => ModelProtocol::Anthropic,
        "gemini" | "vertex" => ModelProtocol::Gemini,
        "openai-responses" => ModelProtocol::OpenaiResponses,
        "aws-bedrock" => ModelProtocol::Bedrock,
        _ => ModelProtocol::OpenaiCompatible,
    };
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

fn connection(
    providers: &ProviderCatalogService,
    p: &ProviderRecord,
    secret: String,
) -> Result<ModelConnection, HostError> {
    // Vendor-specific endpoint rewriting, custom protocol flags, signed
    // requests and explicit no-proxy policy stay with the desktop adapter.
    let proxy = providers.proxy_settings();
    if p.custom || proxy.mode == "none" {
        return Ok(desktop_connection(p, secret));
    }
    let protocol = match (p.id.as_str(), p.api_type.as_str()) {
        ("openai" | "chatgpt", "openai-responses" | "chatgpt") => ModelProtocol::OpenaiResponses,
        ("openai", "openai" | "openai-completions") => ModelProtocol::OpenaiChat,
        ("anthropic", "anthropic") => ModelProtocol::Anthropic,
        ("gemini", "gemini") => ModelProtocol::Gemini,
        ("grok" | "xai-grok", _) => ModelProtocol::Xai,
        _ => return Ok(desktop_connection(p, secret)),
    };
    let base = if p.base_url.trim().is_empty() {
        default_base_url_for_provider(&p.id).unwrap_or_default()
    } else {
        p.base_url.trim()
    };
    let mut base = base.trim_end_matches('/').to_owned();
    if url::Url::parse(&base).is_err() {
        return Err(HostError::failed("Invalid model endpoint"));
    }
    match protocol {
        ModelProtocol::Anthropic if !base.ends_with("/v1") => base.push_str("/v1"),
        ModelProtocol::Gemini if !base.ends_with("/v1beta") && !base.ends_with("/v1") => {
            base.push_str("/v1beta")
        }
        _ => {}
    }
    let key = matches!(protocol, ModelProtocol::Anthropic | ModelProtocol::Gemini);
    let (api_key, bearer) = if secret.is_empty() {
        (None, None)
    } else if key {
        (Some(secret), None)
    } else {
        (None, Some(secret))
    };
    Ok(ModelConnection::Http(HttpModelConnection {
        protocol,
        base_url: base,
        network: ModelNetwork {
            timeout_ms: Some(300_000),
            proxy: (proxy.mode == "custom" && !proxy.custom_proxy_url.is_empty())
                .then_some(proxy.custom_proxy_url),
            ..Default::default()
        },
        headers: p.custom_headers.clone(),
        api_key,
        bearer,
        preset: None,
    }))
}
