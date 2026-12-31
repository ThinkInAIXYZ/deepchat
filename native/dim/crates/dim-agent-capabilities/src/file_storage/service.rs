use super::{
    DirectoryEntry, EntryKind, FilePath, FileStat, FileStorage, FileStorageError, ReplacementMode,
    Result as StorageResult,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost};
use serde::{Deserialize, Serialize};
use std::ffi::{OsStr, OsString};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub const WHOLE_LIMIT: u64 = 16 * 1024 * 1024 + 64 * 1024;
pub const PAGE_LIMIT: u64 = 64 * 1024;
pub const CHUNK_LIMIT: u64 = 8 * 1024 * 1024;

struct CallerCancel(Option<tokio::task::JoinHandle<()>>);
impl Drop for CallerCancel {
    fn drop(&mut self) {
        if let Some(task) = self.0.take() {
            task.abort();
        }
    }
}
fn caller_token_cancel(cancel: &CancellationToken, caller: &CancellationToken) -> CallerCancel {
    if caller.is_cancelled() {
        cancel.cancel();
        return CallerCancel(None);
    }
    let cancel = cancel.clone();
    let caller = caller.clone();
    CallerCancel(Some(tokio::spawn(async move {
        caller.cancelled().await;
        cancel.cancel();
    })))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Bytes(String);

impl Bytes {
    pub fn new(bytes: impl AsRef<[u8]>) -> Self {
        Self(STANDARD.encode(bytes))
    }

    pub fn decode(&self) -> Result<Vec<u8>, FileError> {
        STANDARD
            .decode(&self.0)
            .map_err(|_| FileError::invalid("bytes are not base64"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Permissions {
    #[default]
    Preserve,
    Private,
    PrivateReadOnly,
}

impl Permissions {
    pub(crate) fn mode(self) -> ReplacementMode {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ReplacementMode::Native(match self {
                Self::Private => Some(std::fs::Permissions::from_mode(0o600)),
                Self::PrivateReadOnly => Some(std::fs::Permissions::from_mode(0o400)),
                Self::Preserve => None,
            })
        }
        #[cfg(not(unix))]
        match self {
            Self::PrivateReadOnly => ReplacementMode::ReadOnly,
            Self::Preserve | Self::Private => ReplacementMode::Native(None),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Name(OsString);

impl Name {
    pub fn new(name: impl Into<OsString>) -> Self {
        Self(name.into())
    }

    pub fn as_os(&self) -> &OsStr {
        &self.0
    }

    pub fn to_str(&self) -> Option<&str> {
        self.0.to_str()
    }

    pub fn into_os(self) -> OsString {
        self.0
    }
}

impl Serialize for Name {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        crate::host_platform::os_string::serialize(&self.0, serializer)
    }
}

impl<'de> Deserialize<'de> for Name {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self(crate::host_platform::os_string::deserialize(
            deserializer,
        )?))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub name: Name,
    pub kind: EntryKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Stat {
    pub kind: StatKind,
    pub size: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StatKind {
    File,
    Directory,
    Other,
    Missing,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadReply {
    pub data: Option<Bytes>,
    pub size: u64,
    pub eof: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Written {
    pub size: u64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Updated {
    pub applied: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddedRoot {
    pub root: usize,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RootPathReply {
    pub path: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Listing {
    pub entries: Vec<Entry>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AddRoot {
    pub path: String,
}

pub const WORKSPACE_ROOT: usize = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NamedRoot {
    Workspace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RootId {
    Index(usize),
    Named(NamedRoot),
}

impl RootId {
    pub const WORKSPACE: Self = Self::Index(WORKSPACE_ROOT);

    pub const fn index(self) -> usize {
        match self {
            Self::Index(index) => index,
            Self::Named(NamedRoot::Workspace) => WORKSPACE_ROOT,
        }
    }
}

impl From<usize> for RootId {
    fn from(index: usize) -> Self {
        Self::Index(index)
    }
}

impl From<NamedRoot> for RootId {
    fn from(named: NamedRoot) -> Self {
        Self::Named(named)
    }
}

fn deserialize_root_id<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<usize, D::Error> {
    RootId::deserialize(deserializer).map(RootId::index)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RootRef {
    #[serde(deserialize_with = "deserialize_root_id")]
    pub root: usize,
}

impl RootRef {
    pub const fn workspace() -> Self {
        Self {
            root: WORKSPACE_ROOT,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PathRequest {
    pub path: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadRequest {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WriteRequest {
    pub path: String,
    #[serde(default)]
    pub permissions: Permissions,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ImportRequest {
    pub path: String,
    pub source: String,
    pub max_bytes: u64,
    #[serde(default)]
    pub permissions: Permissions,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateRequest {
    pub path: String,
}

#[derive(Debug, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum RemoveTarget {
    Path { path: String },
    Entry { parent: String, name: Name },
}

#[derive(Clone, Debug, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum FileError {
    #[error("{message}")]
    Invalid { message: String },
    #[error("{message}")]
    MissingParent { message: String },
    #[error("{message}")]
    TooLarge { message: String },
    #[error("{message}")]
    Rejected { reason: String, message: String },
    #[error("{message}")]
    Io { message: String },
    #[error("{message}")]
    Unsynced { message: String },
    #[error("{message}")]
    Cancelled { message: String },
    #[error("{message}")]
    Closed { message: String },
}

impl FileError {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid {
            message: message.into(),
        }
    }

    pub fn too_large(message: impl Into<String>) -> Self {
        Self::TooLarge {
            message: message.into(),
        }
    }

    pub fn cancelled() -> Self {
        Self::Cancelled {
            message: "the file operation was cancelled before commit".into(),
        }
    }

    pub fn rejected(reason: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Rejected {
            reason: reason.into(),
            message: message.into(),
        }
    }
}

impl From<FileStorageError> for FileError {
    fn from(error: FileStorageError) -> Self {
        match error {
            FileStorageError::InvalidPath(message) => Self::invalid(message),
            FileStorageError::MissingParent(message) => Self::MissingParent { message },
            FileStorageError::Closed => Self::Closed {
                message: "file storage is closed".into(),
            },
            FileStorageError::Cancelled => Self::cancelled(),
            FileStorageError::Locked => Self::rejected("conflict", "the file is held"),
            FileStorageError::Unsupported => Self::Io {
                message: "file storage requires a Unix or Windows host".into(),
            },
            FileStorageError::Io(error)
                if error
                    .get_ref()
                    .is_some_and(|cause| cause.is::<super::ReadLimitExceeded>()) =>
            {
                Self::too_large(error.to_string())
            }
            FileStorageError::Io(error) => Self::Io {
                message: error.to_string(),
            },
            FileStorageError::Worker(error) => Self::Io {
                message: error.to_string(),
            },
            FileStorageError::Cleanup { operation, .. } => Self::from(*operation),
            FileStorageError::Release(errors) => Self::Io {
                message: format!("file lock cleanup: {errors:?}"),
            },
            FileStorageError::Unsynced(error) => Self::Unsynced {
                message: error.to_string(),
            },
        }
    }
}

impl From<std::io::Error> for FileError {
    fn from(error: std::io::Error) -> Self {
        Self::Io {
            message: error.to_string(),
        }
    }
}

impl From<tokio::task::JoinError> for FileError {
    fn from(error: tokio::task::JoinError) -> Self {
        Self::Io {
            message: error.to_string(),
        }
    }
}

impl From<rutis::host::CallError> for FileError {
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

pub(super) struct Held {
    parent: std::fs::File,
    name: OsString,
    _lock: super::PhysicalLock,
}
impl Held {}

#[rutis::service(name = "fileStorage")]
impl FileStorage {
    async fn open_parent(
        &self,
        path: &FilePath,
        cancel: &CancellationToken,
    ) -> StorageResult<(super::Operation, std::fs::File, OsString)> {
        self.locate(path, cancel).await
    }

    async fn hold(
        &self,
        parent: std::fs::File,
        name: OsString,
        cancel: &CancellationToken,
    ) -> StorageResult<Held> {
        loop {
            if cancel.is_cancelled() {
                return Err(FileStorageError::Cancelled);
            }
            let owner = self.owner()?;
            let attempt = parent.try_clone().map_err(FileStorageError::from)?;
            let wanted = name.clone();
            let held = tokio::task::spawn_blocking(move || {
                super::physical_lock(&attempt, &wanted, &owner)
            })
            .await?;
            match held {
                Ok((name, lock)) => {
                    return Ok(Held {
                        parent,
                        name,
                        _lock: lock,
                    });
                }
                Err(FileStorageError::Locked) => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(error) => return Err(error),
            }
        }
    }

    async fn replace_stream<F>(
        &self,
        held: &Held,
        mode: ReplacementMode,
        cancel: &CancellationToken,
        mut source: F,
    ) -> Result<u64, FileError>
    where
        F: FnMut() -> BoxFuture<'static, Result<Option<Bytes>, FileError>>,
    {
        #[cfg(not(unix))]
        let read_only = matches!(mode, ReplacementMode::ReadOnly);
        let permissions = match mode {
            ReplacementMode::Native(permissions) => {
                permissions.or(super::native::permissions(&held.parent, &held.name)?)
            }
            #[cfg(not(unix))]
            ReplacementMode::ReadOnly => super::native::permissions(&held.parent, &held.name)?,
        };
        let parent = held.parent.try_clone()?;
        let name = held.name.clone();
        let creating = permissions.clone();
        let (temporary, mut temp) = tokio::task::spawn_blocking(move || {
            super::create_temporary(&parent, &name, creating.as_ref())
        })
        .await??;
        let committing = temporary.try_clone()?;
        let mut size = 0u64;
        let result: Result<(), FileError> = async {
            loop {
                if cancel.is_cancelled() {
                    return Err(FileError::cancelled());
                }
                let Some(chunk) = source().await? else {
                    break;
                };
                let bytes = chunk.decode()?;
                if bytes.len() as u64 > CHUNK_LIMIT {
                    return Err(FileError::too_large("a source chunk exceeds 8 MiB"));
                }
                size += bytes.len() as u64;
                temp = tokio::task::spawn_blocking(move || {
                    temp.write_all(&bytes)?;
                    Ok::<_, std::io::Error>(temp)
                })
                .await??;
            }
            let parent = held.parent.try_clone()?;
            let name = held.name.clone();
            let committing = committing.try_clone()?;
            tokio::task::spawn_blocking(move || {
                if let Some(permissions) = permissions {
                    temp.set_permissions(permissions)?;
                }
                #[cfg(not(unix))]
                if read_only {
                    let mut permissions = temp.metadata()?.permissions();
                    permissions.set_readonly(true);
                    temp.set_permissions(permissions)?;
                }
                temp.sync_all()?;
                super::native::replace(&temp, &committing, &name, &parent, &name)?;
                super::sync_replacement_checked(&temp, &committing, &parent, &name)
                    .map_err(FileStorageError::Unsynced)
            })
            .await??;
            Ok(())
        }
        .await;
        if result
            .as_ref()
            .is_err_and(|error| !matches!(error, FileError::Unsynced { .. }))
            && let Err(cleanup) = super::native::remove(&temporary, &held.name)
            && cleanup.kind() != std::io::ErrorKind::NotFound
        {
            let message = result
                .as_ref()
                .err()
                .map(ToString::to_string)
                .unwrap_or_default();
            return Err(FileError::Io {
                message: format!("{message}; temporary file cleanup: {cleanup}"),
            });
        }
        result?;
        Ok(size)
    }

    pub(super) async fn read_with_format(
        &self,
        request: ReadRequest,
    ) -> Result<(ReadReply, Option<super::StoredFormat>), FileError> {
        let cancel = self.stopping.child_token();
        let _guard = cancel.clone().drop_guard();
        let path = self.locate_path(Path::new(&request.path))?;
        let relative = path.relative.clone();
        let reply = self
            .run(&path, &cancel, move |root, _, _, _| {
                let (parent, name) = match super::native::parent(root, &relative) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        return Ok((
                            ReadReply {
                                data: None,
                                size: 0,
                                eof: true,
                            },
                            None,
                        ));
                    }
                    result => result?,
                };
                let format = super::read_format_marker(&parent, &name)?;
                let mut file = match super::native::read_user_file(&parent, &name) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        return Ok((
                            ReadReply {
                                data: None,
                                size: 0,
                                eof: true,
                            },
                            None,
                        ));
                    }
                    result => result?,
                };
                let size = file.metadata()?.len();
                let (offset, length) = match (request.offset, request.length) {
                    (None, None) => {
                        if size > WHOLE_LIMIT {
                            return Err(FileStorageError::Io(std::io::Error::new(
                                std::io::ErrorKind::InvalidData,
                                super::ReadLimitExceeded,
                            )));
                        }
                        (0, size)
                    }
                    (Some(offset), Some(length)) => {
                        if length > PAGE_LIMIT {
                            return Err(FileStorageError::InvalidPath("a page is at most 64 KiB"));
                        }
                        if offset > size {
                            return Err(FileStorageError::InvalidPath(
                                "the offset is past the end of the file",
                            ));
                        }
                        (offset, length)
                    }
                    _ => {
                        return Err(FileStorageError::InvalidPath(
                            "offset and length come together",
                        ));
                    }
                };
                let length = length.min(size - offset);
                let mut data = vec![0; length as usize];
                file.seek(SeekFrom::Start(offset))?;
                file.read_exact(&mut data)?;
                Ok((
                    ReadReply {
                        data: Some(Bytes::new(data)),
                        size,
                        eof: offset + length >= size,
                    },
                    format,
                ))
            })
            .await?;
        Ok(reply)
    }

    pub async fn read(&self, request: ReadRequest) -> Result<ReadReply, FileError> {
        self.read_with_format(request).await.map(|(reply, _)| reply)
    }

    async fn add_root_inner(&self, request: AddRoot) -> Result<AddedRoot, FileError> {
        let cancel = self.stopping.child_token();
        let _guard = cancel.clone().drop_guard();
        let root = self.register_root(request.path.into(), &cancel).await?;
        Ok(AddedRoot { root })
    }

    pub async fn root_path(&self, request: RootRef) -> Result<RootPathReply, FileError> {
        let path = self.root_path_of(request.root)?;
        Ok(RootPathReply {
            path: path
                .to_str()
                .ok_or_else(|| FileError::invalid("the root path is not text"))?
                .to_owned(),
        })
    }

    pub async fn stat(&self, request: PathRequest) -> Result<Stat, FileError> {
        let cancel = self.stopping.child_token();
        let _guard = cancel.clone().drop_guard();
        let path = self.locate_path(Path::new(&request.path))?;
        let relative = path.relative.clone();
        let reply = self
            .run(&path, &cancel, move |root, _, _, _| {
                let (parent, name) = match super::native::parent(root, &relative) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        return Ok(FileStat::Missing);
                    }
                    result => result?,
                };
                super::native::file_stat(&parent, &name)
            })
            .await?;
        Ok(match reply {
            FileStat::File { size } => Stat {
                kind: StatKind::File,
                size,
            },
            FileStat::Directory => Stat {
                kind: StatKind::Directory,
                size: 0,
            },
            FileStat::Other => Stat {
                kind: StatKind::Other,
                size: 0,
            },
            FileStat::Missing => Stat {
                kind: StatKind::Missing,
                size: 0,
            },
        })
    }

    pub async fn write<F>(
        &self,
        caller: &Ctx,
        request: WriteRequest,
        source: F,
    ) -> Result<Written, FileError>
    where
        F: Fn() -> BoxFuture<'static, Result<Option<Bytes>, FileError>>,
    {
        Self::write_with_cancel(self, &caller.cancellation_token(), request, source).await
    }

    pub async fn import(&self, caller: &Ctx, request: ImportRequest) -> Result<Written, FileError> {
        Self::import_with_cancel(self, &caller.cancellation_token(), request).await
    }

    pub async fn update<F>(
        &self,
        caller: &Ctx,
        request: UpdateRequest,
        change: F,
    ) -> Result<Updated, FileError>
    where
        F: Fn(Option<Bytes>) -> BoxFuture<'static, Result<Option<Bytes>, FileError>>,
    {
        Self::update_with_cancel(self, &caller.cancellation_token(), request, change).await
    }

    pub async fn create_directory(&self, request: PathRequest) -> Result<(), FileError> {
        let cancel = self.stopping.child_token();
        let _guard = cancel.clone().drop_guard();
        let path = self.locate_path(Path::new(&request.path))?;
        self.create_directories(&path, &cancel).await?;
        Ok(())
    }

    pub async fn list(&self, request: PathRequest) -> Result<Listing, FileError> {
        let cancel = self.stopping.child_token();
        let _guard = cancel.clone().drop_guard();
        let path = self.locate_path(Path::new(&request.path))?;
        let entries = self.list_path(&path, &cancel).await?;
        Ok(Listing {
            entries: entries
                .into_iter()
                .map(|DirectoryEntry { name, kind }| Entry {
                    name: Name(name),
                    kind,
                })
                .collect(),
        })
    }

    pub async fn remove(&self, caller: &Ctx, request: RemoveTarget) -> Result<(), FileError> {
        Self::remove_with_cancel(self, &caller.cancellation_token(), request).await
    }

    pub async fn resolve(
        &self,
        request: super::WorkspaceResolveRequest,
    ) -> Result<super::WorkspaceResolveReply, FileError> {
        let cancel = self.stopping.child_token();
        let _guard = cancel.clone().drop_guard();
        crate::file_storage::workspace::workspace_resolve(self, request, cancel).await
    }

    pub async fn workspace_read(
        &self,
        request: super::WorkspaceToolRequest,
    ) -> Result<crate::workspace_tools::files::WorkspaceReadReply, FileError> {
        let cancel = self.stopping.child_token();
        let _guard = cancel.clone().drop_guard();
        crate::file_storage::workspace::workspace_read_op(self, request, cancel).await
    }

    pub async fn workspace_write(
        &self,
        request: super::WorkspaceWriteRequest,
    ) -> Result<crate::workspace_tools::files::WorkspaceWriteReply, FileError> {
        let cancel = self.stopping.child_token();
        let _guard = cancel.clone().drop_guard();
        crate::file_storage::workspace::workspace_write_op(self, request, cancel).await
    }

    pub async fn edit(
        &self,
        request: super::WorkspaceEditRequest,
    ) -> Result<crate::workspace_tools::files::WorkspaceWriteReply, FileError> {
        let cancel = self.stopping.child_token();
        let _guard = cancel.clone().drop_guard();
        crate::file_storage::workspace::workspace_edit_op(self, request, cancel).await
    }

    pub async fn glob(
        &self,
        request: super::WorkspaceToolRequest,
    ) -> Result<dim_agent_types::ToolResult, FileError> {
        let cancel = self.stopping.child_token();
        let _guard = cancel.clone().drop_guard();
        crate::file_storage::workspace::workspace_glob_op(self, request, cancel).await
    }

    pub async fn grep(
        &self,
        request: super::WorkspaceToolRequest,
    ) -> Result<dim_agent_types::ToolResult, FileError> {
        let cancel = self.stopping.child_token();
        let _guard = cancel.clone().drop_guard();
        crate::file_storage::workspace::workspace_grep_op(self, request, cancel).await
    }

    pub async fn mentions(
        &self,
        request: super::MentionsRequest,
    ) -> Result<super::MentionsReply, FileError> {
        let cancel = self.stopping.child_token();
        let _guard = cancel.clone().drop_guard();
        crate::file_storage::workspace::workspace_mentions_op(self, request, cancel).await
    }

    pub async fn stage_session_file<F>(
        &self,
        request: super::StageSessionFileRequest,
        source: F,
    ) -> Result<super::StageSessionFileReply, FileError>
    where
        F: Fn() -> BoxFuture<'static, Result<Option<Bytes>, FileError>>,
    {
        let cancel = self.stopping.child_token();
        let _guard = cancel.clone().drop_guard();
        crate::file_storage::workspace::stage_session_file_op(self, request, source, cancel).await
    }
}

#[derive(Clone)]
pub struct FileStorageRoots(Arc<FileStorage>);

impl FileStorageRoots {
    pub fn new(storage: Arc<FileStorage>) -> Self {
        Self(storage)
    }

    pub async fn add_root(&self, request: AddRoot) -> Result<AddedRoot, FileError> {
        self.0.add_root_inner(request).await
    }

    pub async fn update<F>(
        &self,
        cancel: &CancellationToken,
        request: UpdateRequest,
        change: F,
    ) -> Result<Updated, FileError>
    where
        F: Fn(Option<Bytes>) -> BoxFuture<'static, Result<Option<Bytes>, FileError>>,
    {
        FileStorage::update_with_cancel(&self.0, cancel, request, change).await
    }
}

impl FileStorage {
    pub(super) async fn write_raw_checked_with_cancel<C, F>(
        storage: &Self,
        caller: &CancellationToken,
        request: WriteRequest,
        check: C,
        source: F,
    ) -> Result<Written, FileError>
    where
        C: FnOnce(bool, Option<super::StoredFormat>, Option<&[u8]>) -> Result<(), FileError>
            + Send
            + 'static,
        F: Fn() -> BoxFuture<'static, Result<Option<Bytes>, FileError>>,
    {
        let cancel = storage.stopping.child_token();
        let _guard = cancel.clone().drop_guard();
        let _caller = caller_token_cancel(&cancel, caller);
        let path = storage.locate_path(Path::new(&request.path))?;
        let (_operation, parent, name) = storage.open_parent(&path, &cancel).await?;
        let held = storage.hold(parent, name, &cancel).await?;
        let check_owner = storage.owner()?;
        let check_parent = held.parent.try_clone()?;
        let check_name = held.name.clone();
        let check_cancel = cancel.clone();
        let (exists, format, legacy_bytes) = tokio::task::spawn_blocking(move || {
            let stat = super::native::file_stat(&check_parent, &check_name)?;
            let exists = !matches!(stat, FileStat::Missing);
            let format = if exists {
                super::read_format_marker(&check_parent, &check_name)?
            } else {
                None
            };
            let legacy_bytes = if matches!(stat, FileStat::File { size } if size <= WHOLE_LIMIT)
                && format.is_none()
            {
                match super::read(
                    &check_parent,
                    &check_name,
                    &check_owner,
                    &check_cancel,
                    WHOLE_LIMIT as usize,
                ) {
                    Ok(bytes) => Some(bytes),
                    Err(FileStorageError::Io(error))
                        if error.kind() == std::io::ErrorKind::NotFound =>
                    {
                        None
                    }
                    Err(error) => return Err(error),
                }
            } else {
                None
            };
            Ok::<_, FileStorageError>((exists, format, legacy_bytes))
        })
        .await??;
        check(exists, format, legacy_bytes.as_deref())?;
        let owner = storage.owner()?;
        let marker_parent = held.parent.try_clone()?;
        let marker_name = held.name.clone();
        let marker_cancel = cancel.clone();
        tokio::task::spawn_blocking(move || {
            super::write_format_marker(
                &marker_parent,
                &marker_name,
                super::StoredFormat::Raw,
                &owner,
                &marker_cancel,
            )
        })
        .await??;
        let source = source;
        let result = storage
            .replace_stream(&held, request.permissions.mode(), &cancel, move || source())
            .await;
        if result
            .as_ref()
            .is_err_and(|error| !matches!(error, FileError::Unsynced { .. }))
            && !exists
        {
            let cleanup_parent = held.parent.try_clone()?;
            let cleanup_name = held.name.clone();
            let _ = tokio::task::spawn_blocking(move || {
                super::remove_format_marker(&cleanup_parent, &cleanup_name)
            })
            .await;
        }
        let size = result?;
        Ok(Written { size })
    }

    pub(super) async fn update_versioned_with_cancel<F>(
        storage: &Self,
        caller: &CancellationToken,
        request: UpdateRequest,
        change: F,
    ) -> Result<Updated, FileError>
    where
        F: Fn(
            Option<(Bytes, Option<super::StoredFormat>)>,
        ) -> BoxFuture<'static, Result<Option<Bytes>, FileError>>,
    {
        let cancel = storage.stopping.child_token();
        let _guard = cancel.clone().drop_guard();
        let _caller = caller_token_cancel(&cancel, caller);
        let path = storage.locate_path(Path::new(&request.path))?;
        let (_operation, parent, name) = storage.open_parent(&path, &cancel).await?;
        let held = storage.hold(parent, name, &cancel).await?;
        let owner = storage.owner()?;
        let reading = held.parent.try_clone()?;
        let reading_name = held.name.clone();
        let reading_cancel = cancel.clone();
        let current = tokio::task::spawn_blocking(move || {
            let format = super::read_format_marker(&reading, &reading_name)?;
            match super::read(&reading, &reading_name, &owner, &reading_cancel, usize::MAX) {
                Err(FileStorageError::Io(error))
                    if error.kind() == std::io::ErrorKind::NotFound =>
                {
                    Ok(None)
                }
                result => result.map(|bytes| Some((bytes, format))),
            }
        })
        .await??;
        let existed = current.is_some();
        let current = current.map(|(bytes, format)| (Bytes::new(bytes), format));
        let Some(next) = change(current).await? else {
            return Ok(Updated { applied: false });
        };
        let bytes = next.decode()?;
        if bytes.len() as u64 > WHOLE_LIMIT {
            return Err(FileError::too_large("the new content exceeds 16 MiB"));
        }
        let owner = storage.owner()?;
        let parent = held.parent.try_clone()?;
        let name = held.name.clone();
        let write_cancel = cancel.clone();
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            ReplacementMode::Native(Some(std::fs::Permissions::from_mode(0o600)))
        };
        #[cfg(not(unix))]
        let mode = ReplacementMode::Native(None);
        tokio::task::spawn_blocking(move || {
            super::write_format_marker(
                &parent,
                &name,
                super::StoredFormat::VersionedText,
                &owner,
                &write_cancel,
            )?;
            let result = super::replace_file(
                &parent,
                &name,
                mode,
                &owner,
                &write_cancel,
                |temp, _owner, _cancel| {
                    for chunk in bytes.chunks(64 * 1024) {
                        temp.write_all(chunk)?;
                    }
                    Ok(())
                },
            );
            if result
                .as_ref()
                .is_err_and(|error| !matches!(error, FileStorageError::Unsynced(_)))
                && !existed
            {
                let _ = super::remove_format_marker(&parent, &name);
            }
            result
        })
        .await??;
        Ok(Updated { applied: true })
    }

    pub async fn write_with_cancel<F>(
        storage: &Self,
        caller: &CancellationToken,
        request: WriteRequest,
        source: F,
    ) -> Result<Written, FileError>
    where
        F: Fn() -> BoxFuture<'static, Result<Option<Bytes>, FileError>>,
    {
        let cancel = storage.stopping.child_token();
        let _guard = cancel.clone().drop_guard();
        let _caller = caller_token_cancel(&cancel, caller);
        let path = storage.locate_path(Path::new(&request.path))?;
        let (_operation, parent, name) = storage.open_parent(&path, &cancel).await?;
        let held = storage.hold(parent, name, &cancel).await?;
        let source = source;
        let size = storage
            .replace_stream(&held, request.permissions.mode(), &cancel, move || source())
            .await?;
        Ok(Written { size })
    }

    pub async fn import_with_cancel(
        storage: &Self,
        caller: &CancellationToken,
        request: ImportRequest,
    ) -> Result<Written, FileError> {
        let cancel = storage.stopping.child_token();
        let _guard = cancel.clone().drop_guard();
        let _caller = caller_token_cancel(&cancel, caller);
        let path = storage.locate_path(Path::new(&request.path))?;
        let (_operation, parent, name) = storage.open_parent(&path, &cancel).await?;
        let held = storage.hold(parent, name, &cancel).await?;
        let source = open_source(&request.source, request.max_bytes).await?;
        let size = storage
            .replace_stream(&held, request.permissions.mode(), &cancel, move || {
                let source = source.clone();
                Box::pin(async move { next_chunk(source).await })
            })
            .await?;
        Ok(Written { size })
    }

    pub async fn update_with_cancel<F>(
        storage: &Self,
        caller: &CancellationToken,
        request: UpdateRequest,
        change: F,
    ) -> Result<Updated, FileError>
    where
        F: Fn(Option<Bytes>) -> BoxFuture<'static, Result<Option<Bytes>, FileError>>,
    {
        let cancel = storage.stopping.child_token();
        let _guard = cancel.clone().drop_guard();
        let _caller = caller_token_cancel(&cancel, caller);
        let path = storage.locate_path(Path::new(&request.path))?;
        let (_operation, parent, name) = storage.open_parent(&path, &cancel).await?;
        let held = storage.hold(parent, name, &cancel).await?;
        match storage
            .update_under(&held.parent, &held.name, &cancel, &change)
            .await?
        {
            Some(()) => Ok(Updated { applied: true }),
            None => Ok(Updated { applied: false }),
        }
    }

    pub async fn remove_with_cancel(
        storage: &Self,
        caller: &CancellationToken,
        request: RemoveTarget,
    ) -> Result<(), FileError> {
        let cancel = storage.stopping.child_token();
        let _guard = cancel.clone().drop_guard();
        let _caller = caller_token_cancel(&cancel, caller);
        let path = match request {
            RemoveTarget::Path { path } => storage.locate_path(Path::new(&path))?,
            RemoveTarget::Entry { parent, name } => {
                let name = name.as_os();
                let mut components = Path::new(name).components();
                if components.next() != Some(std::path::Component::Normal(name))
                    || components.next().is_some()
                {
                    return Err(FileError::invalid("expected a single directory entry name"));
                }
                let parent = storage.locate_path(Path::new(&parent))?;
                storage.path(parent.root, parent.relative.join(name))?
            }
        };
        storage.remove_path(&path, &cancel).await?;
        Ok(())
    }
    async fn update_under<F>(
        &self,
        parent: &std::fs::File,
        name: &OsString,
        cancel: &CancellationToken,
        change: &F,
    ) -> Result<Option<()>, FileError>
    where
        F: Fn(Option<Bytes>) -> BoxFuture<'static, Result<Option<Bytes>, FileError>>,
    {
        let owner = self.owner()?;
        let reading = parent.try_clone()?;
        let reading_name = name.clone();
        let reading_cancel = cancel.clone();
        let current = tokio::task::spawn_blocking(move || {
            match super::read(&reading, &reading_name, &owner, &reading_cancel, usize::MAX) {
                Err(FileStorageError::Io(error))
                    if error.kind() == std::io::ErrorKind::NotFound =>
                {
                    Ok(None)
                }
                result => result.map(Some),
            }
        })
        .await??;
        let current = current.map(Bytes::new);
        let next = change(current).await?;
        let Some(next) = next else { return Ok(None) };
        let bytes = next.decode()?;
        if bytes.len() as u64 > WHOLE_LIMIT {
            return Err(FileError::too_large("the new content exceeds 16 MiB"));
        }
        let owner = self.owner()?;
        let parent = parent.try_clone()?;
        let name = name.clone();
        let cancel = cancel.clone();
        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            ReplacementMode::Native(Some(std::fs::Permissions::from_mode(0o600)))
        };
        #[cfg(not(unix))]
        let mode = ReplacementMode::Native(None);
        tokio::task::spawn_blocking(move || {
            super::replace_file(
                &parent,
                &name,
                mode,
                &owner,
                &cancel,
                |temp, _owner, _cancel| {
                    for chunk in bytes.chunks(64 * 1024) {
                        temp.write_all(chunk)?;
                    }
                    Ok(())
                },
            )
        })
        .await??;
        Ok(Some(()))
    }
}

async fn open_source(path: &str, max_bytes: u64) -> Result<Source, FileError> {
    let path = std::path::PathBuf::from(path);
    let file = tokio::task::spawn_blocking(move || {
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
        }
        let file = options.open(path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() > max_bytes {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Source is not a regular file within the size limit",
            ));
        }
        Ok::<_, std::io::Error>((file, metadata.len()))
    })
    .await
    .map_err(|error| FileError::Io {
        message: error.to_string(),
    })?;
    match file {
        Ok((file, len)) => Ok(Arc::new(tokio::sync::Mutex::new(Some(SourceFile {
            file,
            len,
            read: 0,
        })))),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::InvalidInput | std::io::ErrorKind::NotFound
            ) =>
        {
            Err(FileError::invalid(error.to_string()))
        }
        Err(error) => Err(error.into()),
    }
}

struct SourceFile {
    file: std::fs::File,
    len: u64,
    read: u64,
}
type Source = Arc<tokio::sync::Mutex<Option<SourceFile>>>;

async fn next_chunk(source: Source) -> Result<Option<Bytes>, FileError> {
    let mut guard = source.lock().await;
    let Some(source) = guard.as_mut() else {
        return Ok(None);
    };
    if source.read == source.len {
        let mut extra = [0u8; 1];
        match source.file.read(&mut extra) {
            Ok(0) if source.file.metadata()?.len() == source.len => {
                guard.take();
                return Ok(None);
            }
            Ok(0) => {
                return Err(FileError::invalid(
                    "the import source shrank while it was read",
                ));
            }
            Ok(_) => {
                return Err(FileError::too_large(
                    "the import source grew beyond its opened length",
                ));
            }
            Err(error) => return Err(error.into()),
        }
    }
    let remaining = source.len - source.read;
    let mut buffer = vec![0; PAGE_LIMIT.min(remaining) as usize];
    let count = source.file.read(&mut buffer)?;
    if count == 0 {
        return Err(FileError::invalid(
            "the import source shrank while it was read",
        ));
    }
    source.read += count as u64;
    if source.read == source.len && source.file.metadata()?.len() != source.len {
        return Err(FileError::too_large(
            "the import source grew beyond its opened length",
        ));
    }
    buffer.truncate(count);
    Ok(Some(Bytes::new(buffer)))
}
