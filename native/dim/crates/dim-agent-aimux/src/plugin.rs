use crate::{AimuxModels, ModelRequestRecording, driver::AimuxDriver, identity::ModelIdentity};
use dim_agent_capabilities::host::*;
use dim_agent_runtime::{Names, SessionConfig, SessionScope};
use dim_agent_types::{Message, SystemPrompt, ToolDefinition};
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, ErrorKind, Key, TypeKey};
use rutis::{Ctx, Plugin};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub struct AimuxPlugin {
    files: Option<Key<SessionFiles>>,
    identity: ModelIdentity,
    recording: Option<ModelRequestRecording>,
}
impl AimuxPlugin {
    pub fn with_files(files: Key<SessionFiles>) -> Self {
        Self {
            files: Some(files),
            ..Self::default()
        }
    }
    pub fn with_identity(mut self, identity: ModelIdentity) -> Self {
        self.identity = identity;
        self
    }
    pub fn with_recording(mut self, recording: ModelRequestRecording) -> Self {
        self.recording = Some(recording);
        self
    }
}
impl DynPlugin for AimuxPlugin {
    fn name(&self) -> &str {
        "Aimux"
    }
    fn injects(&self) -> Vec<TypeKey> {
        self.files.iter().map(Key::erase).collect()
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let files = self
                .files
                .as_ref()
                .map(|key| ctx.require_at(key))
                .transpose()?;
            let identity = self.identity.clone();
            let recording = self.recording.clone().or_else(|| {
                ctx.get::<ModelRequestRecording>()
                    .map(|shared| (*shared).clone())
            });
            let driver =
                AimuxDriver::with_recording(ctx.cancellation_token(), files, identity, recording)
                    .map_err(|error| rutis::Error::from(ErrorKind::PluginFailed(error.into())))?;
            let owned = driver.clone();
            if let Err(error) = ctx.effect(move || async move {
                owned.close().await;
                Ok(())
            }) {
                driver.close().await;
                return Err(error);
            }
            ctx.provide(ModelHost(driver))?;
            Ok(Effect::Done)
        })
    }
}

pub struct ConfiguredModelsPlugin(pub Arc<AimuxModels>);
impl Plugin for ConfiguredModelsPlugin {
    type Deps = (Arc<ModelHost>,);
    fn name(&self) -> &str {
        "ConfiguredModels"
    }
    async fn apply(&self, ctx: &Ctx, (host,): Self::Deps) -> rutis::Result {
        ctx.provide_as::<AimuxModels>(self.0.clone())?;
        let resolver = Arc::new(ConfiguredConnection {
            models: self.0.clone(),
            generation: ctx.cancellation_token(),
        });
        ctx.provide(ProviderConnectionResolver(resolver.clone()))?;
        ctx.provide(ModalityConnectionHost(resolver.clone()))?;
        let face = dim_agent_capabilities::model_provider::service::ProviderService::with_emitter(
            Arc::new(crate::face::ConfiguredFace {
                models: self.0.clone(),
                connection: resolver,
                host,
            }),
            ctx,
        );
        ctx.provide(face)?;
        Ok(())
    }
}

pub(crate) struct ConfiguredConnection {
    pub(crate) models: Arc<AimuxModels>,
    pub(crate) generation: CancellationToken,
}
impl ConfiguredConnection {
    pub(crate) fn resolve(
        &self,
        request: dim_agent_capabilities::model_provider::service::ResolveRequest,
        cancel: CancellationToken,
    ) -> HostFuture<'static, dim_agent_types::ModelSelection> {
        let models = self.models.clone();
        let generation = self.generation.clone();
        Box::pin(async move {
            if generation.is_cancelled() {
                return Err(HostError::classified(
                    HostErrorKind::OwnerClosed,
                    "Model catalog owner is closed",
                ));
            }
            if cancel.is_cancelled() {
                return Err(HostError::Cancelled("Model selection cancelled".into()));
            }
            let id = request
                .explicit
                .unwrap_or_else(|| models.default_model().clone());
            let model = models.get(&id.provider_id, &id.model_id).map_err(|error| {
                HostError::classified(HostErrorKind::NoAvailableModel, error.to_string())
            })?;
            if request.reasoning_effort.is_some() {
                return Err(HostError::classified(
                    HostErrorKind::InvalidRequest,
                    "Reasoning effort requires a catalog with capability declarations",
                ));
            }
            Ok(dim_agent_types::ModelSelection {
                provider_id: id.provider_id,
                model_id: id.model_id,
                capability_snapshot: None,
                config: Some(model.defaults.clone()),
                metadata: Some(dim_agent_types::RequestMetadata {
                    extensions: serde_json::Map::from_iter([(
                        "providerProtocol".into(),
                        serde_json::json!(model.kind),
                    )]),
                    ..Default::default()
                }),
            })
        })
    }
}
impl ResolveModelConnection for ConfiguredConnection {
    fn resolve(
        &self,
        request: Arc<dim_agent_types::ModelRequest>,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ResolvedModelConnection> {
        Box::pin(async move {
            if self.generation.is_cancelled() {
                return Err(HostError::classified(
                    HostErrorKind::OwnerClosed,
                    "Model catalog owner is closed",
                ));
            }
            if cancel.is_cancelled() {
                return Err(HostError::Cancelled(
                    "Connection resolution cancelled".into(),
                ));
            }
            let model = self.models.get(&request.provider_id, &request.model_id)?;
            let credential = model
                .api_key_env
                .as_deref()
                .map(|name| {
                    let key = std::env::var(name)
                        .ok()
                        .filter(|key| !key.is_empty())
                        .ok_or_else(|| {
                            HostError::classified(
                                HostErrorKind::InvalidRequest,
                                format!("Missing credential environment variable: {name}"),
                            )
                        })?;
                    http::HeaderValue::from_str(&format!("Bearer {key}")).map_err(|_| {
                        HostError::classified(
                            HostErrorKind::InvalidRequest,
                            "Invalid credential header",
                        )
                    })?;
                    Ok::<String, HostError>(key)
                })
                .transpose()?;
            Ok(ResolvedModelConnection {
                failure_policy: None,
                recovery: None,
                connection: ModelConnection::Http(HttpModelConnection {
                    protocol: model.kind,
                    base_url: model.base_url.clone(),
                    network: model.network.clone(),
                    headers: model.headers.clone(),
                    bearer: if matches!(
                        model.kind,
                        ModelProtocol::Anthropic | ModelProtocol::Gemini
                    ) {
                        None
                    } else {
                        credential.clone()
                    },
                    api_key: if matches!(
                        model.kind,
                        ModelProtocol::Anthropic | ModelProtocol::Gemini
                    ) {
                        credential
                    } else {
                        None
                    },
                    preset: model.preset.clone(),
                }),
            })
        })
    }
}

impl ResolveModalityConnection for ConfiguredConnection {
    fn resolve_for_modality(
        &self,
        target: ModalityTarget,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModalityConnection> {
        Box::pin(async move {
            if self.generation.is_cancelled() {
                return Err(HostError::classified(
                    HostErrorKind::OwnerClosed,
                    "Model catalog owner is closed",
                ));
            }
            if cancel.is_cancelled() {
                return Err(HostError::Cancelled(
                    "Connection resolution cancelled".into(),
                ));
            }
            self.models
                .get(&target.target.provider_id, &target.target.model_id)?;
            Err(undeclared_modality_operation(&target.operation))
        })
    }
}

pub struct ConfiguredModelPlugin {
    prepare: Key<PrepareModelHost>,
    models: Key<AimuxModels>,
    scope: Key<SessionScope>,
}
impl ConfiguredModelPlugin {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            prepare: names.key()?,
            models: names.key()?,
            scope: names.key()?,
        })
    }
}
impl DynPlugin for ConfiguredModelPlugin {
    fn name(&self) -> &str {
        "ConfiguredModel"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.models.erase(), self.scope.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let models = ctx.require_at(&self.models)?;
            let scope = ctx.require_at(&self.scope)?;
            let description = scope.describe().map_err(|error| {
                rutis::Error::msg(format!("Session description unavailable: {error}"))
            })?;
            let model = description.config.model.clone();
            let config = Arc::new(description.config);
            let defaults = models
                .get(&model.provider_id, &model.model_id)
                .map_err(|error| {
                    if description.restored && !models.has_provider(&model.provider_id) {
                        return rutis::Error::from(ErrorKind::PluginFailed(
                            crate::session_profile_mismatch(&model.provider_id).into(),
                        ));
                    }
                    rutis::Error::from(ErrorKind::Validation {
                        issues: vec![error.to_string()],
                    })
                })?
                .defaults
                .clone();
            ctx.provide_at(
                self.prepare.clone(),
                Arc::new(PrepareModelHost(Arc::new(Prepare {
                    config,
                    identity: scope.clone(),
                    defaults,
                }))),
            )?;
            Ok(Effect::Done)
        })
    }
}

pub(crate) const REQUEST_ID_EXTENSION: &str = "requestId";

struct Prepare {
    config: Arc<SessionConfig>,
    identity: Arc<SessionScope>,
    defaults: dim_agent_types::ModelConfig,
}
impl PrepareModel for Prepare {
    fn prepare(
        &self,
        turn_id: &str,
        request_id: &str,
        _: &[Arc<Message>],
        available_tools: &[ToolDefinition],
    ) -> Result<ModelSettings, HostError> {
        let mut settings =
            ModelSettings::new(&self.config.model.provider_id, &self.config.model.model_id);
        settings.capability_snapshot = self.config.model.capability_snapshot.clone();
        settings.config = dim_agent_capabilities::context::model::adopted_config(
            settings.capability_snapshot.as_ref(),
            Some(self.config.model.config.as_ref().unwrap_or(&self.defaults)),
        );
        settings.system = (!self.config.system_prompt.is_empty())
            .then(|| SystemPrompt::Text(self.config.system_prompt.clone()));
        settings.tools = Some(available_tools.to_vec());
        let mut metadata = self.config.model.metadata.clone().unwrap_or_default();
        metadata.session_id = Some(self.identity.session_id().clone());
        metadata.turn_id = Some(turn_id.into());
        metadata
            .extensions
            .insert(REQUEST_ID_EXTENSION.into(), request_id.into());
        settings.metadata = Some(metadata);
        Ok(settings)
    }
}
