pub mod images;
pub mod session_files;
use rutis::host::ErrorKind;
use rutis::{Ctx, Plugin};
use std::{
    ffi::{OsStr, OsString},
    fs::{File, Permissions as FsPermissions, TryLockError},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, Weak},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub mod plugin_files;
mod service;
pub(crate) mod workspace;
use crate::host_platform::FileToolBoundary;
use crate::workspace_tools::files::WorkspaceFs;
use crate::workspace_tools::mentions::MentionIndex;
pub use service::{
    AddRoot, AddedRoot, Bytes, CHUNK_LIMIT, Entry, FileError, FileStorageRoots, ImportRequest,
    Listing, Name, NamedRoot, PAGE_LIMIT, PathRequest, Permissions, ReadReply, ReadRequest,
    RemoveTarget, RootId, RootPathReply, RootRef, Stat, StatKind, UpdateRequest, Updated,
    WHOLE_LIMIT, WORKSPACE_ROOT, WriteRequest, Written,
};
pub use workspace::{
    DirectoryIdentity, MAX_STAGED_SESSION_FILE_BYTES, MentionCandidate, MentionsReply,
    MentionsRequest, StageSessionFileReply, StageSessionFileRequest, WorkspaceBoundary,
    WorkspaceEditRequest, WorkspaceResolveReply, WorkspaceResolveRequest,
    WorkspaceResolveRootInput, WorkspaceResolveRootReply, WorkspaceToolRequest,
    WorkspaceWriteRequest, WorktreeCandidate, effective_resolution_home,
};

pub fn process_owns_marker(pid: u32, created_at: u64) -> io::Result<bool> {
    native::process_owns_marker(pid, created_at)
}

pub fn process_started_at(pid: u32) -> io::Result<u64> {
    #[cfg(unix)]
    {
        let pid = libc::pid_t::try_from(pid).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidInput, "process id is out of range")
        })?;
        native::process_started_at(pid)
    }
    #[cfg(windows)]
    {
        native::process_started_at(pid)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "process start time is unavailable on this platform",
        ))
    }
}

#[cfg(feature = "testing")]
pub mod testing {
    use super::{FileStorage, Root};

    pub fn root_held(storage: &FileStorage, root: usize) -> bool {
        storage
            .state
            .lock()
            .unwrap()
            .roots
            .get(root)
            .is_some_and(Root::holds)
    }

    pub fn root_releases(storage: &FileStorage, root: usize) -> u64 {
        storage
            .state
            .lock()
            .unwrap()
            .roots
            .get(root)
            .map_or(0, |slot| slot.releases)
    }
}

const RESOURCE_PREFIX: &str = ".dim-file-storage-";
const LOCK_DIRECTORY: &str = ".dim-file-storage-locks";
const TEMPORARY_DIRECTORY: &str = ".dim-file-storage-temps";
const FORMAT_DIRECTORY: &str = ".dim-file-storage-formats";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StoredFormat {
    Raw,
    VersionedText,
}

fn read_format_marker(parent: &File, name: &OsString) -> Result<Option<StoredFormat>> {
    let Some(formats) = native::reserved_directory(parent, OsStr::new(FORMAT_DIRECTORY))? else {
        return Ok(None);
    };
    let mut file = match native::read_user_file(&formats, name) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    let mut buf = [0u8; 16];
    let len = file.read(&mut buf)?;
    Ok(match &buf[..len] {
        b"raw" => Some(StoredFormat::Raw),
        b"vtext" => Some(StoredFormat::VersionedText),
        _ => None,
    })
}

fn write_format_marker(
    parent: &File,
    name: &OsString,
    format: StoredFormat,
    owner: &Arc<FileStorage>,
    cancel: &CancellationToken,
) -> Result<()> {
    native::create_directory(parent, OsStr::new(FORMAT_DIRECTORY))?;
    native::sync_directory(parent).map_err(FileStorageError::Unsynced)?;
    let formats = native::reserved_directory(parent, OsStr::new(FORMAT_DIRECTORY))?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "format directory missing"))?;
    let tag: &[u8] = match format {
        StoredFormat::Raw => b"raw",
        StoredFormat::VersionedText => b"vtext",
    };
    #[cfg(test)]
    struct FormatMarkerGuard;
    #[cfg(test)]
    impl Drop for FormatMarkerGuard {
        fn drop(&mut self) {
            IN_FORMAT_MARKER.with(|flag| flag.set(false));
        }
    }
    #[cfg(test)]
    let _guard = {
        IN_FORMAT_MARKER.with(|flag| flag.set(true));
        FormatMarkerGuard
    };
    replace_file(
        &formats,
        name,
        Permissions::Private.mode(),
        owner,
        cancel,
        |temp, _, _| {
            temp.write_all(tag)?;
            Ok(())
        },
    )
}

fn remove_format_marker(parent: &File, name: &OsStr) -> Result<()> {
    let Some(formats) = native::reserved_directory(parent, OsStr::new(FORMAT_DIRECTORY))? else {
        return Ok(());
    };
    absent_is_removed(native::remove(&formats, name))
}

pub(crate) type Result<T> = std::result::Result<T, FileStorageError>;

#[derive(Debug, thiserror::Error)]
pub(crate) enum FileStorageError {
    #[error("invalid storage path: {0}")]
    InvalidPath(&'static str),
    #[error("a parent directory is absent: {0}")]
    MissingParent(String),
    #[error("file storage is closed")]
    Closed,
    #[error("file operation cancelled before commit")]
    Cancelled,
    #[error("file is locked by another lease")]
    Locked,
    #[error("file storage requires a Unix or Windows host")]
    Unsupported,
    #[error("file I/O: {0}")]
    Io(#[from] io::Error),
    #[error("file worker: {0}")]
    Worker(#[from] tokio::task::JoinError),
    #[error("{operation}; temporary file cleanup: {cleanup}")]
    Cleanup {
        operation: Box<FileStorageError>,
        #[source]
        cleanup: io::Error,
    },
    #[error("file lock cleanup: {0:?}")]
    Release(Vec<io::Error>),
    #[error("file or directory changed, but its durability could not be confirmed: {0}")]
    Unsynced(#[source] io::Error),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FilePath {
    generation: Uuid,
    root: usize,
    relative: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(crate) struct DirectoryEntry {
    #[serde(serialize_with = "crate::host_platform::os_string::serialize")]
    pub name: OsString,
    pub kind: EntryKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    File,
    Directory,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileStat {
    File { size: u64 },
    Directory,
    Other,
    Missing,
}

impl FileStat {
    fn from_entry(kind: EntryKind, size: u64) -> Self {
        match kind {
            EntryKind::File => Self::File { size },
            EntryKind::Directory => Self::Directory,
            EntryKind::Other => Self::Other,
        }
    }
}

fn reserved_name(name: &OsStr) -> bool {
    name.to_string_lossy().starts_with(RESOURCE_PREFIX) || name == "auth.json.lock"
}

struct State {
    roots: Vec<Root>,
    active: usize,
    cleanup_errors: Vec<io::Error>,
}

struct Root {
    io_gate: Arc<Mutex<()>>,
    slot: Slot,
    releases: u64,
    pinned_identity: Option<native::RootIdentity>,
    canonical_path: PathBuf,
}

#[derive(Clone)]
pub(crate) struct PinnedBoundary {
    pub(crate) boundary: FileToolBoundary,
    pins: Vec<(PathBuf, native::RootIdentity)>,
}

impl PinnedBoundary {
    fn pin(boundary: FileToolBoundary) -> Result<Self> {
        let canonical = boundary.canonicalize()?;
        let mut candidates = Vec::new();
        for root in canonical.write_space() {
            candidates.push(root.clone());
        }
        candidates.push(canonical.home.clone());
        for root in &canonical.read_only_roots {
            candidates.push(root.clone());
        }
        let mut pins = Vec::new();
        for dir in candidates {
            if pins.iter().any(|(existing, _)| existing == &dir) {
                continue;
            }
            if dir.is_dir() {
                let handle = native::open_root(&dir)?;
                if let Ok(identity) = native::root_identity(&handle) {
                    pins.push((dir, identity));
                }
            }
        }
        Ok(Self {
            boundary: canonical,
            pins,
        })
    }

    fn verify(&self) -> std::result::Result<(), FileError> {
        for (dir, expected) in &self.pins {
            let handle = native::open_root(dir).map_err(|_| {
                FileError::invalid("authorized file boundary is unavailable or changed identity")
            })?;
            let current = native::root_identity(&handle).map_err(|_| {
                FileError::invalid("authorized file boundary could not verify identity")
            })?;
            if &current != expected {
                return Err(FileError::invalid(
                    "authorized file boundary changed directory identity",
                ));
            }
        }
        Ok(())
    }
}

enum Slot {
    Open {
        handle: Option<File>,
        identity: Option<native::RootIdentity>,
        generation: u64,
    },
    Unavailable {
        last_identity: Option<native::RootIdentity>,
        generation: u64,
    },
}
impl Root {
    fn held(handle: File, canonical_path: PathBuf) -> Self {
        let identity = native::root_identity(&handle).ok();
        Self {
            io_gate: Arc::new(Mutex::new(())),
            slot: Slot::Open {
                identity,
                handle: Some(handle),
                generation: 0,
            },
            releases: 0,
            pinned_identity: identity,
            canonical_path,
        }
    }
    #[cfg(feature = "testing")]
    fn holds(&self) -> bool {
        matches!(
            self.slot,
            Slot::Open {
                handle: Some(_),
                ..
            }
        )
    }
    fn observes(&mut self, opened: &Result<File>, releases: u64) -> Result<u64> {
        let Ok(handle) = opened else {
            let (last_identity, generation) = match &self.slot {
                Slot::Open {
                    identity,
                    generation,
                    ..
                } => (*identity, *generation),
                Slot::Unavailable {
                    last_identity,
                    generation,
                } => (*last_identity, *generation),
            };
            self.slot = Slot::Unavailable {
                last_identity,
                generation,
            };
            return Ok(generation);
        };
        let observed = native::root_identity(handle).ok();
        let generation = match &self.slot {
            Slot::Open {
                identity,
                generation,
                ..
            } => match (*identity, observed) {
                (Some(served), Some(read)) if served == read => *generation,
                (_, None) => *generation,
                _ => generation + 1,
            },
            Slot::Unavailable {
                last_identity,
                generation,
            } => match (*last_identity, observed) {
                (Some(served), Some(read)) if served == read => *generation,
                _ => generation + 1,
            },
        };
        self.slot = Slot::Open {
            handle: (self.releases == releases)
                .then(|| handle.try_clone())
                .transpose()?,
            identity: observed,
            generation,
        };
        Ok(generation)
    }
}

pub struct FileStorage {
    own: Weak<FileStorage>,
    generation: Uuid,
    roots: Arc<Mutex<Vec<PathBuf>>>,
    state: Mutex<State>,
    stopping: CancellationToken,
    drained: Notify,
    ctx: Mutex<Option<Ctx>>,
    workspace_boundary: Mutex<Option<PinnedBoundary>>,
    workspace: Mutex<Option<Arc<WorkspaceFs>>>,
    write_locks: Arc<crate::workspace_tools::files::FileWriteCoordinator>,
    image_decode_budget: Arc<crate::file_storage::images::ImageDecodeBudget>,
    resolution_home: PathBuf,
    resolution_home_explicit: bool,
    mentions: Arc<MentionIndex>,
    target: crate::environment::MountTarget,
}

pub(crate) struct Operation(Arc<FileStorage>);
impl Drop for Operation {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().active -= 1;
        self.0.drained.notify_waiters();
    }
}

impl FileStorage {
    fn open(
        roots: Arc<Mutex<Vec<PathBuf>>>,
        resolution_home: PathBuf,
        resolution_home_explicit: bool,
        target: crate::environment::MountTarget,
    ) -> Result<Arc<Self>> {
        if cfg!(not(any(unix, windows))) {
            return Err(FileStorageError::Unsupported);
        }
        let handles = roots
            .lock()
            .unwrap()
            .iter()
            .map(|root| {
                let handle = native::open_root(root)?;
                let canonical = std::fs::canonicalize(root)?;
                Ok((handle, canonical))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Arc::new_cyclic(|own| Self {
            own: own.clone(),
            generation: Uuid::new_v4(),
            roots,
            state: Mutex::new(State {
                roots: handles
                    .into_iter()
                    .map(|(handle, canonical)| Root::held(handle, canonical))
                    .collect(),
                active: 0,
                cleanup_errors: Vec::new(),
            }),
            stopping: CancellationToken::new(),
            drained: Notify::new(),
            ctx: Mutex::new(None),
            workspace_boundary: Mutex::new(None),
            workspace: Mutex::new(None),
            write_locks: Arc::default(),
            image_decode_budget: Arc::default(),
            resolution_home,
            resolution_home_explicit,
            mentions: Arc::default(),
            target,
        }))
    }

    fn set_workspace_boundary(&self, boundary: Option<FileToolBoundary>) -> Result<()> {
        let pinned = boundary.map(PinnedBoundary::pin).transpose()?;
        *self.workspace_boundary.lock().unwrap() = pinned;
        self.workspace.lock().unwrap().take();
        Ok(())
    }

    async fn register_root(&self, root: PathBuf, cancel: &CancellationToken) -> Result<usize> {
        let owner = self.owner()?;
        let operation = {
            let mut state = self.state.lock().unwrap();
            self.check(cancel)?;
            state.active += 1;
            Operation(owner.clone())
        };
        let cancel = cancel.clone();
        tokio::task::spawn_blocking(move || {
            let _operation = operation;
            owner.check(&cancel)?;
            owner.register_observed(&root, &cancel)
        })
        .await?
    }

    fn register_observed(&self, root: &Path, cancel: &CancellationToken) -> Result<usize> {
        loop {
            self.check(cancel)?;
            let Some((index, gate, releases)) = self.observe(root) else {
                let opened = native::open_root(root);
                let canonical = std::fs::canonicalize(root);
                self.check(cancel)?;
                let mut state = self.state.lock().unwrap();
                let mut paths = self.roots.lock().unwrap();
                if paths.iter().any(|path| path == root) {
                    continue;
                }
                let index = paths.len();
                state.roots.push(Root::held(opened?, canonical?));
                paths.push(root.to_path_buf());
                return Ok(index);
            };
            let _gate = gate.lock().unwrap();
            self.check(cancel)?;
            let opened = native::open_root(root);
            self.check(cancel)?;
            let mut state = self.state.lock().unwrap();
            let Some(slot) = state.roots.get_mut(index) else {
                return Err(FileStorageError::InvalidPath("unknown authorized root"));
            };
            slot.observes(&opened, releases)?;
            return Ok(index);
        }
    }

    fn observe(&self, root: &Path) -> Option<(usize, Arc<Mutex<()>>, u64)> {
        let state = self.state.lock().unwrap();
        let paths = self.roots.lock().unwrap();
        paths.iter().position(|path| path == root).map(|index| {
            let slot = &state.roots[index];
            (index, slot.io_gate.clone(), slot.releases)
        })
    }

    fn release_root(&self, root: usize) {
        let mut state = self.state.lock().unwrap();
        if let Some(slot) = state.roots.get_mut(root) {
            slot.releases += 1;
            if let Slot::Open { handle, .. } = &mut slot.slot {
                *handle = None;
            }
        }
    }

    fn root_handle(&self, root: usize) -> Result<(File, u64)> {
        let (path, gate, releases) = {
            let state = self.state.lock().unwrap();
            let Some(slot) = state.roots.get(root) else {
                return Err(FileStorageError::InvalidPath("unknown authorized root"));
            };
            if let Slot::Open {
                handle: Some(handle),
                generation,
                ..
            } = &slot.slot
            {
                return Ok((handle.try_clone()?, *generation));
            }
            let path = self
                .roots
                .lock()
                .unwrap()
                .get(root)
                .cloned()
                .ok_or(FileStorageError::InvalidPath("unknown authorized root"))?;
            (path, slot.io_gate.clone(), slot.releases)
        };
        let _gate = gate.lock().unwrap();
        let opened = native::open_root(&path);
        let mut state = self.state.lock().unwrap();
        let Some(slot) = state.roots.get_mut(root) else {
            return Err(FileStorageError::InvalidPath("unknown authorized root"));
        };
        let generation = slot.observes(&opened, releases)?;
        opened.map(|handle| (handle, generation))
    }

    fn root_path_of(&self, root: usize) -> Result<PathBuf> {
        if self.stopping.is_cancelled() {
            return Err(FileStorageError::Closed);
        }
        self.roots
            .lock()
            .unwrap()
            .get(root)
            .cloned()
            .ok_or(FileStorageError::InvalidPath("unknown authorized root"))
    }

    fn path(&self, root: usize, relative: impl AsRef<Path>) -> Result<FilePath> {
        {
            let state = self.state.lock().unwrap();
            if self.stopping.is_cancelled() {
                return Err(FileStorageError::Closed);
            }
            if root >= state.roots.len() {
                return Err(FileStorageError::InvalidPath("unknown authorized root"));
            }
        }
        let mut path = PathBuf::new();
        for component in relative.as_ref().components() {
            let Component::Normal(name) = component else {
                return Err(FileStorageError::InvalidPath(
                    "expected a relative file path",
                ));
            };
            #[cfg(windows)]
            native::validate_component(name)?;
            if reserved_name(name) {
                return Err(FileStorageError::InvalidPath(
                    "reserved storage resource name",
                ));
            }
            path.push(name);
        }
        if path.as_os_str().is_empty() {
            return Err(FileStorageError::InvalidPath("file name is required"));
        }
        Ok(FilePath {
            generation: self.generation,
            root,
            relative: path,
        })
    }

    fn locate_path(&self, absolute: &Path) -> Result<FilePath> {
        let found = self
            .roots
            .lock()
            .unwrap()
            .iter()
            .enumerate()
            .filter_map(|(index, root)| {
                absolute
                    .strip_prefix(root)
                    .ok()
                    .map(|relative| (index, root.components().count(), relative.to_path_buf()))
            })
            .max_by_key(|(_, depth, _)| *depth);
        let (index, _, relative) = found.ok_or(FileStorageError::InvalidPath(
            "path is outside authorized roots",
        ))?;
        self.path(index, relative)
    }

    fn check(&self, cancel: &CancellationToken) -> Result<()> {
        if self.stopping.is_cancelled() {
            Err(FileStorageError::Closed)
        } else if cancel.is_cancelled() {
            Err(FileStorageError::Cancelled)
        } else {
            Ok(())
        }
    }

    fn owner(&self) -> Result<Arc<Self>> {
        self.own.upgrade().ok_or(FileStorageError::Closed)
    }

    fn admit(&self, path: &FilePath, cancel: &CancellationToken) -> Result<Operation> {
        let mut state = self.state.lock().unwrap();
        self.admitted(&mut state, path, cancel)
    }

    fn admitted(
        &self,
        state: &mut State,
        path: &FilePath,
        cancel: &CancellationToken,
    ) -> Result<Operation> {
        self.check(cancel)?;
        if path.generation != self.generation {
            return Err(FileStorageError::InvalidPath(
                "path belongs to another generation",
            ));
        }
        state.active += 1;
        Ok(Operation(self.owner()?))
    }

    async fn locate(
        &self,
        path: &FilePath,
        cancel: &CancellationToken,
    ) -> Result<(Operation, File, OsString)> {
        let operation = self.admit(path, cancel)?;
        let root = path.root;
        let relative = path.relative.clone();
        let owner = self.owner()?;
        let cancel = cancel.clone();
        let (parent, name) = tokio::task::spawn_blocking(move || -> Result<(File, OsString)> {
            owner.check(&cancel)?;
            let (root, _) = owner.root_handle(root)?;
            native::parent(root, &relative).map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    FileStorageError::MissingParent(error.to_string())
                } else {
                    FileStorageError::Io(error)
                }
            })
        })
        .await??;
        Ok((operation, parent, name))
    }

    async fn run<T, A>(&self, path: &FilePath, cancel: &CancellationToken, action: A) -> Result<T>
    where
        T: Send + 'static,
        A: FnOnce(File, u64, Arc<Self>, CancellationToken) -> Result<T> + Send + 'static,
    {
        let operation = self.admit(path, cancel)?;
        let root = path.root;
        let owner = self.owner()?;
        let cancel = cancel.clone();
        tokio::task::spawn_blocking(move || {
            let _operation = operation;
            owner.check(&cancel)?;
            let (root, generation) = owner.root_handle(root)?;
            action(root, generation, owner, cancel)
        })
        .await?
    }

    async fn create_directories(
        &self,
        path: &FilePath,
        cancel: &CancellationToken,
    ) -> Result<PathBuf> {
        let relative = path.relative.clone();
        let root_path = self.root_path_of(path.root)?;
        self.run(path, cancel, move |mut parent, _, owner, cancel| {
            for component in relative.components() {
                let Component::Normal(name) = component else {
                    return Err(FileStorageError::InvalidPath(
                        "expected a relative directory path",
                    ));
                };
                match native::entry_kind(&parent, name)? {
                    None | Some(EntryKind::Directory) => {}
                    Some(_) => return Err(FileStorageError::InvalidPath("expected a directory")),
                }
                parent = create_business_directory(&parent, name, &owner, &cancel)?;
            }
            Ok(root_path.join(&relative))
        })
        .await
    }

    async fn list_path(
        &self,
        path: &FilePath,
        cancel: &CancellationToken,
    ) -> Result<Vec<DirectoryEntry>> {
        let relative = path.relative.clone();
        self.run(path, cancel, move |root, _, _, _| {
            let directory = if relative.as_os_str().is_empty() {
                root
            } else {
                let (parent, name) = native::parent(root, &relative)?;
                native::open_directory(&parent, &name)?
            };
            let mut entries = business_entries(&directory)?;
            entries.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(entries)
        })
        .await
    }

    async fn remove_path(&self, path: &FilePath, cancel: &CancellationToken) -> Result<()> {
        let relative = path.relative.clone();
        self.run(path, cancel, move |root, _, owner, cancel| {
            let (parent, name) = match native::parent(root, &relative) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                result => result?,
            };
            match native::entry_kind(&parent, &name)? {
                Some(EntryKind::Directory) => {
                    remove_tree(&parent, &name, Tree::Business, &owner, &cancel)?
                }
                Some(kind) => {
                    absent_is_removed(remove_entry(&parent, &name, kind, &owner, &cancel))?
                }
                None => {}
            }
            native::sync_directory(&parent).map_err(FileStorageError::Unsynced)
        })
        .await
    }

    async fn close(&self) -> Result<()> {
        self.stopping.cancel();
        loop {
            let changed = self.drained.notified();
            {
                let mut state = self.state.lock().unwrap();
                if state.active == 0 {
                    state.roots.clear();
                    let errors = std::mem::take(&mut state.cleanup_errors);
                    return if errors.is_empty() {
                        Ok(())
                    } else {
                        Err(FileStorageError::Release(errors))
                    };
                }
            }
            changed.await;
        }
    }
}

#[cfg(all(test, any(unix, windows)))]
mod roots {
    use super::*;

    fn storage() -> (std::path::PathBuf, Arc<FileStorage>) {
        let directory =
            std::env::temp_dir().join(format!("dim-file-storage-root-{}", Uuid::new_v4()));
        let path = directory.join("project");
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(path.join("state.json"), b"first").unwrap();
        let storage = FileStorage::open(
            Arc::new(Mutex::new(Vec::new())),
            default_resolution_home(),
            false,
            crate::environment::MountTarget::Local,
        )
        .unwrap();
        (directory.canonicalize().unwrap(), storage)
    }

    #[test]
    fn a_generation_follows_the_directory_an_observation_reads() {
        let (directory, storage) = storage();
        let path = directory.join("project");
        let other = directory.join("other");
        std::fs::create_dir(&other).unwrap();
        let other_identity = native::root_identity(&native::open_root(&other).unwrap()).unwrap();
        let cancel = CancellationToken::new();
        let index = storage.register_observed(&path, &cancel).unwrap();
        let mut state = storage.state.lock().unwrap();
        let slot = &mut state.roots[index];
        let releases = slot.releases;
        assert_eq!(
            slot.observes(&native::open_root(&path), releases).unwrap(),
            0,
            "the directory the root serves keeps its generation"
        );
        assert_eq!(
            slot.observes(&native::open_root(&other), releases).unwrap(),
            1,
            "another directory starts a generation"
        );
        slot.observes(
            &Err(FileStorageError::Io(io::Error::from(
                io::ErrorKind::NotFound,
            ))),
            releases,
        )
        .unwrap();
        assert!(
            matches!(
                &slot.slot,
                Slot::Unavailable {
                    last_identity: Some(served),
                    generation: 1,
                } if *served == other_identity
            ),
            "an observation that could not open the path refuses every lease and names the directory it served"
        );
        assert_eq!(
            slot.observes(&native::open_root(&other), releases).unwrap(),
            1,
            "reading the directory the root served again admits its leases"
        );
        assert_eq!(
            slot.observes(&native::open_root(&path), releases).unwrap(),
            2,
            "a directory the root did not serve before starts a generation"
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn an_observation_a_release_overtook_installs_no_descriptor() {
        let (directory, storage) = storage();
        let path = directory.join("project");
        let cancel = CancellationToken::new();
        let index = storage.register_observed(&path, &cancel).unwrap();
        let (_, _, releases) = storage.observe(&path).expect("a registered root");
        storage.release_root(index);
        let opened = native::open_root(&path);
        let mut state = storage.state.lock().unwrap();
        let slot = &mut state.roots[index];
        assert_eq!(
            slot.observes(&opened, releases).unwrap(),
            0,
            "the release keeps the generation it served"
        );
        assert!(!slot.holds(), "the release keeps holding no descriptor");
        drop(state);
        let (_, _, releases) = storage.observe(&path).expect("a registered root");
        let opened = native::open_root(&path);
        let mut state = storage.state.lock().unwrap();
        let slot = &mut state.roots[index];
        slot.observes(&opened, releases).unwrap();
        assert!(slot.holds(), "an observation after the release holds it");
        std::fs::remove_dir_all(&directory).unwrap();
    }
}

pub(crate) enum ReplacementMode {
    Native(Option<FsPermissions>),
    #[cfg(not(unix))]
    ReadOnly,
}

fn replace_file(
    parent: &File,
    name: &OsString,
    mode: ReplacementMode,
    owner: &Arc<FileStorage>,
    cancel: &CancellationToken,
    write: impl FnOnce(&mut File, &FileStorage, &CancellationToken) -> Result<()>,
) -> Result<()> {
    #[cfg(not(unix))]
    let read_only = matches!(mode, ReplacementMode::ReadOnly);
    let existing = native::permissions(parent, name)?;
    let permissions = match mode {
        ReplacementMode::Native(permissions) => permissions.or(existing),
        #[cfg(not(unix))]
        ReplacementMode::ReadOnly => existing,
    };
    let (temporary_directory, mut temp) = create_temporary(parent, name, permissions.as_ref())?;
    let result = (|| {
        write(&mut temp, owner, cancel)?;
        #[cfg(not(unix))]
        let permissions = if read_only {
            let mut attributes = match permissions {
                Some(attributes) => attributes,
                None => temp.metadata()?.permissions(),
            };
            attributes.set_readonly(true);
            Some(attributes)
        } else {
            permissions
        };
        if let Some(permissions) = permissions {
            temp.set_permissions(permissions)?;
        }
        temp.sync_all()?;
        native::replace(&temp, &temporary_directory, name, parent, name)?;
        sync_replacement_checked(&temp, &temporary_directory, parent, name)
            .map_err(FileStorageError::Unsynced)
    })();
    if result
        .as_ref()
        .is_err_and(|error| !matches!(error, FileStorageError::Unsynced(_)))
        && let Err(cleanup) = native::remove(&temporary_directory, name)
        && cleanup.kind() != io::ErrorKind::NotFound
    {
        return Err(FileStorageError::Cleanup {
            operation: Box::new(result.unwrap_err()),
            cleanup,
        });
    }
    result
}

#[derive(Debug, thiserror::Error)]
#[error("file exceeds read byte limit")]
struct ReadLimitExceeded;

fn read(
    parent: &File,
    name: &OsString,
    owner: &FileStorage,
    cancel: &CancellationToken,
    limit: usize,
) -> Result<Vec<u8>> {
    let mut file = native::read_user_file(parent, name)?;
    if file.metadata()?.len() > limit as u64 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, ReadLimitExceeded).into());
    }
    let mut bytes = Vec::new();
    let mut chunk = [0; 64 * 1024];
    loop {
        owner.check(cancel)?;
        let count = file.read(&mut chunk)?;
        if count == 0 {
            return Ok(bytes);
        }
        if count > limit.saturating_sub(bytes.len()) {
            return Err(io::Error::new(io::ErrorKind::InvalidData, ReadLimitExceeded).into());
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
}

fn create_business_directory(
    parent: &File,
    name: &OsStr,
    owner: &Arc<FileStorage>,
    cancel: &CancellationToken,
) -> Result<File> {
    let (locks, _temporary) = native::directories(parent)?;
    if native::linked(parent, name, &locks)? {
        return Err(FileStorageError::InvalidPath("reserved storage directory"));
    }
    let marker = native::create_key(&locks, OsStr::new("auth.json.lock"))?;
    match native::open_key(&locks, name) {
        Ok(key) if native::same_identity(&key, &marker)? => {
            return Err(FileStorageError::InvalidPath("reserved storage lock"));
        }
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    owner.check(cancel)?;
    native::create_directory(parent, name)?;
    let directory = native::open_directory(parent, name)?;
    native::sync_directory(parent).map_err(FileStorageError::Unsynced)?;
    Ok(directory)
}

fn physical_lock_waiting(
    parent: &File,
    name: &OsString,
    owner: &Arc<FileStorage>,
    cancel: &CancellationToken,
) -> Result<(OsString, PhysicalLock)> {
    loop {
        owner.check(cancel)?;
        match physical_lock(parent, name, owner) {
            Err(FileStorageError::Locked) => std::thread::sleep(Duration::from_millis(50)),
            result => return result,
        }
    }
}

fn physical_lock(
    parent: &File,
    name: &OsString,
    owner: &Arc<FileStorage>,
) -> Result<(OsString, PhysicalLock)> {
    let name = native::target_name(parent, name)?;
    native::permissions(parent, &name)?;
    for _ in 0..2 {
        if let Some(lock) = lock_name(parent, &name, owner)? {
            return Ok((name, lock));
        }
    }
    Err(FileStorageError::Locked)
}

fn lock_name(
    parent: &File,
    name: &OsStr,
    storage: &Arc<FileStorage>,
) -> Result<Option<PhysicalLock>> {
    let (locks, _temporary) = native::directories(parent)?;
    if native::linked(parent, name, &locks)? {
        return Err(FileStorageError::InvalidPath("reserved storage directory"));
    }
    let Some(alias_lock) = lock_key(&locks, name, native::create_key)? else {
        return Ok(None);
    };
    let marker_key = native::create_key(&locks, OsStr::new("auth.json.lock"))?;
    if native::same_identity(alias_lock.file(), &marker_key)? {
        return Err(FileStorageError::InvalidPath("reserved storage lock"));
    }
    let auth_key = native::create_key(&locks, OsStr::new("auth.json"))?;
    if native::same_identity(alias_lock.file(), &auth_key)? {
        return account_lock(parent, alias_lock, storage).map(Some);
    }
    Ok(Some(PhysicalLock {
        file: alias_lock.into_file(),
        _alias_lock: None,
        account_parent: None,
        owner: None,
        storage: Arc::downgrade(storage),
    }))
}

fn lock_key(
    locks: &File,
    name: &OsStr,
    open: fn(&File, &OsStr) -> io::Result<File>,
) -> Result<Option<HeldKey>> {
    let key = match open(locks, name) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    #[cfg(test)]
    before_key_lock(name);
    match key.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Err(FileStorageError::Locked),
        Err(TryLockError::Error(_)) if !native::linked(locks, name, &key)? => return Ok(None),
        Err(TryLockError::Error(error)) => return Err(error.into()),
    }
    let key = HeldKey(Some(key));
    Ok(native::linked(locks, name, key.file())?.then_some(key))
}

fn create_temporary(
    parent: &File,
    name: &OsString,
    permissions: Option<&FsPermissions>,
) -> Result<(File, File)> {
    for attempt in 0..2 {
        let (locks, temporary) = native::directories(parent)?;
        absent_is_removed(native::remove(&temporary, name))?;
        match native::create_temp(&temporary, name, parent, name, permissions) {
            Ok(file) => return Ok((temporary, file)),
            Err(error)
                if attempt == 1
                    || native::linked(&locks, OsStr::new(TEMPORARY_DIRECTORY), &temporary)? =>
            {
                return Err(error.into());
            }
            Err(_) => {}
        }
    }
    unreachable!("the second attempt returns")
}

fn business_entries(directory: &File) -> Result<Vec<DirectoryEntry>> {
    let entries = remaining_entries(directory)?;
    let reserved = native::reserved(directory)?;
    Ok(entries
        .into_iter()
        .filter(|(entry, identity)| {
            !reserved_name(&entry.name) && !reserved.iter().flatten().any(|id| id == identity)
        })
        .map(|(entry, _)| entry)
        .collect())
}

#[derive(Clone, Copy)]
enum Tree<'a> {
    Business,
    Leftover { locks: &'a File },
}

fn removal_entries(directory: &File, tree: Tree) -> Result<Vec<DirectoryEntry>> {
    let entries = remaining_entries(directory)?;
    if let Tree::Leftover { .. } = tree {
        return Ok(entries.into_iter().map(|(entry, _)| entry).collect());
    }
    let [locks, marker] = native::reserved(directory)?;
    let resources = [
        (LOCK_DIRECTORY, locks, EntryKind::Directory),
        ("auth.json.lock", marker, EntryKind::File),
    ];
    let mut entries: Vec<_> = entries
        .into_iter()
        .filter_map(|(entry, identity)| {
            let names = |(name, id, _): &(&str, Option<native::Identity>, EntryKind)| {
                entry.name == *name || id.as_ref() == Some(&identity)
            };
            if resources
                .iter()
                .any(|resource| names(resource) && entry.kind == resource.2)
            {
                return None;
            }
            let leftover = reserved_name(&entry.name) || resources.iter().any(names);
            Some((leftover, entry))
        })
        .collect();
    entries.sort_by_key(|(leftover, _)| !leftover);
    Ok(entries.into_iter().map(|(_, entry)| entry).collect())
}

fn clear_lock_leftovers(
    directory: &File,
    owner: &Arc<FileStorage>,
    cancel: &CancellationToken,
) -> Result<()> {
    let locks_name = OsStr::new(LOCK_DIRECTORY);
    match native::entry_kind(directory, locks_name)? {
        Some(EntryKind::Directory) => {}
        Some(_) => return absent_is_removed(native::remove(directory, locks_name)),
        None => return Ok(()),
    }
    let Some(locks) = native::reserved_directory(directory, locks_name)? else {
        return Ok(());
    };
    let temporary_name = OsStr::new(TEMPORARY_DIRECTORY);
    match native::entry_kind(&locks, temporary_name)? {
        Some(EntryKind::File) => remove_key(
            &locks,
            None,
            temporary_name,
            native::open_key,
            owner,
            cancel,
        )?,
        Some(EntryKind::Other) => {
            absent_is_removed(native::remove_other(&locks, temporary_name))?;
        }
        Some(EntryKind::Directory) | None => {}
    }
    for (entry, _) in remaining_entries(&locks)? {
        owner.check(cancel)?;
        match entry.kind {
            EntryKind::File => {}
            EntryKind::Other => absent_is_removed(native::remove_other(&locks, &entry.name))?,
            EntryKind::Directory => remove_tree(
                &locks,
                &entry.name,
                Tree::Leftover { locks: &locks },
                owner,
                cancel,
            )?,
        }
    }
    Ok(())
}

fn remove_entry(
    parent: &File,
    name: &OsString,
    kind: EntryKind,
    owner: &Arc<FileStorage>,
    cancel: &CancellationToken,
) -> Result<()> {
    if kind != EntryKind::File {
        return Ok(native::remove_other(parent, name)?);
    }
    match physical_lock_waiting(parent, name, owner, cancel) {
        Ok((name, _lock)) => {
            owner.check(cancel)?;
            native::remove(parent, &name)?;
            let _ = remove_format_marker(parent, &name);
            Ok(())
        }
        Err(error)
            if !matches!(
                native::reserved_directory(parent, OsStr::new(LOCK_DIRECTORY)),
                Ok(Some(locks)) if key_is_temporary_directory(&locks, name)
            ) =>
        {
            Err(error)
        }
        Err(_) => {
            native::permissions(parent, name)?;
            owner.check(cancel)?;
            Ok(native::remove(parent, name)?)
        }
    }
}

fn key_is_temporary_directory(locks: &File, name: &OsStr) -> bool {
    matches!(
        native::reserved_directory(locks, OsStr::new(TEMPORARY_DIRECTORY)),
        Ok(Some(temporary)) if matches!(native::linked(locks, name, &temporary), Ok(true))
    )
}

fn remove_tree(
    parent: &File,
    name: &OsString,
    tree: Tree,
    owner: &Arc<FileStorage>,
    cancel: &CancellationToken,
) -> Result<()> {
    struct Level {
        name: OsString,
        entries: std::vec::IntoIter<DirectoryEntry>,
    }
    let entries = |directory: &File| {
        if let Tree::Business = tree {
            clear_lock_leftovers(directory, owner, cancel)?;
        }
        Ok::<_, FileStorageError>(removal_entries(directory, tree)?.into_iter())
    };
    'tree: loop {
        let mut directory = match native::subdirectory(parent, name, tree) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            result => result?,
        };
        if let Tree::Leftover { locks } = tree
            && native::linked(locks, OsStr::new(TEMPORARY_DIRECTORY), &directory)?
        {
            return Ok(());
        }
        let mut levels = vec![Level {
            name: name.clone(),
            entries: entries(&directory)?,
        }];
        let mut ancestors = native::Ancestors::default();
        while let Some(level) = levels.last_mut() {
            owner.check(cancel)?;
            let Some(entry) = level.entries.next() else {
                if let Tree::Business = tree {
                    remove_resources(&directory, owner, cancel)?;
                }
                let name = levels.pop().expect("emptied level").name;
                if levels.is_empty() {
                    return absent_is_removed(native::remove_directory(parent, &name));
                }
                directory = match ancestors.pop(&directory) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue 'tree,
                    result => result?,
                };
                absent_is_removed(native::remove_directory(&directory, &name))?;
                continue;
            };
            if entry.kind != EntryKind::Directory {
                absent_is_removed(match tree {
                    Tree::Business => {
                        remove_entry(&directory, &entry.name, entry.kind, owner, cancel)
                    }
                    Tree::Leftover { .. } => {
                        native::remove(&directory, &entry.name).map_err(FileStorageError::from)
                    }
                })?;
                continue;
            }
            match native::subdirectory(&directory, &entry.name, tree) {
                Ok(child) => {
                    let entries = entries(&child)?;
                    ancestors.push(std::mem::replace(&mut directory, child))?;
                    levels.push(Level {
                        name: entry.name,
                        entries,
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        unreachable!("emptying the target directory returns")
    }
}

fn remove_resources(
    directory: &File,
    owner: &Arc<FileStorage>,
    cancel: &CancellationToken,
) -> Result<()> {
    if native::entry_kind(directory, OsStr::new("auth.json.lock"))?.is_some() {
        let (locks, _temporary) = native::directories(directory)?;
        let Some(_account) = lock_key(&locks, OsStr::new("auth.json"), native::create_key)? else {
            return Err(FileStorageError::Locked);
        };
        if !reclaim_account(directory)? {
            return Err(FileStorageError::Locked);
        }
    }
    let Some(locks) = native::reserved_directory(directory, OsStr::new(LOCK_DIRECTORY))? else {
        return Ok(());
    };
    let temporary_name = OsStr::new(TEMPORARY_DIRECTORY);
    let temporary = native::reserved_directory(&locks, temporary_name)?;
    for (entry, _) in remaining_entries(&locks)? {
        match entry.kind {
            EntryKind::File => remove_key(
                &locks,
                temporary.as_ref(),
                &entry.name,
                native::open_key,
                owner,
                cancel,
            )?,
            EntryKind::Other => absent_is_removed(native::remove_other(&locks, &entry.name))?,
            EntryKind::Directory => {}
        }
    }
    if let Some(temporary) = &temporary {
        for (entry, _) in remaining_entries(temporary)? {
            remove_key(
                &locks,
                Some(temporary),
                &entry.name,
                native::create_key,
                owner,
                cancel,
            )?;
        }
        absent_is_removed(native::remove_directory(&locks, temporary_name))?;
    }
    absent_is_removed(native::remove_directory(
        directory,
        OsStr::new(LOCK_DIRECTORY),
    ))
}

fn remove_key(
    locks: &File,
    temporary: Option<&File>,
    name: &OsStr,
    open: fn(&File, &OsStr) -> io::Result<File>,
    owner: &Arc<FileStorage>,
    cancel: &CancellationToken,
) -> Result<()> {
    let key = match lock_key(locks, name, open) {
        Ok(Some(key)) => Some(key),
        Ok(None) => return Ok(()),
        Err(FileStorageError::Io(error)) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(());
        }
        Err(_) if key_is_temporary_directory(locks, name) => None,
        Err(error) => return Err(error),
    };
    if let Some(temporary) = temporary {
        let name = name.to_os_string();
        match native::entry_kind(temporary, &name)? {
            Some(EntryKind::Directory) => {
                remove_tree(temporary, &name, Tree::Leftover { locks }, owner, cancel)?;
            }
            Some(_) => absent_is_removed(native::remove(temporary, &name))?,
            None => {}
        }
    }
    if key.is_none() {
        return Ok(());
    }
    absent_is_removed(native::remove(locks, name))
}

fn remaining_entries(directory: &File) -> io::Result<Vec<(DirectoryEntry, native::Identity)>> {
    match native::entries(directory) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        result => result,
    }
}

fn absent_is_removed(result: std::result::Result<(), impl Into<FileStorageError>>) -> Result<()> {
    match result.map_err(Into::into) {
        Err(FileStorageError::Io(error)) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

pub(crate) async fn list_root_relative(
    files: &FileStorage,
    root: usize,
    relative: &Path,
    cancel: &CancellationToken,
) -> Result<Vec<DirectoryEntry>> {
    let path = if relative.as_os_str().is_empty() {
        FilePath {
            generation: files.generation,
            root,
            relative: PathBuf::new(),
        }
    } else {
        files.path(root, relative)?
    };
    files.list_path(&path, cancel).await
}

pub fn release_root(files: &FileStorage, root: usize) {
    files.release_root(root);
}

#[derive(Clone)]
pub struct FileStoragePlugin {
    roots: Arc<Mutex<Vec<PathBuf>>>,
    target: Option<crate::environment::MountTarget>,
    plugin_name: String,
    workspace_boundary: Option<FileToolBoundary>,
    resolution_home: Option<PathBuf>,
}
impl FileStoragePlugin {
    pub fn new(roots: Vec<PathBuf>) -> Self {
        Self {
            roots: Arc::new(Mutex::new(roots)),
            target: None,
            plugin_name: "FileStorage".into(),
            workspace_boundary: None,
            resolution_home: None,
        }
    }

    pub fn for_target(roots: Vec<PathBuf>, target: crate::environment::MountTarget) -> Self {
        let plugin_name = target.plugin_name("FileStorage");
        Self {
            roots: Arc::new(Mutex::new(roots)),
            target: Some(target),
            plugin_name,
            workspace_boundary: None,
            resolution_home: None,
        }
    }

    pub fn with_mount_target(mut self, target: crate::environment::MountTarget) -> Self {
        self.plugin_name = target.plugin_name("FileStorage");
        self.target = Some(target);
        self
    }

    pub fn workspace_boundary(mut self, boundary: FileToolBoundary) -> Self {
        self.workspace_boundary = Some(boundary);
        self
    }

    pub fn resolution_home(mut self, home: PathBuf) -> Self {
        self.resolution_home = Some(home);
        self
    }
}

fn default_resolution_home() -> PathBuf {
    crate::host_platform::process_home()
}

pub(crate) fn pinned_boundary(storage: &FileStorage) -> Option<FileToolBoundary> {
    storage
        .workspace_boundary
        .lock()
        .unwrap()
        .as_ref()
        .map(|pinned| pinned.boundary.clone())
}

pub(crate) fn verify_pinned_boundary(
    storage: &FileStorage,
) -> std::result::Result<Option<FileToolBoundary>, FileError> {
    let pinned = storage.workspace_boundary.lock().unwrap().clone();
    match pinned {
        Some(pinned) => {
            pinned.verify()?;
            Ok(Some(pinned.boundary))
        }
        None => Ok(None),
    }
}

pub fn check_workspace_boundary(
    storage: &FileStorage,
    path: &Path,
) -> std::result::Result<(), FileError> {
    let Some(boundary) = verify_pinned_boundary(storage)? else {
        return Ok(());
    };
    let canonical = std::fs::canonicalize(path).or_else(|_| {
        crate::host_platform::canonical_prefix(path.to_path_buf()).map_err(std::io::Error::other)
    })?;
    if boundary
        .write_space()
        .any(|root| canonical.starts_with(root))
    {
        Ok(())
    } else {
        Err(FileError::invalid(
            "cwd is outside the configured workspace roots",
        ))
    }
}

pub(crate) fn verify_registered_roots(storage: &FileStorage) -> Vec<PathBuf> {
    let entries: Vec<(PathBuf, PathBuf, Option<native::RootIdentity>)> = {
        let state = storage.state.lock().unwrap();
        let paths = storage.roots.lock().unwrap();
        paths
            .iter()
            .zip(state.roots.iter())
            .map(|(path, root)| {
                (
                    path.clone(),
                    root.canonical_path.clone(),
                    root.pinned_identity,
                )
            })
            .collect()
    };
    let mut verified = Vec::with_capacity(entries.len());
    for (path, canonical, expected) in entries {
        let Ok(handle) = native::open_root(&path) else {
            continue;
        };
        if let Some(expected) = expected
            && native::root_identity(&handle).ok() != Some(expected)
        {
            continue;
        }
        verified.push(canonical);
    }
    verified
}
impl Plugin for FileStoragePlugin {
    type Deps = ();
    fn name(&self) -> &str {
        &self.plugin_name
    }
    async fn apply(&self, ctx: &Ctx, (): Self::Deps) -> rutis::Result {
        let roots = self.roots.clone();
        let resolution_home_explicit =
            self.resolution_home.is_some() || self.workspace_boundary.is_some();
        let resolution_home = self
            .resolution_home
            .clone()
            .or_else(|| self.workspace_boundary.as_ref().map(|b| b.home.clone()))
            .unwrap_or_else(default_resolution_home);
        let workspace_boundary = self.workspace_boundary.clone();
        let target = self
            .target
            .clone()
            .unwrap_or(crate::environment::MountTarget::Local);
        let storage = tokio::task::spawn_blocking(move || -> Result<Arc<FileStorage>> {
            let storage =
                FileStorage::open(roots, resolution_home, resolution_home_explicit, target)?;
            storage.set_workspace_boundary(workspace_boundary)?;
            Ok(storage)
        })
        .await
        .map_err(|error| rutis::Error::from(ErrorKind::PluginFailed(error.into())))?
        .map_err(|error| rutis::Error::from(ErrorKind::PluginFailed(error.into())))?;
        *storage.ctx.lock().unwrap() = Some(ctx.clone());
        let owner = storage.clone();
        ctx.effect(move || async move {
            owner
                .close()
                .await
                .map_err(|error| rutis::Error::from(ErrorKind::PluginFailed(error.into())))
        })?;
        if self
            .target
            .as_ref()
            .is_none_or(crate::environment::MountTarget::is_local)
        {
            ctx.provide(FileStorageRoots::new(storage.clone()))?;
        }
        match &self.target {
            Some(target) => crate::environment::provide_targeted_marked_service(
                ctx,
                target,
                crate::environment::SERVICE_FILE_STORAGE,
                storage,
            )?,
            None => {
                ctx.provide_as::<FileStorage>(storage)?;
            }
        }
        Ok(())
    }
}

struct PhysicalLock {
    file: File,
    _alias_lock: Option<File>,
    account_parent: Option<File>,
    owner: Option<Vec<u8>>,
    storage: Weak<FileStorage>,
}
impl Drop for PhysicalLock {
    fn drop(&mut self) {
        if let Some(parent) = &self.account_parent
            && let Err(error) = release_account(parent, &self.file, self.owner.as_deref())
        {
            if let Some(owner) = self.owner.take() {
                ABANDONED_MARKERS.lock().unwrap().push(owner);
            }
            if let Some(storage) = self.storage.upgrade() {
                storage.state.lock().unwrap().cleanup_errors.push(error);
            }
        }
        if let Err(error) = self._alias_lock.as_ref().unwrap_or(&self.file).unlock()
            && let Some(storage) = self.storage.upgrade()
        {
            storage.state.lock().unwrap().cleanup_errors.push(error);
        }
    }
}

struct HeldKey(Option<File>);
impl HeldKey {
    fn file(&self) -> &File {
        self.0.as_ref().expect("held lock key")
    }
    fn into_file(mut self) -> File {
        self.0.take().expect("held lock key")
    }
}
impl Drop for HeldKey {
    fn drop(&mut self) {
        if let Some(file) = &self.0 {
            let _ = file.unlock();
        }
    }
}

fn account_lock(
    parent: &File,
    alias_lock: HeldKey,
    storage: &Arc<FileStorage>,
) -> Result<PhysicalLock> {
    let account_parent = parent.try_clone()?;
    let name = OsStr::new("auth.json.lock");
    for _ in 0..2 {
        match native::create_account_file(parent, name) {
            Ok(file) => {
                let mut lock = PhysicalLock {
                    file,
                    _alias_lock: Some(alias_lock.into_file()),
                    account_parent: Some(account_parent),
                    owner: None,
                    storage: Arc::downgrade(storage),
                };
                let millis = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_err(io::Error::other)?
                    .as_millis();
                let owner =
                    format!("{}\n{millis}\n{}\n", std::process::id(), Uuid::new_v4()).into_bytes();
                lock.file.write_all(&owner)?;
                lock.file.sync_all()?;
                lock.owner = Some(owner);
                return Ok(lock);
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if !reclaim_account(parent)? {
                    return Err(FileStorageError::Locked);
                }
            }
            Err(error) => return Err(error.into()),
        }
    }
    Err(FileStorageError::Locked)
}

static ABANDONED_MARKERS: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());

fn reclaim_account(parent: &File) -> io::Result<bool> {
    let name = OsString::from("auth.json.lock");
    let mut file = match native::read_account_file(parent, &name) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(error),
    };
    let observed = file.metadata()?;
    let mut owner = Vec::new();
    (&mut file).take(256).read_to_end(&mut owner)?;
    let mut fields = owner.split(|byte| *byte == b'\n');
    let pid = fields.next().unwrap_or_default();
    let pid = std::str::from_utf8(pid)
        .ok()
        .filter(|pid| !pid.is_empty() && pid.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|pid| pid.parse::<u32>().ok())
        .filter(|pid| *pid > 0);
    let created_at = fields
        .next()
        .and_then(|field| std::str::from_utf8(field).ok())
        .and_then(|field| field.parse::<u64>().ok());
    let abandoned = ABANDONED_MARKERS.lock().unwrap().contains(&owner);
    if !abandoned {
        let age = SystemTime::now()
            .duration_since(observed.modified()?)
            .unwrap_or_default();
        if age <= Duration::from_secs(30) {
            return Ok(false);
        }
        if let (Some(pid), Some(created_at)) = (pid, created_at)
            && native::process_owns_marker(pid, created_at)?
        {
            return Ok(false);
        }
    }
    let mut current = match native::read_account_file(parent, &name) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(error),
    };
    if !native::same_identity(&file, &current)?
        || observed.modified()? != current.metadata()?.modified()?
    {
        return Ok(false);
    }
    let mut current_owner = Vec::new();
    (&mut current).take(256).read_to_end(&mut current_owner)?;
    if current_owner != owner {
        return Ok(false);
    }
    if let Err(error) = native::remove_account(parent, &name, &current)
        && error.kind() != io::ErrorKind::NotFound
    {
        return Err(error);
    }
    if abandoned {
        ABANDONED_MARKERS
            .lock()
            .unwrap()
            .retain(|record| *record != owner);
    }
    Ok(true)
}

fn release_account(parent: &File, owned: &File, owner: Option<&[u8]>) -> io::Result<()> {
    let name = OsString::from("auth.json.lock");
    let mut current = match native::read_account_file(parent, &name) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let observed = owned.metadata()?;
    if !native::same_identity(owned, &current)?
        || observed.modified()? != current.metadata()?.modified()?
    {
        return Ok(());
    }
    if let Some(owner) = owner {
        let mut bytes = Vec::new();
        (&mut current)
            .take(owner.len() as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes != owner {
            return Ok(());
        }
    }
    let latest = match native::read_account_file(parent, &name) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if native::same_identity(owned, &latest)?
        && observed.modified()? == latest.metadata()?.modified()?
    {
        native::remove_account(parent, &name, &latest)?;
    }
    Ok(())
}
#[cfg(unix)]
mod native {
    use super::*;
    #[cfg(any(target_os = "illumos", target_os = "solaris"))]
    use libc::___errno as errno_location;
    #[cfg(any(target_os = "android", target_os = "netbsd", target_os = "openbsd"))]
    use libc::__errno as errno_location;
    #[cfg(not(any(
        target_vendor = "apple",
        target_os = "freebsd",
        target_os = "android",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "illumos",
        target_os = "solaris",
        target_os = "haiku",
        target_os = "aix",
        target_os = "nto"
    )))]
    use libc::__errno_location as errno_location;
    #[cfg(any(target_vendor = "apple", target_os = "freebsd"))]
    use libc::__error as errno_location;
    #[cfg(target_os = "nto")]
    use libc::__get_errno_ptr as errno_location;
    #[cfg(target_os = "aix")]
    use libc::_Errno as errno_location;
    #[cfg(target_os = "haiku")]
    use libc::_errnop as errno_location;
    use std::{
        ffi::{CStr, CString, OsStr},
        os::{
            fd::{AsRawFd, FromRawFd, IntoRawFd},
            unix::{
                ffi::OsStrExt,
                fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
            },
        },
    };

    pub type Identity = (u64, u64);
    pub(super) type RootIdentity = (u64, u64);

    pub(super) fn root_identity(file: &File) -> io::Result<RootIdentity> {
        let metadata = file.metadata()?;
        Ok((metadata.dev(), metadata.ino()))
    }

    fn c_name(name: &OsStr) -> io::Result<CString> {
        CString::new(name.as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))
    }

    fn directory(parent: &File, name: &OsStr) -> io::Result<File> {
        let directory_name = c_name(name)?;
        let created = unsafe { libc::mkdirat(parent.as_raw_fd(), directory_name.as_ptr(), 0o700) };
        if created < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error);
            }
        } else {
            parent.sync_all()?;
        }
        open(parent, name, libc::O_RDONLY | libc::O_DIRECTORY, 0)
    }
    pub fn directories(parent: &File) -> io::Result<(File, File)> {
        let locks = directory(parent, OsStr::new(LOCK_DIRECTORY))?;
        let temporary = directory(&locks, OsStr::new(TEMPORARY_DIRECTORY))?;
        Ok((locks, temporary))
    }
    pub fn create_directory(parent: &File, name: &OsStr) -> io::Result<()> {
        let name = c_name(name)?;
        if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) } < 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error);
            }
        }
        Ok(())
    }
    pub fn sync_directory(directory: &File) -> io::Result<()> {
        directory.sync_all()
    }
    pub fn create_key(parent: &File, name: &OsStr) -> io::Result<File> {
        let mut attempts = 2;
        loop {
            let created = open(
                parent,
                name,
                libc::O_RDWR | libc::O_CREAT | libc::O_EXCL,
                0o600,
            );
            let file = match created {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    open(parent, name, libc::O_RDWR, 0)
                }
                created => created,
            };
            attempts -= 1;
            match file {
                Err(error) if error.kind() == io::ErrorKind::NotFound && attempts > 0 => {}
                file => return regular(file?),
            }
        }
    }

    fn same_inode(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
        a.dev() == b.dev() && a.ino() == b.ino()
    }
    pub(super) fn same_identity(a: &File, b: &File) -> io::Result<bool> {
        Ok(same_inode(&a.metadata()?, &b.metadata()?))
    }
    pub fn linked(directory: &File, name: &OsStr, file: &File) -> io::Result<bool> {
        let Some(entry) = stat(directory, name)? else {
            return Ok(false);
        };
        let file = file.metadata()?;
        Ok(identity(&entry) == (file.dev(), file.ino()))
    }
    pub(super) fn target_name(_: &File, name: &OsString) -> io::Result<OsString> {
        Ok(name.clone())
    }
    pub(super) fn create_account_file(parent: &File, name: &OsStr) -> io::Result<File> {
        open(
            parent,
            name,
            libc::O_RDWR | libc::O_CREAT | libc::O_EXCL,
            0o600,
        )
    }
    pub(super) fn read_account_file(parent: &File, name: &OsString) -> io::Result<File> {
        read_file(parent, name)
    }
    pub(super) fn remove_account(parent: &File, name: &OsString, _: &File) -> io::Result<()> {
        remove(parent, name)
    }
    pub(super) fn process_owns_marker(pid: u32, created_at: u64) -> io::Result<bool> {
        let Ok(pid) = libc::pid_t::try_from(pid) else {
            return Ok(false);
        };
        if unsafe { libc::kill(pid, 0) } != 0 {
            let error = io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(libc::ESRCH | libc::EPERM) => Ok(false),
                _ => Err(error),
            };
        }
        match process_started_at(pid) {
            Ok(started) => Ok(started <= created_at),
            Err(error) if error.kind() == io::ErrorKind::Unsupported => Ok(true),
            Err(error)
                if error.raw_os_error() == Some(libc::ESRCH)
                    || matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
                    ) =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) fn process_started_at(pid: libc::pid_t) -> io::Result<u64> {
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of_val(&info) as libc::c_int;
        let inspected = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                (&mut info as *mut libc::proc_bsdinfo).cast(),
                size,
            )
        };
        if inspected != size {
            return Err(io::Error::last_os_error());
        }
        Ok(info.pbi_start_tvsec * 1000 + info.pbi_start_tvusec / 1000)
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub(super) fn process_started_at(pid: libc::pid_t) -> io::Result<u64> {
        let invalid = || io::Error::new(io::ErrorKind::InvalidData, "invalid process start time");
        let stat = std::fs::read(format!("/proc/{pid}/stat"))?;
        let stat = String::from_utf8_lossy(&stat);
        let ticks = stat
            .rsplit_once(')')
            .and_then(|(_, fields)| fields.split_whitespace().nth(19))
            .and_then(|value| value.parse::<u64>().ok())
            .ok_or_else(invalid)?;
        let boot = std::fs::read_to_string("/proc/stat")?
            .lines()
            .find_map(|line| line.strip_prefix("btime "))
            .and_then(|value| value.parse::<u64>().ok())
            .ok_or_else(invalid)?;
        let frequency = u64::try_from(unsafe { libc::sysconf(libc::_SC_CLK_TCK) })
            .ok()
            .filter(|value| *value > 0)
            .ok_or_else(invalid)?;
        boot.checked_mul(1000)
            .and_then(|boot| {
                ticks
                    .checked_mul(1000)?
                    .checked_div(frequency)?
                    .checked_add(boot)
            })
            .ok_or_else(invalid)
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
    pub(super) fn process_started_at(_: libc::pid_t) -> io::Result<u64> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "process start time is unavailable on this platform",
        ))
    }

    fn open(
        parent: &File,
        name: &OsStr,
        flags: libc::c_int,
        mode: libc::c_uint,
    ) -> io::Result<File> {
        let name = c_name(name)?;
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                name.as_ptr(),
                flags | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK,
                mode,
            )
        };
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(unsafe { File::from_raw_fd(fd) })
        }
    }
    fn regular(file: File) -> io::Result<File> {
        if file.metadata()?.is_file() {
            Ok(file)
        } else {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a regular file",
            ))
        }
    }
    pub fn open_root(path: &Path) -> Result<File> {
        if !path.is_absolute() {
            return Err(FileStorageError::InvalidPath(
                "authorized roots must be absolute",
            ));
        }
        let mut root = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open("/")?;
        for component in path.components() {
            match component {
                Component::RootDir => {}
                Component::Normal(name) => {
                    root = open(&root, name, libc::O_RDONLY | libc::O_DIRECTORY, 0)?
                }
                _ => return Err(FileStorageError::InvalidPath("invalid authorized root")),
            }
        }
        Ok(root)
    }
    pub fn parent(mut root: File, path: &Path) -> io::Result<(File, OsString)> {
        let mut components = path.iter().peekable();
        while let Some(name) = components.next() {
            if components.peek().is_none() {
                return Ok((root, name.to_os_string()));
            }
            root = open_directory(&root, name)?;
        }
        unreachable!("validated file path")
    }
    pub fn open_directory(parent: &File, name: &OsStr) -> io::Result<File> {
        let next = open(parent, name, libc::O_RDONLY | libc::O_DIRECTORY, 0)?;
        match reserved_directory(parent, OsStr::new(LOCK_DIRECTORY))? {
            Some(reserved) if same_inode(&next.metadata()?, &reserved.metadata()?) => Err(
                io::Error::new(io::ErrorKind::InvalidInput, "reserved storage directory"),
            ),
            _ => Ok(next),
        }
    }
    pub fn subdirectory(parent: &File, name: &OsStr, tree: Tree<'_>) -> io::Result<File> {
        let directory = match tree {
            Tree::Business => open_directory(parent, name)?,
            Tree::Leftover { .. } => open(parent, name, libc::O_RDONLY | libc::O_DIRECTORY, 0)?,
        };
        if directory.metadata()?.dev() != parent.metadata()?.dev() {
            return Err(io::Error::new(
                io::ErrorKind::CrossesDevices,
                "directory on another filesystem",
            ));
        }
        Ok(directory)
    }
    pub fn reserved_directory(directory: &File, name: &OsStr) -> io::Result<Option<File>> {
        match open(directory, name, libc::O_RDONLY | libc::O_DIRECTORY, 0) {
            Ok(locks) => Ok(Some(locks)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
    pub fn open_key(locks: &File, name: &OsStr) -> io::Result<File> {
        regular(open(locks, name, libc::O_RDWR, 0)?)
    }
    #[expect(
        clippy::unnecessary_cast,
        reason = "`st_dev` is 32-bit on macOS and 64-bit on Linux, so its cast is needed on one and lints on the other; `st_ino` is 64-bit on both"
    )]
    fn identity(stat: &libc::stat) -> Identity {
        (stat.st_dev as u64, stat.st_ino as u64)
    }
    fn kind(stat: &libc::stat) -> EntryKind {
        match stat.st_mode & libc::S_IFMT {
            libc::S_IFREG => EntryKind::File,
            libc::S_IFDIR => EntryKind::Directory,
            _ => EntryKind::Other,
        }
    }
    pub fn file_stat(parent: &File, name: &OsStr) -> Result<FileStat> {
        let Some(stat) = stat(parent, name)? else {
            return Ok(FileStat::Missing);
        };
        if reserved(parent)?
            .into_iter()
            .flatten()
            .any(|id| id == identity(&stat))
        {
            return Err(FileStorageError::InvalidPath("reserved storage resource"));
        }
        Ok(FileStat::from_entry(kind(&stat), stat.st_size as u64))
    }
    pub fn entry_kind(parent: &File, name: &OsStr) -> io::Result<Option<EntryKind>> {
        Ok(stat(parent, name)?.as_ref().map(kind))
    }
    pub fn reserved(directory: &File) -> io::Result<[Option<Identity>; 2]> {
        let entry =
            |name| Ok::<_, io::Error>(stat(directory, OsStr::new(name))?.as_ref().map(identity));
        Ok([entry(LOCK_DIRECTORY)?, entry("auth.json.lock")?])
    }
    pub fn entries(directory: &File) -> io::Result<Vec<(DirectoryEntry, Identity)>> {
        let mut entries = Vec::new();
        for name in names(directory)? {
            if let Some(stat) = stat(directory, &name)? {
                let identity = identity(&stat);
                entries.push((
                    DirectoryEntry {
                        name,
                        kind: kind(&stat),
                    },
                    identity,
                ));
            }
        }
        Ok(entries)
    }
    fn names(directory: &File) -> io::Result<Vec<OsString>> {
        let fd = open(
            directory,
            OsStr::new("."),
            libc::O_RDONLY | libc::O_DIRECTORY,
            0,
        )?
        .into_raw_fd();
        let stream = unsafe { libc::fdopendir(fd) };
        if stream.is_null() {
            let error = io::Error::last_os_error();
            drop(unsafe { File::from_raw_fd(fd) });
            return Err(error);
        }
        struct Stream(*mut libc::DIR);
        impl Drop for Stream {
            fn drop(&mut self) {
                unsafe { libc::closedir(self.0) };
            }
        }
        let stream = Stream(stream);
        let mut names = Vec::new();
        loop {
            unsafe { *errno_location() = 0 };
            let entry = unsafe { libc::readdir(stream.0) };
            if entry.is_null() {
                let error = io::Error::last_os_error();
                return match error.raw_os_error() {
                    Some(0) => Ok(names),
                    _ => Err(error),
                };
            }
            let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) }.to_bytes();
            if name != b"." && name != b".." {
                names.push(OsStr::from_bytes(name).to_os_string());
            }
        }
    }
    pub fn read_file(parent: &File, name: &OsString) -> io::Result<File> {
        regular(open(parent, name, libc::O_RDONLY, 0)?)
    }
    pub fn read_user_file(parent: &File, name: &OsString) -> io::Result<File> {
        let file = read_file(parent, name)?;
        let observed = file.metadata()?;
        if let Some(account_lock) = stat(parent, OsStr::new("auth.json.lock"))?
            && observed.dev() as libc::dev_t == account_lock.st_dev
            && observed.ino() == account_lock.st_ino
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "reserved storage lock",
            ));
        }
        Ok(file)
    }
    pub fn create_temp(
        parent: &File,
        name: &OsString,
        _: &File,
        _: &OsString,
        permissions: Option<&FsPermissions>,
    ) -> io::Result<File> {
        let mode = permissions.map_or(0o666, |permissions| permissions.mode() & 0o777);
        regular(open(
            parent,
            name,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
            mode,
        )?)
    }
    fn stat(parent: &File, name: &OsStr) -> io::Result<Option<libc::stat>> {
        let name = c_name(name)?;
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        let result = unsafe {
            libc::fstatat(
                parent.as_raw_fd(),
                name.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if result < 0 {
            let error = io::Error::last_os_error();
            return if error.kind() == io::ErrorKind::NotFound {
                Ok(None)
            } else {
                Err(error)
            };
        }
        Ok(Some(unsafe { stat.assume_init() }))
    }
    pub fn permissions(parent: &File, name: &OsString) -> io::Result<Option<FsPermissions>> {
        let Some(stat) = stat(parent, name)? else {
            return Ok(None);
        };
        if stat.st_mode & libc::S_IFMT != libc::S_IFREG {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a regular file",
            ));
        }
        if let Some(account_lock) = self::stat(parent, OsStr::new("auth.json.lock"))?
            && stat.st_dev == account_lock.st_dev
            && stat.st_ino == account_lock.st_ino
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "reserved storage lock",
            ));
        }
        #[allow(
            clippy::unnecessary_cast,
            reason = "`st_mode` is `u16` on macOS and `u32` on Linux: the cast is needed on one and lints on the other"
        )]
        let mode = stat.st_mode as u32 & 0o7777;
        Ok(Some(FsPermissions::from_mode(mode)))
    }
    pub fn sync_replacement(_: &File, source: &File, target: &File) -> io::Result<()> {
        let target_sync = target.sync_all();
        let source_sync = source.sync_all();
        target_sync?;
        source_sync
    }
    pub fn replace(
        _: &File,
        source_parent: &File,
        source: &OsString,
        target_parent: &File,
        target: &OsString,
    ) -> io::Result<()> {
        let source = c_name(source)?;
        let target = c_name(target)?;
        let result = unsafe {
            libc::renameat(
                source_parent.as_raw_fd(),
                source.as_ptr(),
                target_parent.as_raw_fd(),
                target.as_ptr(),
            )
        };
        if result == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    fn unlink(parent: &File, name: &OsStr, flags: libc::c_int) -> io::Result<()> {
        let name = c_name(name)?;
        let result = unsafe { libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), flags) };
        if result == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    pub fn remove(parent: &File, name: &OsStr) -> io::Result<()> {
        unlink(parent, name, 0)
    }
    pub fn remove_other(parent: &File, name: &OsStr) -> io::Result<()> {
        match stat(parent, name)? {
            None => Ok(()),
            Some(stat) if kind(&stat) == EntryKind::Other => remove(parent, name),
            Some(_) => Err(io::Error::other("entry replaced during removal")),
        }
    }
    pub fn remove_directory(parent: &File, name: &OsStr) -> io::Result<()> {
        unlink(parent, name, libc::AT_REMOVEDIR)
    }
    #[derive(Default)]
    pub struct Ancestors(Vec<(u64, u64)>);
    impl Ancestors {
        pub fn push(&mut self, directory: File) -> io::Result<()> {
            let metadata = directory.metadata()?;
            self.0.push((metadata.dev(), metadata.ino()));
            Ok(())
        }
        pub fn pop(&mut self, child: &File) -> io::Result<File> {
            let entered_from = self.0.pop().expect("a directory removal descended from");
            let parent = open(
                child,
                OsStr::new(".."),
                libc::O_RDONLY | libc::O_DIRECTORY,
                0,
            )?;
            let metadata = parent.metadata()?;
            if (metadata.dev(), metadata.ino()) != entered_from {
                return Err(io::Error::other("directory moved during removal"));
            }
            Ok(parent)
        }
    }

    #[cfg(test)]
    #[test]
    fn private_temporary_file_creation() {
        const PROBE: &str = "DIM_FILE_STORAGE_TEMP_PRIVACY_PROBE";
        if let Some(directory) = std::env::var_os(PROBE) {
            unsafe { libc::umask(0o022) };
            let parent = File::open(directory).unwrap();
            assert_eq!(
                parent.metadata().unwrap().permissions().mode() & 0o777,
                0o755
            );
            for (name, permissions, expected) in [
                ("private", Some(FsPermissions::from_mode(0o600)), 0o600),
                ("new", None, 0o644),
            ] {
                let name = OsString::from(name);
                let mut file =
                    create_temp(&parent, &name, &parent, &name, permissions.as_ref()).unwrap();
                assert_eq!(
                    file.metadata().unwrap().permissions().mode() & 0o777,
                    expected
                );
                file.write_all(b"private contents").unwrap();
                assert_eq!(
                    file.metadata().unwrap().permissions().mode() & 0o777,
                    expected
                );
            }
            return;
        }
        let directory = std::env::temp_dir().join(format!("file-storage-{}", Uuid::new_v4()));
        std::fs::create_dir(&directory).unwrap();
        std::fs::set_permissions(&directory, FsPermissions::from_mode(0o755)).unwrap();
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "file_storage::native::private_temporary_file_creation",
                "--nocapture",
            ])
            .env(PROBE, &directory)
            .output()
            .unwrap();
        let contents = std::fs::read(directory.join("private"));
        std::fs::remove_dir_all(directory).unwrap();
        assert!(
            child.status.success(),
            "{}{}",
            String::from_utf8_lossy(&child.stdout),
            String::from_utf8_lossy(&child.stderr)
        );
        assert_eq!(contents.unwrap(), b"private contents");
    }
}

#[cfg(test)]
thread_local! {
    static IN_FORMAT_MARKER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
static FAIL_SYNC_REPLACEMENT: Mutex<Vec<OsString>> = Mutex::new(Vec::new());

#[cfg(test)]
pub(super) fn fail_next_sync_replacement(name: &OsStr) {
    FAIL_SYNC_REPLACEMENT
        .lock()
        .unwrap()
        .push(name.to_os_string());
}

fn sync_replacement_checked(
    file: &File,
    source: &File,
    target: &File,
    name: &OsStr,
) -> io::Result<()> {
    #[cfg(test)]
    if !IN_FORMAT_MARKER.with(std::cell::Cell::get) {
        let mut names = FAIL_SYNC_REPLACEMENT.lock().unwrap();
        if let Some(index) = names.iter().position(|hooked| hooked == name) {
            names.swap_remove(index);
            return Err(io::Error::other("injected sync_replacement failure"));
        }
    }
    let _ = name;
    native::sync_replacement(file, source, target)
}

#[cfg(test)]
static BEFORE_KEY_LOCK: Mutex<Vec<(OsString, KeyLockHook)>> = Mutex::new(Vec::new());
#[cfg(test)]
type KeyLockHook = Box<dyn FnOnce() + Send>;

#[cfg(test)]
fn before_key_lock(name: &OsStr) {
    let hook = {
        let mut hooks = BEFORE_KEY_LOCK.lock().unwrap();
        let index = hooks.iter().position(|(hooked, _)| hooked == name);
        index.map(|index| hooks.swap_remove(index).1)
    };
    if let Some(hook) = hook {
        hook();
    }
}

#[cfg(test)]
#[test]
fn lock_keys_stay_exclusive_across_concurrent_directory_removal() {
    struct Fixture(PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let root = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(format!("file-storage-race-{}", Uuid::new_v4()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = Fixture(root.clone());
    let storage = FileStorage::open(
        Arc::new(Mutex::new(vec![root.clone()])),
        root.clone(),
        true,
        crate::environment::MountTarget::Local,
    )
    .unwrap();
    let directory = |name: &str| {
        std::fs::create_dir(root.join(name)).unwrap();
        let parent = native::open_root(&root).unwrap();
        let directory = native::open_directory(&parent, OsStr::new(name)).unwrap();
        let key = OsString::from(format!("key-{}", Uuid::new_v4()));
        drop(physical_lock(&directory, &key, &storage).unwrap());
        (directory, key)
    };
    let on_key_lock = |name: &OsString, hook: KeyLockHook| {
        BEFORE_KEY_LOCK.lock().unwrap().push((name.clone(), hook));
    };
    let held = Arc::new(Mutex::new(Vec::new()));
    let remove_and_relock = |directory: &File, name: &OsString| -> KeyLockHook {
        let directory = directory.try_clone().unwrap();
        let (name, storage, held) = (name.clone(), storage.clone(), held.clone());
        Box::new(move || {
            remove_resources(&directory, &storage, &CancellationToken::new()).unwrap();
            let (_, lock) = physical_lock(&directory, &name, &storage).unwrap();
            held.lock().unwrap().push(lock);
        })
    };

    let (locker, name) = directory("locker");
    on_key_lock(&name, remove_and_relock(&locker, &name));
    assert!(matches!(
        physical_lock(&locker, &name, &storage),
        Err(FileStorageError::Locked)
    ));

    let (remover, name) = directory("remover");
    on_key_lock(&name, remove_and_relock(&remover, &name));
    let removal = remove_resources(&remover, &storage, &CancellationToken::new());
    assert!(
        matches!(&removal, Err(FileStorageError::Io(error)) if error.kind() == io::ErrorKind::DirectoryNotEmpty),
        "{removal:?}"
    );
    assert!(matches!(
        physical_lock(&remover, &name, &storage),
        Err(FileStorageError::Locked)
    ));

    let (writer, name) = directory("writer");
    let written = OsString::from(format!("written-{}", Uuid::new_v4()));
    let writing = Arc::new(Mutex::new(None));
    on_key_lock(&name, {
        let (directory, written) = (writer.try_clone().unwrap(), written.clone());
        let (storage, writing) = (storage.clone(), writing.clone());
        Box::new(move || {
            let lock = physical_lock(&directory, &written, &storage).unwrap();
            let temporary = create_temporary(&directory, &written, None).unwrap();
            *writing.lock().unwrap() = Some((lock, temporary));
        })
    });
    assert!(matches!(
        remove_resources(&writer, &storage, &CancellationToken::new()),
        Err(FileStorageError::Locked)
    ));
    let (_lock, (temporary, temp)) = writing.lock().unwrap().take().unwrap();
    native::replace(&temp, &temporary, &written, &writer, &written).unwrap();
    assert!(root.join("writer").join(&written).is_file());
}

#[cfg(windows)]
pub(crate) mod windows;
#[cfg(windows)]
use windows as native;

#[cfg(not(any(unix, windows)))]
use unsupported as native;

#[cfg(not(any(unix, windows)))]
mod unsupported {
    use super::*;
    pub fn open_root(_: &Path) -> Result<File> {
        Err(FileStorageError::Unsupported)
    }
    fn unsupported() -> io::Error {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "file storage requires a Unix or Windows host",
        )
    }
    pub fn parent(_: File, _: &Path) -> io::Result<(File, OsString)> {
        Err(unsupported())
    }
    pub fn read_user_file(_: &File, _: &OsString) -> io::Result<File> {
        Err(unsupported())
    }
    pub fn create_temp(
        _: &File,
        _: &OsString,
        _: &File,
        _: &OsString,
        _: Option<&FsPermissions>,
    ) -> io::Result<File> {
        Err(unsupported())
    }
    pub fn directories(_: &File) -> io::Result<(File, File)> {
        Err(unsupported())
    }
    pub fn create_directory(_: &File, _: &OsStr) -> io::Result<()> {
        Err(unsupported())
    }
    pub fn sync_directory(_: &File) -> io::Result<()> {
        Err(unsupported())
    }
    pub fn create_key(_: &File, _: &OsStr) -> io::Result<File> {
        Err(unsupported())
    }
    pub fn linked(_: &File, _: &OsStr, _: &File) -> io::Result<bool> {
        Err(unsupported())
    }
    pub fn permissions(_: &File, _: &OsString) -> io::Result<Option<FsPermissions>> {
        Err(unsupported())
    }
    pub fn replace(_: &File, _: &File, _: &OsString, _: &File, _: &OsString) -> io::Result<()> {
        Err(unsupported())
    }
    pub fn remove(_: &File, _: &OsStr) -> io::Result<()> {
        Err(unsupported())
    }
    pub fn remove_other(_: &File, _: &OsStr) -> io::Result<()> {
        Err(unsupported())
    }
    pub type Identity = ();
    pub(super) type RootIdentity = ();
    pub(super) fn root_identity(_: &File) -> io::Result<RootIdentity> {
        Err(unsupported())
    }
    pub fn open_directory(_: &File, _: &OsStr) -> io::Result<File> {
        Err(unsupported())
    }
    pub fn subdirectory(_: &File, _: &OsStr, _: Tree<'_>) -> io::Result<File> {
        Err(unsupported())
    }
    pub fn reserved_directory(_: &File, _: &OsStr) -> io::Result<Option<File>> {
        Err(unsupported())
    }
    pub fn open_key(_: &File, _: &OsStr) -> io::Result<File> {
        Err(unsupported())
    }
    pub fn file_stat(_: &File, _: &OsStr) -> Result<FileStat> {
        Err(FileStorageError::Unsupported)
    }
    pub fn entry_kind(_: &File, _: &OsStr) -> io::Result<Option<EntryKind>> {
        Err(unsupported())
    }
    pub fn reserved(_: &File) -> io::Result<[Option<Identity>; 2]> {
        Err(unsupported())
    }
    pub fn entries(_: &File) -> io::Result<Vec<(DirectoryEntry, Identity)>> {
        Err(unsupported())
    }
    pub fn remove_directory(_: &File, _: &OsStr) -> io::Result<()> {
        Err(unsupported())
    }
    #[derive(Default)]
    pub struct Ancestors;
    impl Ancestors {
        pub fn push(&mut self, _: File) -> io::Result<()> {
            Err(unsupported())
        }
        pub fn pop(&mut self, _: &File) -> io::Result<File> {
            Err(unsupported())
        }
    }
    pub fn same_identity(_: &File, _: &File) -> io::Result<bool> {
        Err(unsupported())
    }
    pub fn create_account_file(_: &File, _: &OsStr) -> io::Result<File> {
        Err(unsupported())
    }
    pub fn read_account_file(_: &File, _: &OsString) -> io::Result<File> {
        Err(unsupported())
    }
    pub fn remove_account(_: &File, _: &OsString, _: &File) -> io::Result<()> {
        Err(unsupported())
    }
    pub fn process_owns_marker(_: u32, _: u64) -> io::Result<bool> {
        Err(unsupported())
    }
    pub fn target_name(_: &File, _: &OsString) -> io::Result<OsString> {
        Err(unsupported())
    }
    pub fn sync_replacement(_: &File, _: &File, _: &File) -> io::Result<()> {
        Err(unsupported())
    }
}
