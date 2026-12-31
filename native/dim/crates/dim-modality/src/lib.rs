mod adapter;
mod engine;
mod realtime;
mod session;
mod targets;
pub mod task;
pub use adapter::{
    AdapterError, AdapterErrorCode, AdapterFuture, AdapterOperation, AdapterOutput,
    AdapterProgress, Job, JobFile, ModalityAdapter, ProgressSink, RealtimeConnection, RealtimeEnd,
    RealtimeEvent, RealtimeFrame, RealtimeFrameKind, RealtimeOpened, RealtimeTransport,
    RemoteCancel, Submitted,
};
use dim_agent_capabilities::{
    Empty,
    file_storage::plugin_files::PluginFiles,
    host::{HostError, HostErrorKind, ModelPortError},
    methods::{Interruption, ManagementMethods, MethodCall, MethodDecl, RpcError, params, reply},
    model_provider::service::{ProviderService, ResolveRequest, SelectableRequest},
    settings::{
        Settings, SettingsError, SettingsFaceError, SettingsScope, SourceDeclaration, read_private,
        register_private_checked, replace_private,
    },
};
use dim_agent_runtime::{AgentBuilder, Names};
use dim_agent_types::{ModalityModelSnapshot, ModelCapabilitySnapshot, ModelId, ModelProtocol};
pub use engine::{
    ArtifactHook, Clock, DEFAULT_LIST_LIMIT, MAX_LIST_LIMIT, MAX_RESULT_BYTES,
    MAX_RUNNING_PER_CATEGORY, MAX_SUBMISSION_BYTES, MAX_WAIT_MS, ModalityTasks, ModalityTasksError,
    NoArtifactHook, PROGRESS_INTERVAL, SystemClock, TaskCancel, TaskInput, TaskList, TaskListReply,
    TaskReply, TaskResultQuery, TaskResultReply, TaskStatus, TaskSubmit, TaskWait,
};
use engine::{not_found, unavailable};
use realtime::Realtime;
pub use realtime::{DEFAULT_FRAME_BYTES, DEFAULT_IDLE, DEFAULT_SESSIONS, RealtimeLimits};
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
pub use targets::{ModalityTargets, TargetError, TargetReply, TargetRequest};
pub use task::{TaskRecord, TaskState};
use tokio_util::sync::CancellationToken;

pub(crate) struct HostTargetSpec {
    pub category: &'static str,
    pub operation: &'static str,
    pub provider_id: &'static str,
    pub model_id: &'static str,
}
pub(crate) const APPLE_VISION_TARGET: HostTargetSpec = HostTargetSpec {
    category: "ocr",
    operation: "recognize",
    provider_id: dim_ocr::APPLE_VISION_PROVIDER,
    model_id: dim_ocr::APPLE_VISION_MODEL,
};
pub(crate) const PLUGIN_OCR_TARGET: HostTargetSpec = HostTargetSpec {
    category: "ocr",
    operation: "recognize",
    provider_id: dim_ocr::PLUGIN_PROVIDER,
    model_id: dim_ocr::PLUGIN_MODEL,
};
pub(crate) const HOST_TARGETS: &[HostTargetSpec] = &[APPLE_VISION_TARGET, PLUGIN_OCR_TARGET];

pub(crate) fn host_target<'a>(
    category: &'a str,
    operation: &'a str,
) -> Option<impl Iterator<Item = &'static HostTargetSpec> + 'a> {
    let mut targets = HOST_TARGETS
        .iter()
        .filter(move |target| target.category == category && target.operation == operation)
        .peekable();
    targets.peek()?;
    Some(targets)
}

pub(crate) fn host_target_for(
    category: &str,
    operation: &str,
    model: &ModelId,
) -> Option<&'static HostTargetSpec> {
    host_target(category, operation)?
        .find(|target| target.provider_id == model.provider_id && target.model_id == model.model_id)
}

pub struct ModalityAdapterService(pub Arc<dyn ModalityAdapter>);

pub fn adapter_key(provider_id: &str) -> Key<ModalityAdapterService> {
    Key::dynamic(provider_id.to_owned())
}

pub(crate) struct OperationRow {
    operation: &'static str,
    key: Option<&'static str>,
}
impl OperationRow {
    fn id(&self, category: &str) -> String {
        format!("{}.{}", category, self.operation)
    }
}

pub(crate) struct CatalogCategory {
    name: &'static str,
    category_key: bool,
    rows: &'static [OperationRow],
}

pub(crate) const CATALOG: [CatalogCategory; 9] = [
    CatalogCategory {
        name: "image",
        category_key: false,
        rows: &[
            OperationRow {
                operation: "generate",
                key: Some("modality.image.generate"),
            },
            OperationRow {
                operation: "edit",
                key: Some("modality.image.edit"),
            },
            OperationRow {
                operation: "enhance",
                key: Some("modality.image.enhance"),
            },
            OperationRow {
                operation: "understand",
                key: Some("modality.image.understand"),
            },
        ],
    },
    CatalogCategory {
        name: "video",
        category_key: true,
        rows: &[
            OperationRow {
                operation: "generate",
                key: Some("modality.video"),
            },
            OperationRow {
                operation: "edit",
                key: Some("modality.video"),
            },
            OperationRow {
                operation: "enhance",
                key: Some("modality.video"),
            },
        ],
    },
    CatalogCategory {
        name: "speech",
        category_key: false,
        rows: &[
            OperationRow {
                operation: "synthesize",
                key: Some("modality.speech.synthesize"),
            },
            OperationRow {
                operation: "transcribe",
                key: Some("modality.speech.transcribe"),
            },
        ],
    },
    CatalogCategory {
        name: "music",
        category_key: true,
        rows: &[OperationRow {
            operation: "generate",
            key: Some("modality.music"),
        }],
    },
    CatalogCategory {
        name: "audio",
        category_key: true,
        rows: &[OperationRow {
            operation: "generate",
            key: Some("modality.audio"),
        }],
    },
    CatalogCategory {
        name: "asset",
        category_key: true,
        rows: &[OperationRow {
            operation: "generate",
            key: Some("modality.asset"),
        }],
    },
    CatalogCategory {
        name: "motion",
        category_key: true,
        rows: &[OperationRow {
            operation: "generate",
            key: Some("modality.motion"),
        }],
    },
    CatalogCategory {
        name: "realtime",
        category_key: true,
        rows: &[
            OperationRow {
                operation: "voice",
                key: Some("modality.realtime"),
            },
            OperationRow {
                operation: "transcribe",
                key: Some("modality.realtime"),
            },
            OperationRow {
                operation: "avatar",
                key: Some("modality.realtime"),
            },
        ],
    },
    CatalogCategory {
        name: "ocr",
        category_key: false,
        rows: &[OperationRow {
            operation: "recognize",
            key: Some("modality.ocr"),
        }],
    },
];

pub(crate) fn catalog_category(name: &str) -> Option<&'static CatalogCategory> {
    CATALOG.iter().find(|category| category.name == name)
}

pub(crate) fn is_understand(category: &str, operation: &str) -> bool {
    category == "image" && operation == "understand"
}

const SESSION_ONLY_PROVIDERS: [&str; 1] = ["openai-chatgpt"];

fn understand_candidate(model: &ModelCapabilitySnapshot) -> bool {
    model.capabilities.vision
        && !SESSION_ONLY_PROVIDERS.contains(&model.target.provider_id.as_str())
}

pub(crate) fn is_realtime(category: &str) -> bool {
    category == "realtime"
}

fn declares(operations: &[String], category: &str, operation: &str) -> bool {
    operations.iter().any(|id| {
        id.split_once('.')
            .is_some_and(|(declared_category, declared_operation)| {
                declared_category == category && declared_operation == operation
            })
    })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reason {
    pub dimension: String,
    pub detail: String,
}
fn reason(dimension: &'static str, detail: impl Into<String>) -> Reason {
    Reason {
        dimension: dimension.into(),
        detail: detail.into(),
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionSnapshot {
    pub provider_id: String,
    pub model_id: String,
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<Reason>,
}
impl OptionSnapshot {
    fn model(&self) -> (&str, &str) {
        (&self.provider_id, &self.model_id)
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Effective {
    pub provider_id: String,
    pub model_id: String,
    pub source: &'static str,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationSnapshot {
    pub operation: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<&'static str>,
    pub available: bool,
    pub reasons: Vec<Reason>,
    pub default: Option<OptionSnapshot>,
    pub effective: Option<Effective>,
    pub options: Vec<OptionSnapshot>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CategorySnapshot {
    pub category: &'static str,
    pub available: bool,
    pub reasons: Vec<Reason>,
    pub operations: Vec<OperationSnapshot>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub revision: String,
    pub categories: Vec<CategorySnapshot>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModalitySettings {
    #[serde(default, deserialize_with = "closed_defaults")]
    pub defaults: BTreeMap<String, ModelId>,
}
pub const MODALITY_SOURCE: &str = "modality";

impl ModalitySettings {
    pub fn validate(&self) -> std::result::Result<(), SettingsError> {
        for (key, model) in &self.defaults {
            if !valid_key(key) {
                return Err(SettingsError::Invalid("invalid modality default key"));
            }
            if model.provider_id.is_empty() || model.model_id.is_empty() {
                return Err(SettingsError::Invalid("empty modality default model"));
            }
        }
        Ok(())
    }
}

fn check_modality_document(value: &serde_json::Value) -> std::result::Result<(), &'static str> {
    let settings: ModalitySettings =
        serde_json::from_value(value.clone()).map_err(|_| "invalid modality settings document")?;
    settings.validate().map_err(|error| {
        error
            .reason()
            .unwrap_or("invalid modality settings document")
    })
}

fn modality_declaration() -> SourceDeclaration {
    SourceDeclaration {
        source: MODALITY_SOURCE.into(),
        user_file: "modality.json".into(),
        project_file: None,
        schema: serde_json::json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "defaults": {
                    "type": "object",
                    "default": {}
                }
            }
        }),
        user_only: Vec::new(),
    }
}

fn valid_key(key: &str) -> bool {
    key.strip_prefix("modality.").is_some_and(|rest| {
        let parts: Vec<&str> = rest.split('.').collect();
        (1..=2).contains(&parts.len())
            && parts.iter().all(|part| {
                part.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            })
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ClosedModel {
    provider_id: String,
    model_id: String,
}
impl From<ClosedModel> for ModelId {
    fn from(model: ClosedModel) -> Self {
        Self {
            provider_id: model.provider_id,
            model_id: model.model_id,
        }
    }
}
fn closed_defaults<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, ModelId>, D::Error> {
    Ok(BTreeMap::<String, ClosedModel>::deserialize(deserializer)?
        .into_iter()
        .map(|(key, model)| (key, model.into()))
        .collect())
}
fn explicit_model<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Option<ModelId>>, D::Error> {
    Ok(Some(
        Option::<ClosedModel>::deserialize(deserializer)?.map(Into::into),
    ))
}

pub(crate) struct Evaluation {
    defaults: BTreeMap<String, ModelId>,
    selectable: Vec<ModelCapabilitySnapshot>,
    declared: Vec<ModalityModelSnapshot>,
    global: Option<ModelId>,
    ctx: Ctx,
    implemented: OnceLock<BTreeSet<String>>,
    host_platform: bool,
    ocr_helper: Option<PathBuf>,
    pp_ocr: PluginTargetState,
}

pub(crate) enum PluginTargetState {
    Absent,
    Outdated,
    Ready(dim_ocr::HelperDescription),
}
impl PluginTargetState {
    fn reason(&self) -> Option<Reason> {
        match self {
            Self::Absent => Some(reason("runtime", "The PP-OCR plugin is not running")),
            Self::Outdated => Some(reason("runtime", "The PP-OCR plugin needs an update")),
            Self::Ready(_) => None,
        }
    }
}

pub(crate) const PLUGIN_DESCRIBE_TIMEOUT: Duration = Duration::from_millis(500);

pub(crate) async fn plugin_target_state(
    ctx: &Ctx,
    cancel: &CancellationToken,
) -> PluginTargetState {
    use rutis_bridge::session::{HostDispatch, Value as ServiceValue, host_key, settle};
    let Some(service) = ctx.get_at::<dyn HostDispatch>(&host_key("ocrHelper")) else {
        return PluginTargetState::Absent;
    };
    match service.methods() {
        Some(methods) => match methods.get("describe").and_then(|kind| kind.as_str()) {
            Some("async") => {}
            Some(_) => return PluginTargetState::Outdated,
            None => return PluginTargetState::Absent,
        },
        None => return PluginTargetState::Absent,
    }
    let Ok(reply) = service.invoke("describe", ServiceValue::List(Vec::new())) else {
        return PluginTargetState::Absent;
    };
    let value = tokio::select! {
        _ = cancel.cancelled() => return PluginTargetState::Absent,
        reply = tokio::time::timeout(PLUGIN_DESCRIBE_TIMEOUT, settle(reply)) => match reply {
            Ok(Ok(value)) => value,
            _ => return PluginTargetState::Absent,
        },
    };
    let Ok(json) = value.json() else {
        return PluginTargetState::Absent;
    };
    if json.is_null() {
        return PluginTargetState::Absent;
    }
    let version = match serde_json::from_value::<dim_ocr::HelperVersion>(json.clone()) {
        Ok(version) if version.target.names_plugin_target() => version,
        _ => return PluginTargetState::Absent,
    };
    if version.contract != dim_ocr::HELPER_CONTRACT {
        return PluginTargetState::Outdated;
    }
    match serde_json::from_value::<dim_ocr::HelperDescription>(json) {
        Ok(description) if description.names_plugin_target() => {
            PluginTargetState::Ready(description)
        }
        _ => PluginTargetState::Absent,
    }
}
impl Evaluation {
    pub(crate) fn host_reason(&self) -> Option<Reason> {
        if !dim_ocr::apple_vision_available() {
            return Some(reason(
                "platform",
                "Apple Vision needs macOS 12 or later on Apple Silicon",
            ));
        }
        if self.ocr_helper.is_none() {
            return Some(reason("build", "No OCR helper in this build"));
        }
        if !self.host_platform {
            return Some(reason("build", "The host platform is unavailable"));
        }
        None
    }
    pub(crate) fn plugin_reason(&self) -> Option<Reason> {
        self.pp_ocr.reason()
    }
    pub(crate) fn host_target_reason(&self, model: &ModelId) -> Option<Reason> {
        if model.provider_id == dim_ocr::APPLE_VISION_PROVIDER
            && model.model_id == dim_ocr::APPLE_VISION_MODEL
        {
            return self.host_reason();
        }
        if model.provider_id == dim_ocr::PLUGIN_PROVIDER && model.model_id == dim_ocr::PLUGIN_MODEL
        {
            return self.plugin_reason();
        }
        None
    }
    fn host_options(&self) -> Vec<OptionSnapshot> {
        let mut options = Vec::new();
        if self.host_reason().is_none() {
            options.push(OptionSnapshot {
                provider_id: dim_ocr::APPLE_VISION_PROVIDER.into(),
                model_id: dim_ocr::APPLE_VISION_MODEL.into(),
                available: true,
                reason: None,
            });
        }
        match &self.pp_ocr {
            PluginTargetState::Ready(_) => options.push(OptionSnapshot {
                provider_id: dim_ocr::PLUGIN_PROVIDER.into(),
                model_id: dim_ocr::PLUGIN_MODEL.into(),
                available: true,
                reason: None,
            }),
            PluginTargetState::Outdated => options.push(OptionSnapshot {
                provider_id: dim_ocr::PLUGIN_PROVIDER.into(),
                model_id: dim_ocr::PLUGIN_MODEL.into(),
                available: false,
                reason: self.plugin_reason(),
            }),
            PluginTargetState::Absent => {}
        }
        options
    }

    fn candidates(&self) -> impl Iterator<Item = &ModelId> {
        self.selectable
            .iter()
            .map(|model| &model.target)
            .chain(self.declared.iter().map(|model| &model.target))
    }
    pub(crate) fn adapter(&self, provider_id: &str) -> Option<Arc<ModalityAdapterService>> {
        self.ctx
            .get_at(&adapter_key(provider_id))
            .or_else(|| self.ctx.get_at(&Key::<ModalityAdapterService>::of()))
    }
    fn implements(&self, category: &str) -> bool {
        self.implemented
            .get_or_init(|| {
                let mut categories = BTreeSet::new();
                if let Some(family) = self.ctx.get_at(&Key::<ModalityAdapterService>::of()) {
                    categories.extend(family.0.categories());
                }
                for model in self.candidates() {
                    if let Some(adapter) = self.adapter(&model.provider_id) {
                        categories.extend(adapter.0.categories());
                    }
                }
                categories
            })
            .contains(category)
    }
    fn chatgpt_plan_only(&self) -> bool {
        let mut any = false;
        for model in self.candidates() {
            any = true;
            if !SESSION_ONLY_PROVIDERS.contains(&model.provider_id.as_str()) {
                return false;
            }
        }
        any
    }
    fn image_adapter_reason(&self, unserved: &str) -> Reason {
        let detail = if self.implements("image") {
            unserved
        } else {
            "No image adapter in this build"
        };
        reason("adapter", detail)
    }
    fn declared_protocol(&self, model: &ModelId) -> Option<ModelProtocol> {
        self.declared_for(&model.provider_id, &model.model_id)
            .map(|declared| declared.protocol)
    }
    fn adapter_serves(&self, category: &str) -> bool {
        self.candidates().any(|model| {
            self.adapter(&model.provider_id).is_some_and(|adapter| {
                adapter
                    .0
                    .operations(model, self.declared_protocol(model))
                    .iter()
                    .any(|served| served.category == category)
            })
        })
    }
    fn selectable(&self, provider_id: &str, model_id: &str) -> Option<&ModelCapabilitySnapshot> {
        self.selectable.iter().find(|model| {
            model.target.provider_id == provider_id && model.target.model_id == model_id
        })
    }
    fn declared_for(&self, provider_id: &str, model_id: &str) -> Option<&ModalityModelSnapshot> {
        self.declared.iter().find(|model| {
            model.target.provider_id == provider_id && model.target.model_id == model_id
        })
    }
    pub(crate) fn known(&self, model: &ModelId) -> bool {
        self.selectable(&model.provider_id, &model.model_id)
            .is_some()
            || self
                .declared_for(&model.provider_id, &model.model_id)
                .is_some()
    }
    pub(crate) fn operation_spec(
        &self,
        model: &ModelId,
        category: &str,
        operation: &str,
    ) -> Result<AdapterOperation, Reason> {
        if let Some(adapter) = self.adapter(&model.provider_id)
            && let Some(spec) = adapter
                .0
                .operations(model, self.declared_protocol(model))
                .into_iter()
                .find(|spec| spec.category == category && spec.operation == operation)
        {
            return if adapter.0.available() {
                Ok(spec)
            } else {
                Err(reason("runtime", "The adapter is unavailable"))
            };
        }
        if category == "image" {
            Err(self.image_adapter_reason("No available adapter serves the model"))
        } else if self.implements(category) {
            Err(reason("adapter", "No available adapter serves the model"))
        } else {
            Err(reason("build", "Not in this build"))
        }
    }
    fn option(model: &ModelId) -> OptionSnapshot {
        OptionSnapshot {
            provider_id: model.provider_id.clone(),
            model_id: model.model_id.clone(),
            available: true,
            reason: None,
        }
    }
    fn options(
        &self,
        category: &str,
        row: &OperationRow,
        mut options: Vec<OptionSnapshot>,
    ) -> Vec<OptionSnapshot> {
        if let Some(key) = row.key
            && let Some(default) = self.defaults.get(key)
            && !options.iter().any(|option| {
                option.model() == (default.provider_id.as_str(), default.model_id.as_str())
            })
        {
            options.push(OptionSnapshot {
                provider_id: default.provider_id.clone(),
                model_id: default.model_id.clone(),
                available: false,
                reason: Some(self.unavailable_reason(
                    default,
                    category,
                    row.operation,
                    &row.id(category),
                )),
            });
        }
        options
    }
    fn candidates_for(&self, category: &str, row: &OperationRow) -> Vec<OptionSnapshot> {
        if host_target(category, row.operation).is_some() {
            self.host_options()
        } else if is_understand(category, row.operation) {
            self.selectable
                .iter()
                .filter(|model| understand_candidate(model))
                .map(|model| Self::option(&model.target))
                .collect()
        } else {
            self.declared
                .iter()
                .filter(|model| declares(&model.operations, category, row.operation))
                .map(|model| {
                    let reason = self
                        .operation_spec(&model.target, category, row.operation)
                        .err();
                    OptionSnapshot {
                        available: reason.is_none(),
                        reason,
                        ..Self::option(&model.target)
                    }
                })
                .collect()
        }
    }
    fn category_candidates(&self, category: &str) -> bool {
        self.declared.iter().any(|model| {
            model.operations.iter().any(|id| {
                id.split_once('.')
                    .is_some_and(|(declared_category, _)| declared_category == category)
            })
        })
    }
    fn no_configured_model(&self, category: &str, row: &OperationRow) -> Reason {
        if category == "image" && row.operation == "generate" && self.chatgpt_plan_only() {
            return reason(
                "configuration",
                "The ChatGPT plan preview serves no image generation; sign in to the Dim account or configure an API-key provider that serves image generation to generate images in this session without changing the chat model",
            );
        }
        reason(
            "configuration",
            format!("No configured model serves {}", row.id(category)),
        )
    }
    pub(crate) fn configurable(&self, category: &str, row: &OperationRow, model: &ModelId) -> bool {
        let host = host_target(category, row.operation).is_some();
        self.candidates_for(category, row).iter().any(|option| {
            option.model() == (model.provider_id.as_str(), model.model_id.as_str())
                && (option.available || !host)
        })
    }
    pub(crate) fn unavailable_reason(
        &self,
        model: &ModelId,
        category: &str,
        operation: &str,
        name: &str,
    ) -> Reason {
        if is_understand(category, operation) {
            return match self.selectable(&model.provider_id, &model.model_id) {
                None => reason("provider", "Model is no longer selectable"),
                Some(model) if !model.capabilities.vision => {
                    reason("configuration", "Model is not a selectable vision model")
                }
                Some(model)
                    if SESSION_ONLY_PROVIDERS.contains(&model.target.provider_id.as_str()) =>
                {
                    reason(
                        "configuration",
                        "Model requires an interactive client session",
                    )
                }
                Some(_) => reason(
                    "adapter",
                    "No available adapter serves the configured model",
                ),
            };
        }
        if host_target(category, operation).is_some() {
            if host_target_for(category, operation, model).is_none() {
                return reason(
                    "configuration",
                    format!("The model does not declare {name}"),
                );
            }
            if let Some(reason) = self.host_target_reason(model) {
                return reason;
            }
        }
        if !self.known(model) {
            return reason("provider", "Model is no longer selectable");
        }
        reason(
            "configuration",
            format!("The model does not declare {name}"),
        )
    }
    pub(crate) fn operation(&self, category: &str, row: &OperationRow) -> OperationSnapshot {
        let candidates = self.candidates_for(category, row);
        let has_candidates = !candidates.is_empty();
        let options = self.options(category, row, candidates);
        let served = options.iter().any(|option| option.available);
        let (available, reasons) =
            if is_understand(category, row.operation) {
                if served {
                    (true, vec![])
                } else {
                    (
                        false,
                        vec![reason("configuration", "No selectable vision model")],
                    )
                }
            } else if host_target(category, row.operation).is_some() {
                if served {
                    (true, vec![])
                } else {
                    let mut reasons = Vec::new();
                    if let Some(reason) = self.host_reason() {
                        reasons.push(reason);
                    }
                    if let Some(reason) = self.plugin_reason() {
                        reasons.push(reason);
                    }
                    (false, reasons)
                }
            } else if is_realtime(category) && !self.implements(category) {
                (false, vec![reason("build", "Not in this build")])
            } else if is_realtime(category) && !self.category_candidates(category) {
                (false, vec![self.no_configured_model(category, row)])
            } else if served {
                (true, vec![])
            } else if let Some(runtime) = options
                .iter()
                .filter_map(|option| option.reason.as_ref())
                .find(|reason| reason.dimension == "runtime")
            {
                (false, vec![runtime.clone()])
            } else if category == "image" {
                if !self.implements(category) {
                    (
                        false,
                        vec![self.image_adapter_reason(
                            "The adapter serves no image model Provider lists",
                        )],
                    )
                } else if !has_candidates {
                    (false, vec![self.no_configured_model(category, row)])
                } else if self.adapter_serves(category) {
                    (
                        false,
                        vec![reason(
                            "adapter",
                            format!("No available adapter serves {}", row.id(category)),
                        )],
                    )
                } else {
                    (
                        false,
                        vec![self.image_adapter_reason(
                            "The adapter serves no image model Provider lists",
                        )],
                    )
                }
            } else if !self.implements(category) {
                (false, vec![reason("build", "Not in this build")])
            } else if has_candidates || is_realtime(category) {
                (
                    false,
                    vec![reason(
                        "adapter",
                        format!("No available adapter serves {}", row.id(category)),
                    )],
                )
            } else {
                (false, vec![self.no_configured_model(category, row)])
            };
        let default = row.key.and_then(|key| self.defaults.get(key)).map(|model| {
            let (provider_id, model_id) = (model.provider_id.as_str(), model.model_id.as_str());
            options
                .iter()
                .find(|option| option.model() == (provider_id, model_id))
                .cloned()
                .unwrap_or_else(|| OptionSnapshot {
                    provider_id: model.provider_id.clone(),
                    model_id: model.model_id.clone(),
                    available: false,
                    reason: Some(self.unavailable_reason(
                        model,
                        category,
                        row.operation,
                        &row.id(category),
                    )),
                })
        });
        let effective = if !available {
            None
        } else {
            match &default {
                Some(default) if default.available => Some(Effective {
                    provider_id: default.provider_id.clone(),
                    model_id: default.model_id.clone(),
                    source: "default",
                }),
                Some(_) => None,
                None => {
                    let automatic = self
                        .global
                        .as_ref()
                        .filter(|global| {
                            options.iter().any(|option| {
                                option.available
                                    && option.model()
                                        == (global.provider_id.as_str(), global.model_id.as_str())
                            })
                        })
                        .cloned()
                        .or_else(|| {
                            options
                                .iter()
                                .find(|option| option.available)
                                .map(|option| ModelId {
                                    provider_id: option.provider_id.clone(),
                                    model_id: option.model_id.clone(),
                                })
                        });
                    automatic.map(|model| Effective {
                        provider_id: model.provider_id,
                        model_id: model.model_id,
                        source: "automatic",
                    })
                }
            }
        };
        OperationSnapshot {
            operation: row.operation,
            key: row.key,
            available,
            reasons,
            default,
            effective,
            options,
        }
    }
    fn category(&self, category: &CatalogCategory) -> CategorySnapshot {
        let operations: Vec<OperationSnapshot> = category
            .rows
            .iter()
            .map(|row| self.operation(category.name, row))
            .collect();
        let available = operations.iter().any(|operation| operation.available);
        let reasons = if available {
            vec![]
        } else {
            operations
                .iter()
                .flat_map(|operation| operation.reasons.iter().cloned())
                .fold(Vec::new(), |mut reasons, reason| {
                    if !reasons.contains(&reason) {
                        reasons.push(reason);
                    }
                    reasons
                })
        };
        CategorySnapshot {
            category: category.name,
            available,
            reasons,
            operations,
        }
    }
    fn snapshot(&self, revision: &str) -> Snapshot {
        Snapshot {
            revision: revision.to_owned(),
            categories: CATALOG
                .iter()
                .map(|category| self.category(category))
                .collect(),
        }
    }
}

fn settings_face_error(error: SettingsFaceError) -> RpcError {
    match error {
        SettingsFaceError::Closed => RpcError::reloading(),
        SettingsFaceError::Cancelled => RpcError::interrupted(),
        SettingsFaceError::Conflict => RpcError::app(
            -32000,
            "modality_conflict",
            "Modality defaults changed; read the current snapshot before saving again",
        ),
        error => RpcError::app(-32000, "modality_failed", error.to_string()),
    }
}

pub(crate) fn host_error(error: HostError) -> RpcError {
    match error {
        HostError::Cancelled(_) => RpcError::interrupted(),
        HostError::Failed {
            kind: HostErrorKind::OwnerClosed,
            ..
        } => RpcError::reloading(),
        error => RpcError::app(-32000, "modality_failed", error.to_string()),
    }
}

pub(crate) fn port_error(error: ModelPortError) -> RpcError {
    match error {
        ModelPortError::Cancelled { .. } => RpcError::interrupted(),
        ModelPortError::OwnerClosed { .. } => RpcError::reloading(),
        error => RpcError::app(-32000, "modality_failed", error.to_string()),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OcrLookup {
    Skip,
    Read,
}

pub(crate) async fn evaluate(
    settings: &Settings,
    model: &ProviderService,
    ctx: &Ctx,
    ocr_helper: Option<&std::path::Path>,
    cancel: &CancellationToken,
    ocr: OcrLookup,
) -> Result<(String, Evaluation), RpcError> {
    let snapshot = read_private(settings, MODALITY_SOURCE, SettingsScope::User, cancel)
        .await
        .map_err(SettingsFaceError::from)
        .map_err(settings_face_error)?;
    let document: ModalitySettings = serde_json::from_value(snapshot.document)
        .map_err(|error| RpcError::app(-32000, "modality_failed", error.to_string()))?;
    let selectable = model
        .selectable(SelectableRequest {})
        .await
        .map_err(port_error)?;
    let global = model
        .resolve(ResolveRequest::default())
        .await
        .ok()
        .map(|selection| ModelId {
            provider_id: selection.provider_id,
            model_id: selection.model_id,
        });
    Ok((
        snapshot.revision,
        Evaluation {
            defaults: document.defaults,
            selectable: selectable.models,
            declared: selectable.modality,
            global,
            ctx: ctx.clone(),
            implemented: OnceLock::new(),
            host_platform: ctx
                .get::<dim_agent_capabilities::host_platform::HostPlatform>()
                .is_some(),
            ocr_helper: ocr_helper.map(|path| path.to_owned()),
            pp_ocr: match ocr {
                OcrLookup::Skip => PluginTargetState::Absent,
                OcrLookup::Read => plugin_target_state(ctx, cancel).await,
            },
        },
    ))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Configure {
    expected_revision: String,
    category: String,
    #[serde(default)]
    operation: Option<String>,
    #[serde(default, deserialize_with = "explicit_model")]
    model: Option<Option<ModelId>>,
}

pub(crate) fn unknown_operation(detail: impl Into<String>) -> RpcError {
    RpcError::app(-32000, "modality_unknown_operation", detail)
}
fn invalid_selection(detail: impl Into<String>) -> RpcError {
    RpcError::app(-32000, "modality_invalid_selection", detail)
}

struct ConfiguredOperation {
    category: &'static CatalogCategory,
    row: &'static OperationRow,
    key: &'static str,
    category_wide: bool,
}

fn configured_operation(params: &Configure) -> Result<ConfiguredOperation, RpcError> {
    let category = catalog_category(&params.category)
        .ok_or_else(|| unknown_operation(format!("Unknown category {}", params.category)))?;
    let (row, category_wide) = match params.operation.as_deref() {
        Some(operation) => (
            category
                .rows
                .iter()
                .find(|row| row.operation == operation)
                .ok_or_else(|| {
                    unknown_operation(format!("Unknown {} operation {}", category.name, operation))
                })?,
            false,
        ),
        None if category.category_key => (
            category
                .rows
                .first()
                .ok_or_else(|| unknown_operation(format!("Unknown category {}", category.name)))?,
            true,
        ),
        None => {
            return Err(unknown_operation(format!(
                "An operation is required for {}",
                category.name
            )));
        }
    };
    let key = row.key.ok_or_else(|| {
        unknown_operation(format!(
            "{}.{} has no default",
            category.name, row.operation
        ))
    })?;
    Ok(ConfiguredOperation {
        category,
        row,
        key,
        category_wide,
    })
}

fn selection_refusal(
    evaluation: &Evaluation,
    configured: &ConfiguredOperation,
    model: &ModelId,
) -> RpcError {
    let name = if configured.category_wide {
        configured.category.name.to_owned()
    } else {
        configured.row.id(configured.category.name)
    };
    let reason = evaluation.unavailable_reason(
        model,
        configured.category.name,
        configured.row.operation,
        &name,
    );
    invalid_selection(reason.detail)
}

pub struct ModalityPlugin {
    settings: Key<Settings>,
    methods: Key<ManagementMethods>,
    model: Key<ProviderService>,
    files: Key<PluginFiles>,
    options: InstallOptions,
}
impl ModalityPlugin {
    pub fn new(names: &Names<'_>, options: InstallOptions) -> rutis::Result<Self> {
        Ok(Self {
            settings: names.key()?,
            methods: names.key()?,
            model: names.key()?,
            files: names.key()?,
            options,
        })
    }
}
impl DynPlugin for ModalityPlugin {
    fn name(&self) -> &str {
        "Modality"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.settings.erase(),
            self.methods.erase(),
            self.model.erase(),
            self.files.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let settings = ctx.require_at(&self.settings)?;
            let methods = ctx.require_at(&self.methods)?;
            let model = ctx.require_at(&self.model)?;
            let files = ctx.require_at(&self.files)?;
            register_private_checked(
                &settings,
                ctx,
                modality_declaration(),
                check_modality_document,
            )?;
            let shared = Arc::new(engine::Shared::new(
                files,
                settings.clone(),
                model.clone(),
                ctx.clone(),
                self.options.clock.clone(),
                self.options.ocr_helper.clone(),
                self.options.artifact.clone(),
            ));
            let tasks = Arc::new(ModalityTasks::new(shared.clone()));
            let task_handle = tasks.clone();
            ctx.provide_at(Key::<ModalityTasks>::of(), tasks)?;
            let realtime = Arc::new(Realtime::new(shared.clone(), self.options.realtime));
            let realtime_handle = realtime.clone();
            let cleanup = shared.clone();
            let cleanup_realtime = realtime.clone();
            ctx.effect(move || async move {
                cleanup_realtime.shutdown().await;
                cleanup.shutdown().await;
                Ok(())
            })?;
            ctx.provide(ModalityTargets::new(shared.clone()))?;
            shared.spawn_scheduler();
            shared.recover().await;
            let context = ctx.clone();
            let ocr_helper = self.options.ocr_helper.clone();
            let mut wait = MethodDecl::new("modality.task.wait", false, Interruption::Report);
            wait.progress = true;
            let mut open = MethodDecl::new("modality.realtime.open", true, Interruption::Report);
            open.notifications = vec![
                "modality.realtime.event".to_owned(),
                "modality.realtime.ended".to_owned(),
            ];
            ManagementMethods::register_handler(
                &methods,
                ctx,
                "modality",
                vec![
                    MethodDecl::new("modality.capabilities", false, Interruption::Report),
                    MethodDecl::new("modality.configure", true, Interruption::Report),
                    MethodDecl::new("modality.task.submit", true, Interruption::Drain),
                    MethodDecl::new("modality.task.status", false, Interruption::Report),
                    MethodDecl::new("modality.task.list", false, Interruption::Report),
                    wait,
                    MethodDecl::new("modality.task.cancel", true, Interruption::Report),
                    MethodDecl::new("modality.task.result", false, Interruption::Report),
                    MethodDecl::new("modality.task.export", false, Interruption::Report),
                    open,
                    MethodDecl::new("modality.realtime.send", true, Interruption::Report),
                    MethodDecl::new("modality.realtime.close", true, Interruption::Report),
                ],
                Arc::new(move |call, stopping, progress| {
                    let MethodCall {
                        method,
                        params: value,
                        origin,
                    } = call;
                    let settings = settings.clone();
                    let model = model.clone();
                    let context = context.clone();
                    let tasks = task_handle.clone();
                    let ocr_helper = ocr_helper.clone();
                    let realtime = realtime_handle.clone();
                    Box::pin(async move {
                        match method.as_str() {
                            "modality.capabilities" => {
                                let _: Empty = params(value)?;
                                let (revision, evaluation) = evaluate(
                                    &settings,
                                    &model,
                                    &context,
                                    ocr_helper.as_deref(),
                                    &stopping,
                                    OcrLookup::Read,
                                )
                                .await?;
                                reply(evaluation.snapshot(&revision))
                            }
                            "modality.configure" => {
                                let params: Configure = params(value)?;
                                let configured = configured_operation(&params)?;
                                let Some(selected) = &params.model else {
                                    return Err(RpcError::invalid(
                                        "model is required; use null to clear the default",
                                    ));
                                };
                                let (_, mut evaluation) = evaluate(
                                    &settings,
                                    &model,
                                    &context,
                                    ocr_helper.as_deref(),
                                    &stopping,
                                    OcrLookup::Read,
                                )
                                .await?;
                                if let Some(chosen) = selected {
                                    let rows: &[OperationRow] = if configured.category_wide {
                                        configured.category.rows
                                    } else {
                                        std::slice::from_ref(configured.row)
                                    };
                                    let offered = rows.iter().any(|row| {
                                        evaluation.configurable(
                                            configured.category.name,
                                            row,
                                            chosen,
                                        )
                                    });
                                    if !offered {
                                        return Err(selection_refusal(
                                            &evaluation,
                                            &configured,
                                            chosen,
                                        ));
                                    }
                                }
                                let mut document = ModalitySettings {
                                    defaults: evaluation.defaults.clone(),
                                };
                                match selected {
                                    Some(chosen) => {
                                        document
                                            .defaults
                                            .insert(configured.key.into(), chosen.clone());
                                    }
                                    None => {
                                        document.defaults.remove(configured.key);
                                    }
                                }
                                let value = serde_json::to_value(&document).map_err(|error| {
                                    RpcError::app(-32000, "modality_failed", error.to_string())
                                })?;
                                let updated = replace_private(
                                    &settings,
                                    MODALITY_SOURCE,
                                    SettingsScope::User,
                                    &params.expected_revision,
                                    value,
                                    &stopping,
                                )
                                .await
                                .map_err(SettingsFaceError::from)
                                .map_err(settings_face_error)?;
                                let saved: ModalitySettings =
                                    serde_json::from_value(updated.document).map_err(|error| {
                                        RpcError::app(-32000, "modality_failed", error.to_string())
                                    })?;
                                evaluation.defaults = saved.defaults;
                                reply(evaluation.snapshot(&updated.revision))
                            }
                            "modality.task.submit" => {
                                let request: TaskSubmit = params(value)?;
                                reply(
                                    tasks
                                        .submit(&context, request, cancelled_when(stopping))
                                        .await?,
                                )
                            }
                            "modality.task.status" => {
                                let request: TaskStatus = params(value)?;
                                reply(tasks.status(&context, request).await?)
                            }
                            "modality.task.list" => {
                                let request: TaskList = params(value)?;
                                reply(tasks.list(&context, Some(request)).await?)
                            }
                            "modality.task.wait" => {
                                let request: TaskWait = params(value)?;
                                reply(
                                    engine::wait_with_progress(
                                        &tasks,
                                        &engine::Caller::Process,
                                        request,
                                        &stopping,
                                        Some(&progress),
                                    )
                                    .await?,
                                )
                            }
                            "modality.task.cancel" => {
                                let request: TaskCancel = params(value)?;
                                reply(
                                    tasks
                                        .cancel(&context, request, cancelled_when(stopping))
                                        .await?,
                                )
                            }
                            "modality.task.export" => reply(
                                tasks
                                    .export(&context, params::<engine::TaskExport>(value)?)
                                    .await?,
                            ),
                            "modality.task.result" => {
                                let request: TaskResultQuery = params(value)?;
                                reply(
                                    tasks
                                        .result(&context, request, cancelled_when(stopping))
                                        .await?,
                                )
                            }
                            "modality.realtime.open" => {
                                let request: realtime::RealtimeOpen = params(value)?;
                                let Some(caller) = origin.caller.clone() else {
                                    return Err(unavailable(
                                        "A realtime session needs a client connection",
                                    ));
                                };
                                reply(realtime.open(request, caller, &stopping).await?)
                            }
                            "modality.realtime.send" => {
                                let request: realtime::RealtimeSend = params(value)?;
                                let Some(caller) = origin.caller.clone() else {
                                    return Err(not_found("No realtime session on this caller"));
                                };
                                reply(realtime.send(request, &caller, &stopping).await?)
                            }
                            "modality.realtime.close" => {
                                let request: realtime::RealtimeClose = params(value)?;
                                let Some(caller) = origin.caller.clone() else {
                                    return Err(not_found("No realtime session on this caller"));
                                };
                                reply(realtime.close(request, &caller)?)
                            }
                            _ => unreachable!("registered modality management method"),
                        }
                    })
                }),
            )?;
            Ok(Effect::Done)
        })
    }
}

pub fn install(builder: &mut AgentBuilder) {
    install_with(builder, InstallOptions::default());
}

#[derive(Clone)]
pub struct InstallOptions {
    pub clock: Arc<dyn Clock>,
    pub realtime: RealtimeLimits,
    pub ocr_helper: Option<PathBuf>,
    pub artifact: Arc<dyn ArtifactHook>,
}
impl Default for InstallOptions {
    fn default() -> Self {
        Self {
            clock: Arc::new(SystemClock),
            realtime: RealtimeLimits::default(),
            ocr_helper: None,
            artifact: Arc::new(NoArtifactHook),
        }
    }
}
impl std::fmt::Debug for InstallOptions {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("InstallOptions")
            .field("ocr_helper", &self.ocr_helper)
            .finish_non_exhaustive()
    }
}

pub fn install_with(builder: &mut AgentBuilder, options: InstallOptions) {
    dim_agent_runtime::names::register::<ModalityAdapterService>(builder.catalog_mut(), None);
    dim_agent_runtime::names::register::<ModalityTargets>(builder.catalog_mut(), None);
    dim_agent_runtime::names::register::<ModalityTasks>(builder.catalog_mut(), None);
    builder.catalog_mut().register_shared("modalityTargets");
    builder.catalog_mut().register_shared("modalityTasks");
    builder.optional_plugin(move |names| {
        Ok(Box::new(ModalityPlugin::new(names, options.clone())?) as Box<dyn DynPlugin>)
    });
    builder.require_feature(session::feature());
}

fn cancelled_when(token: CancellationToken) -> dim_agent_capabilities::host::CancelledFn {
    Arc::new(move || {
        let token = token.clone();
        Box::pin(async move {
            token.cancelled().await;
            Ok(())
        })
    })
}

#[cfg(test)]
mod understand_tests {
    use super::*;
    use dim_agent_types::{ModelCapabilities, ModelCapabilitySnapshot, ModelId};

    fn vision_model(provider_id: &str, vision: bool) -> ModelCapabilitySnapshot {
        ModelCapabilitySnapshot {
            target: ModelId {
                provider_id: provider_id.into(),
                model_id: "fixture-model".into(),
            },
            capabilities: ModelCapabilities {
                vision,
                ..ModelCapabilities::with_limits(128000, 4096)
            },
            reasoning: None,
            service_tier: None,
        }
    }

    #[test]
    fn session_only_providers_are_not_understand_candidates() {
        assert!(understand_candidate(&vision_model("openai", true)));
        assert!(!understand_candidate(&vision_model("openai", false)));
        assert!(!understand_candidate(&vision_model("openai-chatgpt", true)));
    }

    fn evaluation(
        selectable: Vec<ModelCapabilitySnapshot>,
        defaults: std::collections::BTreeMap<String, ModelId>,
    ) -> Evaluation {
        Evaluation {
            defaults,
            selectable,
            declared: Vec::new(),
            global: None,
            ctx: Ctx::root().unwrap(),
            implemented: OnceLock::new(),
            host_platform: false,
            ocr_helper: None,
            pp_ocr: PluginTargetState::Absent,
        }
    }

    pub(super) struct DeclaredCategories(pub(super) &'static [&'static str]);
    impl ModalityAdapter for DeclaredCategories {
        fn available(&self) -> bool {
            true
        }
        fn categories(&self) -> Vec<String> {
            self.0
                .iter()
                .map(|category| (*category).to_owned())
                .collect()
        }
        fn operations(&self, _: &ModelId, _: Option<ModelProtocol>) -> Vec<AdapterOperation> {
            Vec::new()
        }
        fn submit(
            &self,
            _: Job,
            _: dim_agent_capabilities::host::ModalityConnection,
            _: CancellationToken,
        ) -> AdapterFuture<'_, Submitted> {
            Box::pin(async { Err(AdapterError::unavailable("not called")) })
        }
        fn wait(
            &self,
            _: &str,
            _: Option<&str>,
            _: dim_agent_capabilities::host::ModalityConnection,
            _: ProgressSink,
            _: CancellationToken,
        ) -> AdapterFuture<'_, AdapterOutput> {
            Box::pin(async { Err(AdapterError::unavailable("not called")) })
        }
        fn cancel_remote(
            &self,
            _: &str,
            _: dim_agent_capabilities::host::ModalityConnection,
        ) -> AdapterFuture<'_, RemoteCancel> {
            Box::pin(async { Err(AdapterError::unavailable("not called")) })
        }
        fn realtime_open(
            &self,
            _: dim_agent_capabilities::host::ModalityConnection,
            _: serde_json::Value,
            _: tokio::sync::mpsc::Sender<RealtimeEvent>,
            _: CancellationToken,
        ) -> AdapterFuture<'_, RealtimeOpened> {
            Box::pin(async { Err(AdapterError::unavailable("not called")) })
        }
        fn realtime_send(
            &self,
            _: &str,
            _: RealtimeFrame,
            _: CancellationToken,
        ) -> AdapterFuture<'_, ()> {
            Box::pin(async { Err(AdapterError::unavailable("not called")) })
        }
        fn realtime_close(&self, _: &str) -> AdapterFuture<'_, ()> {
            Box::pin(async { Err(AdapterError::unavailable("not called")) })
        }
    }

    fn evaluation_with_adapter(
        selectable: Vec<ModelCapabilitySnapshot>,
        categories: &'static [&'static str],
    ) -> (Evaluation, rutis::Disposer) {
        let evaluation = evaluation(selectable, Default::default());
        let disposer = evaluation
            .ctx
            .provide(ModalityAdapterService(Arc::new(DeclaredCategories(
                categories,
            ))))
            .expect("a root context accepts one adapter copy");
        (evaluation, disposer)
    }

    #[tokio::test]
    async fn a_chatgpt_plan_only_home_names_the_plans_missing_image_generation() {
        let category = catalog_category("image").unwrap();
        let row = category
            .rows
            .iter()
            .find(|row| row.operation == "generate")
            .unwrap();
        let (plan_only, _adapter) =
            evaluation_with_adapter(vec![vision_model("openai-chatgpt", false)], &["image"]);
        let snapshot = plan_only.operation("image", row);
        assert!(!snapshot.available, "{snapshot:?}");
        let reason = snapshot.reasons.first().expect("the operation says why");
        assert_eq!(reason.dimension, "configuration", "{reason:?}");
        assert!(
            reason
                .detail
                .contains("ChatGPT plan preview serves no image generation"),
            "{reason:?}"
        );
        assert!(reason.detail.contains("Dim account"), "{reason:?}");
        assert!(reason.detail.contains("API-key provider"), "{reason:?}");

        let (mixed, _adapter) = evaluation_with_adapter(
            vec![
                vision_model("openai-chatgpt", false),
                vision_model("openai", true),
            ],
            &["image"],
        );
        let snapshot = mixed.operation("image", row);
        assert_eq!(
            snapshot
                .reasons
                .first()
                .map(|reason| reason.detail.as_str()),
            Some("No configured model serves image.generate"),
            "{snapshot:?}"
        );
    }

    #[tokio::test]
    async fn a_media_provider_outside_the_chat_read_is_not_a_chatgpt_only_home() {
        let category = catalog_category("image").unwrap();
        let row = category
            .rows
            .iter()
            .find(|row| row.operation == "generate")
            .unwrap();
        for operation in ["video.generate", "speech.synthesize"] {
            let (mut mixed, _adapter) =
                evaluation_with_adapter(vec![vision_model("openai-chatgpt", false)], &["image"]);
            mixed.declared = vec![ModalityModelSnapshot {
                target: ModelId {
                    provider_id: "018ec73f-0000-7000-8000-0000000000aa".into(),
                    model_id: "media".into(),
                },
                operations: vec![operation.into()],
                protocol: ModelProtocol::OpenaiCompatible,
            }];
            let snapshot = mixed.operation("image", row);
            assert_eq!(
                snapshot
                    .reasons
                    .first()
                    .map(|reason| reason.detail.as_str()),
                Some("No configured model serves image.generate"),
                "{operation}: {snapshot:?}"
            );
        }

        let (mut plan_media, _adapter) =
            evaluation_with_adapter(vec![vision_model("openai-chatgpt", false)], &["image"]);
        plan_media.declared = vec![ModalityModelSnapshot {
            target: ModelId {
                provider_id: "openai-chatgpt".into(),
                model_id: "plan-media".into(),
            },
            operations: vec!["video.generate".into()],
            protocol: ModelProtocol::OpenaiCompatible,
        }];
        let snapshot = plan_media.operation("image", row);
        assert!(
            snapshot.reasons[0]
                .detail
                .contains("ChatGPT plan preview serves no image generation"),
            "{snapshot:?}"
        );
    }

    #[tokio::test]
    async fn a_session_only_understand_target_reports_the_session_requirement() {
        let mut chatgpt = vision_model("openai-chatgpt", true);
        chatgpt.target.model_id = "chatgpt-vision".into();
        let other = vision_model("openai", true);
        let target = chatgpt.target.clone();
        let category = catalog_category("image").unwrap();
        let row = category
            .rows
            .iter()
            .find(|row| row.operation == "understand")
            .unwrap();

        let explicit = evaluation(vec![chatgpt.clone(), other.clone()], Default::default());
        let mut saved_defaults = std::collections::BTreeMap::new();
        saved_defaults.insert(row.key.unwrap().to_owned(), target.clone());
        let saved = evaluation(vec![chatgpt.clone(), other.clone()], saved_defaults);
        for (label, evaluation) in [("explicit", &explicit), ("saved", &saved)] {
            let reason =
                evaluation.unavailable_reason(&target, "image", "understand", "understand");
            assert_eq!(reason.dimension, "configuration", "{label}: {reason:?}");
            assert!(
                reason.detail.contains("interactive client session"),
                "{label}: the reason is the session requirement, not a missing adapter: {reason:?}"
            );
        }

        let snapshot = saved.operation("image", row);
        let default = snapshot.default.expect("the saved default is listed");
        assert!(!default.available);
        let reason = default.reason.expect("an unavailable default says why");
        assert_eq!(reason.dimension, "configuration");
        assert!(
            reason.detail.contains("interactive client session"),
            "{reason:?}"
        );

        let automatic = evaluation(vec![chatgpt.clone(), other], Default::default());
        let snapshot = automatic.operation("image", row);
        assert!(snapshot.available, "{:?}", snapshot.reasons);
        let effective = snapshot.effective.expect("an available operation resolves");
        assert_eq!(effective.model_id, "fixture-model");

        assert!(
            explicit
                .selectable(&target.provider_id, &target.model_id)
                .is_some_and(|m| m.capabilities.vision),
            "interactive chat keeps the model's vision"
        );
        let options = explicit.candidates_for("image", row);
        assert!(
            options
                .iter()
                .all(|option| option.provider_id != target.provider_id),
            "the auxiliary candidates skip the session-only provider"
        );
    }
}
