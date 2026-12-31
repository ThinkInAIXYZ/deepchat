mod job;
mod media;
mod realtime;
pub mod vendor;

use aimux_provider::AiMuxError;
use aimux_provider::video_model::VideoOperationStatus;
use aimux_provider_utils::FetchFunction;
use dim_agent_aimux::MediaTransport;
use dim_agent_capabilities::host::{
    CredentialRecoveryPhase, CredentialRejection, ModalityConnection, ModelConnection, ModelNetwork,
};
use dim_agent_runtime::AgentBuilder;
use dim_agent_types::ModelId;
use dim_modality::{
    AdapterError, AdapterFuture, AdapterOperation, AdapterOutput, AdapterProgress, Job, JobFile,
    ModalityAdapter, ModalityAdapterService, ProgressSink, RealtimeEvent, RealtimeFrame,
    RealtimeOpened, RemoteCancel, Submitted,
};
use rutis::Ctx;
use rutis::host::{BoxFuture, DynPlugin, Effect};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio_util::sync::CancellationToken;

use vendor::{Binding, Operation, Package};

pub const MAX_VIDEO_WAIT: Duration = Duration::from_secs(60 * 60);
pub const VIDEO_POLL_INTERVAL: Duration = Duration::from_secs(5);
pub const MAX_VIDEO_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_PENDING_AGE: Duration = Duration::from_secs(10 * 60);
const MAX_PENDING_JOBS: usize = 64;

struct Pending {
    job: Job,
    since: Instant,
}

pub struct MediaAdapter {
    transport: media::Transport,
    relay: realtime::Relay,
    jobs: Mutex<HashMap<String, Pending>>,
}

impl MediaAdapter {
    pub fn new() -> Self {
        Self {
            transport: media::Transport::Shared(MediaTransport::new()),
            relay: realtime::Relay::default(),
            jobs: Mutex::new(HashMap::new()),
        }
    }
    pub fn scripted(fetch: FetchFunction) -> Self {
        Self {
            transport: media::Transport::Fixed(fetch),
            relay: realtime::Relay::default(),
            jobs: Mutex::new(HashMap::new()),
        }
    }
    fn keep(&self, job: Job, now: Instant) {
        let mut jobs = self.jobs.lock().unwrap();
        jobs.retain(|_, pending| now.saturating_duration_since(pending.since) < MAX_PENDING_AGE);
        jobs.insert(job.task_id.clone(), Pending { job, since: now });
        while jobs.len() > MAX_PENDING_JOBS {
            let Some(oldest) = jobs
                .iter()
                .min_by_key(|(_, pending)| pending.since)
                .map(|(task_id, _)| task_id.clone())
            else {
                break;
            };
            jobs.remove(&oldest);
        }
    }
}

impl Default for MediaAdapter {
    fn default() -> Self {
        Self::new()
    }
}

impl ModalityAdapter for MediaAdapter {
    fn available(&self) -> bool {
        true
    }

    fn categories(&self) -> Vec<String> {
        ["image", "video", "speech", "realtime"]
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    fn operations(
        &self,
        model: &ModelId,
        protocol: Option<dim_agent_types::ModelProtocol>,
    ) -> Vec<AdapterOperation> {
        let mut operations = vec![AdapterOperation {
            category: "realtime".to_owned(),
            operation: "voice".to_owned(),
            params_schema: realtime_schema(),
        }];
        let provider_id = model.provider_id.as_str();
        if let Some(vendor) = vendor::vendor(provider_id) {
            let edit =
                match vendor::binding(provider_id, &model.model_id, protocol, Operation::Image) {
                    Ok(binding) => media::serves_edit(&binding, &model.model_id),
                    Err(_) => false,
                };
            for (kind, category, operation) in vendor.statements(edit) {
                let Ok(binding) = vendor::binding(provider_id, &model.model_id, protocol, kind)
                else {
                    continue;
                };
                operations.push(AdapterOperation {
                    category: category.to_owned(),
                    operation: operation.to_owned(),
                    params_schema: schema_for(&binding, &model.model_id, kind, operation),
                });
            }
            return operations;
        }
        if let Ok(binding) =
            vendor::binding(provider_id, &model.model_id, protocol, Operation::Image)
        {
            operations.push(AdapterOperation {
                category: "image".to_owned(),
                operation: "generate".to_owned(),
                params_schema: schema_for(&binding, &model.model_id, Operation::Image, "generate"),
            });
            if media::serves_edit(&binding, &model.model_id) {
                operations.push(AdapterOperation {
                    category: "image".to_owned(),
                    operation: "edit".to_owned(),
                    params_schema: schema_for(&binding, &model.model_id, Operation::Image, "edit"),
                });
            }
        }
        if let Ok(binding) =
            vendor::binding(provider_id, &model.model_id, protocol, Operation::Video)
        {
            operations.push(AdapterOperation {
                category: "video".to_owned(),
                operation: "generate".to_owned(),
                params_schema: schema_for(&binding, &model.model_id, Operation::Video, "generate"),
            });
        }
        if let Ok(binding) =
            vendor::binding(provider_id, &model.model_id, protocol, Operation::Speech)
        {
            operations.push(AdapterOperation {
                category: "speech".to_owned(),
                operation: "synthesize".to_owned(),
                params_schema: schema_for(
                    &binding,
                    &model.model_id,
                    Operation::Speech,
                    "synthesize",
                ),
            });
        }
        if let Ok(binding) = vendor::binding(
            provider_id,
            &model.model_id,
            protocol,
            Operation::Transcription,
        ) {
            operations.push(AdapterOperation {
                category: "speech".to_owned(),
                operation: "transcribe".to_owned(),
                params_schema: schema_for(
                    &binding,
                    &model.model_id,
                    Operation::Transcription,
                    "transcribe",
                ),
            });
        }
        operations
    }

    fn submit(
        &self,
        job: Job,
        connection: ModalityConnection,
        cancel: CancellationToken,
    ) -> AdapterFuture<'_, Submitted> {
        Box::pin(async move {
            let kind = kind_of(&job)?;
            let binding = vendor::binding(
                &job.model.provider_id,
                &job.model.model_id,
                Some(connection.protocol),
                kind,
            )?;
            if job.operation == "edit" && !media::serves_edit(&binding, &job.model.model_id) {
                return Err(AdapterError::unavailable(format!(
                    "The {} provider serves no image.edit for `{}`",
                    job.model.provider_id, job.model.model_id
                )));
            }
            if kind == Operation::Image {
                job::check_image_response_format(&job, &binding)?;
            }
            if kind != Operation::Video {
                self.keep(job, Instant::now());
                return Ok(Submitted::default());
            }
            let provider = media::provider(
                &connection,
                &binding,
                kind,
                &self.transport,
                &job.model.provider_id,
            )?;
            let model = media::video_model(&provider, &connection.model)?;
            let options = job::video_options(&job, &binding)?;
            let started = match model.do_start(&options).await {
                Ok(started) => started,
                Err(error) => {
                    return Err(
                        failure(error, &connection, &cancel, &Secrets::of(&connection)).await,
                    );
                }
            };
            let handle = VideoHandle {
                operation: started.operation,
                job,
                started_at: now(),
            };
            let handle = serde_json::to_string(&handle).map_err(|error| {
                AdapterError::provider_error(format!("The job handle cannot be stored: {error}"))
            })?;
            Ok(Submitted {
                remote_handle: Some(handle),
            })
        })
    }

    fn wait(
        &self,
        task_id: &str,
        handle: Option<&str>,
        connection: ModalityConnection,
        progress: ProgressSink,
        cancel: CancellationToken,
    ) -> AdapterFuture<'_, AdapterOutput> {
        let task_id = task_id.to_owned();
        let handle = handle.map(str::to_owned);
        Box::pin(async move {
            if let Some(handle) = handle {
                return self
                    .wait_video(&handle, &connection, progress, cancel)
                    .await;
            }
            let pending = self.jobs.lock().unwrap().remove(&task_id).ok_or_else(|| {
                AdapterError::provider_error(format!(
                    "This generation never started the task {task_id}"
                ))
            })?;
            let job = pending.job;
            let secrets = Secrets::of(&connection);
            match kind_of(&job)? {
                Operation::Image => {
                    let binding = vendor::binding(
                        &job.model.provider_id,
                        &job.model.model_id,
                        Some(connection.protocol),
                        Operation::Image,
                    )?;
                    job::check_image_response_format(&job, &binding)?;
                    progress.send(AdapterProgress {
                        fraction: None,
                        message: Some("Generating the image".into()),
                    });
                    let provider = media::provider(
                        &connection,
                        &binding,
                        Operation::Image,
                        &self.transport,
                        &job.model.provider_id,
                    )?;
                    let model = media::image_model(&provider, &connection.model)?;
                    let options = job::image_options(&job, &binding)?;
                    let result =
                        match aimux_core::generate_image::generate_image(&*model, options).await {
                            Ok(result) => result,
                            Err(error) => {
                                return Err(failure(error, &connection, &cancel, &secrets).await);
                            }
                        };
                    let files =
                        job::image_output(result, &job.work_dir, job::requested_format(&job))?;
                    Ok(AdapterOutput { files, data: None })
                }
                Operation::Speech => {
                    progress.send(AdapterProgress {
                        fraction: None,
                        message: Some("Synthesizing the audio".into()),
                    });
                    let binding = vendor::binding(
                        &job.model.provider_id,
                        &job.model.model_id,
                        Some(connection.protocol),
                        Operation::Speech,
                    )?;
                    let provider = media::provider(
                        &connection,
                        &binding,
                        Operation::Speech,
                        &self.transport,
                        &job.model.provider_id,
                    )?;
                    let model = media::speech_model(&provider, &connection.model)?;
                    let options = job::speech_options(&job, &binding)?;
                    let result = match aimux_core::generate_speech::generate_speech(
                        &*model, options,
                    )
                    .await
                    {
                        Ok(result) => result,
                        Err(error) => {
                            return Err(failure(error, &connection, &cancel, &secrets).await);
                        }
                    };
                    let files =
                        job::speech_output(result, &job.work_dir, job::requested_format(&job))?;
                    Ok(AdapterOutput { files, data: None })
                }
                Operation::Transcription => {
                    progress.send(AdapterProgress {
                        fraction: None,
                        message: Some("Transcribing the audio".into()),
                    });
                    let binding = vendor::binding(
                        &job.model.provider_id,
                        &job.model.model_id,
                        Some(connection.protocol),
                        Operation::Transcription,
                    )?;
                    let provider = media::provider(
                        &connection,
                        &binding,
                        Operation::Transcription,
                        &self.transport,
                        &job.model.provider_id,
                    )?;
                    let model = media::transcription_model(&provider, &connection.model)?;
                    let options = job::transcription_options(&job, &binding)?;
                    let result = match aimux_core::transcribe::transcribe(&*model, options).await {
                        Ok(result) => result,
                        Err(error) => {
                            return Err(failure(error, &connection, &cancel, &secrets).await);
                        }
                    };
                    let data = job::transcription_data(&result);
                    let files = job::transcription_output(&result, &job.work_dir)?;
                    Ok(AdapterOutput {
                        files,
                        data: Some(data),
                    })
                }
                Operation::Video => Err(AdapterError::provider_error(
                    "A video task is waited on by its handle, not by its task id",
                )),
            }
        })
    }

    fn cancel_remote(
        &self,
        _handle: &str,
        _connection: ModalityConnection,
    ) -> AdapterFuture<'_, RemoteCancel> {
        Box::pin(async { Ok(RemoteCancel::Unsupported) })
    }

    fn realtime_open(
        &self,
        connection: ModalityConnection,
        _params: Value,
        events: tokio::sync::mpsc::Sender<RealtimeEvent>,
        cancel: CancellationToken,
    ) -> AdapterFuture<'_, RealtimeOpened> {
        Box::pin(async move { self.relay.open(&connection, events, &cancel).await })
    }

    fn realtime_send(
        &self,
        channel_id: &str,
        frame: RealtimeFrame,
        cancel: CancellationToken,
    ) -> AdapterFuture<'_, ()> {
        let channel = channel_id.to_owned();
        Box::pin(async move { self.relay.send(&channel, frame, &cancel).await })
    }

    fn realtime_close(&self, channel_id: &str) -> AdapterFuture<'_, ()> {
        let channel = channel_id.to_owned();
        Box::pin(async move { self.relay.close(&channel).await })
    }
}

fn realtime_schema() -> Value {
    json!({"type": "object", "maxProperties": 0})
}

impl MediaAdapter {
    async fn wait_video(
        &self,
        handle: &str,
        connection: &ModalityConnection,
        progress: ProgressSink,
        cancel: CancellationToken,
    ) -> Result<AdapterOutput, AdapterError> {
        let handle: VideoHandle = serde_json::from_str(handle).map_err(|error| {
            AdapterError::provider_error(format!("The stored job handle is unreadable: {error}"))
        })?;
        let binding = vendor::binding(
            &handle.job.model.provider_id,
            &handle.job.model.model_id,
            Some(connection.protocol),
            Operation::Video,
        )?;
        let provider = media::provider(
            connection,
            &binding,
            Operation::Video,
            &self.transport,
            &handle.job.model.provider_id,
        )?;
        let model = media::video_model(&provider, &connection.model)?;
        let options = job::video_options(&handle.job, &binding)?;
        let secrets = Secrets::of(connection);
        progress.send(AdapterProgress {
            fraction: None,
            message: Some("Waiting for the video".into()),
        });
        let deadline = handle.started_at.saturating_add(MAX_VIDEO_WAIT.as_secs());
        let result = loop {
            let remaining = deadline.saturating_sub(now());
            if remaining == 0 {
                return Err(AdapterError::provider_error(
                    "the provider did not finish the job within 1 hour",
                ));
            }
            let status = match tokio::time::timeout(
                Duration::from_secs(remaining),
                model.do_status(&handle.operation, &options),
            )
            .await
            .map_err(|_| {
                AdapterError::provider_error("the provider did not finish the job within 1 hour")
            })? {
                Ok(status) => status,
                Err(error) => return Err(failure(error, connection, &cancel, &secrets).await),
            };
            match status {
                VideoOperationStatus::Pending => {
                    tokio::select! {
                        _ = cancel.cancelled() => {
                            return Err(AdapterError::provider_error("The job was cancelled"));
                        }
                        _ = tokio::time::sleep(
                            VIDEO_POLL_INTERVAL.min(Duration::from_secs(remaining)),
                        ) => {}
                    }
                }
                VideoOperationStatus::Completed(result) => break result,
            }
        };
        let (mut files, links) = job::video_output(&result, &handle.job.work_dir)?;
        if links.is_empty() {
            return Ok(AdapterOutput { files, data: None });
        }
        for link in links {
            let index = files.len() + 1;
            let name = job::video_name(index, &link.media_type);
            let path = handle.job.work_dir.join(&name);
            let credentialed = match &connection.resolved.connection {
                ModelConnection::Http(http) => same_origin(&link.url, &http.base_url),
                _ => false,
            };
            let client = self.transport.client(network(connection)?, credentialed)?;
            download(&link.url, connection, &client, &path, &cancel).await?;
            files.push(JobFile {
                name,
                media_type: link.media_type,
                path,
            });
        }
        Ok(AdapterOutput { files, data: None })
    }
}

fn network(connection: &ModalityConnection) -> Result<&ModelNetwork, AdapterError> {
    match &connection.resolved.connection {
        ModelConnection::Http(http) => Ok(&http.network),
        ModelConnection::Bedrock(_) => Err(AdapterError::unavailable(
            "No bundled catalog model declares media on an Amazon Bedrock connection",
        )),
        ModelConnection::Local => Err(AdapterError::unavailable(
            "The model's connection is local and serves no media call",
        )),
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct VideoHandle {
    operation: Value,
    job: Job,
    started_at: u64,
}

async fn download(
    url: &str,
    connection: &ModalityConnection,
    client: &reqwest::Client,
    path: &Path,
    cancel: &CancellationToken,
) -> Result<u64, AdapterError> {
    let mut request = client.get(url);
    if let ModelConnection::Http(http) = &connection.resolved.connection
        && same_origin(url, &http.base_url)
    {
        for (name, value) in &http.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        if let Some(bearer) = &http.bearer {
            request = request.bearer_auth(bearer);
        }
    }
    let response = tokio::select! {
        _ = cancel.cancelled() => {
            return Err(AdapterError::provider_error("The download was cancelled"));
        }
        response = request.send() => response.map_err(|_| {
            AdapterError::provider_error("The video cannot be downloaded")
        })?,
    };
    if !response.status().is_success() {
        return Err(AdapterError::provider_error(format!(
            "The video download answered HTTP {}",
            response.status()
        )));
    }
    let mut file = tokio::fs::File::create(path).await.map_err(|error| {
        AdapterError::provider_error(format!("The video cannot be written: {error}"))
    })?;
    use futures_util::StreamExt as _;
    use tokio::io::AsyncWriteExt as _;
    let mut written = 0u64;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk
            .map_err(|_| AdapterError::provider_error("The video download was interrupted"))?;
        written += chunk.len() as u64;
        if written > MAX_VIDEO_BYTES {
            return Err(AdapterError::provider_error(
                "The video exceeds the 2 GiB download limit",
            ));
        }
        file.write_all(&chunk).await.map_err(|error| {
            AdapterError::provider_error(format!("The video cannot be written: {error}"))
        })?;
    }
    file.flush().await.map_err(|error| {
        AdapterError::provider_error(format!("The video cannot be written: {error}"))
    })?;
    Ok(written)
}

fn same_origin(left: &str, right: &str) -> bool {
    url::Url::parse(left)
        .ok()
        .zip(url::Url::parse(right).ok())
        .is_some_and(|(left, right)| left.origin() == right.origin())
}

struct Secrets(Vec<String>);

impl Secrets {
    fn of(connection: &ModalityConnection) -> Self {
        let mut values = Vec::new();
        if let ModelConnection::Http(http) = &connection.resolved.connection {
            for value in [&http.bearer, &http.api_key].into_iter().flatten() {
                if !value.is_empty() {
                    values.push(value.clone());
                }
            }
            for value in http.headers.values() {
                if !value.is_empty() && !values.contains(value) {
                    values.push(value.clone());
                }
            }
        }
        Self(values)
    }
    fn redact(&self, message: &str) -> String {
        let mut text = strip_urls(message);
        for secret in &self.0 {
            text = text.replace(secret.as_str(), "[redacted]");
        }
        text
    }
}

fn strip_urls(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut rest = message;
    while !rest.is_empty() {
        let start = rest
            .char_indices()
            .find(|(index, _)| {
                let tail = &rest[*index..];
                tail.starts_with("https://") || tail.starts_with("http://")
            })
            .map(|(index, _)| index);
        match start {
            Some(index) => {
                out.push_str(&rest[..index]);
                let tail = &rest[index..];
                let end = tail.find(char::is_whitespace).unwrap_or(tail.len());
                out.push_str("[url]");
                rest = &tail[end..];
            }
            None => {
                out.push_str(rest);
                break;
            }
        }
    }
    out
}

async fn failure(
    error: AiMuxError,
    connection: &ModalityConnection,
    cancel: &CancellationToken,
    secrets: &Secrets,
) -> AdapterError {
    let unavailable = matches!(
        error,
        AiMuxError::NoSuchModel { .. }
            | AiMuxError::NoSuchProvider { .. }
            | AiMuxError::UnsupportedFunctionality(_)
    );
    let host_error = dim_agent_aimux::failure(error, cancel);
    if !cancel.is_cancelled()
        && let Some(recovery) = &connection.resolved.recovery
    {
        match recovery.rejection(&host_error, CredentialRecoveryPhase::Initial) {
            CredentialRejection::Recoverable => {
                let _ = recovery.recover(cancel.child_token()).await;
            }
            CredentialRejection::Terminal => {
                let _ = recovery.finish_rejected(cancel.child_token()).await;
            }
            CredentialRejection::Unrelated => {}
        }
    }
    let message = secrets.redact(&host_error.to_string());
    if unavailable {
        AdapterError::unavailable(message)
    } else {
        AdapterError::provider_error(message)
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default()
}

fn kind_of(job: &Job) -> Result<Operation, AdapterError> {
    match (job.category.as_str(), job.operation.as_str()) {
        ("image", "generate") | ("image", "edit") => Ok(Operation::Image),
        ("video", "generate") => Ok(Operation::Video),
        ("speech", "synthesize") => Ok(Operation::Speech),
        ("speech", "transcribe") => Ok(Operation::Transcription),
        (category, operation) => Err(AdapterError::invalid_input(format!(
            "The aimux adapter serves no {category}.{operation}"
        ))),
    }
}

fn image_generate_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "prompt": {"type": "string", "minLength": 1},
            "n": {"type": "integer", "minimum": 1, "maximum": 4},
            "size": {"type": "string", "pattern": "^[0-9]+x[0-9]+$"},
            "aspectRatio": {"type": "string", "pattern": "^[0-9]+:[0-9]+$"},
            "seed": {"type": "integer", "minimum": 0},
            "outputFormat": {"enum": ["png", "jpeg", "webp"]},
            "providerOptions": {"type": "object"}
        },
        "required": ["prompt"],
        "additionalProperties": false
    })
}

fn image_edit_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "prompt": {"type": "string"},
            "n": {"type": "integer", "minimum": 1, "maximum": 4},
            "size": {"type": "string", "pattern": "^[0-9]+x[0-9]+$"},
            "seed": {"type": "integer", "minimum": 0},
            "outputFormat": {"enum": ["png", "jpeg", "webp"]},
            "mask": {"type": "string"},
            "providerOptions": {"type": "object"}
        },
        "additionalProperties": false
    })
}

const OUTPUT_FORMAT_FALLBACK: &str = "Names the result file only when the returned bytes carry no recognizable image format; the provider chooses the encoding.";

fn seedream_image_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "prompt": {"type": "string", "minLength": 1},
            "n": {"type": "integer", "enum": [1]},
            "size": {"type": "string", "pattern": "^[0-9]+x[0-9]+$"},
            "seed": {"type": "integer", "minimum": 0},
            "outputFormat": {"enum": ["png", "jpeg", "webp"], "description": OUTPUT_FORMAT_FALLBACK},
            "providerOptions": {"type": "object"}
        },
        "required": ["prompt"],
        "additionalProperties": false
    })
}

fn minimax_image_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "prompt": {"type": "string", "minLength": 1, "maxLength": 32000},
            "n": {"type": "integer", "enum": [1]},
            "size": {"type": "string", "pattern": "^[0-9]+x[0-9]+$"},
            "aspectRatio": {"type": "string", "pattern": "^[0-9]+:[0-9]+$"},
            "outputFormat": {"enum": ["png", "jpeg", "webp"], "description": OUTPUT_FORMAT_FALLBACK},
            "providerOptions": {"type": "object"}
        },
        "required": ["prompt"],
        "additionalProperties": false
    })
}

fn codex_image_schema(model_id: &str) -> Value {
    let mut properties = serde_json::Map::new();
    properties.insert("prompt".into(), json!({"type": "string", "minLength": 1}));
    properties.insert("n".into(), json!({"type": "integer", "enum": [1]}));
    if model_id != "gpt-image-2" {
        properties.insert(
            "size".into(),
            json!({"type": "string", "pattern": "^[0-9]+x[0-9]+$"}),
        );
    }
    properties.insert(
        "outputFormat".into(),
        json!({"enum": ["png", "jpeg", "webp"], "description": OUTPUT_FORMAT_FALLBACK}),
    );
    json!({
        "type": "object",
        "properties": Value::Object(properties),
        "required": ["prompt"],
        "additionalProperties": false
    })
}

fn video_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "prompt": {"type": "string"},
            "aspectRatio": {"type": "string", "pattern": "^[0-9]+:[0-9]+$"},
            "resolution": {"type": "string", "pattern": "^[0-9]+x[0-9]+$"},
            "durationSeconds": {"type": "integer", "minimum": 1, "maximum": 60},
            "fps": {"type": "integer", "minimum": 1, "maximum": 60},
            "seed": {"type": "integer", "minimum": 0},
            "generateAudio": {"type": "boolean"},
            "providerOptions": {"type": "object"}
        },
        "additionalProperties": false
    })
}

fn schema_for(binding: &Binding, model_id: &str, kind: Operation, operation: &str) -> Value {
    match (kind, operation) {
        (Operation::Image, "edit") => match binding.package {
            Package::Preset("bytedance") => seedream_image_schema(),
            Package::Codex => codex_image_schema(model_id),
            _ => image_edit_schema(),
        },
        (Operation::Image, _) => match binding.package {
            Package::Preset("bytedance") => seedream_image_schema(),
            Package::Preset(
                "minimax" | "minimax_cn" | "minimax_coding_plan" | "minimax_cn_coding_plan",
            ) => minimax_image_schema(),
            Package::Codex => codex_image_schema(model_id),
            _ => image_generate_schema(),
        },
        (Operation::Video, _) => match binding.package {
            Package::Preset("bytedance") => seedance_video_schema(model_id),
            Package::Preset(
                "minimax" | "minimax_cn" | "minimax_coding_plan" | "minimax_cn_coding_plan",
            ) => minimax_video_schema(model_id),
            _ => video_schema(),
        },
        (Operation::Speech, _) => speech_schema(),
        (Operation::Transcription, _) => transcription_schema(),
    }
}

fn seedance_video_schema(model_id: &str) -> Value {
    let duration = match seedance_duration_seconds(model_id) {
        Some((minimum, maximum)) => {
            json!({"type": "integer", "minimum": minimum, "maximum": maximum})
        }
        None => json!({"type": "integer", "minimum": 1, "maximum": u32::MAX}),
    };
    json!({
        "type": "object",
        "properties": {
            "prompt": {"type": "string"},
            "aspectRatio": {"type": "string", "pattern": "^(?:[0-9]+:[0-9]+|adaptive)$"},
            "resolution": {"type": "string", "enum": ["480p", "720p", "1080p"]},
            "durationSeconds": duration,
            "fps": {"type": "integer", "minimum": 1, "maximum": 60},
            "seed": {"type": "integer", "minimum": 0},
            "generateAudio": {"type": "boolean"},
            "lastFrame": {"type": "string"},
            "providerOptions": {"type": "object"}
        },
        "additionalProperties": false
    })
}

fn seedance_duration_seconds(model_id: &str) -> Option<(u64, u64)> {
    let name = model_id
        .rsplit('/')
        .next()
        .unwrap_or(model_id)
        .to_ascii_lowercase();
    let name = name
        .strip_prefix("doubao-")
        .or_else(|| name.strip_prefix("dreamina-"))
        .unwrap_or(&name);
    if name.starts_with("seedance-2-5") || name.starts_with("seedance-2.5") {
        Some((4, 30))
    } else if name.starts_with("seedance-2-0") || name.starts_with("seedance-2.0") {
        Some((4, 15))
    } else if name.starts_with("seedance-1-5") || name.starts_with("seedance-1.5") {
        Some((4, 12))
    } else if name.starts_with("seedance-1-0") || name.starts_with("seedance-1.0") {
        Some((2, 12))
    } else {
        None
    }
}

fn minimax_video_schema(model_id: &str) -> Value {
    let (resolutions, minimum) = match model_id {
        "MiniMax-H3" => (json!(["768P", "2K"]), 4),
        "MiniMax-H3-Max" => (json!(["480P", "768P"]), 5),
        _ => (json!(["480P", "768P"]), 4),
    };
    json!({
        "type": "object",
        "properties": {
            "prompt": {"type": "string"},
            "aspectRatio": {"type": "string", "enum": ["21:9", "16:9", "4:3", "1:1", "3:4", "9:16", "adaptive"]},
            "resolution": {"type": "string", "enum": resolutions},
            "durationSeconds": {"type": "integer", "minimum": minimum, "maximum": 15},
            "generateAudio": {"type": "boolean"},
            "lastFrame": {"type": "string"},
            "providerOptions": {"type": "object"}
        },
        "additionalProperties": false
    })
}

fn speech_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "text": {"type": "string", "minLength": 1},
            "voice": {"type": "string"},
            "outputFormat": {"enum": ["mp3", "opus", "aac", "flac", "wav", "pcm"]},
            "speed": {"type": "number", "minimum": 0},
            "instructions": {"type": "string"},
            "language": {"type": "string"},
            "providerOptions": {"type": "object"}
        },
        "required": ["text"],
        "additionalProperties": false
    })
}

fn transcription_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "language": {"type": "string"},
            "prompt": {"type": "string"},
            "providerOptions": {"type": "object"}
        },
        "additionalProperties": false
    })
}

struct AdapterPlugin(Arc<MediaAdapter>);

impl DynPlugin for AdapterPlugin {
    fn name(&self) -> &str {
        "ModalityAimux"
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Result<Effect, rutis::Error>> {
        Box::pin(async move {
            ctx.provide(ModalityAdapterService(self.0.clone()))?;
            Ok(Effect::Done)
        })
    }
}

pub fn install(builder: &mut AgentBuilder) {
    dim_agent_runtime::names::register::<ModalityAdapterService>(builder.catalog_mut(), None);
    builder.plugin(|_| {
        Ok(Box::new(AdapterPlugin(Arc::new(MediaAdapter::new()))) as Box<dyn DynPlugin>)
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;

    fn pending_job(task_id: &str) -> Job {
        Job {
            task_id: task_id.to_owned(),
            category: "image".to_owned(),
            operation: "generate".to_owned(),
            model: ModelId {
                provider_id: "openai".to_owned(),
                model_id: "gpt-image-2".to_owned(),
            },
            params: json!({"prompt": "a cat"}),
            files: Vec::new(),
            work_dir: PathBuf::from("/tmp"),
        }
    }

    #[test]
    fn an_unwaited_job_is_swept_after_the_age_bound() {
        let adapter = MediaAdapter::new();
        let now = Instant::now();
        adapter.keep(
            pending_job("mt_old"),
            now - MAX_PENDING_AGE - Duration::from_secs(1),
        );
        adapter.keep(pending_job("mt_new"), now);
        let jobs = adapter.jobs.lock().unwrap();
        assert!(!jobs.contains_key("mt_old"), "the aged job was swept");
        assert!(jobs.contains_key("mt_new"), "the fresh job is kept");
    }

    #[test]
    fn the_pending_map_keeps_at_most_the_job_bound() {
        let adapter = MediaAdapter::new();
        let now = Instant::now();
        for index in 0..=MAX_PENDING_JOBS {
            adapter.keep(
                pending_job(&format!("mt_{index}")),
                now + Duration::from_millis(index as u64),
            );
        }
        let jobs = adapter.jobs.lock().unwrap();
        assert_eq!(jobs.len(), MAX_PENDING_JOBS);
        assert!(!jobs.contains_key("mt_0"), "the oldest job made room");
        assert!(jobs.contains_key(&format!("mt_{MAX_PENDING_JOBS}")));
    }
}
