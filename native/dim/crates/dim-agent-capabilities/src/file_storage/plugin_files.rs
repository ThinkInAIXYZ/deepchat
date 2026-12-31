use super::{
    Bytes, EntryKind, FileError, FileStorage, PathRequest, Permissions, ReadRequest, RemoveTarget,
    RootRef, StoredFormat, UpdateRequest, WriteRequest,
};
use dim_agent_runtime::Names;
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    future::Future,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

const FORMAT_VERSION: u32 = 1;

pub const MAX_WHOLE_FILE_BYTES: usize = 8 * 1024 * 1024;
pub const PAGE_BYTES: u64 = 64 * 1024;
pub const MAX_TEXT_RECORD_BYTES: usize = 16 * 1024 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct StoredFile {
    version: u32,
    text: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WithLockChange {
    pub text: Option<String>,
    pub value: Value,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WithLock {
    pub name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Read {
    pub name: String,
    pub offset: u64,
    pub length: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NameRequest {
    pub name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListRequest {
    pub prefix: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WriteRequestBytes {
    pub name: String,
    pub bytes: Bytes,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadReply {
    pub data: Option<Bytes>,
    pub size: u64,
    pub eof: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginFileEntry {
    pub name: String,
    pub kind: EntryKind,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize)]
#[serde(tag = "code", content = "message", rename_all = "snake_case")]
pub enum PluginFileError {
    #[error("the file store is closed")]
    Closed,
    #[error("the file operation was cancelled")]
    Cancelled,
    #[error("the file path is outside the authorized root")]
    InvalidPath,
    #[error("the stored file cannot be used by this operation; it is left unchanged")]
    InvalidData,
    #[error("{0}")]
    RawFileNotVersionedText(String),
    #[error("{0}")]
    VersionedTextNotRaw(String),
    #[error("{message}")]
    Rejected { reason: String, message: String },
    #[error("the file changed, but its durability could not be confirmed: {0}")]
    Unsynced(String),
    #[error("file operation failed: {0}")]
    Io(String),
}

impl From<rutis::host::CallError> for PluginFileError {
    fn from(error: rutis::host::CallError) -> Self {
        let reason = error
            .raw()
            .and_then(|raw| raw.downcast_ref::<rutis_bridge::session::Error>())
            .and_then(|thrown| thrown.code())
            .unwrap_or("Error")
            .to_owned();
        Self::Rejected {
            reason,
            message: error.message().to_owned(),
        }
    }
}

fn to_file_error(error: PluginFileError) -> FileError {
    match error {
        PluginFileError::Rejected { reason, message } => FileError::Rejected { reason, message },
        other => FileError::rejected("plugin_files", other.to_string()),
    }
}

fn file_error(error: FileError) -> PluginFileError {
    match error {
        FileError::Closed { .. } => PluginFileError::Closed,
        FileError::Cancelled { .. } => PluginFileError::Cancelled,
        FileError::Invalid { .. } => PluginFileError::InvalidPath,
        FileError::MissingParent { message } => PluginFileError::Io(message),
        FileError::TooLarge { .. } => PluginFileError::InvalidData,
        FileError::Rejected { reason, .. } if reason == "invalid_data" => {
            PluginFileError::InvalidData
        }
        FileError::Rejected { reason, message } if reason == "raw_file_not_versioned_text" => {
            PluginFileError::RawFileNotVersionedText(message)
        }
        FileError::Rejected { reason, message } if reason == "versioned_text_not_raw" => {
            PluginFileError::VersionedTextNotRaw(message)
        }
        FileError::Rejected { reason, message } => PluginFileError::Rejected { reason, message },
        FileError::Unsynced { message } => PluginFileError::Unsynced(message),
        FileError::Io { message } => PluginFileError::Io(message),
    }
}

fn join_name(prefix: &Path, leaf: &str) -> String {
    let mut name = prefix
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_str()?),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/");
    if !name.is_empty() {
        name.push('/');
    }
    name.push_str(leaf);
    name
}

fn relative(name: &str) -> Result<PathBuf, PluginFileError> {
    if name.is_empty() {
        return Err(PluginFileError::InvalidPath);
    }
    let mut relative = PathBuf::new();
    for component in Path::new(name).components() {
        let Component::Normal(part) = component else {
            return Err(PluginFileError::InvalidPath);
        };
        relative.push(part);
    }
    Ok(relative)
}

fn encode_text(text: String) -> Vec<u8> {
    serde_json::to_vec(&StoredFile {
        version: FORMAT_VERSION,
        text,
    })
    .expect("text records contain only serializable fields")
}

fn raw_file_not_versioned_text_message(name: &str) -> String {
    format!(
        "\"{name}\" stores raw bytes written by pluginFiles.write; read with pluginFiles.readBytes or use a separate filename for pluginFiles.withLock"
    )
}

fn versioned_text_not_raw_message(name: &str) -> String {
    format!(
        "\"{name}\" stores versioned text written by pluginFiles.withLock; read or update with pluginFiles.withLock or use a separate filename for raw bytes"
    )
}

fn decode_versioned_text(
    name: &str,
    bytes: &[u8],
    format: Option<StoredFormat>,
) -> Result<String, PluginFileError> {
    match format {
        Some(StoredFormat::Raw) => Err(PluginFileError::RawFileNotVersionedText(
            raw_file_not_versioned_text_message(name),
        )),
        Some(StoredFormat::VersionedText) => match serde_json::from_slice::<StoredFile>(bytes) {
            Ok(StoredFile {
                version: FORMAT_VERSION,
                text,
            }) => Ok(text),
            _ => Err(PluginFileError::InvalidData),
        },
        None => match serde_json::from_slice::<StoredFile>(bytes) {
            Ok(StoredFile {
                version: FORMAT_VERSION,
                text,
            }) => Ok(text),
            Ok(StoredFile { .. }) => Err(PluginFileError::InvalidData),
            Err(_) => Err(PluginFileError::RawFileNotVersionedText(
                raw_file_not_versioned_text_message(name),
            )),
        },
    }
}

fn is_versioned_text_envelope(bytes: &[u8]) -> bool {
    matches!(
        serde_json::from_slice::<StoredFile>(bytes),
        Ok(StoredFile {
            version: FORMAT_VERSION,
            ..
        })
    )
}

fn ensure_raw_destination(
    name: &str,
    exists: bool,
    format: Option<StoredFormat>,
    legacy_bytes: Option<&[u8]>,
) -> Result<(), FileError> {
    if !exists {
        return Ok(());
    }
    if format == Some(StoredFormat::VersionedText)
        || (format.is_none() && legacy_bytes.is_some_and(is_versioned_text_envelope))
    {
        return Err(FileError::rejected(
            "versioned_text_not_raw",
            versioned_text_not_raw_message(name),
        ));
    }
    Ok(())
}

struct Files {
    storage: Arc<FileStorage>,
    root: usize,
    admission: Mutex<()>,
    stopping: CancellationToken,
    tasks: TaskTracker,
}

pub struct PluginFiles(Arc<Files>);

impl PluginFiles {
    pub fn new(storage: Arc<FileStorage>, root: usize) -> Self {
        Self(Arc::new(Files {
            storage,
            root,
            admission: Mutex::new(()),
            stopping: CancellationToken::new(),
            tasks: TaskTracker::new(),
        }))
    }

    fn admittance(
        &self,
    ) -> Result<tokio_util::task::task_tracker::TaskTrackerToken, PluginFileError> {
        let _admission = self.0.admission.lock().unwrap();
        if self.0.stopping.is_cancelled() {
            return Err(PluginFileError::Closed);
        }
        Ok(self.0.tasks.token())
    }

    async fn base(&self) -> Result<PathBuf, PluginFileError> {
        let reply = self
            .0
            .storage
            .root_path(RootRef { root: self.0.root })
            .await
            .map_err(file_error)?;
        Ok(PathBuf::from(reply.path))
    }

    async fn path(&self, name: &str) -> Result<String, PluginFileError> {
        Ok(self
            .base()
            .await?
            .join(relative(name)?)
            .to_string_lossy()
            .into_owned())
    }

    async fn run<T, F, Fut>(&self, operation: F) -> Result<T, PluginFileError>
    where
        T: Send + 'static,
        F: FnOnce(Arc<Files>) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T, PluginFileError>> + Send,
    {
        let owner = self.admittance()?;
        let files = self.0.clone();
        let task = self.0.tasks.spawn(async move {
            let _owner = owner;
            operation(files).await
        });
        task.await
            .unwrap_or_else(|error| Err(PluginFileError::Io(error.to_string())))
    }

    pub async fn with_lock_with_cancel<F>(
        plugin_files: &Self,
        cancel: &CancellationToken,
        request: WithLock,
        change: F,
    ) -> Result<Value, PluginFileError>
    where
        F: Fn(
                Option<String>,
            ) -> BoxFuture<'static, Result<Option<WithLockChange>, PluginFileError>>
            + Send
            + 'static,
    {
        let name = request.name;
        let path = plugin_files.path(&name).await?;
        let cancel = cancel.clone();
        plugin_files
            .run(move |files| async move {
                let value = Arc::new(Mutex::new(Value::Null));
                let slot = value.clone();
                let change = Arc::new(Mutex::new(Some(change)));
                FileStorage::update_versioned_with_cancel(
                    &files.storage,
                    &cancel,
                    UpdateRequest { path },
                    move |current| {
                        let change = change.lock().unwrap().take().expect("one withLock change");
                        let slot = slot.clone();
                        let name = name.clone();
                        Box::pin(async move {
                            let text = match current {
                                None => None,
                                Some((data, format)) => {
                                    let bytes = data.decode().map_err(|error| {
                                        FileError::rejected("invalid_data", error.to_string())
                                    })?;
                                    Some(decode_versioned_text(&name, &bytes, format).map_err(
                                        |error| match error {
                                            PluginFileError::RawFileNotVersionedText(message) => {
                                                FileError::rejected(
                                                    "raw_file_not_versioned_text",
                                                    message,
                                                )
                                            }
                                            _ => FileError::rejected(
                                                "invalid_data",
                                                "not a version 1 text record",
                                            ),
                                        },
                                    )?)
                                }
                            };
                            let Some(mut next) = change(text).await.map_err(to_file_error)? else {
                                return Ok(None);
                            };
                            if next
                                .text
                                .as_ref()
                                .is_some_and(|text| text.len() > MAX_TEXT_RECORD_BYTES)
                            {
                                return Err(FileError::TooLarge {
                                    message: "the text record exceeds 16 MiB".into(),
                                });
                            }
                            *slot.lock().unwrap() = next.value;
                            Ok(next.text.take().map(|text| Bytes::new(encode_text(text))))
                        })
                    },
                )
                .await
                .map_err(file_error)?;
                let value = value.lock().unwrap().clone();
                Ok(value)
            })
            .await
    }

    pub async fn replace_bytes_with_cancel(
        plugin_files: &Self,
        cancel: &CancellationToken,
        request: WriteRequestBytes,
    ) -> Result<(), PluginFileError> {
        let name = request.name;
        let path = plugin_files.path(&name).await?;
        let bytes = request
            .bytes
            .decode()
            .map_err(|_| PluginFileError::InvalidData)?;
        if bytes.len() > MAX_WHOLE_FILE_BYTES {
            return Err(PluginFileError::InvalidData);
        }
        let cancel = cancel.clone();
        plugin_files
            .run(move |files| async move {
                let bytes = Arc::new(Mutex::new(Some(bytes)));
                FileStorage::write_raw_checked_with_cancel(
                    &files.storage,
                    &cancel,
                    WriteRequest {
                        path,
                        permissions: Permissions::Private,
                    },
                    move |exists, format, legacy_bytes| {
                        ensure_raw_destination(&name, exists, format, legacy_bytes)
                    },
                    move || {
                        let bytes = Arc::new(bytes.clone());
                        Box::pin(async move { Ok(bytes.lock().unwrap().take().map(Bytes::new)) })
                    },
                )
                .await
                .map_err(file_error)?;
                Ok(())
            })
            .await
    }

    pub async fn write_with_cancel<F>(
        plugin_files: &Self,
        cancel: &CancellationToken,
        request: NameRequest,
        source: F,
    ) -> Result<(), PluginFileError>
    where
        F: Fn() -> BoxFuture<'static, Result<Option<Bytes>, PluginFileError>> + Send + 'static,
    {
        let name = request.name;
        let path = plugin_files.path(&name).await?;
        let cancel = cancel.clone();
        plugin_files
            .run(move |files| async move {
                let source = source;
                FileStorage::write_raw_checked_with_cancel(
                    &files.storage,
                    &cancel,
                    WriteRequest {
                        path,
                        permissions: Permissions::Private,
                    },
                    move |exists, format, legacy_bytes| {
                        ensure_raw_destination(&name, exists, format, legacy_bytes)
                    },
                    move || {
                        let source = source();
                        Box::pin(async move { source.await.map_err(to_file_error) })
                    },
                )
                .await
                .map_err(file_error)?;
                Ok(())
            })
            .await
    }

    pub async fn remove_with_cancel(
        plugin_files: &Self,
        cancel: &CancellationToken,
        request: NameRequest,
    ) -> Result<(), PluginFileError> {
        let path = plugin_files.path(&request.name).await?;
        let cancel = cancel.clone();
        plugin_files
            .run(move |files| async move {
                FileStorage::remove_with_cancel(
                    &files.storage,
                    &cancel,
                    RemoveTarget::Path { path },
                )
                .await
                .map_err(file_error)?;
                Ok(())
            })
            .await
    }
}

pub async fn quiesce(plugin_files: &PluginFiles) {
    {
        let _admission = plugin_files.0.admission.lock().unwrap();
        plugin_files.0.stopping.cancel();
        plugin_files.0.tasks.close();
    }
    plugin_files.0.tasks.wait().await;
}

#[rutis::service(name = "pluginFiles")]
impl PluginFiles {
    pub async fn with_lock<F>(
        &self,
        caller: &Ctx,
        request: WithLock,
        change: F,
    ) -> Result<Value, PluginFileError>
    where
        F: Fn(
                Option<String>,
            ) -> BoxFuture<'static, Result<Option<WithLockChange>, PluginFileError>>
            + Send
            + 'static,
    {
        Self::with_lock_with_cancel(self, &caller.cancellation_token(), request, change).await
    }

    pub async fn read(&self, request: Read) -> Result<ReadReply, PluginFileError> {
        if request.length == 0 || request.length > PAGE_BYTES {
            return Err(PluginFileError::InvalidData);
        }
        let name = request.name;
        let path = self.path(&name).await?;
        self.run(move |files| async move {
            let (reply, format) = files
                .storage
                .read_with_format(ReadRequest {
                    path,
                    offset: Some(request.offset),
                    length: Some(request.length),
                })
                .await
                .map_err(file_error)?;
            if reply.data.is_some() && format == Some(StoredFormat::VersionedText) {
                return Err(PluginFileError::VersionedTextNotRaw(
                    versioned_text_not_raw_message(&name),
                ));
            }
            Ok(ReadReply {
                data: reply.data,
                size: reply.size,
                eof: reply.eof,
            })
        })
        .await
    }

    pub async fn read_bytes(&self, request: NameRequest) -> Result<Option<Bytes>, PluginFileError> {
        let name = request.name;
        let path = self.path(&name).await?;
        self.run(move |files| async move {
            let (reply, format) = files
                .storage
                .read_with_format(ReadRequest {
                    path,
                    offset: None,
                    length: None,
                })
                .await
                .map_err(file_error)?;
            if reply.data.is_some() && format == Some(StoredFormat::VersionedText) {
                return Err(PluginFileError::VersionedTextNotRaw(
                    versioned_text_not_raw_message(&name),
                ));
            }
            Ok(reply.data)
        })
        .await
    }

    pub async fn replace_bytes(
        &self,
        caller: &Ctx,
        request: WriteRequestBytes,
    ) -> Result<(), PluginFileError> {
        Self::replace_bytes_with_cancel(self, &caller.cancellation_token(), request).await
    }

    pub async fn write<F>(
        &self,
        caller: &Ctx,
        request: NameRequest,
        source: F,
    ) -> Result<(), PluginFileError>
    where
        F: Fn() -> BoxFuture<'static, Result<Option<Bytes>, PluginFileError>> + Send + 'static,
    {
        Self::write_with_cancel(self, &caller.cancellation_token(), request, source).await
    }

    pub async fn create_directory(&self, request: NameRequest) -> Result<String, PluginFileError> {
        let path = self.path(&request.name).await?;
        self.run(move |files| async move {
            files
                .storage
                .create_directory(PathRequest { path: path.clone() })
                .await
                .map_err(file_error)?;
            Ok(path)
        })
        .await
    }

    pub async fn list(
        &self,
        request: ListRequest,
    ) -> Result<Vec<PluginFileEntry>, PluginFileError> {
        let path = self.path(&request.prefix).await?;
        let prefix = request.prefix;
        self.run(move |files| async move {
            let listing = files
                .storage
                .list(PathRequest { path })
                .await
                .map_err(file_error)?;
            Ok(listing
                .entries
                .into_iter()
                .filter_map(|entry| {
                    Some(PluginFileEntry {
                        name: join_name(Path::new(&prefix), entry.name.to_str()?),
                        kind: entry.kind,
                    })
                })
                .collect())
        })
        .await
    }

    pub async fn remove(&self, caller: &Ctx, request: NameRequest) -> Result<(), PluginFileError> {
        Self::remove_with_cancel(self, &caller.cancellation_token(), request).await
    }
}

#[derive(Clone)]
pub struct PluginFilesPlugin {
    root: usize,
    storage: Key<FileStorage>,
}

impl PluginFilesPlugin {
    pub fn new(names: &Names<'_>, root: usize) -> rutis::Result<Self> {
        Ok(Self {
            root,
            storage: names.key()?,
        })
    }
}

impl DynPlugin for PluginFilesPlugin {
    fn name(&self) -> &str {
        "PluginFiles"
    }

    fn injects(&self) -> Vec<TypeKey> {
        vec![self.storage.erase()]
    }

    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let storage = ctx.require_at(&self.storage)?;
            let service = Arc::new(PluginFiles::new(storage, self.root));
            let owner = service.clone();
            ctx.effect(move || async move {
                quiesce(&owner).await;
                Ok(())
            })?;
            ctx.provide_as::<PluginFiles>(service)?;
            Ok(Effect::Done)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use uuid::Uuid;

    struct Fixture(PathBuf);

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn format_markers_survive_unsynced_rename_and_clean_up_on_pre_rename_error() {
        let root = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("plugin-files-unsynced-{}", Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let _fixture = Fixture(root.clone());
        let storage = FileStorage::open(
            Arc::new(Mutex::new(vec![root.clone()])),
            root,
            true,
            crate::environment::MountTarget::Local,
        )
        .unwrap();
        let files = PluginFiles::new(storage, 0);
        let cancel = CancellationToken::new();

        let raw_name = format!("raw-unsynced-{}.json", Uuid::new_v4());
        let raw_envelope = br#"{"version":1,"text":"raw"}"#.to_vec();
        super::super::fail_next_sync_replacement(OsStr::new(&raw_name));
        let raw_err = PluginFiles::replace_bytes_with_cancel(
            &files,
            &cancel,
            WriteRequestBytes {
                name: raw_name.clone(),
                bytes: Bytes::new(raw_envelope.clone()),
            },
        )
        .await
        .expect_err("raw write should surface Unsynced");
        assert!(
            matches!(raw_err, PluginFileError::Unsynced(_)),
            "{raw_err:?}"
        );

        let lock_on_raw = PluginFiles::with_lock_with_cancel(
            &files,
            &cancel,
            WithLock {
                name: raw_name.clone(),
            },
            |_| Box::pin(async { Ok(None) }),
        )
        .await
        .expect_err("raw file after Unsynced rename must not parse as versioned text");
        assert!(
            matches!(lock_on_raw, PluginFileError::RawFileNotVersionedText(_)),
            "{lock_on_raw:?}"
        );
        let read_raw = files
            .read_bytes(NameRequest { name: raw_name })
            .await
            .unwrap()
            .expect("raw file must remain readable");
        assert_eq!(read_raw.decode().unwrap(), raw_envelope);

        let locked_name = format!("locked-unsynced-{}.json", Uuid::new_v4());
        super::super::fail_next_sync_replacement(OsStr::new(&locked_name));
        let locked_err = PluginFiles::with_lock_with_cancel(
            &files,
            &cancel,
            WithLock {
                name: locked_name.clone(),
            },
            |current| {
                Box::pin(async move {
                    assert!(current.is_none());
                    Ok(Some(WithLockChange {
                        text: Some("secret".into()),
                        value: Value::Bool(true),
                    }))
                })
            },
        )
        .await
        .expect_err("versioned write should surface Unsynced");
        assert!(
            matches!(locked_err, PluginFileError::Unsynced(_)),
            "{locked_err:?}"
        );

        let read_locked = files
            .read_bytes(NameRequest {
                name: locked_name.clone(),
            })
            .await
            .expect_err("versioned text after Unsynced rename must not be exposed to readBytes");
        assert!(
            matches!(read_locked, PluginFileError::VersionedTextNotRaw(_)),
            "{read_locked:?}"
        );
        let seen = PluginFiles::with_lock_with_cancel(
            &files,
            &cancel,
            WithLock { name: locked_name },
            |current| {
                Box::pin(async move {
                    Ok(Some(WithLockChange {
                        text: None,
                        value: Value::String(current.unwrap_or_default()),
                    }))
                })
            },
        )
        .await
        .unwrap();
        assert_eq!(seen, Value::String("secret".into()));

        let aborted_name = format!("aborted-raw-{}.json", Uuid::new_v4());
        let aborted_err = PluginFiles::write_with_cancel(
            &files,
            &cancel,
            NameRequest {
                name: aborted_name.clone(),
            },
            || {
                Box::pin(async {
                    Err(PluginFileError::Rejected {
                        reason: "aborted".into(),
                        message: "stream failed before rename".into(),
                    })
                })
            },
        )
        .await
        .expect_err("aborted raw stream should fail");
        assert!(
            matches!(aborted_err, PluginFileError::Rejected { .. }),
            "{aborted_err:?}"
        );
        let created_after_abort = PluginFiles::with_lock_with_cancel(
            &files,
            &cancel,
            WithLock { name: aborted_name },
            |current| {
                Box::pin(async move {
                    assert!(current.is_none());
                    Ok(Some(WithLockChange {
                        text: Some("clean".into()),
                        value: Value::Bool(true),
                    }))
                })
            },
        )
        .await
        .unwrap();
        assert_eq!(created_after_abort, Value::Bool(true));

        quiesce(&files).await;
    }
}
