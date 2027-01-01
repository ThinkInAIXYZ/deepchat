use aimux_devtools::recording::{
    CapturePolicy, Captured, Exchange, ForbiddenReason, JsonlRecorder, OutcomeRecord,
    OutcomeStatus, RecordedOutcomeError, Recorder, RecorderFetchObserver, RecordingError,
};
use aimux_provider::{
    options::CallOptions,
    types::{FinishReasonUnified, Usage},
};
use aimux_provider_utils::{
    DiagnosticScope, ExchangePolicy, ExchangePolicyLookup, Fetch, FetchError, FetchFunction,
    FetchObserver, FetchRequest, FetchResponse, baseline_exchange_policy, observe_leaf,
};
use dim_agent_capabilities::host::HostError;
use dim_agent_types::ModelFailureKind;
use std::{
    path::Path,
    sync::{Arc, RwLock},
};

struct Writer(Option<JsonlRecorder>);

impl Writer {
    fn sink(&self) -> &JsonlRecorder {
        self.0.as_ref().expect("writer lives until drop")
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let writer = self.0.take();
            runtime.spawn_blocking(move || drop(writer));
        }
    }
}

fn redact_option_headers(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(fields) => {
            for (name, value) in fields {
                if name.eq_ignore_ascii_case("headers") {
                    *value = "[REDACTED]".into();
                } else {
                    redact_option_headers(value);
                }
            }
        }
        serde_json::Value::Array(values) => values.iter_mut().for_each(redact_option_headers),
        _ => {}
    }
}

impl Recorder for Writer {
    fn exchange_policy_lookup(&self) -> ExchangePolicyLookup {
        self.sink().exchange_policy_lookup()
    }

    fn record_input(&self, call_id: &str, options: &CallOptions, provider: &str, model_id: &str) {
        let mut options = options.clone();
        if let Some(headers) = &mut options.headers {
            for value in headers.values_mut() {
                *value = "[REDACTED]".into();
            }
        }
        if let Some(providers) = &mut options.provider_options {
            for namespace in providers.values_mut() {
                for (key, value) in namespace {
                    if key.eq_ignore_ascii_case("headers") {
                        *value = "[REDACTED]".into();
                    } else {
                        redact_option_headers(value);
                    }
                }
            }
        }
        self.sink()
            .record_input(call_id, &options, provider, model_id);
    }

    fn record_session(&self, call_id: &str, session_id: &str, step: u32) {
        self.sink().record_session(call_id, session_id, step);
    }

    fn record_exchange(&self, call_id: &str, exchange: &Exchange) {
        let mut exchange = exchange.clone();
        exchange.request.url =
            aimux_provider_utils::redaction::sanitize_url_str(&exchange.request.url);
        for header in &mut exchange.request.headers {
            header.value = None;
        }
        self.sink().record_exchange(call_id, &exchange);
    }

    fn record_outcome(&self, call_id: &str, outcome: &OutcomeRecord) {
        self.sink().record_outcome(call_id, outcome);
    }

    fn record_transport_closed(&self, call_id: &str) {
        self.sink().record_transport_closed(call_id);
    }

    fn flush(&self) {
        self.sink().flush();
    }

    fn try_flush(&self) -> Result<(), RecordingError> {
        self.sink().try_flush()
    }
}

struct RecordedFetch {
    scope: DiagnosticScope,
    inner: FetchFunction,
}

#[async_trait::async_trait]
impl Fetch for RecordedFetch {
    async fn fetch(&self, request: FetchRequest) -> Result<FetchResponse, FetchError> {
        DiagnosticScope::scope(Some(self.scope.clone()), self.inner.fetch(request)).await
    }
}

pub(crate) struct Capture {
    pub(crate) recorder: Arc<dyn Recorder>,
    call_id: String,
    terminal: Option<OutcomeRecord>,
}

pub(crate) fn failure_kind(error: &HostError) -> ModelFailureKind {
    match error {
        HostError::Failed {
            model: Some(facts), ..
        } => facts.kind,
        _ => ModelFailureKind::Unknown,
    }
}

impl Capture {
    pub(crate) fn observe(&self, inner: FetchFunction) -> FetchFunction {
        let observer: Arc<dyn FetchObserver> = Arc::new(RecorderFetchObserver::for_call(
            self.call_id.clone(),
            self.recorder.clone(),
        ));
        Arc::new(RecordedFetch {
            scope: DiagnosticScope::new(self.call_id.clone(), vec![observer]),
            inner: observe_leaf(Some(inner)),
        })
    }

    pub(crate) fn input(&mut self, options: &CallOptions, provider: &str, model_id: &str) {
        self.recorder
            .record_input(&self.call_id, options, provider, model_id);
        self.terminal = Some(OutcomeRecord::cancelled());
    }

    pub(crate) fn success(&mut self, reason: FinishReasonUnified, usage: &Usage) {
        self.terminal = Some(OutcomeRecord::success(
            reason,
            &aimux_core::generate_text::as_language_model_usage(usage),
        ));
    }

    pub(crate) fn failed(&mut self, kind: ModelFailureKind) {
        self.terminal = Some(OutcomeRecord {
            status: OutcomeStatus::Error,
            error: Some(RecordedOutcomeError {
                name: format!("{kind:?}"),
            }),
            error_detail: Captured::Forbidden {
                reason: ForbiddenReason::CapturePolicy,
            },
            ..OutcomeRecord::default()
        });
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        if let Some(outcome) = self.terminal.take() {
            self.recorder.record_outcome(&self.call_id, &outcome);
            self.recorder.record_transport_closed(&self.call_id);
        }
    }
}

#[derive(Clone, Default)]
pub struct ModelRequestRecording {
    recorder: Arc<RwLock<Option<Arc<dyn Recorder>>>>,
}

impl ModelRequestRecording {
    pub fn set_directory(&self, directory: Option<&Path>) -> Result<(), RecordingError> {
        let next = match directory {
            Some(directory) => {
                secure(directory)?;
                let writer = JsonlRecorder::try_new_with_options(
                    directory,
                    CapturePolicy::Payload,
                    |provider| ExchangePolicy {
                        nonsemantic_headers: &["x-request-id", "request-id", "x-amzn-requestid"],
                        ..baseline_exchange_policy(provider)
                    },
                )?;
                Some(Arc::new(Writer(Some(writer))) as Arc<dyn Recorder>)
            }
            None => None,
        };
        let previous = std::mem::replace(
            &mut *self.recorder.write().unwrap_or_else(|e| e.into_inner()),
            next,
        );
        drop(previous);
        Ok(())
    }

    pub(crate) fn capture(&self, call_id: impl FnOnce() -> String) -> Option<Capture> {
        let recorder = self
            .recorder
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()?;
        Some(Capture {
            recorder,
            call_id: call_id(),
            terminal: None,
        })
    }
}

#[cfg(unix)]
fn secure(directory: &Path) -> Result<(), RecordingError> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true).mode(0o700);
    builder
        .create(directory)
        .map_err(|source| RecordingError::Init {
            path: directory.to_owned(),
            source,
        })?;
    std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700)).map_err(
        |source| RecordingError::Init {
            path: directory.to_owned(),
            source,
        },
    )?;
    let file = directory.join("recordings.jsonl");
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(&file)
        .map_err(|source| RecordingError::OpenFile {
            path: file.clone(),
            source,
        })?;
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600))
        .map_err(|source| RecordingError::OpenFile { path: file, source })
}

#[cfg(not(unix))]
fn secure(_: &Path) -> Result<(), RecordingError> {
    Ok(())
}
