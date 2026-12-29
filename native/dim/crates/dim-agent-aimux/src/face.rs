use crate::AimuxModels;
use crate::plugin::ConfiguredConnection;
use dim_agent_capabilities::host::{
    HostError, HostErrorKind, HostFuture, ModelDecisionReply, ModelDecisionRequest,
    ModelFailurePolicy, ModelHost, ModelPortError, ResolveModelConnection,
};
use dim_agent_capabilities::model_provider::auxiliary::{self as auxiliary_model, Collected};
use dim_agent_capabilities::model_provider::service::{
    AdoptStartupFn, AdoptStartupReply, AdoptStartupRequest, CredentialReply, CredentialRequest,
    InvokeMode, InvokeReply, InvokeRequest, MediaRouteReply, MediaRouteRequest, PreferencesRequest,
    ProviderOperations, ResolveRequest, SelectableReply, SelectableRequest,
};
use dim_agent_capabilities::model_provider::{RecoveryContext, invoke_with_recovery};
use dim_agent_types::{ModelId, ModelSelection};
use std::sync::Arc;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

pub(crate) struct ConfiguredFace {
    pub(crate) models: Arc<AimuxModels>,
    pub(crate) connection: Arc<ConfiguredConnection>,
    pub(crate) host: Arc<ModelHost>,
}

struct OncePolicy;

impl ModelFailurePolicy for OncePolicy {
    fn forbids_retry(&self, _error: &HostError) -> bool {
        true
    }
}

fn unavailable() -> HostError {
    HostError::classified(HostErrorKind::Unsupported, "Model is unavailable")
}

impl ProviderOperations for ConfiguredFace {
    fn resolve(
        &self,
        request: ResolveRequest,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelSelection> {
        self.connection.resolve(request, cancel)
    }

    fn preferences(
        &self,
        _request: PreferencesRequest,
        _cancel: CancellationToken,
    ) -> HostFuture<'_, ModelSelection> {
        Box::pin(async {
            Err(HostError::classified(
                HostErrorKind::InvalidRequest,
                "The configured model file declares its configuration",
            ))
        })
    }

    fn selectable(
        &self,
        _request: SelectableRequest,
        cancel: CancellationToken,
    ) -> HostFuture<'_, SelectableReply> {
        let models = self.models.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(HostError::Cancelled("selectable models cancelled".into()));
            }
            Ok(SelectableReply {
                models: models.selectable(),
                default: Some(models.default_model().clone()),
                modality: Vec::new(),
            })
        })
    }

    fn invoke(
        &self,
        request: InvokeRequest,
        cancel: CancellationToken,
    ) -> HostFuture<'_, InvokeReply> {
        self.invoke_observed(
            request,
            Instant::now(),
            auxiliary_model::FirstChunkTiming::default(),
            cancel,
        )
    }

    fn invoke_observed(
        &self,
        request: InvokeRequest,
        started: Instant,
        first_chunk: auxiliary_model::FirstChunkTiming,
        cancel: CancellationToken,
    ) -> HostFuture<'_, InvokeReply> {
        let models = self.models.clone();
        let connection = self.connection.clone();
        let host = self.host.clone();
        Box::pin(async move {
            if connection.generation.is_cancelled() {
                return Err(HostError::classified(
                    HostErrorKind::OwnerClosed,
                    "Model catalog owner is closed",
                ));
            }
            let InvokeRequest { mut request, mode } = request;
            let model = ModelId {
                provider_id: request.provider_id.clone(),
                model_id: request.model_id.clone(),
            };
            let entry = models
                .get(&model.provider_id, &model.model_id)
                .map_err(|_| {
                    HostError::classified(HostErrorKind::Unsupported, "Model is unavailable")
                })?;
            let config = request.config.get_or_insert_with(|| entry.defaults.clone());
            config.max_tokens = Some(
                config
                    .max_tokens
                    .map_or(entry.output_allowance as f64, |max| {
                        max.min(entry.output_allowance as f64)
                    }),
            );
            if request.messages.is_empty() {
                return Err(HostError::classified(
                    HostErrorKind::InvalidRequest,
                    "messages must not be empty",
                ));
            }
            if request
                .config
                .as_ref()
                .and_then(|config| config.max_tokens)
                .is_some_and(|max| max <= 0.0)
            {
                return Err(HostError::classified(
                    HostErrorKind::InvalidRequest,
                    "maxOutputTokens must be positive",
                ));
            }
            let request = Arc::new(request);
            let images = auxiliary_model::explicit_images(&request)?;
            let mut resolved = ResolveModelConnection::resolve(
                connection.as_ref(),
                request.clone(),
                cancel.clone(),
            )
            .await?;
            let destination = resolved.connection.image_destination();
            for source in images {
                auxiliary_model::require_sendable_image(
                    destination.protocol,
                    destination.preset,
                    &source.media_type,
                )?;
            }
            if mode == InvokeMode::Once {
                resolved.failure_policy = Some(Arc::new(OncePolicy));
            }
            let mut observer = auxiliary_model::FirstChunkObserver {
                started,
                first_chunk,
            };
            let result = invoke_with_recovery(
                &host,
                &request,
                RecoveryContext::Standalone,
                resolved,
                &cancel,
                &mut observer,
                |stream, observer, _, _| {
                    Box::pin(auxiliary_model::collect_observed(
                        stream,
                        observer.started,
                        &observer.first_chunk,
                    ))
                },
            )
            .await;
            auxiliary_model::record(&model, started, result.as_ref());
            result.map(
                |Collected {
                     text,
                     stop_reason,
                     usage,
                 }| InvokeReply {
                    text,
                    stop_reason,
                    usage,
                },
            )
        })
    }

    fn decide(
        &self,
        request: ModelDecisionRequest,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelDecisionReply> {
        let models = self.models.clone();
        let connection = self.connection.clone();
        let host = self.host.clone();
        Box::pin(async move {
            if connection.generation.is_cancelled() {
                return Err(HostError::classified(
                    HostErrorKind::OwnerClosed,
                    "Model catalog owner is closed",
                ));
            }
            if request.questions.is_empty() {
                return Err(HostError::classified(
                    HostErrorKind::InvalidRequest,
                    "Decision request must include at least one question",
                ));
            }
            let _entry = models
                .get(&request.provider_id, &request.model_id)
                .map_err(|_| unavailable())?;
            let probe = Arc::new(dim_agent_types::ModelRequest {
                provider_id: request.provider_id.clone(),
                model_id: request.model_id.clone(),
                system: None,
                messages: Vec::new(),
                tools: None,
                config: None,
                metadata: None,
                capability_snapshot: None,
            });
            let resolved =
                ResolveModelConnection::resolve(connection.as_ref(), probe, cancel.clone()).await?;
            host.0
                .decide(Arc::new(request), resolved.connection, cancel)
                .await
        })
    }

    fn media_route(
        &self,
        _request: MediaRouteRequest,
        _cancel: CancellationToken,
    ) -> HostFuture<'_, MediaRouteReply> {
        Box::pin(async { Err(unavailable()) })
    }

    fn credential(
        &self,
        _request: CredentialRequest,
        _cancel: CancellationToken,
    ) -> HostFuture<'_, CredentialReply> {
        Box::pin(async { Err(unavailable()) })
    }

    fn adopt_startup(
        &self,
        _request: AdoptStartupRequest,
        _adopt: AdoptStartupFn,
        _cancel: CancellationToken,
    ) -> rutis::host::BoxFuture<'_, Result<AdoptStartupReply, ModelPortError>> {
        Box::pin(async {
            Err(ModelPortError::ModelUnavailable {
                message: "The configured model file has no startup admission".into(),
            })
        })
    }
}
