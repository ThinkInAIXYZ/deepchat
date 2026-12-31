use crate::host::{ContextModel, HostFuture, ResolveContextModel, cancelled_on};
use crate::settings::{ReadSettings, Settings, SettingsFaceError, SettingsScope, SourceId};
use dim_agent_types::ModelRequest;
use dim_agent_types::compaction_settings::{
    CompactionSettings, ShapedWindow, shape_compaction_window,
};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

pub const COMPACTION_SOURCE: &str = "compaction";

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CompactionSettingsError {
    #[error("cancelled")]
    Cancelled,
    #[error("the compaction settings could not be read")]
    Storage,
}

#[derive(Clone)]
struct BoundCompactionSettings {
    settings: Arc<Settings>,
    source: SourceId,
}

#[derive(Clone, Default)]
pub struct CompactionSettingsBinding {
    source: Arc<Mutex<Option<BoundCompactionSettings>>>,
}

impl CompactionSettingsBinding {
    pub fn set(&self, settings: Arc<Settings>, source: SourceId) {
        *self.source.lock().unwrap() = Some(BoundCompactionSettings { settings, source });
    }

    pub fn clear(&self) {
        *self.source.lock().unwrap() = None;
    }

    pub fn get(&self) -> Option<(Arc<Settings>, SourceId)> {
        self.source
            .lock()
            .unwrap()
            .as_ref()
            .map(|bound| (bound.settings.clone(), bound.source.clone()))
    }
}

impl std::fmt::Debug for CompactionSettingsBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CompactionSettingsBinding")
    }
}

pub async fn overlay_window(
    settings: &Settings,
    source: &SourceId,
    request: &ModelRequest,
    context_window: u64,
    cancel: CancellationToken,
) -> Option<(u64, Option<u64>)> {
    if let Some(startup) = request
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.startup.as_ref())
        && (startup.auto_compact_window.is_some() || startup.auto_compact_window_explicit)
    {
        return None;
    }
    let document = match settings
        .read(
            ReadSettings {
                source: source.clone(),
                scope: SettingsScope::User,
            },
            cancelled_on(&cancel),
        )
        .await
    {
        Ok(value) => match serde_json::from_value::<CompactionSettings>(value) {
            Ok(document) => document,
            Err(error) => {
                tracing::warn!(%error, "compaction settings decode failed; preparing without the overlay");
                return None;
            }
        },
        Err(SettingsFaceError::Cancelled) => return None,
        Err(error) => {
            tracing::warn!(%error, "compaction settings read failed; preparing without the overlay");
            return None;
        }
    };
    let spec = document.spec_for(&request.provider_id, &request.model_id);
    match shape_compaction_window(spec, context_window) {
        ShapedWindow::ModelDerived => None,
        ShapedWindow::Shaped {
            tokens,
            raised_from,
        } => Some((tokens, raised_from)),
    }
}

pub fn inject_window(request: &ModelRequest, tokens: u64) -> ModelRequest {
    let mut injected = request.clone();
    injected
        .metadata
        .get_or_insert_with(Default::default)
        .startup
        .get_or_insert_with(Default::default)
        .auto_compact_window = Some(tokens);
    injected
}

pub struct CompactionContextModel {
    inner: Arc<dyn ResolveContextModel>,
    binding: CompactionSettingsBinding,
}

impl CompactionContextModel {
    pub fn new(
        inner: Arc<dyn ResolveContextModel>,
        binding: CompactionSettingsBinding,
    ) -> CompactionContextModel {
        CompactionContextModel { inner, binding }
    }
}

impl ResolveContextModel for CompactionContextModel {
    fn resolve(
        &self,
        request: Arc<ModelRequest>,
        cancel: CancellationToken,
    ) -> HostFuture<'_, Arc<dyn ContextModel>> {
        Box::pin(async move {
            let binding = self.binding.get();
            let context_window = request
                .capability_snapshot
                .as_ref()
                .map(|snapshot| snapshot.capabilities.context_window);
            if let (Some((settings, source)), Some(context_window)) = (binding, context_window)
                && let Some((tokens, raised_from)) =
                    overlay_window(&settings, &source, &request, context_window, cancel.clone())
                        .await
            {
                if let Some(configured) = raised_from {
                    tracing::warn!(
                        provider = %request.provider_id,
                        model = %request.model_id,
                        configured,
                        tokens,
                        "persisted compaction window below the shaping floor; raised for this preparation"
                    );
                }
                return self
                    .inner
                    .resolve(Arc::new(inject_window(&request, tokens)), cancel)
                    .await;
            }
            self.inner.resolve(request, cancel).await
        })
    }
}
