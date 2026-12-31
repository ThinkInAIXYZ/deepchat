use aimux_core::recording::{
    HttpExchange, JsonlRecorder, OutcomeRecord, OutcomeStatus, ProviderRecord, Recorder,
    RecorderFetchObserver, RecordingError, ResponseRecord, init_recording, recorder,
};
use aimux_provider::options::CallOptions;
use aimux_provider::shared::SharedProviderOptions;
use aimux_provider_utils::{DiagnosticScope, FetchObserver, ScopedDiagnosticStream};
use futures_util::Stream;
use std::{
    future::Future,
    path::Path,
    sync::{Arc, RwLock},
};

struct StartupRecorder(Arc<dyn Recorder>);

fn redact_headers(headers: &mut [(String, String)]) {
    for (_, value) in headers {
        *value = "[REDACTED]".into();
    }
}

fn redact_option_headers(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(fields) => {
            for (name, value) in fields {
                if name.eq_ignore_ascii_case("headers") {
                    if let Some(headers) = value.as_object_mut() {
                        for value in headers.values_mut() {
                            *value = "[REDACTED]".into();
                        }
                    }
                } else {
                    redact_option_headers(value);
                }
            }
        }
        serde_json::Value::Array(values) => {
            for value in values {
                redact_option_headers(value);
            }
        }
        _ => {}
    }
}

fn redact_provider_options(options: &mut SharedProviderOptions) {
    for namespace in options.values_mut() {
        for (name, value) in namespace.iter_mut() {
            if name.eq_ignore_ascii_case("headers") {
                if let Some(headers) = value.as_object_mut() {
                    for value in headers.values_mut() {
                        *value = "[REDACTED]".into();
                    }
                }
            } else {
                redact_option_headers(value);
            }
        }
    }
}

impl Recorder for StartupRecorder {
    fn record_input(&self, call_id: &str, options: &CallOptions, provider: &str, model_id: &str) {
        let mut options = options.clone();
        if let Some(headers) = &mut options.headers {
            for value in headers.values_mut() {
                *value = "[REDACTED]".into();
            }
        }
        if let Some(providers) = &mut options.provider_options {
            redact_provider_options(providers);
        }
        self.0.record_input(call_id, &options, provider, model_id);
    }
    fn record_session(&self, call_id: &str, session_id: &str, step: u32) {
        self.0.record_session(call_id, session_id, step);
    }
    fn record_provider(&self, call_id: &str, snapshot: &ProviderRecord) {
        self.0.record_provider(call_id, snapshot);
    }
    fn record_exchange(&self, call_id: &str, exchange: &HttpExchange) {
        let mut exchange = exchange.clone();
        redact_headers(&mut exchange.request.headers);
        if let Some(response) = &mut exchange.response {
            redact_headers(&mut response.headers);
        }
        self.0.record_exchange(call_id, &exchange);
    }
    fn record_exchange_update(
        &self,
        call_id: &str,
        attempt: u32,
        exchange_index: u32,
        response: &ResponseRecord,
        error: Option<String>,
    ) {
        let mut response = response.clone();
        redact_headers(&mut response.headers);
        self.0
            .record_exchange_update(call_id, attempt, exchange_index, &response, error);
    }
    fn record_outcome(&self, call_id: &str, outcome: &OutcomeRecord) {
        self.0.record_outcome(call_id, outcome);
    }
    fn record_transport_closed(&self, call_id: &str) {
        self.0.record_transport_closed(call_id);
    }
    fn flush(&self) {
        self.0.flush();
    }
    fn try_flush(&self) -> Result<(), RecordingError> {
        self.0.try_flush()
    }
}

pub(crate) struct Capture {
    pub(crate) recorder: Arc<dyn Recorder>,
    pub(crate) call_id: String,
    scope: DiagnosticScope,
}

impl Capture {
    pub(crate) fn input(&self, options: &CallOptions, provider: &str, model_id: &str) {
        self.recorder
            .record_input(&self.call_id, options, provider, model_id);
    }

    pub(crate) fn scope<F: Future>(&self, future: F) -> impl Future<Output = F::Output> {
        DiagnosticScope::scope(Some(self.scope.clone()), future)
    }

    pub(crate) fn scope_stream<S: Stream + Unpin>(&self, stream: S) -> ScopedDiagnosticStream<S> {
        DiagnosticScope::scope_stream(Some(self.scope.clone()), stream)
    }

    pub(crate) fn pending(&self) -> Pending {
        Pending {
            recorder: self.recorder.clone(),
            call_id: self.call_id.clone(),
            terminal: None,
            armed: true,
        }
    }
}

pub(crate) struct Pending {
    recorder: Arc<dyn Recorder>,
    call_id: String,
    terminal: Option<OutcomeRecord>,
    armed: bool,
}

impl Pending {
    pub(crate) fn failed(&mut self, message: &str) {
        self.terminal = Some(OutcomeRecord {
            status: OutcomeStatus::Error,
            error: Some(message.to_owned()),
            ..OutcomeRecord::default()
        });
    }

    pub(crate) fn cancelled(&mut self) {
        self.terminal = Some(OutcomeRecord {
            status: OutcomeStatus::Cancelled,
            ..OutcomeRecord::default()
        });
    }

    pub(crate) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let outcome = self.terminal.take().unwrap_or(OutcomeRecord {
            status: OutcomeStatus::Cancelled,
            ..OutcomeRecord::default()
        });
        self.recorder.record_outcome(&self.call_id, &outcome);
        self.recorder.record_transport_closed(&self.call_id);
    }
}

#[derive(Clone, Default)]
pub struct ModelRequestRecording {
    recorder: Arc<RwLock<Option<Arc<dyn Recorder>>>>,
}

impl ModelRequestRecording {
    pub fn set_directory(&self, directory: Option<&Path>) -> Result<(), RecordingError> {
        let next = open_recorder(directory)?;
        let previous = std::mem::replace(
            &mut *self.recorder.write().unwrap_or_else(|e| e.into_inner()),
            next,
        );
        drop(previous);
        Ok(())
    }

    pub(crate) fn is_enabled(&self) -> bool {
        self.recorder
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    pub(crate) fn capture(&self, call_id: String, startup: bool) -> Option<Capture> {
        let recorder = self
            .recorder
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()?;
        Some(build_capture(recorder, call_id, startup))
    }
}

fn build_capture(mut recorder: Arc<dyn Recorder>, call_id: String, startup: bool) -> Capture {
    if startup {
        recorder = Arc::new(StartupRecorder(recorder));
    }
    let observer: Arc<dyn FetchObserver> = Arc::new(RecorderFetchObserver::for_call(
        call_id.clone(),
        recorder.clone(),
    ));
    let scope = DiagnosticScope::new(call_id.clone(), vec![observer]);
    Capture {
        recorder,
        call_id,
        scope,
    }
}

pub(crate) fn capture(call_id: String, startup: bool) -> Option<Capture> {
    let recorder = recorder()?;
    Some(build_capture(recorder, call_id, startup))
}

fn open_recorder(directory: Option<&Path>) -> Result<Option<Arc<dyn Recorder>>, RecordingError> {
    match directory {
        Some(directory) => {
            secure(directory)?;
            let recorder = JsonlRecorder::try_new(directory)?;
            Ok(Some(Arc::new(recorder) as Arc<dyn Recorder>))
        }
        None => Ok(None),
    }
}

pub fn set_request_recording(directory: Option<&Path>) -> Result<(), RecordingError> {
    init_recording(open_recorder(directory)?);
    Ok(())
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
