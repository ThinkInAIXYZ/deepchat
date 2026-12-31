use crate::adapter::AdapterProgress;
use dim_agent_capabilities::file_storage::Bytes;
use dim_agent_capabilities::file_storage::plugin_files::{
    NameRequest, PAGE_BYTES, PluginFileError, PluginFiles, Read as PluginRead, WithLock,
    WithLockChange,
};
use dim_agent_types::ModelId;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use std::io::{self, Read};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub const FORMAT_VERSION: u32 = 1;
pub const SESSION_FORMAT_VERSION: u32 = 2;
pub const TASKS_DIR: &str = "modality/tasks";
pub const OCR_CACHE_DIR: &str = "modality/ocr/cache";

pub fn record_name(task_id: &str) -> String {
    format!("{}/{task_id}/task.json", TASKS_DIR)
}
pub fn task_dir(task_id: &str) -> String {
    format!("{}/{task_id}", TASKS_DIR)
}
pub fn input_name(task_id: &str, name: &str) -> String {
    format!("{}/input/{name}", task_dir(task_id))
}
pub fn input_dir_name(task_id: &str) -> String {
    format!("{}/input", task_dir(task_id))
}
pub fn result_name(task_id: &str, name: &str) -> String {
    format!("{}/result/{name}", task_dir(task_id))
}
pub fn result_dir_name(task_id: &str) -> String {
    format!("{}/result", task_dir(task_id))
}
pub fn work_name(task_id: &str) -> String {
    format!("{}/work", task_dir(task_id))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    Interrupted,
}
impl TaskState {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Succeeded | Self::Failed | Self::Cancelled | Self::Interrupted
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HostTarget {
    pub provider_id: String,
    pub model_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Executor {
    Provider {
        provider: ModelId,
        adapter: String,
    },
    Host {
        node: Option<String>,
        target: HostTarget,
        #[serde(default)]
        confined: Option<bool>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputFile {
    pub name: String,
    pub media_type: String,
    pub bytes: u64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_path: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResultFile {
    pub name: String,
    pub media_type: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskResult {
    pub files: Vec<ResultFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskError {
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskRecord {
    pub version: u32,
    pub task_id: String,
    pub client_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub revision: u64,
    pub category: String,
    pub operation: String,
    pub executor: Executor,
    pub params: Value,
    pub state: TaskState,
    pub remote_handle: Option<String>,
    pub progress: Option<AdapterProgress>,
    pub result: Option<TaskResult>,
    pub error: Option<TaskError>,
    pub remote_cancel: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub finished_at: Option<String>,
}

#[derive(Debug)]
pub enum StoreError {
    Files(PluginFileError),
    Invalid(String),
}
impl From<PluginFileError> for StoreError {
    fn from(error: PluginFileError) -> Self {
        Self::Files(error)
    }
}
impl std::fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Files(error) => write!(formatter, "{error}"),
            Self::Invalid(detail) => write!(formatter, "invalid task record: {detail}"),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Expect {
    Revision(u64),
    Queued(u64),
    NonTerminal(u64),
}

#[derive(Debug)]
pub enum Write {
    Written(TaskRecord),
    Discarded(Option<TaskRecord>),
}

fn parse(text: &str) -> Result<TaskRecord, String> {
    let record: TaskRecord = serde_json::from_str(text).map_err(|error| error.to_string())?;
    match record.version {
        FORMAT_VERSION if record.session_id.is_some() => {
            Err("format 1 task record carries a session id".into())
        }
        SESSION_FORMAT_VERSION if record.session_id.is_none() => {
            Err("format 2 task record carries no session id".into())
        }
        FORMAT_VERSION | SESSION_FORMAT_VERSION => Ok(record),
        version => Err(format!("unsupported task record format {version}")),
    }
}

pub async fn load(
    files: &PluginFiles,
    cancel: &CancellationToken,
    task_id: &str,
) -> Result<Option<TaskRecord>, StoreError> {
    let value = PluginFiles::with_lock_with_cancel(
        files,
        cancel,
        WithLock {
            name: record_name(task_id),
        },
        |text| {
            Box::pin(async move {
                let record = match text.as_deref().map(parse).transpose() {
                    Ok(record) => record,
                    Err(error) => {
                        return Err(PluginFileError::Rejected {
                            reason: "modality".into(),
                            message: error,
                        });
                    }
                };
                Ok(Some(WithLockChange {
                    text: None,
                    value: record
                        .map(|record| serde_json::to_value(record).unwrap_or_default())
                        .unwrap_or_default(),
                }))
            })
        },
    )
    .await?;
    match value {
        Value::Null => Ok(None),
        value => serde_json::from_value(value)
            .map(Some)
            .map_err(|error| StoreError::Invalid(error.to_string())),
    }
}

pub async fn create(
    files: &PluginFiles,
    cancel: &CancellationToken,
    record: TaskRecord,
) -> Result<TaskRecord, StoreError> {
    match write(files, cancel, record, Expect::Revision(0)).await? {
        Write::Written(record) => Ok(record),
        Write::Discarded(_) => Err(StoreError::Invalid("task id already exists".into())),
    }
}

pub async fn write(
    files: &PluginFiles,
    cancel: &CancellationToken,
    record: TaskRecord,
    expect: Expect,
) -> Result<Write, StoreError> {
    let name = record_name(&record.task_id);
    let record = Arc::new(Mutex::new(Some(record)));
    let value = PluginFiles::with_lock_with_cancel(
        files,
        cancel,
        WithLock { name },
            move |text| {
                let mut record = record
                    .lock()
                    .unwrap()
                    .take()
                    .expect("one task record write");
                Box::pin(async move {
                    let current = match text.as_deref() {
                        Some(text) => match parse(text) {
                            Ok(current) => Some(current),
                            Err(error) => {
                                return Err(PluginFileError::Rejected {
                                    reason: "modality".into(),
                                    message: error,
                                });
                            }
                        },
                        None => None,
                    };
                    let (expected, accepted) = match expect {
                        Expect::Revision(expected) => {
                            let accepted = match &current {
                                Some(current) => current.revision == expected,
                                None => expected == 0,
                            };
                            (expected, accepted)
                        }
                        Expect::Queued(expected) => {
                            let accepted = current.as_ref().is_some_and(|current| {
                                current.revision == expected && current.state == TaskState::Queued
                            });
                            (expected, accepted)
                        }
                        Expect::NonTerminal(expected) => {
                            let accepted = current.as_ref().is_some_and(|current| {
                                current.revision == expected && !current.state.is_terminal()
                            });
                            (expected, accepted)
                        }
                    };
                    if !accepted {
                        return Ok(Some(WithLockChange {
                            text: None,
                            value: serde_json::json!({
                                "discarded": current.as_ref().map(|current| serde_json::to_value(current).unwrap_or_default()),
                            }),
                        }));
                    }
                    record.revision = expected + 1;
                    match serde_json::to_string(&record) {
                        Ok(text) => Ok(Some(WithLockChange {
                            text: Some(text),
                            value: serde_json::json!({
                                "written": serde_json::to_value(&record).unwrap_or_default(),
                            }),
                        })),
                        Err(error) => Err(PluginFileError::Rejected {
                            reason: "modality".into(),
                            message: error.to_string(),
                        }),
                    }
                })
            },
        )
        .await?;
    if let Some(written) = value.get("written") {
        return serde_json::from_value(written.clone())
            .map(Write::Written)
            .map_err(|error| StoreError::Invalid(error.to_string()));
    }
    let discarded = value.get("discarded").cloned().unwrap_or(Value::Null);
    match discarded {
        Value::Null => Ok(Write::Discarded(None)),
        value => serde_json::from_value(value)
            .map(|current| Write::Discarded(Some(current)))
            .map_err(|error| StoreError::Invalid(error.to_string())),
    }
}

#[derive(Debug)]
pub enum InputWriteError {
    Decode,
    Length,
    Store(StoreError),
}

#[derive(Clone, Copy)]
enum SourceFailure {
    Decode,
    Length,
}

fn source_error(error: io::Error, failed: &Mutex<Option<SourceFailure>>) -> PluginFileError {
    match error.kind() {
        io::ErrorKind::InvalidData => {
            *failed.lock().unwrap() = Some(SourceFailure::Decode);
            PluginFileError::InvalidData
        }
        io::ErrorKind::UnexpectedEof => {
            *failed.lock().unwrap() = Some(SourceFailure::Length);
            PluginFileError::Io("the input is shorter than its admitted length".into())
        }
        _ => PluginFileError::Io(error.to_string()),
    }
}

pub async fn write_input(
    files: &PluginFiles,
    cancel: &CancellationToken,
    task_id: &str,
    name: &str,
    admitted: u64,
    source: impl Read + Send + 'static,
) -> Result<(u64, String), InputWriteError> {
    let digest = Digest::default();
    let source = Arc::new(Mutex::new(source));
    let counted = digest.clone();
    let failed = Arc::new(Mutex::new(None::<SourceFailure>));
    let source_failed = failed.clone();
    let result = PluginFiles::write_with_cancel(
        files,
        cancel,
        NameRequest {
            name: input_name(task_id, name),
        },
        move || {
            let source = source.clone();
            let digest = counted.clone();
            let failed = source_failed.clone();
            Box::pin(async move {
                let remaining = admitted.saturating_sub(digest.bytes());
                if remaining == 0 {
                    let mut probe = [0u8; 1];
                    let count = source
                        .lock()
                        .unwrap()
                        .read(&mut probe)
                        .map_err(|error| source_error(error, &failed))?;
                    if count == 0 {
                        return Ok(None);
                    }
                    *failed.lock().unwrap() = Some(SourceFailure::Length);
                    return Err(PluginFileError::Io(
                        "the input is longer than its admitted length".into(),
                    ));
                }
                let mut buffer = vec![0; remaining.min(64 * 1024) as usize];
                source
                    .lock()
                    .unwrap()
                    .read_exact(&mut buffer)
                    .map_err(|error| source_error(error, &failed))?;
                digest.update(&buffer);
                Ok(Some(Bytes::new(buffer)))
            })
        },
    )
    .await;
    match result {
        Ok(()) => Ok((digest.bytes(), digest.sha256())),
        Err(error) => match *failed.lock().unwrap() {
            Some(SourceFailure::Decode) => Err(InputWriteError::Decode),
            Some(SourceFailure::Length) => Err(InputWriteError::Length),
            None => Err(InputWriteError::Store(error.into())),
        },
    }
}

#[derive(Clone, Default)]
pub struct Digest {
    state: Arc<Mutex<DigestState>>,
}
#[derive(Default)]
struct DigestState {
    hasher: Sha256,
    bytes: u64,
}
impl Digest {
    pub fn update(&self, bytes: &[u8]) {
        let mut state = self.state.lock().unwrap();
        state.hasher.update(bytes);
        state.bytes += bytes.len() as u64;
    }
    pub fn bytes(&self) -> u64 {
        self.state.lock().unwrap().bytes
    }
    pub fn sha256(&self) -> String {
        hex(&self.state.lock().unwrap().hasher.clone().finalize())
    }
    pub fn reader<R: Read>(&self, source: R) -> DigestReader<R> {
        DigestReader {
            source,
            digest: self.clone(),
        }
    }
}
pub struct DigestReader<R> {
    source: R,
    digest: Digest,
}
impl<R: Read> Read for DigestReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.source.read(buffer)?;
        let mut state = self.digest.state.lock().unwrap();
        state.hasher.update(&buffer[..count]);
        state.bytes += count as u64;
        Ok(count)
    }
}
pub fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(text, "{byte:02x}");
    }
    text
}
pub fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

pub async fn write_result(
    files: &PluginFiles,
    cancel: &CancellationToken,
    task_id: &str,
    name: &str,
    source: impl Read + Send + 'static,
) -> Result<(u64, String), StoreError> {
    let digest = Digest::default();
    let source = Arc::new(Mutex::new(source));
    let counted = digest.clone();
    PluginFiles::write_with_cancel(
        files,
        cancel,
        NameRequest {
            name: result_name(task_id, name),
        },
        move || {
            let source = source.clone();
            let digest = counted.clone();
            Box::pin(async move {
                let mut buffer = vec![0; 64 * 1024];
                let count = source
                    .lock()
                    .unwrap()
                    .read(&mut buffer)
                    .map_err(|error| PluginFileError::Io(error.to_string()))?;
                if count == 0 {
                    return Ok(None);
                }
                digest.update(&buffer[..count]);
                Ok(Some(Bytes::new(&buffer[..count])))
            })
        },
    )
    .await?;
    Ok((digest.bytes(), digest.sha256()))
}

pub struct StagedResult {
    pub staging: String,
    pub bytes: u64,
    pub sha256: String,
}

pub async fn stage_result_from(
    files: &Arc<PluginFiles>,
    cancel: &CancellationToken,
    task_id: &str,
    source_name: &str,
    max_bytes: Option<u64>,
) -> Result<StagedResult, StoreError> {
    let staging = format!("{}/.stage-{}", result_dir_name(task_id), Uuid::new_v4());
    let digest = Digest::default();
    let counted = digest.clone();
    let files_ref = files.clone();
    let source_name = source_name.to_owned();
    let offset = Arc::new(Mutex::new(0u64));
    let expected = Arc::new(Mutex::new(None::<u64>));
    let page = offset.clone();
    let wanted = expected.clone();
    PluginFiles::write_with_cancel(
        files,
        cancel,
        NameRequest {
            name: staging.clone(),
        },
        move || {
            let source_name = source_name.clone();
            let page = page.clone();
            let wanted = wanted.clone();
            let digest = counted.clone();
            let files_ref = files_ref.clone();
            Box::pin(async move {
                let at = *page.lock().unwrap();
                let reply = files_ref
                    .read(PluginRead {
                        name: source_name.clone(),
                        offset: at,
                        length: PAGE_BYTES,
                    })
                    .await?;
                let mut wanted = wanted.lock().unwrap();
                let size = *wanted.get_or_insert(reply.size);
                if reply.size != size {
                    return Err(PluginFileError::Io(
                        "the result source changed size while it was read".into(),
                    ));
                }
                let Some(data) = reply.data else {
                    if at < size {
                        return Err(PluginFileError::Io(
                            "the result source shrank while it was read".into(),
                        ));
                    }
                    return Ok(None);
                };
                let bytes = data
                    .decode()
                    .map_err(|error| PluginFileError::Io(error.to_string()))?;
                if bytes.is_empty() {
                    if at < size {
                        return Err(PluginFileError::Io(
                            "the result source shrank while it was read".into(),
                        ));
                    }
                    return Ok(None);
                }
                *page.lock().unwrap() = at + bytes.len() as u64;
                digest.update(&bytes);
                if max_bytes.is_some_and(|max| at.saturating_add(bytes.len() as u64) > max) {
                    return Err(PluginFileError::Io(
                        "the result exceeds the remaining artifact budget".into(),
                    ));
                }
                Ok(Some(Bytes::new(&bytes)))
            })
        },
    )
    .await?;
    Ok(StagedResult {
        staging,
        bytes: digest.bytes(),
        sha256: digest.sha256(),
    })
}

pub async fn commit_staged_result(
    files: &Arc<PluginFiles>,
    cancel: &CancellationToken,
    task_id: &str,
    name: &str,
    staged: &StagedResult,
) -> Result<(), StoreError> {
    let final_name = result_name(task_id, name);
    let digest = Digest::default();
    let counted = digest.clone();
    let files_ref = files.clone();
    let staging = staged.staging.clone();
    let offset = Arc::new(Mutex::new(0u64));
    let page = offset.clone();
    PluginFiles::write_with_cancel(
        files,
        cancel,
        NameRequest {
            name: final_name.clone(),
        },
        move || {
            let staging = staging.clone();
            let page = page.clone();
            let digest = counted.clone();
            let files_ref = files_ref.clone();
            Box::pin(async move {
                let at = *page.lock().unwrap();
                let reply = files_ref
                    .read(PluginRead {
                        name: staging,
                        offset: at,
                        length: PAGE_BYTES,
                    })
                    .await?;
                let Some(data) = reply.data else {
                    return Ok(None);
                };
                let bytes = data
                    .decode()
                    .map_err(|error| PluginFileError::Io(error.to_string()))?;
                if bytes.is_empty() {
                    return Ok(None);
                }
                *page.lock().unwrap() = at + bytes.len() as u64;
                digest.update(&bytes);
                Ok(Some(Bytes::new(&bytes)))
            })
        },
    )
    .await?;
    let bytes = digest.bytes();
    let sha256 = digest.sha256();
    let _ = PluginFiles::remove_with_cancel(
        files,
        cancel,
        NameRequest {
            name: staged.staging.clone(),
        },
    )
    .await;
    if bytes != staged.bytes || sha256 != staged.sha256 {
        let _ =
            PluginFiles::remove_with_cancel(files, cancel, NameRequest { name: final_name }).await;
        return Err(StoreError::Invalid(
            "the staged result changed while it was committed".into(),
        ));
    }
    Ok(())
}

pub async fn discard_staged_result(
    files: &PluginFiles,
    cancel: &CancellationToken,
    staged: &StagedResult,
) {
    let _ = PluginFiles::remove_with_cancel(
        files,
        cancel,
        NameRequest {
            name: staged.staging.clone(),
        },
    )
    .await;
}

pub async fn remove_result(
    files: &PluginFiles,
    cancel: &CancellationToken,
    task_id: &str,
    name: &str,
) -> Result<(), StoreError> {
    PluginFiles::remove_with_cancel(
        files,
        cancel,
        NameRequest {
            name: result_name(task_id, name),
        },
    )
    .await?;
    Ok(())
}

pub async fn remove_work(
    files: &PluginFiles,
    cancel: &CancellationToken,
    task_id: &str,
) -> Result<(), StoreError> {
    PluginFiles::remove_with_cancel(
        files,
        cancel,
        NameRequest {
            name: work_name(task_id),
        },
    )
    .await?;
    Ok(())
}

pub async fn remove_task(
    files: &PluginFiles,
    cancel: &CancellationToken,
    task_id: &str,
) -> Result<(), StoreError> {
    PluginFiles::remove_with_cancel(
        files,
        cancel,
        NameRequest {
            name: task_dir(task_id),
        },
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminal_state_is_final() {
        for terminal in [
            TaskState::Succeeded,
            TaskState::Failed,
            TaskState::Cancelled,
            TaskState::Interrupted,
        ] {
            assert!(terminal.is_terminal());
        }
        assert!(!TaskState::Queued.is_terminal());
        assert!(!TaskState::Running.is_terminal());
    }

    #[test]
    fn hex_and_sha256_agree_with_the_known_digest() {
        assert_eq!(
            sha256(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(sha256(b"abc")[..8], *"ba7816bf");
        assert_eq!(hex(&[0, 15, 255]), "000fff");
    }

    #[test]
    fn a_digest_reader_counts_and_hashes_what_it_yields() {
        let digest = Digest::default();
        let mut reader = digest.reader(io::Cursor::new(b"abc".to_vec()));
        let mut out = Vec::new();
        reader.read_to_end(&mut out).unwrap();
        assert_eq!(out, b"abc");
        assert_eq!(digest.bytes(), 3);
        assert_eq!(digest.sha256(), sha256(b"abc"));
    }

    #[test]
    fn names_live_under_the_task_directory() {
        assert_eq!(record_name("mt_1"), "modality/tasks/mt_1/task.json");
        assert_eq!(
            input_name("mt_1", "a.png"),
            "modality/tasks/mt_1/input/a.png"
        );
        assert_eq!(
            result_name("mt_1", "a.png"),
            "modality/tasks/mt_1/result/a.png"
        );
        assert_eq!(work_name("mt_1"), "modality/tasks/mt_1/work");
    }
}
