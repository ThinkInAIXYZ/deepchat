use crate::host::{
    CancelledFn, HostError, HostErrorKind, HostFuture, ModelDecisionReply, ModelDecisionRequest,
    ModelPortError, ModelStopReason, RealtimeDeclaration,
};
use dim_agent_types::{
    ModalityModelSnapshot, ModelCapabilitySnapshot, ModelConfiguration, ModelId,
    ModelPreferenceUpdate, ModelPreferences, ModelProtocol, ModelRequest, ModelSelection, Usage,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResolveRequest {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub explicit: Option<ModelId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub cwd: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub reasoning_effort: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreferencesRequest {
    pub current: ModelConfiguration,
    pub update: ModelPreferenceUpdate,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SelectableRequest {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SelectableReply {
    pub models: Vec<ModelCapabilitySnapshot>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub default: Option<ModelId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub modality: Vec<ModalityModelSnapshot>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvokeMode {
    Once,
    Dialogue,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InvokeRequest {
    pub request: ModelRequest,
    pub mode: InvokeMode,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvokeReply {
    pub text: String,
    pub stop_reason: ModelStopReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartupTarget {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub provider: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub model_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdoptStartupRequest {
    pub target: StartupTarget,
    pub cwd: String,
    #[serde(default)]
    pub preferences: ModelPreferences,
    #[serde(default)]
    pub input: StartupInput,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub current: Option<ModelConfiguration>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub selection_scope: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdoptStartupAdopted {
    pub session_id: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub generation: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdoptStartupReply {
    pub model: ModelSelection,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_compact_window_elevation: Option<AutoCompactWindowElevation>,
    pub adopted: AdoptStartupAdopted,
}

pub type AdoptStartupFn = Arc<
    dyn Fn(
            ModelSelection,
        ) -> rutis::host::BoxFuture<'static, Result<AdoptStartupAdopted, ModelPortError>>
        + Send
        + Sync,
>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RetainStartupRequest {
    pub session_id: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub generation: Option<String>,
    pub model: ModelSelection,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MediaRouteRequest {
    pub target: ModelId,
    pub operation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaRouteReply {
    pub protocol: ModelProtocol,
    pub model: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub realtime: Option<RealtimeDeclaration>,
    pub credential_owner: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CredentialRequest {
    pub target: ModelId,
    pub operation: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CredentialReply {
    pub generation: String,
    pub protocol: Option<ModelProtocol>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bearer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
}

impl std::fmt::Debug for CredentialReply {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CredentialReply")
            .field("generation", &self.generation)
            .field("protocol", &self.protocol)
            .field("base_url", &self.base_url)
            .field("header_names", &self.headers.keys().collect::<Vec<_>>())
            .field("bearer", &self.bearer.is_some())
            .field("api_key", &self.api_key.is_some())
            .finish()
    }
}

pub trait ProviderOperations: Send + Sync + 'static {
    fn resolve(
        &self,
        request: ResolveRequest,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelSelection>;
    fn preferences(
        &self,
        request: PreferencesRequest,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelSelection>;
    fn selectable(
        &self,
        request: SelectableRequest,
        cancel: CancellationToken,
    ) -> HostFuture<'_, SelectableReply>;
    fn invoke(
        &self,
        request: InvokeRequest,
        cancel: CancellationToken,
    ) -> HostFuture<'_, InvokeReply>;
    fn invoke_observed(
        &self,
        request: InvokeRequest,
        started: std::time::Instant,
        first_chunk: crate::model_provider::auxiliary::FirstChunkTiming,
        cancel: CancellationToken,
    ) -> HostFuture<'_, InvokeReply> {
        let _ = (started, first_chunk);
        self.invoke(request, cancel)
    }
    fn decide(
        &self,
        request: ModelDecisionRequest,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelDecisionReply> {
        let _ = (request, cancel);
        Box::pin(async { Err(unsupported("decide")) })
    }
    fn adopt_startup(
        &self,
        request: AdoptStartupRequest,
        adopt: AdoptStartupFn,
        cancel: CancellationToken,
    ) -> rutis::host::BoxFuture<'_, Result<AdoptStartupReply, ModelPortError>> {
        let _ = (request, adopt, cancel);
        Box::pin(async { Err(ModelPortError::from(unsupported("adoptStartup"))) })
    }
    fn retain_startup(
        &self,
        request: RetainStartupRequest,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ()> {
        let _ = (request, cancel);
        Box::pin(async { Err(unsupported("retainStartup")) })
    }
    fn media_route(
        &self,
        request: MediaRouteRequest,
        cancel: CancellationToken,
    ) -> HostFuture<'_, MediaRouteReply> {
        let _ = (request, cancel);
        Box::pin(async { Err(unsupported("mediaRoute")) })
    }
    fn credential(
        &self,
        request: CredentialRequest,
        cancel: CancellationToken,
    ) -> HostFuture<'_, CredentialReply> {
        let _ = (request, cancel);
        Box::pin(async { Err(unsupported("credential")) })
    }
}

pub use crate::host::cancelled_on;

fn unsupported(operation: &str) -> HostError {
    HostError::classified(
        crate::host::HostErrorKind::Unsupported,
        format!("This model owner does not serve {operation}"),
    )
}

pub const AUXILIARY_CALL_EVENT: &str = "providerService/call";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuxiliaryCallStatus {
    Completed,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuxiliaryModelCallObserved {
    pub provider_id: String,
    pub model_id: String,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_chunk_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    pub status: AuxiliaryCallStatus,
}

impl rutis::Event for AuxiliaryModelCallObserved {
    const NAME: &'static str = AUXILIARY_CALL_EVENT;
    type Value = ();
    fn name(&self) -> &str {
        AUXILIARY_CALL_EVENT
    }
}

#[derive(Clone)]
pub struct ProviderService {
    operations: Arc<dyn ProviderOperations>,
    emitter: Option<rutis::Ctx>,
}

impl ProviderService {
    pub fn new(operations: Arc<dyn ProviderOperations>) -> Self {
        Self {
            operations,
            emitter: None,
        }
    }

    pub fn with_emitter(operations: Arc<dyn ProviderOperations>, ctx: &rutis::Ctx) -> Self {
        Self {
            operations,
            emitter: Some(ctx.clone()),
        }
    }
}

#[rutis::service(name = "providerService")]
impl ProviderService {
    pub async fn resolve(&self, request: ResolveRequest) -> Result<ModelSelection, ModelPortError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        self.operations
            .resolve(request, cancel)
            .await
            .map_err(ModelPortError::from)
    }

    pub async fn preferences(
        &self,
        request: PreferencesRequest,
    ) -> Result<ModelSelection, ModelPortError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        self.operations
            .preferences(request, cancel)
            .await
            .map_err(ModelPortError::from)
    }

    pub async fn selectable(
        &self,
        request: SelectableRequest,
    ) -> Result<SelectableReply, ModelPortError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        self.operations
            .selectable(request, cancel)
            .await
            .map_err(ModelPortError::from)
    }

    pub async fn invoke(
        &self,
        request: InvokeRequest,
        cancelled: CancelledFn,
    ) -> Result<InvokeReply, ModelPortError> {
        let provider_id = request.request.provider_id.clone();
        let model_id = request.request.model_id.clone();
        let started = std::time::Instant::now();
        let first_chunk = crate::model_provider::auxiliary::FirstChunkTiming::default();
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        let result = crate::host::call_until_cancelled(
            cancelled,
            cancel.clone(),
            self.operations
                .invoke_observed(request, started, first_chunk.clone(), cancel),
        )
        .await;
        if let Some(emitter) = &self.emitter {
            let (status, usage) = match &result {
                Ok(reply) => (AuxiliaryCallStatus::Completed, reply.usage.clone()),
                Err(HostError::Cancelled(_)) => (AuxiliaryCallStatus::Cancelled, None),
                Err(_) => (AuxiliaryCallStatus::Failed, None),
            };
            let _ = emitter.emit(AuxiliaryModelCallObserved {
                provider_id,
                model_id,
                duration_ms: started.elapsed().as_millis() as u64,
                first_chunk_ms: first_chunk.get(),
                usage,
                status,
            });
        }
        result.map_err(ModelPortError::from)
    }

    pub async fn decide(
        &self,
        request: ModelDecisionRequest,
        cancelled: CancelledFn,
    ) -> Result<ModelDecisionReply, ModelPortError> {
        if request.questions.is_empty() {
            return Err(ModelPortError::from(HostError::classified(
                HostErrorKind::InvalidRequest,
                "Decision request must include at least one question",
            )));
        }
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        crate::host::call_until_cancelled(
            cancelled,
            cancel.clone(),
            self.operations.decide(request, cancel),
        )
        .await
        .map_err(ModelPortError::from)
    }

    pub async fn adopt_startup<F>(
        &self,
        request: AdoptStartupRequest,
        adopt: F,
    ) -> Result<AdoptStartupReply, ModelPortError>
    where
        F: Fn(
                ModelSelection,
            )
                -> rutis::host::BoxFuture<'static, Result<AdoptStartupAdopted, ModelPortError>>
            + Send
            + Sync
            + 'static,
    {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        self.operations
            .adopt_startup(request, Arc::new(adopt), cancel)
            .await
    }

    pub async fn retain_startup(
        &self,
        request: RetainStartupRequest,
    ) -> Result<(), ModelPortError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        self.operations
            .retain_startup(request, cancel)
            .await
            .map_err(ModelPortError::from)
    }

    pub async fn media_route(
        &self,
        request: MediaRouteRequest,
    ) -> Result<MediaRouteReply, ModelPortError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        self.operations
            .media_route(request, cancel)
            .await
            .map_err(ModelPortError::from)
    }

    pub async fn credential(
        &self,
        request: CredentialRequest,
    ) -> Result<CredentialReply, ModelPortError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        self.operations
            .credential(request, cancel)
            .await
            .map_err(ModelPortError::from)
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartupInput {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub connection: Option<StartupConnectionInput>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub context_window: Option<u64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub max_output_tokens: Option<u64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub auto_compact_window: Option<AutoCompactWindow>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StartupConnectionInput {
    pub api_format: ModelProtocol,
    pub base_url: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub api_key: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional_non_null"
    )]
    pub auth_token: Option<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub headers: HashMap<String, String>,
}

impl std::fmt::Debug for StartupConnectionInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("StartupConnectionInput([redacted])")
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum AutoCompactWindow {
    Auto(AutoWindow),
    Percent(CompactPercent),
    Tokens(u64),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoCompactWindowElevation {
    pub requested: AutoCompactWindow,
    pub effective_tokens: u64,
}

impl Serialize for AutoCompactWindow {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Auto(auto) => auto.serialize(serializer),
            Self::Percent(percent) => percent.serialize(serializer),
            Self::Tokens(tokens) => tokens.serialize(serializer),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AutoWindow {
    Auto,
}

#[derive(Clone, Copy, Debug)]
pub struct CompactPercent(f64);

impl CompactPercent {
    pub fn tokens(self, context_window: u64) -> u64 {
        dim_agent_types::compaction_settings::compact_window_percent_tokens(self.0, context_window)
    }
}

impl Serialize for CompactPercent {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let percent = self.0;
        let text = if percent == percent.trunc() {
            format!("{}%", percent as u64)
        } else {
            format!("{}%", percent)
        };
        serializer.serialize_str(&text)
    }
}

impl<'de> Deserialize<'de> for CompactPercent {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let text = String::deserialize(deserializer)?;
        let percent = text
            .strip_suffix('%')
            .and_then(|number| number.parse::<f64>().ok())
            .filter(|percent| *percent > 0.0 && *percent <= 100.0);
        percent.map(Self).ok_or_else(|| {
            serde::de::Error::custom(
                "Auto-compaction percentage must be a positive number ending in %, at most 100",
            )
        })
    }
}

fn optional_non_null<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dim_agent_types::{Message, Role};
    use rutis::host::CtxHost;
    use std::sync::Mutex;

    enum Outcome {
        Ok,
        Cancelled,
        Failed,
    }

    struct StubOperations(Mutex<Outcome>);

    impl ProviderOperations for StubOperations {
        fn resolve(
            &self,
            _request: ResolveRequest,
            _cancel: CancellationToken,
        ) -> HostFuture<'_, ModelSelection> {
            Box::pin(async { Err(unsupported("resolve")) })
        }

        fn preferences(
            &self,
            _request: PreferencesRequest,
            _cancel: CancellationToken,
        ) -> HostFuture<'_, ModelSelection> {
            Box::pin(async { Err(unsupported("preferences")) })
        }

        fn selectable(
            &self,
            _request: SelectableRequest,
            _cancel: CancellationToken,
        ) -> HostFuture<'_, SelectableReply> {
            Box::pin(async { Err(unsupported("selectable")) })
        }

        fn invoke(
            &self,
            request: InvokeRequest,
            cancel: CancellationToken,
        ) -> HostFuture<'_, InvokeReply> {
            self.invoke_observed(
                request,
                std::time::Instant::now(),
                crate::model_provider::auxiliary::FirstChunkTiming::default(),
                cancel,
            )
        }

        fn invoke_observed(
            &self,
            _request: InvokeRequest,
            started: std::time::Instant,
            first_chunk: crate::model_provider::auxiliary::FirstChunkTiming,
            cancel: CancellationToken,
        ) -> HostFuture<'_, InvokeReply> {
            use crate::host::{ModelChunk, ModelStream};
            use crate::model_provider::auxiliary::collect_observed;
            let outcome = std::mem::replace(&mut *self.0.lock().unwrap(), Outcome::Ok);
            Box::pin(async move {
                let stream: ModelStream = match outcome {
                    Outcome::Ok => Box::pin(futures_util::stream::unfold(0u8, |step| async move {
                        match step {
                            0 => {
                                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                                Some((Ok(ModelChunk::Text("ok".into())), 1))
                            }
                            1 => Some((
                                Ok(ModelChunk::Usage(Usage {
                                    prompt_tokens: 10.0,
                                    completion_tokens: 5.0,
                                    total_tokens: 15.0,
                                    cache_read_tokens: None,
                                    cache_write_tokens: None,
                                    reasoning_tokens: None,
                                    cost: None,
                                    currency: None,
                                })),
                                2,
                            )),
                            2 => Some((
                                Ok(ModelChunk::MessageStop {
                                    message_id: "m1".into(),
                                    reason: ModelStopReason::EndTurn,
                                }),
                                3,
                            )),
                            _ => None,
                        }
                    })),
                    Outcome::Cancelled => Box::pin(futures_util::stream::once(async move {
                        cancel.cancelled().await;
                        Err(HostError::Cancelled("secret cancel body".into()))
                    })),
                    Outcome::Failed => Box::pin(futures_util::stream::once(async {
                        Err(HostError::failed("secret upstream error body"))
                    })),
                };
                let collected = collect_observed(stream, started, &first_chunk).await?;
                Ok(InvokeReply {
                    text: collected.text,
                    stop_reason: collected.stop_reason,
                    usage: collected.usage,
                })
            })
        }
    }

    #[tokio::test]
    async fn invoke_emits_redacted_auxiliary_call_events() {
        let root = rutis::Ctx::root().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let _listener = root
            .listen::<AuxiliaryModelCallObserved>()
            .name(AUXILIARY_CALL_EVENT)
            .on(move |event, _| {
                let _ = tx.send((*event).clone());
                async { Ok(None) }
            })
            .unwrap();

        let ops = Arc::new(StubOperations(Mutex::new(Outcome::Ok)));
        let service = ProviderService::with_emitter(ops.clone(), &root);
        let cancel = CancellationToken::new();
        let req = || InvokeRequest {
            request: ModelRequest::new(
                "acme",
                "small",
                vec![Message::text(Role::User, "sk-secret-do-not-emit")],
            ),
            mode: InvokeMode::Once,
        };

        assert!(service.invoke(req(), cancelled_on(&cancel)).await.is_ok());
        *ops.0.lock().unwrap() = Outcome::Cancelled;
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert!(matches!(
            service.invoke(req(), cancelled_on(&cancelled)).await,
            Err(ModelPortError::Cancelled { .. })
        ));
        *ops.0.lock().unwrap() = Outcome::Failed;
        assert!(matches!(
            service.invoke(req(), cancelled_on(&cancel)).await,
            Err(ModelPortError::Failed { .. })
        ));

        let mut events = Vec::new();
        for _ in 0..3 {
            events.push(
                tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
                    .await
                    .unwrap()
                    .unwrap(),
            );
        }

        assert_eq!(events[0].provider_id, "acme");
        assert_eq!(events[0].model_id, "small");
        assert_eq!(events[0].status, AuxiliaryCallStatus::Completed);
        assert!(events[0].first_chunk_ms.is_some());
        assert!(events[0].first_chunk_ms.unwrap() <= events[0].duration_ms);
        assert!(
            serde_json::to_string(&events[0])
                .unwrap()
                .contains("\"firstChunkMs\":")
        );
        assert_eq!(
            events[0].usage.as_ref().map(|usage| usage.total_tokens),
            Some(15.0)
        );

        assert_eq!(events[1].status, AuxiliaryCallStatus::Cancelled);
        assert!(events[1].first_chunk_ms.is_none());
        assert!(events[1].usage.is_none());

        assert_eq!(events[2].status, AuxiliaryCallStatus::Failed);
        assert!(events[2].first_chunk_ms.is_none());
        assert!(events[2].usage.is_none());

        for event in &events {
            let wire = serde_json::to_string(event).unwrap();
            assert!(!wire.contains("sk-secret-do-not-emit"), "{wire}");
            assert!(!wire.contains("secret cancel body"), "{wire}");
            assert!(!wire.contains("secret upstream error body"), "{wire}");
        }
    }
}
