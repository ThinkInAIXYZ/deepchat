use crate::ModalityAdapterService;
use crate::adapter::{
    AdapterOperation, AdapterOutput, AdapterProgress, Job, JobFile, ProgressSink, RemoteCancel,
};
use crate::task::{
    self, Executor, Expect, InputFile, ResultFile, TaskError, TaskRecord, TaskResult, TaskState,
    Write,
};
use crate::{
    Evaluation, OcrLookup, Snapshot, catalog_category, evaluate, host_target, is_understand,
};
use base64::read::DecoderReader;
use base64::{Engine, engine::general_purpose::STANDARD};
use dim_agent_capabilities::file_storage::EntryKind;
use dim_agent_capabilities::file_storage::plugin_files::{
    ListRequest, NameRequest, PAGE_BYTES, PluginFiles, Read as PluginRead,
};
use dim_agent_capabilities::host::{
    CancelledFn, ModalityConnection, ModalityConnectionHost, ModalityTarget, call_until_cancelled,
};
use dim_agent_capabilities::host_platform::{
    ConfinedReply, ConfinedRequest, HostPlatform, HostPlatformError, OutputLimits, SystemServices,
};
use dim_agent_capabilities::methods::{Progress, RpcError};
use dim_agent_capabilities::model_provider::service::ProviderService;
use dim_agent_capabilities::settings::Settings;
use dim_agent_types::ModelId;
use jiff::{SignedDuration, Timestamp};
use rutis::Ctx;
use rutis::host::{CtxHost, Key};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::io::Read;
use std::path::PathBuf;
use std::path::{Component, Path};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, watch};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

pub const MAX_RUNNING_PER_CATEGORY: usize = 4;
pub const MAX_SUBMISSION_BYTES: u64 = 100 * 1024 * 1024;
pub const MAX_LIST_LIMIT: u64 = 100;
pub const DEFAULT_LIST_LIMIT: u64 = 50;
pub const MAX_RESULT_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_WAIT_MS: u64 = 600_000;
pub const PROGRESS_INTERVAL: Duration = Duration::from_secs(1);
pub const SUBMIT_CANCEL_GRACE: Duration = Duration::from_secs(3);
pub const ADAPTER_NAME: &str = "modalityAdapter";
const OCR_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const OCR_STDOUT_LIMIT_BYTES: usize = 64 * 1024;
const OCR_STDERR_LIMIT_BYTES: usize = 64 * 1024;

enum HostHelper {
    AppleVision(PathBuf),
    Plugin(dim_ocr::HelperDescription),
}
const MAX_DATA_TEXT_BYTES: u64 = 1024 * 1024;

const TERMINAL_TASK_RETENTION: SignedDuration = SignedDuration::from_hours(30 * 24);
const MAX_TERMINAL_TASKS: usize = 200;

pub trait Clock: Send + Sync + 'static {
    fn now(&self) -> Timestamp;
}
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;
impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }
}

pub trait ArtifactHook: Send + Sync + 'static {
    fn after_count(&self, work: &Path, name: &str);
}
#[derive(Clone, Copy, Debug, Default)]
pub struct NoArtifactHook;
impl ArtifactHook for NoArtifactHook {
    fn after_count(&self, _work: &Path, _name: &str) {}
}

fn rfc3339(time: Timestamp) -> String {
    time.strftime("%Y-%m-%dT%H:%M:%S%.9fZ").to_string()
}

pub(crate) fn invalid_input(detail: impl Into<String>) -> RpcError {
    RpcError::app(-32602, "invalid_input", detail)
}
pub(crate) fn not_found(detail: impl Into<String>) -> RpcError {
    RpcError::app(-32000, "not_found", detail)
}
pub(crate) fn unavailable(detail: impl Into<String>) -> RpcError {
    RpcError::app(-32000, "unavailable", detail)
}
fn storage_error(detail: impl Into<String>) -> RpcError {
    RpcError::app(-32000, "storage_error", detail)
}
fn model_unavailable(detail: impl Into<String>) -> RpcError {
    RpcError::app(-32000, "model_unavailable", detail)
}
fn default_unavailable(detail: impl Into<String>) -> RpcError {
    RpcError::app(-32000, "default_unavailable", detail)
}
fn no_default_model(detail: impl Into<String>) -> RpcError {
    RpcError::app(-32000, "no_default_model", detail)
}

fn reason_line(reason: &crate::Reason) -> String {
    format!("{}: {}", reason.dimension, reason.detail)
}

fn operation_unavailable(
    category: &str,
    row: &crate::OperationRow,
    reasons: &[crate::Reason],
) -> RpcError {
    let mut message = format!("{} is unavailable.", row.id(category));
    for reason in reasons {
        message.push('\n');
        message.push_str(&reason_line(reason));
    }
    let code = if reasons.iter().any(|reason| reason.dimension == "build") {
        "modality_unavailable"
    } else {
        "unavailable"
    };
    RpcError::app(-32000, code, message)
}

fn empty_object() -> Value {
    json!({})
}

pub(crate) fn resolve_task_model(
    evaluation: &Evaluation,
    category: &str,
    row: &crate::OperationRow,
    explicit: Option<&ModelId>,
) -> Result<ModelId, RpcError> {
    let snapshot = evaluation.operation(category, row);
    if let Some(model) = explicit {
        if !evaluation.known(model) {
            return Err(model_unavailable("Model is not selectable"));
        }
        let option = snapshot
            .options
            .iter()
            .find(|option| option.model() == (model.provider_id.as_str(), model.model_id.as_str()));
        return match option {
            Some(option) if option.available => Ok(model.clone()),
            Some(option) => Err(unavailable(
                option
                    .reason
                    .as_ref()
                    .map(|reason| reason.detail.clone())
                    .unwrap_or_else(|| "No available adapter serves the configured model".into()),
            )),
            None => Err(unavailable(
                evaluation
                    .unavailable_reason(model, category, row.operation, &row.id(category))
                    .detail,
            )),
        };
    }
    if let Some(default) = &snapshot.default {
        if default.available {
            return Ok(ModelId {
                provider_id: default.provider_id.clone(),
                model_id: default.model_id.clone(),
            });
        }
        return Err(default_unavailable(
            default
                .reason
                .as_ref()
                .map(|reason| reason.detail.clone())
                .unwrap_or_else(|| "The configured default is unavailable".into()),
        ));
    }
    match &snapshot.effective {
        Some(effective) => Ok(ModelId {
            provider_id: effective.provider_id.clone(),
            model_id: effective.model_id.clone(),
        }),
        None => Err(no_default_model(format!(
            "No model serves {}",
            row.id(category)
        ))),
    }
}

pub(crate) fn resolve_host_model(
    evaluation: &Evaluation,
    category: &str,
    row: &crate::OperationRow,
    explicit: Option<&ModelId>,
) -> Result<ModelId, RpcError> {
    if let Some(explicit) = explicit {
        if crate::host_target_for(category, row.operation, explicit).is_none() {
            let reason =
                evaluation.unavailable_reason(explicit, category, row.operation, &row.id(category));
            return Err(model_unavailable(reason.detail));
        }
        return match evaluation.host_target_reason(explicit) {
            Some(reason) => Err(unavailable(reason.detail)),
            None => Ok(explicit.clone()),
        };
    }
    let snapshot = evaluation.operation(category, row);
    if let Some(default) = &snapshot.default {
        if default.available {
            return Ok(ModelId {
                provider_id: default.provider_id.clone(),
                model_id: default.model_id.clone(),
            });
        }
        return Err(default_unavailable(
            default
                .reason
                .as_ref()
                .map(|reason| reason.detail.clone())
                .unwrap_or_else(|| "The configured default is unavailable".into()),
        ));
    }
    match &snapshot.effective {
        Some(effective) => Ok(ModelId {
            provider_id: effective.provider_id.clone(),
            model_id: effective.model_id.clone(),
        }),
        None => Err(
            match evaluation
                .host_reason()
                .or_else(|| evaluation.plugin_reason())
            {
                Some(reason) => unavailable(reason.detail),
                None => no_default_model(format!("No model serves {}", row.id(category))),
            },
        ),
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct OcrParams {
    #[serde(default)]
    output_mode: dim_ocr::OutputMode,
    #[expect(
        dead_code,
        reason = "deserialized so `deny_unknown_fields` accepts the record's reserved metadata; nothing reads it here"
    )]
    #[serde(default)]
    files: Option<Value>,
}

fn ocr_params(params: &Value) -> Result<OcrParams, RpcError> {
    serde_json::from_value(params.clone())
        .map_err(|error| invalid_input(format!("Invalid ocr.recognize parameters: {error}")))
}

#[derive(Debug, Deserialize)]
struct HelperSuccess {
    ok: bool,
}

#[derive(Debug, Deserialize)]
struct HelperFailure {
    ok: bool,
    error: HelperFailureBody,
}
#[derive(Debug, Deserialize)]
struct HelperFailureBody {
    code: dim_ocr::HelperErrorCode,
    message: String,
}

pub(crate) fn check_spec_params(
    spec: &AdapterOperation,
    params: &Value,
    name: &str,
) -> Result<(), RpcError> {
    let validator = jsonschema::draft202012::new(&spec.params_schema).map_err(|error| {
        RpcError::app(
            -32000,
            "provider_error",
            format!("The adapter's parameter schema is invalid: {error}"),
        )
    })?;
    validator
        .validate(params)
        .map_err(|error| invalid_input(format!("Invalid {name} parameters: {error}")))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskSubmit {
    pub category: String,
    pub operation: String,
    #[serde(default = "empty_object")]
    pub params: Value,
    #[serde(default)]
    pub files: Vec<TaskInput>,
    #[serde(default)]
    pub model: Option<ModelId>,
    #[serde(default)]
    pub node: Option<String>,
    #[serde(default)]
    pub client_task_id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskInput {
    pub name: String,
    pub media_type: String,
    #[serde(default)]
    pub data_base64: Option<String>,
    #[serde(default)]
    pub node_path: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskStatus {
    pub task_id: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskList {
    #[serde(default)]
    pub state: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub limit: Option<u64>,
    #[serde(default)]
    pub after: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskWait {
    pub task_id: String,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskCancel {
    pub task_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskResultQuery {
    pub task_id: String,
    pub name: String,
    #[serde(default)]
    pub offset: u64,
    pub length: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskExport {
    pub task_id: String,
    pub name: String,
}

#[derive(Debug, Serialize)]
pub struct TaskReply {
    pub task: TaskRecord,
}
#[derive(Debug, Serialize)]
pub struct TaskListReply {
    pub tasks: Vec<TaskRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}
#[derive(Debug, Serialize)]
pub struct TaskResultReply {
    pub data_base64: String,
    pub eof: bool,
}

async fn import_input(
    files: &PluginFiles,
    task_id: &str,
    input: ResolvedInput,
) -> Result<InputFile, RpcError> {
    let result = task::write_input(
        files,
        &CancellationToken::new(),
        task_id,
        &input.name,
        input.bytes,
        input.source,
    )
    .await;
    let (bytes, sha256) = match result {
        Ok(written) => written,
        Err(error) => {
            let _ = task::remove_task(files, &CancellationToken::new(), task_id).await;
            return Err(match error {
                task::InputWriteError::Length => {
                    invalid_input("Input file changed size during import")
                }
                task::InputWriteError::Decode => {
                    invalid_input(format!("{} is not valid base64", input.name))
                }
                task::InputWriteError::Store(error) => storage_error(error.to_string()),
            });
        }
    };
    Ok(InputFile {
        name: input.name,
        media_type: input.media_type,
        bytes,
        sha256,
        node_path: None,
    })
}

pub(crate) struct Shared {
    pub(crate) files: Arc<PluginFiles>,
    pub(crate) settings: Arc<Settings>,
    pub(crate) model: Arc<ProviderService>,
    pub(crate) ctx: Ctx,
    pub(crate) stop: CancellationToken,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) tasks: TaskTracker,
    pub(crate) wake: Notify,
    pub(crate) state: Mutex<State>,
    pub(crate) ocr_helper: Option<PathBuf>,
    pub(crate) artifacts: Arc<dyn ArtifactHook>,
}

struct PagedReader {
    files: Arc<PluginFiles>,
    name: String,
    offset: u64,
    page: Vec<u8>,
    at: usize,
    handle: tokio::runtime::Handle,
}

impl Read for PagedReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.at == self.page.len() {
            let reply = self
                .handle
                .block_on(self.files.read(PluginRead {
                    name: self.name.clone(),
                    offset: self.offset,
                    length: PAGE_BYTES,
                }))
                .map_err(|error| std::io::Error::other(error.to_string()))?;
            let Some(data) = reply.data else {
                return Ok(0);
            };
            let page = data
                .decode()
                .map_err(|error| std::io::Error::other(error.to_string()))?;
            if page.is_empty() {
                return Ok(0);
            }
            self.offset += page.len() as u64;
            self.page = page;
            self.at = 0;
        }
        let count = buf.len().min(self.page.len() - self.at);
        buf[..count].copy_from_slice(&self.page[self.at..self.at + count]);
        self.at += count;
        Ok(count)
    }
}

impl Shared {
    pub(crate) fn new(
        files: Arc<PluginFiles>,
        settings: Arc<Settings>,
        model: Arc<ProviderService>,
        ctx: Ctx,
        clock: Arc<dyn Clock>,
        ocr_helper: Option<PathBuf>,
        artifacts: Arc<dyn ArtifactHook>,
    ) -> Self {
        Self {
            files,
            settings,
            model,
            ctx,
            stop: CancellationToken::new(),
            clock,
            tasks: TaskTracker::new(),
            wake: Notify::new(),
            state: Mutex::new(State::default()),
            ocr_helper,
            artifacts,
        }
    }

    fn now(&self) -> Timestamp {
        self.clock.now()
    }

    fn now_text(&self) -> String {
        rfc3339(self.now())
    }

    fn record(&self, slot: &Slot) -> TaskRecord {
        slot.record.lock().unwrap().clone()
    }

    fn observe(&self, slot: &Slot, record: TaskRecord) {
        let latest = {
            let mut mirror = slot.record.lock().unwrap();
            if record.revision >= mirror.revision {
                *mirror = record;
            }
            mirror.clone()
        };
        slot.changed.send_replace(latest);
    }

    fn slot(&self, task_id: &str) -> Option<Arc<Slot>> {
        self.state.lock().unwrap().slots.get(task_id).cloned()
    }

    async fn put(
        &self,
        slot: &Arc<Slot>,
        expect: ExpectKind,
        change: impl Fn(&mut TaskRecord),
    ) -> Write {
        for _ in 0..8 {
            let current = self.record(slot);
            let accepted = match expect {
                ExpectKind::Queued => current.state == TaskState::Queued,
                ExpectKind::NonTerminal => !current.state.is_terminal(),
            };
            if !accepted {
                return Write::Discarded(Some(current));
            }
            let mut next = current.clone();
            change(&mut next);
            next.updated_at = self.now_text();
            let expected = current.revision;
            let expect = match expect {
                ExpectKind::Queued => Expect::Queued(expected),
                ExpectKind::NonTerminal => Expect::NonTerminal(expected),
            };
            match task::write(&self.files, &CancellationToken::new(), next, expect).await {
                Ok(Write::Written(record)) => {
                    self.observe(slot, record.clone());
                    return Write::Written(record);
                }
                Ok(Write::Discarded(latest)) => {
                    if let Some(latest) = latest {
                        let terminal = latest.state.is_terminal();
                        self.observe(slot, latest);
                        if terminal {
                            return Write::Discarded(Some(self.record(slot)));
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, task = %slot.id, "task record write failed");
                    return Write::Discarded(Some(current));
                }
            }
        }
        Write::Discarded(Some(self.record(slot)))
    }

    async fn finish(
        &self,
        slot: &Arc<Slot>,
        mut base: u64,
        change: impl Fn(&mut TaskRecord),
    ) -> Write {
        for _ in 0..8 {
            let current = self.record(slot);
            let mut next = current.clone();
            change(&mut next);
            next.updated_at = self.now_text();
            match task::write(
                &self.files,
                &CancellationToken::new(),
                next,
                Expect::NonTerminal(base),
            )
            .await
            {
                Ok(Write::Written(record)) => {
                    if record.state.is_terminal() {
                        self.retain(Some(&record)).await;
                    }
                    self.observe(slot, record.clone());
                    return Write::Written(record);
                }
                Ok(Write::Discarded(latest)) => {
                    let Some(latest) = latest else {
                        return Write::Discarded(None);
                    };
                    let terminal = latest.state.is_terminal();
                    base = latest.revision;
                    self.observe(slot, latest);
                    if terminal {
                        return Write::Discarded(Some(self.record(slot)));
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, task = %slot.id, "task record write failed");
                    return Write::Discarded(Some(current));
                }
            }
        }
        Write::Discarded(Some(self.record(slot)))
    }

    async fn fail_host(
        self: &Arc<Self>,
        slot: &Arc<Slot>,
        code: impl Into<String>,
        message: impl Into<String>,
    ) {
        let record = self.record(slot);
        let _ = task::remove_work(&self.files, &CancellationToken::new(), &record.task_id).await;
        self.fail(slot, code, message).await;
    }

    async fn fail_settled(
        self: &Arc<Self>,
        slot: &Arc<Slot>,
        cap: Option<u64>,
        code: impl Into<String>,
        message: impl Into<String>,
    ) {
        if cap.is_some() {
            let record = self.record(slot);
            let _ =
                task::remove_work(&self.files, &CancellationToken::new(), &record.task_id).await;
        }
        self.fail(slot, code, message).await;
    }

    async fn fail(&self, slot: &Arc<Slot>, code: impl Into<String>, message: impl Into<String>) {
        let current = self.record(slot);
        if current.state.is_terminal() {
            return;
        }
        if self.ctx.cancellation_token().is_cancelled() {
            return;
        }
        let error = TaskError {
            code: code.into(),
            message: message.into(),
        };
        let finished = self.now_text();
        let _ = self
            .finish(slot, current.revision, |record| {
                record.state = TaskState::Failed;
                record.error = Some(error.clone());
                record.finished_at = Some(finished.clone());
            })
            .await;
    }

    async fn interrupt(&self, slot: &Arc<Slot>, message: impl Into<String>) {
        let current = self.record(slot);
        if current.state.is_terminal() {
            return;
        }
        let error = TaskError {
            code: "interrupted".into(),
            message: message.into(),
        };
        let finished = self.now_text();
        let _ = self
            .finish(slot, current.revision, |record| {
                record.state = TaskState::Interrupted;
                record.error = Some(error.clone());
                record.finished_at = Some(finished.clone());
            })
            .await;
    }

    async fn record_confined(&self, slot: &Arc<Slot>, confined: bool) {
        let _ = self
            .put(slot, ExpectKind::NonTerminal, |record| {
                if let Executor::Host {
                    confined: recorded, ..
                } = &mut record.executor
                {
                    *recorded = Some(confined);
                }
            })
            .await;
    }

    async fn settled_cancelled(
        &self,
        slot: &Arc<Slot>,
        base: u64,
        remote: Option<RemoteCancel>,
    ) -> Write {
        let finished = self.now_text();
        let remote = remote.map(|remote| remote.as_str().to_owned());
        self.finish(slot, base, move |record| {
            record.state = TaskState::Cancelled;
            record.remote_cancel = remote.clone();
            record.finished_at = Some(finished.clone());
        })
        .await
    }

    async fn connection(
        &self,
        record: &TaskRecord,
        cancel: &CancellationToken,
    ) -> Result<ModalityConnection, String> {
        let Some(host) = self.ctx.get::<ModalityConnectionHost>() else {
            return Err("Provider does not serve a non-conversational connection".into());
        };
        let provider = match &record.executor {
            Executor::Provider { provider, .. } => provider.clone(),
            Executor::Host { .. } => return Err("A host task has no provider connection".into()),
        };
        let target = ModalityTarget {
            target: provider,
            operation: format!("{}.{}", record.category, record.operation),
        };
        host.0
            .resolve_for_modality(target, cancel.child_token())
            .await
            .map_err(|error| error.to_string())
    }
}

#[derive(Clone, Copy)]
enum ExpectKind {
    Queued,
    NonTerminal,
}

struct Slot {
    id: String,
    sequence: u64,
    record: Mutex<TaskRecord>,
    changed: watch::Sender<TaskRecord>,
    progress: watch::Sender<Option<AdapterProgress>>,
    progress_written: Mutex<Option<Instant>>,
    cancel: CancellationToken,
    cancel_requested: AtomicBool,
    submit_ended: watch::Sender<bool>,
    adapter: Mutex<Option<Arc<ModalityAdapterService>>>,
}

impl Slot {
    fn new(sequence: u64, record: TaskRecord) -> Arc<Self> {
        let changed = watch::channel(record.clone()).0;
        let progress = watch::channel(None).0;
        Arc::new(Self {
            id: record.task_id.clone(),
            sequence,
            record: Mutex::new(record),
            changed,
            progress,
            progress_written: Mutex::new(None),
            cancel: CancellationToken::new(),
            cancel_requested: AtomicBool::new(false),
            submit_ended: watch::channel(true).0,
            adapter: Mutex::new(None),
        })
    }

    fn cancel_requested(&self) -> bool {
        self.cancel_requested.load(Ordering::SeqCst)
    }
    fn begin_submit(&self) {
        self.submit_ended.send_replace(false);
    }
    fn end_submit(&self) {
        self.submit_ended.send_replace(true);
    }
    fn pin_adapter(&self, adapter: &Arc<ModalityAdapterService>) {
        *self.adapter.lock().unwrap() = Some(adapter.clone());
    }
    fn pinned_adapter(&self) -> Option<Arc<ModalityAdapterService>> {
        self.adapter.lock().unwrap().clone()
    }
}

#[derive(Default)]
pub(crate) struct State {
    slots: BTreeMap<String, Arc<Slot>>,
    client_index: HashMap<(Option<String>, String), String>,
    starting: BTreeSet<String>,
    client_locks: HashMap<(Option<String>, String), ClientLock>,
    sequence: u64,
}

#[derive(Default)]
struct ClientLock {
    lock: Arc<tokio::sync::Mutex<()>>,
    users: usize,
}

struct ClientGuard {
    shared: Arc<Shared>,
    client_key: (Option<String>, String),
    guard: Option<tokio::sync::OwnedMutexGuard<()>>,
}
impl Drop for ClientGuard {
    fn drop(&mut self) {
        drop(self.guard.take());
        let mut state = self.shared.state.lock().unwrap();
        if let Some(entry) = state.client_locks.get_mut(&self.client_key) {
            entry.users = entry.users.saturating_sub(1);
            if entry.users == 0 {
                state.client_locks.remove(&self.client_key);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Caller {
    Process,
    Session(String),
    Granted,
}

impl Caller {
    fn of(ctx: &Ctx) -> Self {
        match dim_agent_runtime::SessionScope::from_ctx(ctx) {
            Some(scope) => Self::Session(scope.session_id().clone()),
            None => Self::Process,
        }
    }
}

pub(crate) struct AdmittedInput {
    pub name: String,
    pub media_type: String,
    pub file: std::fs::File,
}

pub struct ModalityTasks {
    shared: Arc<Shared>,
}

impl ModalityTasks {
    pub(crate) fn new(shared: Arc<Shared>) -> Self {
        Self { shared }
    }

    fn stop_error(&self) -> ModalityTasksError {
        let message = "Modality is reloading; this call was not made. The task methods are available once the new owner is active.";
        ModalityTasksError::ServiceReloading {
            message: message.into(),
        }
    }

    fn ready(&self) -> Result<(), RpcError> {
        if self.shared.stop.is_cancelled() {
            return Err(self.stop_error().into());
        }
        Ok(())
    }

    fn visible(caller: &Caller, record: &TaskRecord) -> bool {
        match caller {
            Caller::Process | Caller::Granted => true,
            Caller::Session(id) => record.session_id.as_deref() == Some(id.as_str()),
        }
    }

    fn client_key(session_id: Option<&str>, client_task_id: &str) -> (Option<String>, String) {
        (session_id.map(str::to_owned), client_task_id.to_owned())
    }

    async fn submit_inner(
        &self,
        caller: &Caller,
        mut params: TaskSubmit,
        admitted: Vec<AdmittedInput>,
        cancel: &CancellationToken,
    ) -> Result<TaskReply, RpcError> {
        self.ready()?;
        let shared = self.shared.clone();
        let session_id = match caller {
            Caller::Process => None,
            Caller::Session(id) => Some(id.clone()),
            Caller::Granted => {
                return Err(invalid_input("a granted caller cannot submit"));
            }
        };
        let category = catalog_category(&params.category)
            .ok_or_else(|| invalid_input(format!("Unknown category {}", params.category)))?;
        let row = category
            .rows
            .iter()
            .find(|row| row.operation == params.operation)
            .ok_or_else(|| {
                invalid_input(format!(
                    "Unknown {} operation {}",
                    category.name, params.operation
                ))
            })?;
        if is_understand(category.name, row.operation) || crate::is_realtime(category.name) {
            return Err(crate::unknown_operation(format!(
                "{} is not a task",
                row.id(category.name)
            )));
        }
        let host = host_target(category.name, row.operation).is_some();
        if params.node.is_some() && !host {
            return Err(invalid_input(format!(
                "node is only for host-executed categories, not {}",
                category.name
            )));
        }
        if !params.params.is_object() {
            return Err(invalid_input("params must be an object"));
        }
        if params.params.get("files").is_some() {
            return Err(invalid_input(
                "params.files is reserved; pass input files in files",
            ));
        }
        let client_key = params
            .client_task_id
            .as_ref()
            .map(|client_id| Self::client_key(session_id.as_deref(), client_id));
        let _client_guard = self.client_guard(client_key.as_ref()).await;
        let existing = {
            let state = shared.state.lock().unwrap();
            client_key
                .as_ref()
                .and_then(|key| state.client_index.get(key).cloned())
        };
        if let Some(existing) = existing {
            let slot = shared
                .slot(&existing)
                .ok_or_else(|| not_found(format!("Task {existing} is no longer available")))?;
            return Ok(TaskReply {
                task: shared.record(&slot),
            });
        }
        let (_, evaluation) = crate::evaluate(
            &shared.settings,
            &shared.model,
            &shared.ctx,
            shared.ocr_helper.as_deref(),
            cancel,
            if host {
                crate::OcrLookup::Read
            } else {
                crate::OcrLookup::Skip
            },
        )
        .await?;
        let snapshot = evaluation.operation(category.name, row);
        if !snapshot.available {
            return Err(operation_unavailable(category.name, row, &snapshot.reasons));
        }
        let model = if host {
            resolve_host_model(&evaluation, category.name, row, params.model.as_ref())?
        } else {
            resolve_task_model(&evaluation, category.name, row, params.model.as_ref())?
        };
        let host_target = if host {
            crate::host_target_for(category.name, row.operation, &model)
        } else {
            None
        };
        if host_target.is_some() {
            ocr_params(&params.params)?;
        } else {
            let spec = evaluation
                .operation_spec(&model, category.name, row.operation)
                .map_err(|reason| {
                    unavailable(format!(
                        "No available adapter serves {} for this model\n{}",
                        row.id(category.name),
                        reason_line(&reason)
                    ))
                })?;
            check_spec_params(&spec, &params.params, &row.id(category.name))?;
        }
        let allowed = allowed_media_types(category.name, row.operation);
        let mut total_bytes: u64 = 0;
        let mut names = BTreeSet::new();
        let mut inputs: Vec<ResolvedInput> = Vec::new();
        for file in params.files.drain(..) {
            if !valid_file_name(&file.name) {
                return Err(invalid_input(format!(
                    "{} is not a valid file name",
                    file.name
                )));
            }
            if !names.insert(file.name.clone()) {
                return Err(invalid_input(format!("Duplicate file name {}", file.name)));
            }
            if !allowed
                .iter()
                .any(|prefix| file.media_type.starts_with(prefix))
            {
                return Err(invalid_input(format!(
                    "{} is not an accepted media type for {}",
                    file.media_type,
                    row.id(category.name)
                )));
            }
            match (file.data_base64, file.node_path) {
                (Some(_), Some(_)) => {
                    return Err(invalid_input(format!(
                        "{} must be inline or a node_path, not both",
                        file.name
                    )));
                }
                (None, None) => {
                    return Err(invalid_input(format!(
                        "{} has neither data_base64 nor node_path",
                        file.name
                    )));
                }
                (Some(data), None) => {
                    let bytes = inline_raw_len(&file.name, &data)?;
                    admit_bytes(&mut total_bytes, bytes)?;
                    inputs.push(ResolvedInput {
                        name: file.name,
                        media_type: file.media_type,
                        bytes,
                        source: Box::new(DecoderReader::new(
                            std::io::Cursor::new(data.into_bytes()),
                            &STANDARD,
                        )),
                    });
                }
                (None, Some(path)) => {
                    let remaining = MAX_SUBMISSION_BYTES.saturating_sub(total_bytes);
                    let (source, bytes) = open_input(&path, remaining).await?;
                    total_bytes += bytes;
                    inputs.push(ResolvedInput {
                        name: file.name,
                        media_type: file.media_type,
                        bytes,
                        source: Box::new(source),
                    });
                }
            }
        }
        for input in admitted {
            if !valid_file_name(&input.name) {
                return Err(invalid_input(format!(
                    "{} is not a valid file name",
                    input.name
                )));
            }
            if !names.insert(input.name.clone()) {
                return Err(invalid_input(format!("Duplicate file name {}", input.name)));
            }
            if !allowed
                .iter()
                .any(|prefix| input.media_type.starts_with(prefix))
            {
                return Err(invalid_input(format!(
                    "{} is not an accepted media type for {}",
                    input.media_type,
                    row.id(category.name)
                )));
            }
            let metadata = input.file.metadata().map_err(|error| {
                invalid_input(format!("{} could not be read: {error}", input.name))
            })?;
            if !metadata.is_file() {
                return Err(invalid_input(format!(
                    "{} is not a regular file",
                    input.name
                )));
            }
            let bytes = metadata.len();
            admit_bytes(&mut total_bytes, bytes)?;
            inputs.push(ResolvedInput {
                name: input.name,
                media_type: input.media_type,
                bytes,
                source: Box::new(input.file),
            });
        }
        if host_target.is_some() && inputs.len() != 1 {
            return Err(invalid_input(format!(
                "{} takes one input file",
                row.id(category.name)
            )));
        }
        let task_id = format!("mt_{}", uuid::Uuid::new_v4());
        let created = shared.now_text();
        let record_params = params.params.clone();
        let mut record = TaskRecord {
            version: if session_id.is_some() {
                task::SESSION_FORMAT_VERSION
            } else {
                task::FORMAT_VERSION
            },
            task_id: task_id.clone(),
            client_task_id: params.client_task_id.clone(),
            session_id: session_id.clone(),
            revision: 0,
            category: category.name.to_owned(),
            operation: row.operation.to_owned(),
            executor: match &host_target {
                Some(target) => Executor::Host {
                    node: params.node.clone(),
                    target: task::HostTarget {
                        provider_id: target.provider_id.to_owned(),
                        model_id: target.model_id.to_owned(),
                    },
                    confined: None,
                },
                None => Executor::Provider {
                    adapter: self
                        .shared
                        .adapter_choice(&model.provider_id)
                        .map(|(name, _)| name)
                        .unwrap_or_else(|| ADAPTER_NAME.to_owned()),
                    provider: model,
                },
            },
            params: record_params,
            state: TaskState::Queued,
            remote_handle: None,
            progress: None,
            result: None,
            error: None,
            remote_cancel: None,
            created_at: created.clone(),
            updated_at: created,
            finished_at: None,
        };
        if let Err(error) = shared
            .files
            .create_directory(NameRequest {
                name: task::task_dir(&task_id),
            })
            .await
        {
            return Err(storage_error(error.to_string()));
        }
        if !inputs.is_empty() {
            let _ = shared
                .files
                .create_directory(NameRequest {
                    name: task::input_dir_name(&task_id),
                })
                .await;
        }
        let mut metadata = Vec::new();
        for input in inputs {
            metadata.push(import_input(&shared.files, &task_id, input).await?);
        }
        record.params["files"] =
            serde_json::to_value(metadata).expect("input metadata is serializable");
        let record = match task::create(&shared.files, &CancellationToken::new(), record).await {
            Ok(record) => record,
            Err(error) => {
                let _ = task::remove_task(&shared.files, &CancellationToken::new(), &task_id).await;
                return Err(storage_error(error.to_string()));
            }
        };
        {
            let mut state = shared.state.lock().unwrap();
            if shared.stop.is_cancelled() {
                drop(state);
                let _ = task::remove_task(&shared.files, &CancellationToken::new(), &task_id).await;
                return Err(self.stop_error().into());
            }
            state.sequence += 1;
            let slot = Slot::new(state.sequence, record.clone());
            if let Some(key) = &client_key {
                state.client_index.insert(key.clone(), task_id.clone());
            }
            state.slots.insert(task_id.clone(), slot);
        }
        shared.wake.notify_one();
        Ok(TaskReply { task: record })
    }

    async fn status_inner(
        &self,
        caller: &Caller,
        params: TaskStatus,
    ) -> Result<TaskReply, RpcError> {
        self.ready()?;
        let slot = self
            .shared
            .slot(&params.task_id)
            .ok_or_else(|| not_found(format!("Unknown task {}", params.task_id)))?;
        let record = self.shared.record(&slot);
        if !Self::visible(caller, &record) {
            return Err(not_found(format!("Unknown task {}", params.task_id)));
        }
        Ok(TaskReply { task: record })
    }

    async fn list_inner(
        &self,
        caller: &Caller,
        params: TaskList,
    ) -> Result<TaskListReply, RpcError> {
        self.ready()?;
        let limit = match params.limit {
            None => DEFAULT_LIST_LIMIT,
            Some(limit) if limit == 0 || limit > MAX_LIST_LIMIT => {
                return Err(invalid_input(format!(
                    "limit must be between 1 and {MAX_LIST_LIMIT}"
                )));
            }
            Some(limit) => limit,
        };
        let state = match &params.state {
            Some(state) => Some(
                serde_json::from_value::<TaskState>(Value::String(state.clone()))
                    .map_err(|_| invalid_input(format!("Unknown state {state}")))?,
            ),
            None => None,
        };
        let mut tasks: Vec<TaskRecord> = {
            let state = self.shared.state.lock().unwrap();
            state
                .slots
                .values()
                .map(|slot| self.shared.record(slot))
                .collect()
        };
        tasks.retain(|task| {
            state.is_none_or(|state| task.state == state)
                && params
                    .category
                    .as_ref()
                    .is_none_or(|category| &task.category == category)
                && match caller {
                    Caller::Process => true,
                    Caller::Session(id) => task.session_id.as_deref() == Some(id.as_str()),
                    Caller::Granted => false,
                }
        });
        tasks.sort_by(|left, right| {
            (right.created_at.as_str(), right.task_id.as_str())
                .cmp(&(left.created_at.as_str(), left.task_id.as_str()))
        });
        if let Some(after) = &params.after {
            match tasks.iter().position(|task| &task.task_id == after) {
                Some(index) => {
                    tasks = tasks.into_iter().skip(index + 1).collect();
                }
                None => {
                    return Err(invalid_input(format!("Unknown after task {after}")));
                }
            }
        }
        let next = if tasks.len() as u64 > limit {
            tasks.truncate(limit as usize);
            tasks.last().map(|task| task.task_id.clone())
        } else {
            None
        };
        Ok(TaskListReply { tasks, next })
    }

    async fn wait_inner(
        &self,
        caller: &Caller,
        params: TaskWait,
        cancel: &CancellationToken,
        progress: Option<&Progress>,
    ) -> Result<TaskReply, RpcError> {
        self.ready()?;
        let timeout = match params.timeout_ms {
            None => MAX_WAIT_MS,
            Some(timeout) if timeout > MAX_WAIT_MS => {
                return Err(invalid_input(format!(
                    "timeout_ms is at most {MAX_WAIT_MS}"
                )));
            }
            Some(timeout) => timeout,
        };
        let slot = self
            .shared
            .slot(&params.task_id)
            .ok_or_else(|| not_found(format!("Unknown task {}", params.task_id)))?;
        let record = self.shared.record(&slot);
        if !Self::visible(caller, &record) {
            return Err(not_found(format!("Unknown task {}", params.task_id)));
        }
        let deadline = Instant::now() + Duration::from_millis(timeout);
        let mut changed = slot.changed.subscribe();
        let mut live = slot.progress.subscribe();
        let mut sent: Option<AdapterProgress> = None;
        loop {
            let record = changed.borrow_and_update().clone();
            if record.state.is_terminal() {
                return Ok(TaskReply { task: record });
            }
            let latest = live.borrow_and_update().clone();
            if let Some(latest) = latest
                && sent.as_ref() != Some(&latest)
            {
                if let Some(sink) = progress {
                    sink.send(serde_json::to_value(&latest).unwrap_or(Value::Null));
                }
                sent = Some(latest);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(TaskReply {
                    task: self.shared.record(&slot),
                });
            }
            tokio::select! {
                _ = changed.changed() => {}
                _ = live.changed() => {}
                _ = tokio::time::sleep(remaining) => {}
                _ = cancel.cancelled() => return Err(RpcError::interrupted()),
                _ = self.shared.stop.cancelled() => return Err(self.stop_error().into()),
            }
        }
    }

    async fn cancel_inner(
        &self,
        caller: &Caller,
        params: TaskCancel,
        cancel: &CancellationToken,
    ) -> Result<TaskReply, RpcError> {
        self.ready()?;
        let slot = self
            .shared
            .slot(&params.task_id)
            .ok_or_else(|| not_found(format!("Unknown task {}", params.task_id)))?;
        let record = self.shared.record(&slot);
        if !Self::visible(caller, &record) {
            return Err(not_found(format!("Unknown task {}", params.task_id)));
        }
        if record.state.is_terminal() {
            return Ok(TaskReply { task: record });
        }
        slot.cancel_requested.store(true, Ordering::SeqCst);
        slot.cancel.cancel();
        let mut ended = slot.submit_ended.subscribe();
        if !*ended.borrow_and_update() {
            tokio::select! {
                _ = ended.changed() => {}
                _ = tokio::time::sleep(SUBMIT_CANCEL_GRACE) => {}
                _ = cancel.cancelled() => {}
                _ = self.shared.stop.cancelled() => {}
            }
        }
        let record = self.shared.record(&slot);
        if record.state.is_terminal() {
            return Ok(TaskReply { task: record });
        }
        let mut remote = None;
        if let Some(handle) = &record.remote_handle
            && let Ok(connection) = self.shared.connection(&record, cancel).await
            && let Some(adapter) = slot
                .pinned_adapter()
                .or_else(|| self.shared.adapter_for(&record))
        {
            remote = tokio::select! {
                answer = adapter.0.cancel_remote(handle, connection) => answer.ok(),
                _ = cancel.cancelled() => None,
                _ = self.shared.stop.cancelled() => None,
            };
        }
        self.shared
            .settled_cancelled(&slot, record.revision, remote)
            .await;
        Ok(TaskReply {
            task: self.shared.record(&slot),
        })
    }

    async fn export_inner(
        &self,
        caller: &Caller,
        params: TaskExport,
    ) -> Result<dim_agent_types::TaskFileSource, RpcError> {
        self.ready()?;
        let slot = self
            .shared
            .slot(&params.task_id)
            .ok_or_else(|| not_found("Unknown task"))?;
        let record = self.shared.record(&slot);
        if !Self::visible(caller, &record) {
            return Err(not_found("Unknown task"));
        }
        let file = record
            .result
            .as_ref()
            .and_then(|result| result.files.iter().find(|file| file.name == params.name))
            .ok_or_else(|| not_found("Unknown task result file"))?;
        let directory = PathBuf::from(
            self.shared
                .files
                .create_directory(NameRequest {
                    name: task::result_dir_name(&params.task_id),
                })
                .await
                .map_err(|error| storage_error(error.to_string()))?,
        );
        Ok(dim_agent_types::TaskFileSource {
            path: directory
                .join(&file.name)
                .to_str()
                .ok_or_else(|| storage_error("Task path is not UTF-8"))?
                .into(),
            image: file.media_type.starts_with("image/"),
        })
    }

    async fn result_inner(
        &self,
        caller: &Caller,
        params: TaskResultQuery,
        cancel: &CancellationToken,
    ) -> Result<TaskResultReply, RpcError> {
        self.ready()?;
        if params.length > MAX_RESULT_BYTES {
            return Err(invalid_input(format!(
                "length is at most {MAX_RESULT_BYTES} bytes"
            )));
        }
        let slot = self
            .shared
            .slot(&params.task_id)
            .ok_or_else(|| not_found(format!("Unknown task {}", params.task_id)))?;
        let record = self.shared.record(&slot);
        if !Self::visible(caller, &record) {
            return Err(not_found(format!("Unknown task {}", params.task_id)));
        }
        let Some(result) = &record.result else {
            return Err(not_found(format!("Task {} has no result", params.task_id)));
        };
        let Some(file) = result.files.iter().find(|file| file.name == params.name) else {
            return Err(not_found(format!("Unknown result file {}", params.name)));
        };
        let name = task::result_name(&params.task_id, &params.name);
        let probe = tokio::select! {
            biased;
            _ = self.shared.stop.cancelled() => return Err(self.stop_error().into()),
            _ = cancel.cancelled() => return Err(storage_error("the result read was cancelled")),
            reply = self.shared.files.read(PluginRead {
                name: name.clone(),
                offset: 0,
                length: 1,
            }) => reply.map_err(|error| storage_error(error.to_string()))?,
        };
        if probe.data.is_none() {
            return Err(not_found(format!("Unknown result file {}", params.name)));
        }
        let mut length = probe.size.min(file.bytes);
        let mut cursor = params.offset;
        let mut data = Vec::new();
        while cursor < length && (data.len() as u64) < params.length {
            let request = PluginRead {
                name: name.clone(),
                offset: cursor,
                length: (params.length - data.len() as u64)
                    .min(length - cursor)
                    .min(PAGE_BYTES),
            };
            let reply = tokio::select! {
                biased;
                _ = self.shared.stop.cancelled() => return Err(self.stop_error().into()),
                _ = cancel.cancelled() => return Err(storage_error("the result read was cancelled")),
                reply = self.shared.files.read(request) => {
                    reply.map_err(|error| storage_error(error.to_string()))?
                }
            };
            let Some(page) = reply.data else {
                return Err(not_found(format!("Unknown result file {}", params.name)));
            };
            let chunk = page
                .decode()
                .map_err(|error| storage_error(error.to_string()))?;
            length = reply.size.min(file.bytes);
            if chunk.is_empty() {
                break;
            }
            cursor += chunk.len() as u64;
            data.extend(chunk);
        }
        Ok(TaskResultReply {
            data_base64: STANDARD.encode(&data),
            eof: cursor >= length,
        })
    }

    async fn client_guard(
        &self,
        client_key: Option<&(Option<String>, String)>,
    ) -> Option<ClientGuard> {
        let client_key = client_key?;
        let lock = {
            let mut state = self.shared.state.lock().unwrap();
            let entry = state.client_locks.entry(client_key.clone()).or_default();
            entry.users += 1;
            entry.lock.clone()
        };
        let mut client_guard = ClientGuard {
            shared: self.shared.clone(),
            client_key: client_key.clone(),
            guard: None,
        };
        client_guard.guard = Some(lock.lock_owned().await);
        Some(client_guard)
    }

    async fn capabilities_inner(&self, cancel: &CancellationToken) -> Result<Snapshot, RpcError> {
        self.ready()?;
        let shared = &self.shared;
        let evaluation = tokio::select! {
            evaluation = evaluate(
                &shared.settings,
                &shared.model,
                &shared.ctx,
                shared.ocr_helper.as_deref(),
                cancel,
                OcrLookup::Read,
            ) => evaluation?,
            _ = shared.stop.cancelled() => return Err(self.stop_error().into()),
        };
        let (revision, evaluation) = evaluation;
        Ok(evaluation.snapshot(&revision))
    }
}

#[rutis::service]
impl ModalityTasks {
    pub async fn capabilities(
        &self,
        cancelled: CancelledFn,
    ) -> Result<Snapshot, ModalityTasksError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        call_until_cancelled(cancelled, cancel.clone(), async {
            self.capabilities_inner(&cancel)
                .await
                .map_err(ModalityTasksError::from)
        })
        .await
    }

    pub async fn submit(
        &self,
        ctx: &Ctx,
        request: TaskSubmit,
        cancelled: CancelledFn,
    ) -> Result<TaskReply, ModalityTasksError> {
        submit_as(self, Caller::of(ctx), request, Vec::new(), cancelled).await
    }

    pub async fn status(
        &self,
        ctx: &Ctx,
        request: TaskStatus,
    ) -> Result<TaskReply, ModalityTasksError> {
        self.status_inner(&Caller::of(ctx), request)
            .await
            .map_err(ModalityTasksError::from)
    }

    pub async fn list(
        &self,
        ctx: &Ctx,
        request: Option<TaskList>,
    ) -> Result<TaskListReply, ModalityTasksError> {
        self.list_inner(&Caller::of(ctx), request.unwrap_or_default())
            .await
            .map_err(ModalityTasksError::from)
    }

    pub async fn wait(
        &self,
        ctx: &Ctx,
        request: TaskWait,
        cancelled: CancelledFn,
    ) -> Result<TaskReply, ModalityTasksError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        call_until_cancelled(cancelled, cancel.clone(), async {
            self.wait_inner(&Caller::of(ctx), request, &cancel, None)
                .await
                .map_err(ModalityTasksError::from)
        })
        .await
    }

    pub async fn cancel(
        &self,
        ctx: &Ctx,
        request: TaskCancel,
        cancelled: CancelledFn,
    ) -> Result<TaskReply, ModalityTasksError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        call_until_cancelled(cancelled, cancel.clone(), async {
            self.cancel_inner(&Caller::of(ctx), request, &cancel)
                .await
                .map_err(ModalityTasksError::from)
        })
        .await
    }

    pub async fn export(
        &self,
        ctx: &Ctx,
        request: TaskExport,
    ) -> Result<dim_agent_types::TaskFileSource, ModalityTasksError> {
        self.export_inner(&Caller::of(ctx), request)
            .await
            .map_err(ModalityTasksError::from)
    }

    pub async fn result(
        &self,
        ctx: &Ctx,
        request: TaskResultQuery,
        cancelled: CancelledFn,
    ) -> Result<TaskResultReply, ModalityTasksError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        call_until_cancelled(cancelled, cancel.clone(), async {
            self.result_inner(&Caller::of(ctx), request, &cancel)
                .await
                .map_err(ModalityTasksError::from)
        })
        .await
    }
}

pub(crate) async fn task_directory(tasks: &ModalityTasks, task_id: &str) -> Option<PathBuf> {
    tasks.shared.slot(task_id)?;
    tasks
        .shared
        .files
        .create_directory(NameRequest {
            name: task::task_dir(task_id),
        })
        .await
        .ok()
        .map(PathBuf::from)
}

pub(crate) async fn submit_as(
    tasks: &ModalityTasks,
    caller: Caller,
    request: TaskSubmit,
    admitted: Vec<AdmittedInput>,
    cancelled: CancelledFn,
) -> Result<TaskReply, ModalityTasksError> {
    let cancel = CancellationToken::new();
    let _dropped = cancel.clone().drop_guard();
    call_until_cancelled(cancelled, cancel.clone(), async {
        tasks
            .submit_inner(&caller, request, admitted, &cancel)
            .await
            .map_err(ModalityTasksError::from)
    })
    .await
}

pub(crate) async fn status_as(
    tasks: &ModalityTasks,
    caller: Caller,
    request: TaskStatus,
) -> Result<TaskReply, ModalityTasksError> {
    tasks
        .status_inner(&caller, request)
        .await
        .map_err(ModalityTasksError::from)
}

pub(crate) async fn wait_as(
    tasks: &ModalityTasks,
    caller: Caller,
    request: TaskWait,
    cancelled: CancelledFn,
) -> Result<TaskReply, ModalityTasksError> {
    let cancel = CancellationToken::new();
    let _dropped = cancel.clone().drop_guard();
    call_until_cancelled(cancelled, cancel.clone(), async {
        tasks
            .wait_inner(&caller, request, &cancel, None)
            .await
            .map_err(ModalityTasksError::from)
    })
    .await
}

pub(crate) async fn cancel_as(
    tasks: &ModalityTasks,
    caller: Caller,
    request: TaskCancel,
    cancelled: CancelledFn,
) -> Result<TaskReply, ModalityTasksError> {
    let cancel = CancellationToken::new();
    let _dropped = cancel.clone().drop_guard();
    call_until_cancelled(cancelled, cancel.clone(), async {
        tasks
            .cancel_inner(&caller, request, &cancel)
            .await
            .map_err(ModalityTasksError::from)
    })
    .await
}

pub(crate) async fn export_as(
    tasks: &ModalityTasks,
    caller: Caller,
    request: TaskExport,
) -> Result<dim_agent_types::TaskFileSource, ModalityTasksError> {
    tasks
        .export_inner(&caller, request)
        .await
        .map_err(ModalityTasksError::from)
}

pub(crate) async fn wait_with_progress(
    tasks: &ModalityTasks,
    caller: &Caller,
    params: TaskWait,
    cancel: &CancellationToken,
    progress: Option<&Progress>,
) -> Result<TaskReply, RpcError> {
    tasks.wait_inner(caller, params, cancel, progress).await
}

#[derive(Debug, Serialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum ModalityTasksError {
    InvalidInput { message: String },
    InvalidParams { message: String },
    NotFound { message: String },
    Unavailable { message: String },
    ModalityUnavailable { message: String },
    ModalityUnknownOperation { message: String },
    ModalityInvalidSelection { message: String },
    ModalityConflict { message: String },
    ModelUnavailable { message: String },
    DefaultUnavailable { message: String },
    NoDefaultModel { message: String },
    ProviderError { message: String },
    RealtimeLimit { message: String },
    StorageError { message: String },
    OperationInterrupted { message: String },
    ServiceReloading { message: String },
    ModalityFailed { message: String },
}
impl ModalityTasksError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidInput { .. } => "invalid_input",
            Self::InvalidParams { .. } => "invalid_params",
            Self::NotFound { .. } => "not_found",
            Self::Unavailable { .. } => "unavailable",
            Self::ModalityUnavailable { .. } => "modality_unavailable",
            Self::ModalityUnknownOperation { .. } => "modality_unknown_operation",
            Self::ModalityInvalidSelection { .. } => "modality_invalid_selection",
            Self::ModalityConflict { .. } => "modality_conflict",
            Self::ModelUnavailable { .. } => "model_unavailable",
            Self::DefaultUnavailable { .. } => "default_unavailable",
            Self::NoDefaultModel { .. } => "no_default_model",
            Self::ProviderError { .. } => "provider_error",
            Self::RealtimeLimit { .. } => "realtime_limit",
            Self::StorageError { .. } => "storage_error",
            Self::OperationInterrupted { .. } => "operation_interrupted",
            Self::ServiceReloading { .. } => "service_reloading",
            Self::ModalityFailed { .. } => "modality_failed",
        }
    }
    fn message(&self) -> &str {
        match self {
            Self::InvalidInput { message }
            | Self::InvalidParams { message }
            | Self::NotFound { message }
            | Self::Unavailable { message }
            | Self::ModalityUnavailable { message }
            | Self::ModalityUnknownOperation { message }
            | Self::ModalityInvalidSelection { message }
            | Self::ModalityConflict { message }
            | Self::ModelUnavailable { message }
            | Self::DefaultUnavailable { message }
            | Self::NoDefaultModel { message }
            | Self::ProviderError { message }
            | Self::RealtimeLimit { message }
            | Self::StorageError { message }
            | Self::OperationInterrupted { message }
            | Self::ServiceReloading { message }
            | Self::ModalityFailed { message } => message,
        }
    }
}
impl std::fmt::Display for ModalityTasksError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}
impl std::error::Error for ModalityTasksError {}

impl From<RpcError> for ModalityTasksError {
    fn from(error: RpcError) -> Self {
        let code = error
            .data
            .as_ref()
            .map(|data| data.app_error.as_str())
            .unwrap_or("");
        let message = error.message;
        match code {
            "invalid_input" => Self::InvalidInput { message },
            "invalid_params" => Self::InvalidParams { message },
            "not_found" => Self::NotFound { message },
            "unavailable" => Self::Unavailable { message },
            "modality_unavailable" => Self::ModalityUnavailable { message },
            "modality_unknown_operation" => Self::ModalityUnknownOperation { message },
            "modality_invalid_selection" => Self::ModalityInvalidSelection { message },
            "modality_conflict" => Self::ModalityConflict { message },
            "model_unavailable" => Self::ModelUnavailable { message },
            "default_unavailable" => Self::DefaultUnavailable { message },
            "no_default_model" => Self::NoDefaultModel { message },
            "provider_error" => Self::ProviderError { message },
            "realtime_limit" => Self::RealtimeLimit { message },
            "storage_error" => Self::StorageError { message },
            "operation_interrupted" => Self::OperationInterrupted { message },
            "service_reloading" => Self::ServiceReloading { message },
            _ => Self::ModalityFailed { message },
        }
    }
}
impl From<ModalityTasksError> for RpcError {
    fn from(error: ModalityTasksError) -> Self {
        let code = if matches!(error.code(), "invalid_input" | "invalid_params") {
            -32602
        } else {
            -32000
        };
        RpcError::app(code, error.code(), error.to_string())
    }
}

struct ResolvedInput {
    name: String,
    media_type: String,
    bytes: u64,
    source: Box<dyn Read + Send>,
}

fn entry_task_id(name: &str) -> Option<String> {
    name.rsplit('/')
        .next()
        .filter(|leaf| !leaf.is_empty())
        .map(str::to_owned)
}

fn record_time(record: &TaskRecord) -> Option<Timestamp> {
    let text = record.finished_at.as_deref().unwrap_or(&record.updated_at);
    text.parse::<Timestamp>().ok()
}

fn retention_expired(mut terminal: Vec<(String, Timestamp)>, now: Timestamp) -> Vec<String> {
    terminal.sort_by_key(|(_, time)| *time);
    let over = terminal.len().saturating_sub(MAX_TERMINAL_TASKS);
    terminal
        .into_iter()
        .enumerate()
        .filter(|(index, (_, time))| {
            *index < over || now.duration_since(*time) > TERMINAL_TASK_RETENTION
        })
        .map(|(_, (task_id, _))| task_id)
        .collect()
}

fn allowed_media_types(category: &str, operation: &str) -> &'static [&'static str] {
    match (category, operation) {
        ("image", _) => &["image/"],
        ("video", _) => &["image/", "video/"],
        ("speech", "transcribe") => &["audio/"],
        ("asset", _) => &["image/"],
        ("ocr", "recognize") => &["image/", "application/pdf"],
        _ => &[],
    }
}

fn valid_file_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
}

fn inline_raw_len(name: &str, data: &str) -> Result<u64, RpcError> {
    let length = data.len();
    if !length.is_multiple_of(4) {
        return Err(invalid_input(format!("{name} is not valid base64")));
    }
    let padding = if data.ends_with("==") {
        2
    } else if data.ends_with('=') {
        1
    } else {
        0
    };
    Ok((length as u64 / 4) * 3 - padding)
}

fn admit_bytes(total: &mut u64, bytes: u64) -> Result<(), RpcError> {
    if bytes > MAX_SUBMISSION_BYTES.saturating_sub(*total) {
        return Err(invalid_input(format!(
            "Files are at most {MAX_SUBMISSION_BYTES} bytes per submission"
        )));
    }
    *total += bytes;
    Ok(())
}

async fn open_input(path: &str, remaining: u64) -> Result<(std::fs::File, u64), RpcError> {
    let path = PathBuf::from(path);
    if !path.is_absolute() {
        return Err(invalid_input("node_path must be absolute"));
    }
    tokio::task::spawn_blocking(move || {
        let leaf = path
            .file_name()
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "node_path must name a file",
                )
            })?
            .to_owned();
        let parent = std::fs::canonicalize(path.parent().unwrap_or(Path::new("/")))?;
        let file = open_leaf(&parent, &leaf)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() > remaining {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "node_path must be a regular file within the submission budget",
            ));
        }
        Ok((file, metadata.len()))
    })
    .await
    .map_err(|error| invalid_input(format!("node_path could not be read: {error}")))?
    .map_err(|error| invalid_input(format!("node_path could not be read: {error}")))
}

pub(crate) fn open_leaf(parent: &Path, leaf: &std::ffi::OsStr) -> std::io::Result<std::fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::io::{AsRawFd, FromRawFd};
        let mut directory = std::fs::File::open("/")?;
        for component in parent.components() {
            match component {
                std::path::Component::RootDir | std::path::Component::CurDir => {}
                std::path::Component::Normal(name) => {
                    let fd = open_at(directory.as_raw_fd(), name, libc::O_DIRECTORY)?;
                    // SAFETY: `open_at` answered a new descriptor this function owns.
                    directory = unsafe { std::fs::File::from_raw_fd(fd) };
                }
                std::path::Component::ParentDir | std::path::Component::Prefix(_) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "the directory must be absolute and free of ..",
                    ));
                }
            }
        }
        let fd = open_at(directory.as_raw_fd(), leaf, 0)?;
        // SAFETY: `open_at` answered a new descriptor this function owns.
        let file = unsafe { std::fs::File::from_raw_fd(fd) };
        if !file.metadata()?.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the path is not a regular file",
            ));
        }
        Ok(file)
    }
    #[cfg(not(unix))]
    {
        std::fs::File::open(parent.join(leaf))
    }
}

#[cfg(unix)]
pub(crate) fn open_verified(path: &Path) -> std::io::Result<std::fs::File> {
    let parent = path.parent().unwrap_or(Path::new("/"));
    let leaf = path.file_name().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "the path names no file")
    })?;
    open_leaf(parent, leaf)
}

#[cfg(unix)]
fn open_at(
    directory: std::os::unix::io::RawFd,
    name: &std::ffi::OsStr,
    flags: libc::c_int,
) -> std::io::Result<std::os::unix::io::RawFd> {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(name.as_bytes()).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the path holds a NUL byte",
        )
    })?;
    // SAFETY: `directory` is an open directory descriptor owned by the caller,
    // `name` is NUL-terminated, and `openat` keeps neither after it returns.
    let fd = unsafe {
        libc::openat(
            directory,
            name.as_ptr(),
            flags | libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK,
            0,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(fd)
}

#[cfg(unix)]
pub(crate) fn same_file(
    file: &std::fs::File,
    metadata: &std::fs::Metadata,
) -> std::io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let opened = file.metadata()?;
    Ok((opened.dev(), opened.ino()) == (metadata.dev(), metadata.ino()))
}

impl Shared {
    pub(crate) fn spawn_scheduler(self: &Arc<Self>) {
        let shared = self.clone();
        self.tasks.spawn(async move {
            loop {
                tokio::select! {
                    _ = shared.stop.cancelled() => break,
                    _ = shared.wake.notified() => {}
                }
                shared.start_ready().await;
            }
        });
    }

    pub(crate) async fn recover(self: &Arc<Self>) {
        let _ = self
            .files
            .create_directory(NameRequest {
                name: task::TASKS_DIR.into(),
            })
            .await;
        let entries = match self
            .files
            .list(ListRequest {
                prefix: task::TASKS_DIR.into(),
            })
            .await
        {
            Ok(entries) => entries,
            Err(error) => {
                tracing::warn!(%error, "task records could not be listed");
                return;
            }
        };
        dim_agent_runtime::opening_advanced(&self.ctx);
        let mut records = Vec::new();
        for entry in entries {
            if entry.kind != EntryKind::Directory {
                continue;
            }
            let Some(task_id) = entry_task_id(&entry.name) else {
                continue;
            };
            match task::load(&self.files, &CancellationToken::new(), &task_id).await {
                Ok(Some(record)) if record.task_id == task_id => records.push(record),
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(%error, task = %task_id, "task record could not be read")
                }
            }
            dim_agent_runtime::opening_advanced(&self.ctx);
        }
        records.sort_by(|left, right| {
            left.created_at
                .cmp(&right.created_at)
                .then_with(|| left.task_id.cmp(&right.task_id))
        });
        let mut settled = Vec::with_capacity(records.len());
        for record in records {
            settled.push(self.startup_settle(record).await);
            dim_agent_runtime::opening_advanced(&self.ctx);
        }
        let expired: BTreeSet<String> = retention_expired(
            settled
                .iter()
                .filter(|record| record.state.is_terminal())
                .filter_map(|record| Some((record.task_id.clone(), record_time(record)?)))
                .collect(),
            self.now(),
        )
        .into_iter()
        .collect();
        for task_id in &expired {
            let _ = task::remove_task(&self.files, &CancellationToken::new(), task_id).await;
            dim_agent_runtime::opening_advanced(&self.ctx);
        }
        settled.retain(|record| !expired.contains(&record.task_id));
        let mut slots = Vec::new();
        for (index, record) in settled.into_iter().enumerate() {
            slots.push(Slot::new(index as u64 + 1, record));
        }
        let mut observe = Vec::new();
        {
            let mut state = self.state.lock().unwrap();
            for slot in &slots {
                let record = slot.record.lock().unwrap().clone();
                if let Some(client_id) = &record.client_task_id {
                    state.client_index.insert(
                        (record.session_id.clone(), client_id.clone()),
                        record.task_id.clone(),
                    );
                }
                if record.state == TaskState::Running {
                    observe.push(slot.clone());
                }
                state.slots.insert(record.task_id.clone(), slot.clone());
            }
            state.sequence = slots.len() as u64;
        }
        for slot in observe {
            let shared = self.clone();
            self.tasks.spawn(async move {
                shared.observe_resumed(slot).await;
            });
        }
    }

    async fn startup_settle(&self, record: TaskRecord) -> TaskRecord {
        if record.state.is_terminal() {
            return record;
        }
        if record.state == TaskState::Running {
            if record.remote_handle.is_some() && self.record_serves(&record) {
                return record;
            }
            return self
                .write_interrupted(record, Some("did not survive recovery"))
                .await;
        }
        self.write_interrupted(record, None).await
    }

    fn adapter_choice(&self, provider_id: &str) -> Option<(String, Arc<ModalityAdapterService>)> {
        if let Some(adapter) = self.ctx.get_at(&crate::adapter_key(provider_id)) {
            return Some((provider_id.to_owned(), adapter));
        }
        self.ctx
            .get_at(&Key::<ModalityAdapterService>::of())
            .map(|adapter| (ADAPTER_NAME.to_owned(), adapter))
    }

    fn adapter_named(&self, name: &str) -> Option<Arc<ModalityAdapterService>> {
        if name == ADAPTER_NAME {
            self.ctx.get_at(&Key::<ModalityAdapterService>::of())
        } else {
            self.ctx.get_at(&crate::adapter_key(name))
        }
    }

    fn adapter_for(&self, record: &TaskRecord) -> Option<Arc<ModalityAdapterService>> {
        let Executor::Provider { adapter, .. } = &record.executor else {
            return None;
        };
        self.adapter_named(adapter)
    }

    fn record_serves(&self, record: &TaskRecord) -> bool {
        let Executor::Provider { provider, .. } = &record.executor else {
            return false;
        };
        let Some(adapter) = self.adapter_for(record) else {
            return false;
        };
        adapter.0.available()
            && adapter.0.operations(provider, None).iter().any(|served| {
                served.category == record.category && served.operation == record.operation
            })
    }

    async fn write_interrupted(&self, record: TaskRecord, message: Option<&str>) -> TaskRecord {
        let finished = self.now_text();
        let mut next = record.clone();
        next.state = TaskState::Interrupted;
        next.finished_at = Some(finished.clone());
        next.updated_at = finished;
        if let Some(message) = message {
            next.error = Some(TaskError {
                code: "interrupted".into(),
                message: message.into(),
            });
        }
        let expected = record.revision;
        match task::write(
            &self.files,
            &CancellationToken::new(),
            next,
            Expect::Revision(expected),
        )
        .await
        {
            Ok(Write::Written(record)) => record,
            Ok(Write::Discarded(Some(current))) => current,
            _ => {
                let mut fallback = record;
                fallback.state = TaskState::Interrupted;
                fallback
            }
        }
    }

    async fn observe_resumed(self: &Arc<Self>, slot: Arc<Slot>) {
        let record = self.record(&slot);
        if record.state != TaskState::Running || slot.cancel_requested() {
            return;
        }
        let handle = record.remote_handle.clone();
        self.wait_and_settle(&slot, record, handle).await;
    }

    pub(crate) async fn shutdown(self: &Arc<Self>) {
        self.stop.cancel();
        let slots: Vec<Arc<Slot>> = self.state.lock().unwrap().slots.values().cloned().collect();
        for slot in &slots {
            slot.cancel_requested.store(true, Ordering::SeqCst);
            slot.cancel.cancel();
        }
        self.tasks.close();
        self.tasks.wait().await;
        for slot in slots {
            let record = self.record(&slot);
            if record.state.is_terminal() || record.remote_handle.is_some() {
                continue;
            }
            let finished = self.now_text();
            let _ = self
                .finish(&slot, record.revision, move |record| {
                    record.state = TaskState::Interrupted;
                    record.finished_at = Some(finished.clone());
                })
                .await;
        }
    }

    async fn retain(&self, extra: Option<&TaskRecord>) {
        let mut terminal: Vec<(String, Timestamp)> = {
            let state = self.state.lock().unwrap();
            state
                .slots
                .values()
                .filter_map(|slot| {
                    let record = slot.record.lock().unwrap();
                    if !record.state.is_terminal() {
                        return None;
                    }
                    Some((record.task_id.clone(), record_time(&record)?))
                })
                .collect()
        };
        if let Some(record) = extra
            && record.state.is_terminal()
            && let Some(time) = record_time(record)
        {
            terminal.push((record.task_id.clone(), time));
        }
        let keep = extra.map(|record| record.task_id.as_str());
        for task_id in retention_expired(terminal, self.now()) {
            if keep == Some(task_id.as_str()) {
                continue;
            }
            let _ = task::remove_task(&self.files, &CancellationToken::new(), &task_id).await;
            let mut state = self.state.lock().unwrap();
            if let Some(slot) = state.slots.remove(&task_id) {
                let record = slot.record.lock().unwrap();
                if let Some(client_id) = &record.client_task_id {
                    state
                        .client_index
                        .remove(&(record.session_id.clone(), client_id.clone()));
                }
            }
        }
    }

    async fn start_ready(self: &Arc<Self>) {
        let picks = {
            let mut state = self.state.lock().unwrap();
            let mut running: BTreeMap<String, usize> = BTreeMap::new();
            for slot in state.slots.values() {
                let record = slot.record.lock().unwrap();
                if record.state == TaskState::Running || state.starting.contains(&slot.id) {
                    *running.entry(record.category.clone()).or_default() += 1;
                }
            }
            let mut queued: Vec<Arc<Slot>> = state
                .slots
                .values()
                .filter(|slot| slot.record.lock().unwrap().state == TaskState::Queued)
                .cloned()
                .collect();
            queued.sort_by_key(|slot| slot.sequence);
            let mut picks = Vec::new();
            for slot in queued {
                let category = slot.record.lock().unwrap().category.clone();
                let count = running.entry(category).or_default();
                if *count >= MAX_RUNNING_PER_CATEGORY {
                    continue;
                }
                *count += 1;
                state.starting.insert(slot.id.clone());
                picks.push(slot);
            }
            picks
        };
        for slot in picks {
            let shared = self.clone();
            self.tasks.spawn(async move {
                shared.drive(slot.clone()).await;
                shared.state.lock().unwrap().starting.remove(&slot.id);
                shared.wake.notify_one();
            });
        }
    }

    async fn drive(self: &Arc<Self>, slot: Arc<Slot>) {
        let record = self.record(&slot);
        if record.state != TaskState::Queued {
            return;
        }
        let record = match self
            .put(&slot, ExpectKind::Queued, |record| {
                record.state = TaskState::Running;
            })
            .await
        {
            Write::Written(record) => record,
            Write::Discarded(_) => return,
        };
        slot.begin_submit();
        if slot.cancel_requested() {
            slot.end_submit();
            return;
        }
        let submitted = self.submit_phase(&slot, &record).await;
        slot.end_submit();
        let Some(handle) = submitted else {
            return;
        };
        if slot.cancel_requested() {
            return;
        }
        self.wait_and_settle(&slot, record, handle).await;
    }

    async fn submit_phase(
        self: &Arc<Self>,
        slot: &Arc<Slot>,
        record: &TaskRecord,
    ) -> Option<Option<String>> {
        if matches!(record.executor, Executor::Host { .. }) {
            self.run_host(slot, record).await;
            return None;
        }
        let Some(adapter) = self.adapter_for(record) else {
            if !slot.cancel_requested() {
                self.fail(slot, "unavailable", "No adapter in this build")
                    .await;
            }
            return None;
        };
        slot.pin_adapter(&adapter);
        if !adapter.0.available() {
            if !slot.cancel_requested() {
                self.fail(slot, "unavailable", "The adapter is unavailable")
                    .await;
            }
            return None;
        }
        let Executor::Provider { provider, .. } = &record.executor else {
            if !slot.cancel_requested() {
                self.fail(slot, "unavailable", "A host task has no executor")
                    .await;
            }
            return None;
        };
        let files = match self.job_files(record).await {
            Ok(files) => files,
            Err(error) => {
                if !slot.cancel_requested() {
                    self.fail(slot, "storage_error", error).await;
                }
                return None;
            }
        };
        let work_dir = match self
            .files
            .create_directory(NameRequest {
                name: task::work_name(&record.task_id),
            })
            .await
        {
            Ok(path) => PathBuf::from(path),
            Err(error) => {
                if !slot.cancel_requested() {
                    self.fail(slot, "storage_error", error.to_string()).await;
                }
                return None;
            }
        };
        let job = Job {
            task_id: record.task_id.clone(),
            category: record.category.clone(),
            operation: record.operation.clone(),
            model: provider.clone(),
            params: record.params.clone(),
            files,
            work_dir,
        };
        let connection = match self.connection(record, &slot.cancel).await {
            Ok(connection) => connection,
            Err(error) => {
                if !slot.cancel_requested() {
                    self.fail(slot, "unavailable", error).await;
                }
                return None;
            }
        };
        if !adapter
            .0
            .operations(provider, Some(connection.protocol))
            .iter()
            .any(|served| {
                served.category == record.category && served.operation == record.operation
            })
        {
            if !slot.cancel_requested() {
                self.fail(
                    slot,
                    "unavailable",
                    "No available adapter serves the configured model",
                )
                .await;
            }
            return None;
        }
        let mut submit = Box::pin(adapter.0.submit(job, connection, slot.cancel.child_token()));
        let mut submitted = None;
        tokio::select! {
            result = &mut submit => submitted = Some(result),
            _ = slot.cancel.cancelled() => {
                tokio::select! {
                    result = &mut submit => submitted = Some(result),
                    _ = tokio::time::sleep(SUBMIT_CANCEL_GRACE) => {}
                }
            }
        }
        let handle = match submitted {
            Some(Ok(submitted)) => submitted.remote_handle,
            Some(Err(error)) => {
                if !slot.cancel_requested() {
                    self.fail(slot, error.code.as_str(), error.message).await;
                }
                return None;
            }
            None => return None,
        };
        if let Some(handle) = &handle
            && let Write::Discarded(_) = self
                .put(slot, ExpectKind::NonTerminal, |record| {
                    record.remote_handle = Some(handle.clone());
                })
                .await
        {
            return None;
        }
        Some(handle)
    }

    async fn wait_and_settle(
        self: &Arc<Self>,
        slot: &Arc<Slot>,
        record: TaskRecord,
        handle: Option<String>,
    ) {
        let adapter = match slot.pinned_adapter().or_else(|| self.adapter_for(&record)) {
            Some(adapter) => adapter,
            None if handle.is_some() => {
                if !slot.cancel_requested() {
                    self.interrupt(slot, "The adapter that issued this task's handle is gone")
                        .await;
                }
                return;
            }
            None => {
                if !slot.cancel_requested() {
                    self.fail(slot, "unavailable", "No adapter in this build")
                        .await;
                }
                return;
            }
        };
        if !adapter.0.available() {
            if !slot.cancel_requested() {
                self.fail(slot, "unavailable", "The adapter is unavailable")
                    .await;
            }
            return;
        }
        let connection = match self.connection(&record, &slot.cancel).await {
            Ok(connection) => connection,
            Err(error) => {
                if !slot.cancel_requested() {
                    self.fail(slot, "provider_error", error).await;
                }
                return;
            }
        };
        let progress = {
            let shared = self.clone();
            let slot = slot.clone();
            ProgressSink::new(move |progress| shared.report_progress(&slot, progress))
        };
        let output = tokio::select! {
            output = adapter.0.wait(
                &record.task_id,
                handle.as_deref(),
                connection,
                progress,
                slot.cancel.child_token(),
            ) => output,
            _ = slot.cancel.cancelled() => return,
        };
        if slot.cancel_requested() {
            return;
        }
        match output {
            Ok(output) => self.settle_output(slot, output).await,
            Err(error) => {
                if slot.cancel_requested() {
                    return;
                }
                self.fail(slot, error.code.as_str(), error.message).await;
            }
        }
    }

    async fn run_host(self: &Arc<Self>, slot: &Arc<Slot>, record: &TaskRecord) {
        let Executor::Host { node, target, .. } = &record.executor else {
            return;
        };
        if node.is_some() {
            if !slot.cancel_requested() {
                self.fail(
                    slot,
                    "node_unavailable",
                    "The task names a node this daemon does not control",
                )
                .await;
            }
            return;
        }
        let Some(platform) = self.ctx.get::<HostPlatform>() else {
            if !slot.cancel_requested() {
                self.fail(slot, "unavailable", "The host platform is unavailable")
                    .await;
            }
            return;
        };
        let plugin_target = target.provider_id == dim_ocr::PLUGIN_PROVIDER
            && target.model_id == dim_ocr::PLUGIN_MODEL;
        let helper = if target.provider_id == dim_ocr::APPLE_VISION_PROVIDER
            && target.model_id == dim_ocr::APPLE_VISION_MODEL
        {
            if !dim_ocr::apple_vision_available() {
                if !slot.cancel_requested() {
                    self.fail(slot, "unavailable", "The host target is unavailable")
                        .await;
                }
                return;
            }
            let Some(helper) = self.ocr_helper.clone() else {
                if !slot.cancel_requested() {
                    self.fail(slot, "unavailable", "No OCR helper in this build")
                        .await;
                }
                return;
            };
            HostHelper::AppleVision(helper)
        } else if plugin_target {
            match crate::plugin_target_state(&self.ctx, &slot.cancel).await {
                crate::PluginTargetState::Ready(description) => HostHelper::Plugin(description),
                crate::PluginTargetState::Outdated => {
                    if !slot.cancel_requested() {
                        self.fail(slot, "unavailable", "The PP-OCR plugin needs an update")
                            .await;
                    }
                    return;
                }
                crate::PluginTargetState::Absent => {
                    if !slot.cancel_requested() {
                        self.fail(slot, "unavailable", "The PP-OCR plugin is not running")
                            .await;
                    }
                    return;
                }
            }
        } else {
            if !slot.cancel_requested() {
                self.fail(slot, "unavailable", "The host target is unavailable")
                    .await;
            }
            return;
        };
        let params = match ocr_params(&record.params) {
            Ok(params) => params,
            Err(error) => {
                if !slot.cancel_requested() {
                    self.fail(slot, "invalid_input", error.message).await;
                }
                return;
            }
        };
        let input = match self.job_files(record).await {
            Ok(mut files) if files.len() == 1 => files.remove(0),
            Ok(_) => {
                if !slot.cancel_requested() {
                    self.fail(slot, "invalid_input", "The OCR task needs one input file")
                        .await;
                }
                return;
            }
            Err(error) => {
                if !slot.cancel_requested() {
                    self.fail(slot, "storage_error", error).await;
                }
                return;
            }
        };
        let (work, tmp, cache) = match self.host_directories(record).await {
            Ok(paths) => paths,
            Err(error) => {
                if !slot.cancel_requested() {
                    self.fail_host(slot, "storage_error", error).await;
                }
                return;
            }
        };
        let (executable, mut args, env, read, write, services) = match helper {
            HostHelper::AppleVision(executable) => (
                executable,
                vec![OsString::from("ocr-helper")],
                vec![
                    (OsString::from("HOME"), cache.clone().into_os_string()),
                    (
                        OsString::from("CFFIXED_USER_HOME"),
                        cache.clone().into_os_string(),
                    ),
                    (OsString::from("TMPDIR"), tmp.clone().into_os_string()),
                ],
                vec![input.path.clone()],
                vec![work.clone(), tmp, cache],
                SystemServices::OnDeviceRecognition,
            ),
            HostHelper::Plugin(description) => (
                description.executable,
                description.args.into_iter().map(OsString::from).collect(),
                Vec::new(),
                description
                    .read
                    .into_iter()
                    .chain(std::iter::once(input.path.clone()))
                    .collect(),
                vec![work.clone()],
                SystemServices::None,
            ),
        };
        args.extend([
            OsString::from("--input"),
            input.path.clone().into_os_string(),
            OsString::from("--artifacts"),
            work.clone().into_os_string(),
            OsString::from("--output-mode"),
            OsString::from(params.output_mode.as_str()),
        ]);
        let strings = (|| -> Result<_, String> {
            let program = executable
                .to_str()
                .ok_or_else(|| "The OCR helper path is not UTF-8".to_owned())?
                .to_owned();
            let args = args
                .iter()
                .map(|arg| {
                    arg.to_str()
                        .map(str::to_owned)
                        .ok_or_else(|| "An OCR helper argument is not UTF-8".to_owned())
                })
                .collect::<Result<Vec<_>, _>>()?;
            let read = read
                .into_iter()
                .map(|path| {
                    path.to_str()
                        .map(str::to_owned)
                        .ok_or_else(|| "An OCR read path is not UTF-8".to_owned())
                })
                .collect::<Result<Vec<_>, _>>()?;
            let write = write
                .into_iter()
                .map(|path| {
                    path.to_str()
                        .map(str::to_owned)
                        .ok_or_else(|| "An OCR write path is not UTF-8".to_owned())
                })
                .collect::<Result<Vec<_>, _>>()?;
            let env = env
                .into_iter()
                .map(|(key, value)| {
                    Ok((
                        key.to_str()
                            .ok_or_else(|| "An OCR environment key is not UTF-8".to_owned())?
                            .to_owned(),
                        value
                            .to_str()
                            .ok_or_else(|| "An OCR environment value is not UTF-8".to_owned())?
                            .to_owned(),
                    ))
                })
                .collect::<Result<Vec<_>, String>>()?;
            Ok((program, args, read, write, env))
        })();
        let (program, args, read, write, env) = match strings {
            Ok(strings) => strings,
            Err(reason) => {
                if !slot.cancel_requested() {
                    self.fail_host(slot, "executor_error", reason).await;
                }
                return;
            }
        };
        let request = ConfinedRequest {
            program,
            args,
            read,
            write,
            env: env.into_iter().collect(),
            timeout_ms: OCR_TIMEOUT.as_millis() as u64,
            output_limit: OutputLimits {
                stdout: OCR_STDOUT_LIMIT_BYTES,
                stderr: OCR_STDERR_LIMIT_BYTES,
            },
            services,
        };
        let cancelled: dim_agent_capabilities::host::CancelledFn = {
            let cancel = slot.cancel.child_token();
            std::sync::Arc::new(move || {
                let cancel = cancel.clone();
                Box::pin(async move {
                    cancel.cancelled().await;
                    Ok(())
                })
            })
        };
        let outcome = platform.spawn_confined(request, cancelled).await;
        if slot.cancel_requested() {
            let _ =
                task::remove_work(&self.files, &CancellationToken::new(), &record.task_id).await;
            return;
        }
        let output = match outcome {
            Ok(output) => {
                self.record_confined(slot, output.confined).await;
                output
            }
            Err(HostPlatformError::Cancelled) => {
                let _ = task::remove_work(&self.files, &CancellationToken::new(), &record.task_id)
                    .await;
                return;
            }
            Err(error) => {
                let (code, message) = match &error {
                    HostPlatformError::InvalidPath { path, .. }
                        if plugin_target && Path::new(path) != input.path =>
                    {
                        (
                            "executor_error",
                            format!("The OCR helper's copy is unreadable: {path}"),
                        )
                    }
                    _ => (platform_error_code(&error), error.to_string()),
                };
                self.fail_host(slot, code, message).await;
                return;
            }
        };
        self.settle_host(slot, output).await;
    }

    async fn host_directories(
        &self,
        record: &TaskRecord,
    ) -> Result<(PathBuf, PathBuf, PathBuf), String> {
        let task_dir = task::task_dir(&record.task_id);
        let work = self
            .files
            .create_directory(NameRequest {
                name: task::work_name(&record.task_id),
            })
            .await
            .map(PathBuf::from)
            .map_err(|error| error.to_string())?;
        let tmp = self
            .files
            .create_directory(NameRequest {
                name: format!("{task_dir}/tmp"),
            })
            .await
            .map(PathBuf::from)
            .map_err(|error| error.to_string())?;
        let cache = self
            .files
            .create_directory(NameRequest {
                name: task::OCR_CACHE_DIR.into(),
            })
            .await
            .map(PathBuf::from)
            .map_err(|error| error.to_string())?;
        Ok((work, tmp, cache))
    }

    async fn settle_host(self: &Arc<Self>, slot: &Arc<Slot>, output: ConfinedReply) {
        let stdout = STANDARD.decode(&output.stdout).unwrap_or_default();
        let stderr = STANDARD.decode(&output.stderr).unwrap_or_default();
        let stdout = String::from_utf8_lossy(&stdout);
        match output.status {
            Some(dim_ocr::EXIT_SUCCESS) => {
                let ok = serde_json::from_str::<HelperSuccess>(stdout.trim())
                    .is_ok_and(|payload| payload.ok);
                if !ok {
                    self.fail_host(
                        slot,
                        "executor_error",
                        format!(
                            "The OCR helper printed no success line{}",
                            stderr_tail(&stderr)
                        ),
                    )
                    .await;
                    return;
                }
                self.publish_host(slot).await;
            }
            Some(dim_ocr::EXIT_TYPED_ERROR) => {
                let failure = serde_json::from_str::<HelperFailure>(stdout.trim())
                    .ok()
                    .filter(|payload| !payload.ok);
                match failure {
                    Some(payload) => {
                        let code = match payload.error.code {
                            dim_ocr::HelperErrorCode::InvalidInput
                            | dim_ocr::HelperErrorCode::EncryptedPdf
                            | dim_ocr::HelperErrorCode::ResourceLimitExceeded => "invalid_input",
                            dim_ocr::HelperErrorCode::LocalRuntimeUnavailable => "unavailable",
                            dim_ocr::HelperErrorCode::LocalRuntimeFailed => "executor_error",
                        };
                        self.fail_host(slot, code, payload.error.message).await;
                    }
                    None => {
                        self.fail_host(
                            slot,
                            "executor_error",
                            "The OCR helper printed no valid error line",
                        )
                        .await;
                    }
                }
            }
            _ => {
                self.fail_host(
                    slot,
                    "executor_error",
                    format!("The OCR helper failed{}", stderr_tail(&stderr)),
                )
                .await;
            }
        }
    }

    async fn publish_host(self: &Arc<Self>, slot: &Arc<Slot>) {
        let record = self.record(slot);
        let work_name = task::work_name(&record.task_id);
        let listed = match self
            .files
            .list(ListRequest {
                prefix: work_name.clone(),
            })
            .await
        {
            Ok(entries) => entries,
            Err(error) => {
                self.fail_host(slot, "executor_error", error.to_string())
                    .await;
                return;
            }
        };
        let prefix = format!("{work_name}/");
        let mut images = Vec::new();
        for entry in listed {
            let Some(leaf) = entry.name.strip_prefix(&prefix) else {
                continue;
            };
            if leaf.starts_with(dim_ocr::PAGE_IMAGE_PREFIX) && leaf.ends_with(".png") {
                images.push(leaf.to_owned());
            }
        }
        images.sort();
        let mut files = vec![
            OutputFile {
                name: dim_ocr::RESULT_FILE.to_owned(),
                media_type: "application/json".to_owned(),
                source: OutputSource::Work,
            },
            OutputFile {
                name: dim_ocr::TEXT_FILE.to_owned(),
                media_type: "text/plain".to_owned(),
                source: OutputSource::Work,
            },
        ];
        for name in images {
            files.push(OutputFile {
                name,
                media_type: "image/png".to_owned(),
                source: OutputSource::Work,
            });
        }
        self.settle_files(
            slot,
            files,
            OutputData::ResultJson,
            Some(dim_ocr::MAX_ARTIFACT_BYTES),
        )
        .await;
    }

    async fn settle_output(self: &Arc<Self>, slot: &Arc<Slot>, output: AdapterOutput) {
        let files = output
            .files
            .into_iter()
            .map(|file| OutputFile {
                name: file.name,
                media_type: file.media_type,
                source: OutputSource::Path(file.path),
            })
            .collect();
        self.settle_files(slot, files, OutputData::Given(output.data), None)
            .await;
    }

    async fn settle_files(
        self: &Arc<Self>,
        slot: &Arc<Slot>,
        files: Vec<OutputFile>,
        data: OutputData,
        cap: Option<u64>,
    ) {
        let record = self.record(slot);
        if record.state.is_terminal() {
            return;
        }
        let base = record.revision;
        let work = match self
            .files
            .create_directory(NameRequest {
                name: task::work_name(&record.task_id),
            })
            .await
        {
            Ok(path) => PathBuf::from(path),
            Err(error) => {
                self.fail_settled(slot, cap, "provider_error", error.to_string())
                    .await;
                return;
            }
        };
        let work_name = task::work_name(&record.task_id);
        if let Err(error) = self
            .files
            .create_directory(NameRequest {
                name: task::result_dir_name(&record.task_id),
            })
            .await
        {
            let _ = error;
            self.fail_settled(
                slot,
                cap,
                "storage_error",
                "The result directory is unavailable",
            )
            .await;
            return;
        }
        let mut names = BTreeSet::new();
        let mut written: Vec<String> = Vec::new();
        let mut results: Vec<ResultFile> = Vec::new();
        let mut total: u64 = 0;
        for file in files {
            let current = self.record(slot);
            if current.state.is_terminal() {
                self.discard_results(&record.task_id, &written).await;
                return;
            }
            if !valid_file_name(&file.name) || !names.insert(file.name.clone()) {
                self.discard_results(&record.task_id, &written).await;
                self.fail_settled(
                    slot,
                    cap,
                    "provider_error",
                    "The adapter returned an invalid file name",
                )
                .await;
                return;
            }
            let (source_name, adapter_path) = match file.source {
                OutputSource::Work => (format!("{work_name}/{}", file.name), false),
                OutputSource::Path(path) => {
                    let Some(relative) = work_relative_name(&work, &path) else {
                        self.discard_results(&record.task_id, &written).await;
                        self.fail_settled(
                            slot,
                            cap,
                            "provider_error",
                            "The adapter returned a file outside its work directory",
                        )
                        .await;
                        return;
                    };
                    (format!("{work_name}/{relative}"), true)
                }
            };
            let first = match self
                .files
                .read(PluginRead {
                    name: source_name.clone(),
                    offset: 0,
                    length: PAGE_BYTES,
                })
                .await
            {
                Ok(reply) => reply,
                Err(error) => {
                    self.discard_results(&record.task_id, &written).await;
                    if adapter_path {
                        self.fail_settled(
                            slot,
                            cap,
                            "provider_error",
                            "The adapter returned a file outside its work directory",
                        )
                        .await;
                    } else {
                        self.fail_settled(slot, cap, "executor_error", error.to_string())
                            .await;
                    }
                    return;
                }
            };
            if first.data.is_none() {
                self.discard_results(&record.task_id, &written).await;
                if adapter_path {
                    self.fail_settled(
                        slot,
                        cap,
                        "provider_error",
                        "The adapter returned a file outside its work directory",
                    )
                    .await;
                } else {
                    let message = match file.name.as_str() {
                        dim_ocr::RESULT_FILE => "The OCR helper wrote no readable result",
                        dim_ocr::TEXT_FILE => "The OCR helper wrote no text",
                        _ => "The OCR artifacts cannot be read",
                    };
                    self.fail_settled(slot, cap, "executor_error", message)
                        .await;
                }
                return;
            }
            if let Some(limit) = cap
                && total.saturating_add(first.size) > limit
            {
                self.discard_results(&record.task_id, &written).await;
                self.fail_settled(
                    slot,
                    cap,
                    "executor_error",
                    format!("The OCR artifacts exceed {limit} bytes"),
                )
                .await;
                return;
            }
            let remaining = cap.map(|limit| limit.saturating_sub(total));
            let staged = match task::stage_result_from(
                &self.files,
                &CancellationToken::new(),
                &record.task_id,
                &source_name,
                remaining,
            )
            .await
            {
                Ok(staged) => staged,
                Err(error) => {
                    self.discard_results(&record.task_id, &written).await;
                    self.fail_settled(slot, cap, "storage_error", error.to_string())
                        .await;
                    return;
                }
            };
            if let Some(limit) = cap {
                total = total.saturating_add(staged.bytes);
                if total > limit {
                    task::discard_staged_result(&self.files, &CancellationToken::new(), &staged)
                        .await;
                    self.discard_results(&record.task_id, &written).await;
                    self.fail_settled(
                        slot,
                        cap,
                        "executor_error",
                        format!("The OCR artifacts exceed {limit} bytes"),
                    )
                    .await;
                    return;
                }
            }
            self.artifacts.after_count(&work, &file.name);
            if let Err(error) = task::commit_staged_result(
                &self.files,
                &CancellationToken::new(),
                &record.task_id,
                &file.name,
                &staged,
            )
            .await
            {
                task::discard_staged_result(&self.files, &CancellationToken::new(), &staged).await;
                self.discard_results(&record.task_id, &written).await;
                self.fail_settled(slot, cap, "storage_error", error.to_string())
                    .await;
                return;
            }
            written.push(file.name.clone());
            results.push(ResultFile {
                name: file.name,
                media_type: file.media_type,
                bytes: staged.bytes,
                sha256: staged.sha256,
            });
        }
        let data = match data {
            OutputData::Given(data) => data,
            OutputData::ResultJson => match self.published_result_pages(&record.task_id).await {
                Ok(data) => Some(data),
                Err(message) => {
                    self.discard_results(&record.task_id, &written).await;
                    self.fail_settled(slot, cap, "executor_error", message)
                        .await;
                    return;
                }
            },
        };
        let _ = task::remove_work(&self.files, &CancellationToken::new(), &record.task_id).await;
        let result = TaskResult {
            files: results,
            data,
        };
        let finished = self.now_text();
        match self
            .finish(slot, base, move |record| {
                record.state = TaskState::Succeeded;
                record.result = Some(result.clone());
                record.finished_at = Some(finished.clone());
            })
            .await
        {
            Write::Discarded(_) => {
                let winner = self.record(slot);
                let keep: BTreeSet<String> = winner
                    .result
                    .as_ref()
                    .map(|result| result.files.iter().map(|file| file.name.clone()).collect())
                    .unwrap_or_default();
                let orphaned: Vec<String> = written
                    .into_iter()
                    .filter(|name| !keep.contains(name))
                    .collect();
                self.discard_results(&record.task_id, &orphaned).await;
            }
            Write::Written(_) => {}
        }
        self.wake.notify_one();
    }

    async fn published_result_pages(&self, task_id: &str) -> Result<Value, String> {
        let files = self.files.clone();
        let name = task::result_name(task_id, dim_ocr::RESULT_FILE);
        let handle = tokio::runtime::Handle::current();
        let parsed = tokio::task::spawn_blocking(move || {
            dim_ocr::read_pages(
                PagedReader {
                    files,
                    name,
                    offset: 0,
                    page: Vec::new(),
                    at: 0,
                    handle,
                },
                MAX_DATA_TEXT_BYTES,
            )
        })
        .await;
        let Ok(Ok(pages)) = parsed else {
            return Err("The OCR helper wrote no readable result".to_owned());
        };
        let mut data = json!({ "pages": pages.pages });
        if pages.text_truncated {
            data["textTruncated"] = json!(true);
        }
        Ok(data)
    }

    async fn discard_results(&self, task_id: &str, names: &[String]) {
        for name in names {
            let _ =
                task::remove_result(&self.files, &CancellationToken::new(), task_id, name).await;
        }
    }

    async fn job_files(&self, record: &TaskRecord) -> Result<Vec<JobFile>, String> {
        let metadata: Vec<InputFile> = record
            .params
            .get("files")
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map_err(|error| error.to_string())?
            .unwrap_or_default();
        let input_dir = self
            .files
            .create_directory(NameRequest {
                name: format!("{}/input", task::task_dir(&record.task_id)),
            })
            .await
            .map(PathBuf::from)
            .map_err(|error| error.to_string())?;
        Ok(metadata
            .into_iter()
            .map(|file| JobFile {
                path: match &file.node_path {
                    Some(path) => PathBuf::from(path),
                    None => input_dir.join(&file.name),
                },
                name: file.name,
                media_type: file.media_type,
            })
            .collect())
    }

    fn report_progress(self: &Arc<Self>, slot: &Arc<Slot>, progress: AdapterProgress) {
        let _ = slot.progress.send_replace(Some(progress.clone()));
        let write = {
            let mut last = slot.progress_written.lock().unwrap();
            match *last {
                Some(last) if last.elapsed() < PROGRESS_INTERVAL => false,
                _ => {
                    *last = Some(Instant::now());
                    true
                }
            }
        };
        if !write {
            return;
        }
        let shared = self.clone();
        let slot = slot.clone();
        let persist = progress;
        self.tasks.spawn(async move {
            let _ = shared
                .put(&slot, ExpectKind::NonTerminal, |record| {
                    record.progress = Some(persist.clone());
                })
                .await;
        });
    }
}

fn platform_error_code(error: &HostPlatformError) -> &'static str {
    match error {
        HostPlatformError::Invalid(_) | HostPlatformError::InvalidPath { .. } => "invalid_input",
        _ => "executor_error",
    }
}

#[cfg(test)]
fn confinement_code(error: &dim_agent_capabilities::host_platform::ConfinedError) -> &'static str {
    match error {
        dim_agent_capabilities::host_platform::ConfinedError::InvalidPath { .. } => "invalid_input",
        _ => "executor_error",
    }
}

fn work_relative_name(work: &Path, path: &Path) -> Option<String> {
    let mut name = String::new();
    for component in path.strip_prefix(work).ok()?.components() {
        let Component::Normal(part) = component else {
            return None;
        };
        let part = part.to_str()?;
        if !name.is_empty() {
            name.push('/');
        }
        name.push_str(part);
    }
    if name.is_empty() { None } else { Some(name) }
}

struct OutputFile {
    name: String,
    media_type: String,
    source: OutputSource,
}

enum OutputSource {
    Path(PathBuf),
    Work,
}

enum OutputData {
    Given(Option<Value>),
    ResultJson,
}

fn stderr_tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim();
    if text.is_empty() {
        return String::new();
    }
    let mut tail: Vec<char> = text.chars().rev().take(500).collect();
    tail.reverse();
    format!(": {}", tail.into_iter().collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::confinement_code;
    use dim_agent_capabilities::host_platform::{ConfinedError, ConfinedStream};

    #[test]
    fn a_confinement_failure_is_the_callers_only_when_a_path_is_invalid() {
        let gone = ConfinedError::InvalidPath {
            path: std::path::PathBuf::from("/input.png"),
            reason: "No such file or directory".into(),
        };
        assert_eq!(confinement_code(&gone), "invalid_input");
        assert_eq!(confinement_code(&ConfinedError::TimedOut), "executor_error");
        let limit = ConfinedError::OutputLimit {
            stream: ConfinedStream::Stdout,
        };
        assert_eq!(confinement_code(&limit), "executor_error");
    }
}

#[cfg(test)]
mod error_tests {
    use super::{ModalityTasksError, RpcError};

    #[test]
    fn every_owner_code_round_trips_through_the_data_face_error() {
        for (code, number) in [
            ("invalid_input", -32602),
            ("invalid_params", -32602),
            ("not_found", -32000),
            ("unavailable", -32000),
            ("modality_unavailable", -32000),
            ("modality_unknown_operation", -32000),
            ("modality_invalid_selection", -32000),
            ("modality_conflict", -32000),
            ("model_unavailable", -32000),
            ("default_unavailable", -32000),
            ("no_default_model", -32000),
            ("provider_error", -32000),
            ("realtime_limit", -32000),
            ("storage_error", -32000),
            ("operation_interrupted", -32000),
            ("service_reloading", -32000),
            ("modality_failed", -32000),
        ] {
            let message = format!("{code} message");
            let face = ModalityTasksError::from(RpcError::app(number, code, message.clone()));
            assert_eq!(face.code(), code, "{code}");
            let back = RpcError::from(face);
            assert_eq!(back.code, number, "{code}");
            assert_eq!(back.message, message, "{code}");
            let data = back.data.expect("the owner's code travels as data");
            assert_eq!(data.app_error, code, "{code}");
            assert!(data.details.is_empty(), "{code}");
            assert!(data.daemon_busy.is_none(), "{code}");
        }
        let unknown =
            ModalityTasksError::from(RpcError::app(-32000, "future_code", "future message"));
        assert_eq!(unknown.code(), "modality_failed");
        assert_eq!(unknown.to_string(), "future message");
    }
}

#[cfg(test)]
mod import_tests {
    use super::*;
    use dim_agent_capabilities::file_storage::{
        FileStoragePlugin, plugin_files::PluginFilesPlugin,
    };
    use dim_agent_runtime::{Names, wait_active};
    use std::sync::atomic::AtomicU64;
    use std::time::Duration;

    struct Home(std::path::PathBuf);
    impl Home {
        fn new() -> Self {
            let path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("target/input-copy-tests")
                .join(uuid::Uuid::new_v4().to_string());
            std::fs::create_dir_all(&path).unwrap();
            Self(path.canonicalize().unwrap())
        }
    }
    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct CountingSource {
        data: Vec<u8>,
        at: usize,
        pulled: Arc<AtomicU64>,
    }
    impl Read for CountingSource {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            let count = buffer.len().min(self.data.len() - self.at);
            buffer[..count].copy_from_slice(&self.data[self.at..self.at + count]);
            self.at += count;
            self.pulled.fetch_add(count as u64, Ordering::SeqCst);
            Ok(count)
        }
    }

    async fn mount(home: &std::path::Path) -> Arc<PluginFiles> {
        let root = Ctx::root().unwrap();
        let storage = root.plugin(FileStoragePlugin::new(vec![home.to_path_buf()]));
        let catalog = dim_agent_capabilities::catalog();
        let names = Names::check(&catalog, &[], None);
        let files = root.plugin(PluginFilesPlugin::new(&names, 0).unwrap());
        let cancel = CancellationToken::new();
        wait_active(&root, &[storage, files], Duration::from_secs(30), &cancel)
            .await
            .unwrap();
        root.get::<PluginFiles>().expect("pluginFiles is mounted")
    }

    async fn prepare(files: &PluginFiles, task_id: &str, input: bool) {
        let name = if input {
            task::input_dir_name(task_id)
        } else {
            task::task_dir(task_id)
        };
        files.create_directory(NameRequest { name }).await.unwrap();
    }

    fn input(name: &str, bytes: u64, source: impl Read + Send + 'static) -> ResolvedInput {
        ResolvedInput {
            name: name.into(),
            media_type: "image/png".into(),
            bytes,
            source: Box::new(source),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_input_copy_stops_at_the_admitted_length() {
        let home = Home::new();
        let files = mount(&home.0).await;
        let admitted = 4096u64;

        prepare(&files, "mt_over", true).await;
        let pulled = Arc::new(AtomicU64::new(0));
        let refused = import_input(
            &files,
            "mt_over",
            input(
                "over.png",
                admitted,
                CountingSource {
                    data: vec![0x5a; admitted as usize + 64 * 1024],
                    at: 0,
                    pulled: pulled.clone(),
                },
            ),
        )
        .await
        .expect_err("a source longer than the admitted length is refused");
        let error = ModalityTasksError::from(refused);
        assert_eq!(error.code(), "invalid_input");
        assert_eq!(error.message(), "Input file changed size during import");
        assert_eq!(
            pulled.load(Ordering::SeqCst),
            admitted + 1,
            "the copy pulls the admitted bytes and one probe byte, no more"
        );
        assert!(
            !home.0.join(task::task_dir("mt_over")).exists(),
            "a refused import removes the task directory"
        );

        prepare(&files, "mt_short", true).await;
        let pulled = Arc::new(AtomicU64::new(0));
        let refused = import_input(
            &files,
            "mt_short",
            input(
                "short.png",
                admitted,
                CountingSource {
                    data: vec![0x6b; admitted as usize - 1],
                    at: 0,
                    pulled: pulled.clone(),
                },
            ),
        )
        .await
        .expect_err("a source shorter than the admitted length is refused");
        let error = ModalityTasksError::from(refused);
        assert_eq!(error.code(), "invalid_input");
        assert_eq!(error.message(), "Input file changed size during import");
        assert_eq!(pulled.load(Ordering::SeqCst), admitted - 1);
        assert!(!home.0.join(task::task_dir("mt_short")).exists());

        prepare(&files, "mt_exact", true).await;
        let data = vec![0x7c; admitted as usize];
        let stored = import_input(
            &files,
            "mt_exact",
            input("exact.png", admitted, std::io::Cursor::new(data.clone())),
        )
        .await
        .expect("exactly the admitted length is accepted");
        assert_eq!(stored.bytes, admitted);
        assert_eq!(stored.sha256, task::sha256(&data));
        assert_eq!(
            std::fs::read(home.0.join(task::input_name("mt_exact", "exact.png"))).unwrap(),
            data
        );
        assert!(home.0.join(task::task_dir("mt_exact")).exists());

        prepare(&files, "mt_decode", true).await;
        let refused = import_input(
            &files,
            "mt_decode",
            input(
                "bad.png",
                3,
                DecoderReader::new(std::io::Cursor::new(b"AAA!".to_vec()), &STANDARD),
            ),
        )
        .await
        .expect_err("invalid base64 is refused");
        let error = ModalityTasksError::from(refused);
        assert_eq!(error.code(), "invalid_input");
        assert_eq!(error.message(), "bad.png is not valid base64");
        assert!(!home.0.join(task::task_dir("mt_decode")).exists());

        prepare(&files, "mt_store", false).await;
        let refused = import_input(
            &files,
            "mt_store",
            input("store.png", 4, std::io::Cursor::new(vec![1u8; 4])),
        )
        .await
        .expect_err("a missing input directory is a storage failure");
        assert_eq!(ModalityTasksError::from(refused).code(), "storage_error");
        assert!(!home.0.join(task::task_dir("mt_store")).exists());
    }
}
