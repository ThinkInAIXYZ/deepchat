use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[cfg(unix)]
fn current_euid() -> u32 {
    // SAFETY: geteuid is a thread-safe syscall with no preconditions.
    unsafe { libc::geteuid() }
}

pub(crate) fn session_temp_root_name() -> String {
    #[cfg(unix)]
    {
        format!("dim-s-{}", current_euid())
    }
    #[cfg(not(unix))]
    {
        String::from("dim-s")
    }
}

fn normalize_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        super::sandbox_policy::strip_verbatim_prefix(&path)
    }
    #[cfg(not(windows))]
    {
        path
    }
}

fn canonical_temp_base() -> io::Result<PathBuf> {
    Ok(normalize_path(fs::canonicalize(std::env::temp_dir())?))
}

pub(crate) fn session_temp_root_paths() -> Vec<PathBuf> {
    let name = session_temp_root_name();
    let mut paths = Vec::new();
    let raw = normalize_path(std::env::temp_dir()).join(&name);
    paths.push(raw);
    if let Ok(canonical) = canonical_temp_base() {
        let resolved = canonical.join(&name);
        if !paths.contains(&resolved) {
            paths.push(resolved);
        }
    }
    paths
}

fn short_random_hex() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..8].to_owned()
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir(path)
    }
}

fn validate_owned_dir(path: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "sandbox temp root is not a real directory: {}",
                path.display()
            ),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if meta.uid() != current_euid() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "sandbox temp root is owned by another user: {}",
                    path.display()
                ),
            ));
        }
        if meta.permissions().mode() & 0o777 != 0o700 {
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("sandbox temp root is a reparse point: {}", path.display()),
            ));
        }
    }
    Ok(())
}

fn ensure_root_dir(root: &Path) -> io::Result<()> {
    match create_private_dir(root) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => validate_owned_dir(root),
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
fn restore_tree_permissions(root: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(meta) = fs::symlink_metadata(root) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    if meta.is_dir() {
        let _ = fs::set_permissions(root, fs::Permissions::from_mode(0o700));
        if let Ok(entries) = fs::read_dir(root) {
            for entry in entries.flatten() {
                restore_tree_permissions(&entry.path());
            }
        }
    } else {
        let _ = fs::set_permissions(root, fs::Permissions::from_mode(0o600));
    }
}

pub(crate) fn remove_tree(path: &Path) {
    if path.as_os_str().is_empty() {
        return;
    }
    #[cfg(unix)]
    {
        if let Err(error) = fs::remove_dir_all(path)
            && error.kind() != io::ErrorKind::NotFound
        {
            restore_tree_permissions(path);
            let _ = fs::remove_dir_all(path);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = fs::remove_dir_all(path);
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn create_stubs_dir(parent: &Path) -> io::Result<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let dir = parent.join("stubs");
    create_private_dir(&dir)?;
    let stub_dir = dir.join("d");
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o000).create(&stub_dir)?;
    }
    let stub_file = dir.join("f");
    fs::write(&stub_file, b"")?;
    fs::set_permissions(&stub_file, fs::Permissions::from_mode(0o000))?;
    Ok(dir)
}

struct FileLock(File);

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

pub(crate) fn root_lock_path(root: &Path) -> Option<PathBuf> {
    let parent = root.parent()?;
    let mut name = root.file_name()?.to_os_string();
    name.push(".lock");
    Some(parent.join(name))
}

#[cfg(unix)]
fn same_file_identity(file: &File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(fd_meta) = file.metadata() else {
        return false;
    };
    let Ok(path_meta) = fs::symlink_metadata(path) else {
        return false;
    };
    !path_meta.file_type().is_symlink()
        && path_meta.is_file()
        && fd_meta.dev() == path_meta.dev()
        && fd_meta.ino() == path_meta.ino()
}

fn open_root_lock_file(lock_path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        if let Ok(meta) = fs::symlink_metadata(lock_path) {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            if meta.file_type().is_symlink()
                || !meta.is_file()
                || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!(
                        "sandbox temp root lock is not a regular file: {}",
                        lock_path.display()
                    ),
                ));
            }
        }
    }
    let file = options.open(lock_path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "sandbox temp root lock is not a regular file: {}",
                lock_path.display()
            ),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if meta.uid() != current_euid() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "sandbox temp root lock is owned by another user: {}",
                    lock_path.display()
                ),
            ));
        }
        if meta.permissions().mode() & 0o777 != 0o600 {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(file)
}

fn lock_root(root: &Path) -> io::Result<FileLock> {
    let lock_path = root_lock_path(root).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("sandbox temp root has no parent: {}", root.display()),
        )
    })?;
    #[cfg(unix)]
    {
        for _ in 0..16 {
            let file = open_root_lock_file(&lock_path)?;
            file.lock()?;
            if same_file_identity(&file, &lock_path) {
                let _ = file.set_modified(std::time::SystemTime::now());
                return Ok(FileLock(file));
            }
        }
        Err(io::Error::other(format!(
            "sandbox temp root lock kept changing: {}",
            lock_path.display()
        )))
    }
    #[cfg(not(unix))]
    {
        let file = open_root_lock_file(&lock_path)?;
        file.lock()?;
        let _ = file.set_modified(std::time::SystemTime::now());
        Ok(FileLock(file))
    }
}

fn sweep_stale_locked(root: &Path, remove_empty_root: bool) {
    if validate_owned_dir(root).is_err() {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut lock_entries = Vec::new();
    let mut dir_entries = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = entry.file_name().into_string().ok() else {
            continue;
        };
        if let Some(id) = name.strip_suffix(".lock") {
            if !id.is_empty() {
                lock_entries.push((id.to_owned(), path));
            }
        } else if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            dir_entries.push((name, path));
        }
    }
    for (id, lock_path) in lock_entries {
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW);
        }
        let Ok(file) = options.open(&lock_path) else {
            continue;
        };
        if file.try_lock().is_err() {
            continue;
        }
        #[cfg(unix)]
        if !same_file_identity(&file, &lock_path) {
            continue;
        }
        let locked = FileLock(file);
        remove_tree(&root.join(&id));
        #[cfg(unix)]
        {
            if same_file_identity(&locked.0, &lock_path) {
                let _ = fs::remove_file(&lock_path);
            }
            drop(locked);
        }
        #[cfg(not(unix))]
        {
            drop(locked);
            let _ = fs::remove_file(&lock_path);
        }
    }
    for (id, dir_path) in dir_entries {
        if !root.join(format!("{id}.lock")).exists() {
            remove_tree(&dir_path);
        }
    }
    if remove_empty_root {
        let _ = fs::remove_dir(root);
    }
}

pub(crate) fn sweep_stale_in_root(root: &Path) {
    if fs::symlink_metadata(root).is_err() {
        return;
    }
    let Ok(_root_lock) = lock_root(root) else {
        return;
    };
    sweep_stale_locked(root, true);
}

pub(crate) fn sweep_stale_session_temps() {
    if let Ok(base) = canonical_temp_base() {
        sweep_stale_in_root(&base.join(session_temp_root_name()));
    }
}

fn cleanup_instance(root: PathBuf, dir: PathBuf, lock_path: PathBuf, lock_file: Option<FileLock>) {
    if !dir.as_os_str().is_empty() {
        remove_tree(&dir);
    }
    let _root_lock = (!root.as_os_str().is_empty())
        .then(|| lock_root(&root).ok())
        .flatten();
    #[cfg(unix)]
    {
        if !lock_path.as_os_str().is_empty()
            && lock_file
                .as_ref()
                .is_none_or(|lock| same_file_identity(&lock.0, &lock_path))
        {
            let _ = fs::remove_file(&lock_path);
        }
        drop(lock_file);
    }
    #[cfg(not(unix))]
    {
        drop(lock_file);
        if !lock_path.as_os_str().is_empty() {
            let _ = fs::remove_file(&lock_path);
        }
    }
    if !root.as_os_str().is_empty() {
        let _ = fs::remove_dir(&root);
    }
}

struct InstanceLease {
    root: PathBuf,
    dir: PathBuf,
    lock_path: PathBuf,
    lock_file: Option<FileLock>,
    #[cfg(all(unix, not(target_os = "macos")))]
    stubs: PathBuf,
}

impl InstanceLease {
    fn create() -> io::Result<Self> {
        let base = canonical_temp_base()?;
        Self::create_in_root(base.join(session_temp_root_name()))
    }

    fn create_in_root(root: PathBuf) -> io::Result<Self> {
        let _root_lock = lock_root(&root)?;
        ensure_root_dir(&root)?;
        sweep_stale_locked(&root, false);
        let (id, lock_path, lock_file) = create_instance_lock(&root)?;
        let dir = root.join(&id);
        if let Err(error) = create_private_dir(&dir) {
            #[cfg(unix)]
            {
                let _ = fs::remove_file(&lock_path);
                drop(lock_file);
            }
            #[cfg(not(unix))]
            {
                drop(lock_file);
                let _ = fs::remove_file(&lock_path);
            }
            return Err(error);
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        let stubs = match create_stubs_dir(&dir) {
            Ok(stubs) => stubs,
            Err(error) => {
                remove_tree(&dir);
                let _ = fs::remove_file(&lock_path);
                drop(lock_file);
                return Err(error);
            }
        };
        Ok(Self {
            root,
            dir,
            lock_path,
            lock_file: Some(lock_file),
            #[cfg(all(unix, not(target_os = "macos")))]
            stubs,
        })
    }

    fn cleanup_now(&mut self) {
        let dir = std::mem::take(&mut self.dir);
        let lock_path = std::mem::take(&mut self.lock_path);
        let root = std::mem::take(&mut self.root);
        let lock_file = self.lock_file.take();
        cleanup_instance(root, dir, lock_path, lock_file);
    }
}

impl Drop for InstanceLease {
    fn drop(&mut self) {
        if self.dir.as_os_str().is_empty() && self.lock_path.as_os_str().is_empty() {
            return;
        }
        let dir = std::mem::take(&mut self.dir);
        let lock_path = std::mem::take(&mut self.lock_path);
        let root = std::mem::take(&mut self.root);
        let lock_file = self.lock_file.take();
        let cleanup = move || cleanup_instance(root, dir, lock_path, lock_file);
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn_blocking(cleanup)),
            Err(_) => cleanup(),
        }
    }
}

fn create_instance_lock(root: &Path) -> io::Result<(String, PathBuf, FileLock)> {
    for _ in 0..16 {
        let id = short_random_hex();
        let lock_path = root.join(format!("{id}.lock"));
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&lock_path) {
            Ok(file) => {
                file.try_lock().map_err(|error| {
                    let _ = fs::remove_file(&lock_path);
                    io::Error::other(format!("failed locking sandbox temp instance: {error}"))
                })?;
                return Ok((id, lock_path, FileLock(file)));
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate unique sandbox temp instance",
    ))
}

pub(crate) struct SessionTempDir {
    path: PathBuf,
    #[cfg(all(unix, not(target_os = "macos")))]
    sandbox_name: String,
    lease: Arc<InstanceLease>,
    #[cfg(windows)]
    capability_sid: String,
}

impl SessionTempDir {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    pub(crate) fn sandbox_name(&self) -> &str {
        &self.sandbox_name
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    pub(crate) fn stubs(&self) -> &Path {
        &self.lease.stubs
    }

    #[cfg(windows)]
    pub(crate) fn capability_sid(&self) -> &str {
        &self.capability_sid
    }

    fn remove_now(mut self) {
        let path = std::mem::take(&mut self.path);
        remove_tree(&path);
    }
}

impl Drop for SessionTempDir {
    fn drop(&mut self) {
        let path = std::mem::take(&mut self.path);
        if path.as_os_str().is_empty() {
            return;
        }
        let lease = self.lease.clone();
        let cleanup = move || {
            remove_tree(&path);
            drop(lease);
        };
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn_blocking(cleanup)),
            Err(_) => cleanup(),
        }
    }
}

#[derive(Default)]
struct PoolState {
    instance: Option<Arc<InstanceLease>>,
    sessions: HashMap<String, Arc<SessionTempDir>>,
}

#[derive(Default)]
pub(crate) struct SandboxTempPool {
    state: Arc<Mutex<PoolState>>,
}

impl SandboxTempPool {
    pub(crate) async fn acquire(&self, scope: &str) -> io::Result<Arc<SessionTempDir>> {
        let state = self.state.clone();
        let scope = scope.to_owned();
        tokio::task::spawn_blocking(move || Self::acquire_sync(&state, &scope))
            .await
            .map_err(|error| io::Error::other(error.to_string()))?
    }

    fn acquire_sync(state: &Mutex<PoolState>, scope: &str) -> io::Result<Arc<SessionTempDir>> {
        let mut guard = state.lock().unwrap();
        if let Some(existing) = guard.sessions.get(scope).cloned() {
            if existing.path.is_dir() {
                return Ok(existing);
            }
            if existing.lease.dir.is_dir() {
                match create_private_dir(&existing.path) {
                    Ok(()) => return Ok(existing),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        if existing.path.is_dir() {
                            return Ok(existing);
                        }
                    }
                    Err(error) => return Err(error),
                }
            }
            guard.sessions.remove(scope);
            if guard
                .instance
                .as_ref()
                .is_some_and(|lease| Arc::ptr_eq(lease, &existing.lease))
            {
                guard.instance = None;
            }
        }
        let lease = match &guard.instance {
            Some(lease) if lease.dir.is_dir() => lease.clone(),
            _ => {
                let created = Arc::new(InstanceLease::create()?);
                guard.instance = Some(created.clone());
                created
            }
        };
        let (path, _sandbox_name) = create_session_dir(&lease.dir)?;
        let entry = Arc::new(SessionTempDir {
            path,
            #[cfg(all(unix, not(target_os = "macos")))]
            sandbox_name: _sandbox_name,
            lease,
            #[cfg(windows)]
            capability_sid: super::windows_sandbox::write_restricted::cap::random_capability_sid(),
        });
        guard.sessions.insert(scope.to_owned(), entry.clone());
        Ok(entry)
    }

    pub(crate) async fn release(&self, scope: &str) {
        let removed = self.state.lock().unwrap().sessions.remove(scope);
        if let Some(entry) = removed {
            let _ = tokio::task::spawn_blocking(move || {
                if let Ok(owned) = Arc::try_unwrap(entry) {
                    owned.remove_now();
                }
            })
            .await;
        }
    }

    pub(crate) async fn close(&self) {
        let (sessions, instance) = {
            let mut guard = self.state.lock().unwrap();
            (std::mem::take(&mut guard.sessions), guard.instance.take())
        };
        let _ = tokio::task::spawn_blocking(move || {
            for (_, entry) in sessions {
                if let Ok(owned) = Arc::try_unwrap(entry) {
                    owned.remove_now();
                }
            }
            if let Some(lease) = instance
                && let Ok(mut owned) = Arc::try_unwrap(lease)
            {
                owned.cleanup_now();
            }
        })
        .await;
    }
}

fn create_session_dir(instance_dir: &Path) -> io::Result<(PathBuf, String)> {
    for _ in 0..16 {
        let id = short_random_hex();
        let path = instance_dir.join(&id);
        match create_private_dir(&path) {
            Ok(()) => return Ok((path, format!("dim-s-{id}"))),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate unique session temp directory",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_sweep_removes_unlocked_instances_and_spares_locked_ones() {
        let base = normalize_path(fs::canonicalize(std::env::temp_dir()).unwrap())
            .join(format!("dim-sweep-test-{}", short_random_hex()));
        let root = base.join(session_temp_root_name());
        create_private_dir(&base).unwrap();
        ensure_root_dir(&root).unwrap();

        let (live_id, live_lock_path, live_lock) = create_instance_lock(&root).unwrap();
        let live_dir = root.join(&live_id);
        let live_sess = live_dir.join("sess1");
        create_private_dir(&live_dir).unwrap();
        create_private_dir(&live_sess).unwrap();
        fs::write(live_sess.join("keep.txt"), "alive").unwrap();

        let (dead_id, dead_lock_path, dead_lock) = create_instance_lock(&root).unwrap();
        let dead_dir = root.join(&dead_id);
        let dead_sess = dead_dir.join("sess2");
        create_private_dir(&dead_dir).unwrap();
        create_private_dir(&dead_sess).unwrap();
        fs::write(dead_sess.join("stale.txt"), "dead").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let ro_dir = dead_sess.join("readonly");
            create_private_dir(&ro_dir).unwrap();
            fs::write(ro_dir.join("locked.txt"), "ro").unwrap();
            fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o500)).unwrap();
        }
        drop(dead_lock);

        let orphan_dir = root.join("orphan99");
        create_private_dir(&orphan_dir).unwrap();
        fs::write(orphan_dir.join("leftover.txt"), "orphan").unwrap();

        sweep_stale_in_root(&root);

        assert!(live_dir.is_dir(), "live instance directory must be spared");
        assert!(live_lock_path.is_file(), "live lock file must be spared");
        assert_eq!(
            fs::read_to_string(live_sess.join("keep.txt")).unwrap(),
            "alive"
        );
        assert!(!dead_dir.exists(), "dead instance directory must be swept");
        assert!(!dead_lock_path.exists(), "dead lock file must be swept");
        assert!(
            !orphan_dir.exists(),
            "lockless orphan directory must be swept"
        );

        drop(live_lock);
        sweep_stale_in_root(&root);
        assert!(!live_dir.exists(), "released instance must be swept");
        assert!(!live_lock_path.exists(), "released lock file must be swept");
        assert!(!root.exists(), "empty root must be removed");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn root_lock_serializes_sweep_against_starting_instance_lock_window() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Duration;

        let base = normalize_path(fs::canonicalize(std::env::temp_dir()).unwrap())
            .join(format!("dim-sweep-race-{}", short_random_hex()));
        let root = base.join(session_temp_root_name());
        create_private_dir(&base).unwrap();
        ensure_root_dir(&root).unwrap();

        let root_guard = lock_root(&root).unwrap();
        let id = short_random_hex();
        let lock_path = root.join(format!("{id}.lock"));
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let instance_lock = options.open(&lock_path).unwrap();

        let sweep_finished = Arc::new(AtomicBool::new(false));
        let sweep_done = sweep_finished.clone();
        let sweep_root = root.clone();
        let sweeper = std::thread::spawn(move || {
            sweep_stale_in_root(&sweep_root);
            sweep_done.store(true, Ordering::SeqCst);
        });

        std::thread::sleep(Duration::from_millis(50));
        assert!(
            !sweep_finished.load(Ordering::SeqCst),
            "sweep must wait for root lock before inspecting newly created lock files"
        );
        assert!(
            lock_path.is_file(),
            "sweep must not unlink an unlocked file while starter holds root lock"
        );

        instance_lock.try_lock().unwrap();
        let instance_lock = FileLock(instance_lock);
        let instance_dir = root.join(&id);
        create_private_dir(&instance_dir).unwrap();
        let marker = instance_dir.join("marker.txt");
        fs::write(&marker, "live").unwrap();
        drop(root_guard);

        sweeper.join().unwrap();
        assert!(sweep_finished.load(Ordering::SeqCst));
        assert!(
            lock_path.is_file(),
            "locked instance file must survive sweep"
        );
        assert!(
            instance_dir.is_dir(),
            "live instance directory must survive sweep"
        );
        assert_eq!(fs::read_to_string(&marker).unwrap(), "live");

        sweep_stale_in_root(&root);
        assert!(
            instance_dir.is_dir(),
            "subsequent sweep must spare live instance directory"
        );
        assert_eq!(fs::read_to_string(&marker).unwrap(), "live");

        drop(instance_lock);
        sweep_stale_in_root(&root);
        assert!(!instance_dir.exists());
        assert!(!root.exists());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn concurrent_starters_and_sweepers_never_reap_live_instances() {
        use std::sync::{
            Barrier,
            atomic::{AtomicBool, Ordering},
        };

        let base = normalize_path(fs::canonicalize(std::env::temp_dir()).unwrap())
            .join(format!("dim-sweep-stress-{}", short_random_hex()));
        let root = base.join(session_temp_root_name());
        create_private_dir(&base).unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let barrier = Arc::new(Barrier::new(5));
        let mut sweepers = Vec::new();
        for _ in 0..2 {
            let root = root.clone();
            let stop = stop.clone();
            let barrier = barrier.clone();
            sweepers.push(std::thread::spawn(move || {
                barrier.wait();
                while !stop.load(Ordering::Relaxed) {
                    sweep_stale_in_root(&root);
                }
            }));
        }

        let mut starters = Vec::new();
        for worker in 0..3 {
            let root = root.clone();
            let barrier = barrier.clone();
            starters.push(std::thread::spawn(move || {
                barrier.wait();
                for iter in 0..20 {
                    let mut lease = InstanceLease::create_in_root(root.clone()).unwrap();
                    let session_dir = lease.dir.join(format!("s-{worker}-{iter}"));
                    create_private_dir(&session_dir).unwrap();
                    let marker = session_dir.join("ok.txt");
                    fs::write(&marker, format!("{worker}-{iter}")).unwrap();
                    assert!(
                        lease.lock_path.is_file(),
                        "live lease lock file disappeared during concurrent sweep"
                    );
                    assert!(
                        session_dir.is_dir(),
                        "live session dir disappeared during concurrent sweep"
                    );
                    assert_eq!(
                        fs::read_to_string(&marker).unwrap(),
                        format!("{worker}-{iter}")
                    );
                    lease.cleanup_now();
                }
            }));
        }

        for starter in starters {
            starter.join().unwrap();
        }
        stop.store(true, Ordering::Relaxed);
        for sweeper in sweepers {
            sweeper.join().unwrap();
        }

        sweep_stale_in_root(&root);
        assert!(
            !root.exists(),
            "empty root must be removed after stress test"
        );
        fs::remove_dir_all(&base).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn lock_root_reacquires_when_lock_file_is_unlinked_while_waiting() {
        use std::os::unix::fs::MetadataExt;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Duration;

        let base = normalize_path(fs::canonicalize(std::env::temp_dir()).unwrap())
            .join(format!("dim-root-lock-unlink-{}", short_random_hex()));
        let root = base.join(session_temp_root_name());
        create_private_dir(&base).unwrap();
        let lock_path = root_lock_path(&root).unwrap();

        let first = lock_root(&root).unwrap();
        let waiter_acquired = Arc::new(AtomicBool::new(false));
        let acquired_flag = waiter_acquired.clone();
        let waiter_root = root.clone();
        let waiter = std::thread::spawn(move || {
            let guard = lock_root(&waiter_root).unwrap();
            acquired_flag.store(true, Ordering::SeqCst);
            let meta = guard.0.metadata().unwrap();
            (meta.dev(), meta.ino())
        });

        std::thread::sleep(Duration::from_millis(50));
        assert!(
            !waiter_acquired.load(Ordering::SeqCst),
            "waiter must block while first root lock is held"
        );

        fs::remove_file(&lock_path).unwrap();
        assert!(
            !same_file_identity(&first.0, &lock_path),
            "unlinked lock descriptor must no longer match path identity"
        );

        let second = lock_root(&root).unwrap();
        assert!(
            same_file_identity(&second.0, &lock_path),
            "replacement lock descriptor must match current path identity"
        );
        assert!(
            !same_file_identity(&first.0, &lock_path),
            "stale lock descriptor must not match replacement inode"
        );

        drop(first);
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            !waiter_acquired.load(Ordering::SeqCst),
            "waiter must not proceed on an unlinked lock inode while replacement lock is held"
        );

        let expected_meta = second.0.metadata().unwrap();
        let expected_id = (expected_meta.dev(), expected_meta.ino());
        drop(second);

        let waiter_id = waiter.join().unwrap();
        assert!(waiter_acquired.load(Ordering::SeqCst));
        assert_eq!(
            waiter_id, expected_id,
            "waiter must acquire the replacement lock inode"
        );

        fs::remove_dir_all(&base).unwrap();
    }
}
