use crate::{
    environment::{LOCAL_TARGET, SessionEnvironments},
    file_storage::{
        DirectoryIdentity, FileStorage, WorkspaceResolveReply, WorkspaceResolveRequest,
        WorkspaceResolveRootInput,
    },
    host::{HostError, HostFuture, SessionFiles},
    host_platform::{HostPlatform, canonical_prefix},
    permission::session_grants::SessionGrants,
};
use dim_agent_runtime::{
    AgentBuilder, Feature, Names, SessionConfig, SessionLifecycle, SessionPhase, SessionScope,
};
use dim_agent_types::{FileAccess, grant::GrantMode};
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use rutis::{Ctx, Error};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::{Mutex, watch};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeDirectory {
    pub repository: PathBuf,
    pub root: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeAssociation {
    pub session_id: String,
    pub repository: String,
    pub root: String,
    pub subtree: String,
}

impl WorktreeAssociation {
    pub fn directory(&self) -> WorktreeDirectory {
        WorktreeDirectory {
            repository: self.repository.clone().into(),
            root: self.root.clone().into(),
        }
    }
}

#[derive(Debug, serde::Serialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum WorktreeAssociationError {
    #[error("{message}")]
    Failed { message: String },
}

pub type WorktreeAssociationWrite = Arc<
    dyn Fn(WorktreeAssociation) -> BoxFuture<'static, Result<(), WorktreeAssociationError>>
        + Send
        + Sync,
>;

pub struct WorktreeAssociations(WorktreeAssociationWrite);

impl WorktreeAssociations {
    pub fn new(associate: WorktreeAssociationWrite) -> Self {
        Self(associate)
    }
}

#[rutis::service]
impl WorktreeAssociations {
    pub async fn associate(
        &self,
        request: WorktreeAssociation,
    ) -> Result<(), WorktreeAssociationError> {
        (self.0)(request).await
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFacts {
    pub workspace: bool,
    pub system: bool,
    pub owned: bool,
    pub grant: bool,
    pub discovery_error: Option<String>,
}

pub trait ReadFileAccessFacts: Send + Sync + 'static {
    fn facts(
        &self,
        session_id: &str,
        access: FileAccess,
        path: &Path,
        mode: GrantMode,
        cancel: CancellationToken,
    ) -> HostFuture<'_, FileFacts>;
    fn workspace_roots(
        &self,
        cwd: &Path,
        cancel: CancellationToken,
    ) -> HostFuture<'_, Vec<PathBuf>>;
    fn home(&self, _cancel: CancellationToken) -> HostFuture<'_, Option<PathBuf>> {
        Box::pin(async { Ok(None) })
    }
}
pub struct FileAccessFacts(pub Arc<dyn ReadFileAccessFacts>);

pub fn install(builder: &mut AgentBuilder) {
    builder.require_feature(
        Feature::new("FileAccessFacts").session("FileAccessFacts", |names| {
            Ok(Box::new(FileAccessFactsPlugin::new(names)?))
        }),
    );
}

struct Facts {
    ctx: Ctx,
    environments: Key<SessionEnvironments>,
    config: Arc<SessionConfig>,
    platform: Arc<HostPlatform>,
    files: Arc<SessionFiles>,
    grants: Arc<SessionGrants>,
    worktrees: Arc<Worktrees>,
    storage: Arc<crate::file_storage::FileStorage>,
}
impl Facts {
    fn local_workspace(&self) -> PathBuf {
        self.ctx
            .get_at(&self.environments)
            .and_then(|envs| {
                envs.get()
                    .envs
                    .get(LOCAL_TARGET)
                    .map(|entry| PathBuf::from(&entry.cwd))
            })
            .unwrap_or_else(|| PathBuf::from(&self.config.cwd))
    }
}
impl ReadFileAccessFacts for Facts {
    fn facts(
        &self,
        session_id: &str,
        access: FileAccess,
        path: &Path,
        mode: GrantMode,
        cancel: CancellationToken,
    ) -> HostFuture<'_, FileFacts> {
        let path = path.to_path_buf();
        let session_id = session_id.to_owned();
        Box::pin(async move {
            if path
                .to_str()
                .is_some_and(|raw| raw.starts_with(crate::host::BLOB_REF_PREFIX))
            {
                let owned = AsRef::<dyn crate::host::SessionFilesService>::as_ref(&*self.files)
                    .owns(session_id, path)
                    .await
                    .map_err(|error| HostError::failed(error.to_string()))?;
                return Ok(FileFacts {
                    workspace: false,
                    system: false,
                    owned,
                    grant: false,
                    discovery_error: None,
                });
            }
            let cwd = self.local_workspace();
            let resolved = crate::file_storage::workspace::workspace_resolve(
                &self.storage,
                crate::file_storage::WorkspaceResolveRequest {
                    path: path.to_string_lossy().into_owned(),
                    cwd: cwd.to_string_lossy().into_owned(),
                    workspace: cwd.to_string_lossy().into_owned(),
                    roots: Vec::new(),
                    recognize: false,
                    boundary: None,
                },
                cancel.clone(),
            )
            .await
            .map_err(|error| HostError::failed(error.to_string()))?;
            let owned = AsRef::<dyn crate::host::SessionFilesService>::as_ref(&*self.files)
                .owns(session_id, path.clone())
                .await
                .map_err(|error| HostError::failed(error.to_string()))?;
            let info = self
                .platform
                .info()
                .await
                .map_err(|error| HostError::failed(error.to_string()))?;
            let grants =
                crate::permission::session_grants::read_grants(&self.grants, cancel.clone())
                    .await?;
            let path = PathBuf::from(&resolved.path);
            let mut facts = FileFacts {
                workspace: resolved.workspace,
                system: info
                    .platform_roots
                    .iter()
                    .any(|root| path.starts_with(Path::new(root))),
                owned,
                grant: grants.iter().any(|grant| match mode {
                    GrantMode::Write => {
                        access == FileAccess::WorkspaceReadWrite && grant.matches(&path, mode)
                    }
                    GrantMode::Read => grant.matches(&path, mode),
                }),
                discovery_error: None,
            };
            if !facts.workspace
                && !facts.system
                && !facts.owned
                && !facts.grant
                && !(mode == GrantMode::Write && access != FileAccess::WorkspaceReadWrite)
            {
                match self.worktrees.contains(&path, cancel).await {
                    Ok(workspace) => facts.workspace = workspace,
                    Err(error @ HostError::Cancelled(_)) => return Err(error),
                    Err(error) => facts.discovery_error = Some(error.to_string()),
                }
            }
            Ok(facts)
        })
    }
    fn workspace_roots(
        &self,
        cwd: &Path,
        cancel: CancellationToken,
    ) -> HostFuture<'_, Vec<PathBuf>> {
        let cwd = cwd.to_path_buf();
        Box::pin(async move { self.worktrees.roots(&cwd, cancel).await })
    }
    fn home(&self, _cancel: CancellationToken) -> HostFuture<'_, Option<PathBuf>> {
        Box::pin(async move {
            Ok(Some(
                crate::file_storage::workspace::effective_resolution_home(&self.storage).await,
            ))
        })
    }
}

struct FileAccessFactsPlugin {
    config: Key<SessionScope>,
    platform: Key<HostPlatform>,
    storage: Key<FileStorage>,
    files: Key<SessionFiles>,
    grants: Key<SessionGrants>,
    identity: Key<SessionScope>,
    lifecycle: Key<SessionLifecycle>,
    environments: Key<SessionEnvironments>,
    service: Key<FileAccessFacts>,
}
impl FileAccessFactsPlugin {
    fn new(names: &Names<'_>) -> Result<Self, Error> {
        Ok(Self {
            config: names.key()?,
            platform: names.key()?,
            storage: names.key()?,
            files: names.key()?,
            grants: names.key()?,
            identity: names.key()?,
            lifecycle: names.key()?,
            environments: names.key()?,
            service: names.key()?,
        })
    }
}
impl DynPlugin for FileAccessFactsPlugin {
    fn name(&self) -> &str {
        "FileAccessFacts"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.config.erase(),
            self.platform.erase(),
            self.storage.erase(),
            self.files.erase(),
            self.grants.erase(),
            self.identity.erase(),
            self.lifecycle.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let config = Arc::new(
                ctx.require_at(&self.config)?
                    .describe()
                    .map_err(|error| {
                        rutis::Error::msg(format!("Session description unavailable: {error}"))
                    })?
                    .config,
            );
            let platform = ctx.require_at(&self.platform)?;
            let storage = ctx.require_at(&self.storage)?;
            let identity = ctx.require_at(&self.identity)?;
            let initial_workspace = config
                .environments
                .as_ref()
                .and_then(|envs| envs.envs.get(LOCAL_TARGET))
                .map(|entry| PathBuf::from(&entry.cwd))
                .unwrap_or_else(|| PathBuf::from(&config.cwd));
            let worktrees = Worktrees::new(
                ctx.clone(),
                self.environments.clone(),
                storage.clone(),
                ctx.require_at(&self.lifecycle)?,
                identity.clone(),
                identity.session_id(),
                initial_workspace,
            );
            let owner = worktrees.clone();
            ctx.effect(move || async move {
                owner.close().await;
                Ok(())
            })?;
            ctx.provide_at(
                self.service.clone(),
                Arc::new(FileAccessFacts(Arc::new(Facts {
                    ctx: ctx.clone(),
                    environments: self.environments.clone(),
                    config,
                    platform,
                    files: ctx.require_at(&self.files)?,
                    grants: ctx.require_at(&self.grants)?,
                    worktrees,
                    storage,
                }))),
            )?;
            Ok(Effect::Done)
        })
    }
}

#[derive(Clone)]
struct Root {
    directory: WorktreeDirectory,
    subtree: PathBuf,
    identity: Option<DirectoryIdentity>,
    pin: Option<Arc<std::fs::File>>,
}
impl Root {
    fn input(&self) -> WorkspaceResolveRootInput {
        WorkspaceResolveRootInput {
            root: self.directory.root.to_string_lossy().into_owned(),
            subtree: self.subtree.to_string_lossy().into_owned(),
            identity: self.identity,
        }
    }
    fn pin(root: &Path) -> Option<Arc<std::fs::File>> {
        crate::file_storage::workspace::open_directory(root)
            .ok()
            .map(Arc::new)
    }
}

fn pinned_identity(pin: &std::fs::File) -> Option<DirectoryIdentity> {
    let (device, inode) = crate::file_storage::workspace::identity(pin).ok()?;
    Some(DirectoryIdentity { device, inode })
}

#[derive(Default)]
struct State {
    workspace: PathBuf,
    generation: u64,
    roots: Vec<Root>,
    probes: HashMap<PathBuf, watch::Receiver<Option<ProbeResult>>>,
}

impl State {
    fn sync_workspace(&mut self, current: &Path) -> u64 {
        if self.workspace != current {
            self.workspace = current.to_path_buf();
            self.generation += 1;
            self.roots.clear();
            self.probes.clear();
        }
        self.generation
    }
}

struct Worktrees {
    ctx: Ctx,
    environments: Key<SessionEnvironments>,
    storage: Arc<FileStorage>,
    lifecycle: Arc<SessionLifecycle>,
    scope: Arc<SessionScope>,
    session: String,
    workspace: PathBuf,
    state: Mutex<State>,
    stopping: CancellationToken,
    tasks: TaskTracker,
}
type ProbeResult = Result<Option<Root>, HostError>;
impl Worktrees {
    fn new(
        ctx: Ctx,
        environments: Key<SessionEnvironments>,
        storage: Arc<FileStorage>,
        lifecycle: Arc<SessionLifecycle>,
        scope: Arc<SessionScope>,
        session: String,
        workspace: PathBuf,
    ) -> Arc<Self> {
        let stopping = ctx.cancellation_token().child_token();
        Arc::new(Self {
            ctx,
            environments,
            storage,
            lifecycle,
            scope,
            session,
            workspace,
            state: Mutex::new(State::default()),
            stopping,
            tasks: TaskTracker::new(),
        })
    }

    fn current_workspace(&self) -> PathBuf {
        self.ctx
            .get_at(&self.environments)
            .and_then(|envs| {
                envs.get()
                    .envs
                    .get(LOCAL_TARGET)
                    .map(|entry| PathBuf::from(&entry.cwd))
            })
            .unwrap_or_else(|| self.workspace.clone())
    }

    async fn close(&self) {
        self.stopping.cancel();
        {
            let mut state = self.state.lock().await;
            self.tasks.close();
            state.roots.clear();
        }
        self.tasks.wait().await;
    }

    async fn resolve(
        &self,
        path: String,
        roots: Vec<WorkspaceResolveRootInput>,
        recognize: bool,
        cancel: CancellationToken,
    ) -> Result<WorkspaceResolveReply, HostError> {
        let workspace = self.current_workspace().to_string_lossy().into_owned();
        match crate::file_storage::workspace::workspace_resolve(
            &self.storage,
            WorkspaceResolveRequest {
                cwd: workspace.clone(),
                workspace,
                path,
                roots,
                recognize,
                boundary: None,
            },
            cancel,
        )
        .await
        {
            Ok(reply) => Ok(reply),
            Err(crate::file_storage::FileError::Cancelled { .. }) => Err(cancelled()),
            Err(error) => Err(HostError::failed(error.to_string())),
        }
    }

    async fn valid(&self, root: &Root) -> bool {
        if let Some(pin) = &root.pin {
            let pin = pin.clone();
            let pinned = tokio::task::spawn_blocking(move || pinned_identity(&pin)).await;
            let fresh = tokio::task::spawn_blocking({
                let path = root.directory.root.clone();
                move || crate::file_storage::workspace::directory_identity(&path)
            })
            .await;
            match (pinned, fresh) {
                (Ok(pinned), Ok(fresh)) if pinned.is_some() && pinned != fresh => {
                    return false;
                }
                _ => {}
            }
        }
        let reply = self
            .resolve(
                self.current_workspace().to_string_lossy().into_owned(),
                vec![root.input()],
                false,
                self.stopping.clone(),
            )
            .await;
        matches!(reply, Ok(reply) if reply.roots.first().is_some_and(|valid| valid.valid))
    }

    async fn contains(
        self: &Arc<Self>,
        path: &Path,
        cancel: CancellationToken,
    ) -> Result<bool, HostError> {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(cancelled()),
            _ = self.stopping.cancelled() => Err(cancelled()),
            _ = self.lifecycle.closing() => Err(cancelled()),
            result = self.confirm(path.to_path_buf()) => result,
        }
    }

    async fn confirm(self: &Arc<Self>, path: PathBuf) -> Result<bool, HostError> {
        if self.scope.phase() != SessionPhase::Active {
            return Err(cancelled());
        }
        let mut state = self.state.lock().await;
        let current_ws = self.current_workspace();
        let probe_generation = state.sync_workspace(&current_ws);
        self.refresh(&mut state).await?;
        if state
            .roots
            .iter()
            .any(|root| path.starts_with(&root.subtree))
        {
            return Ok(true);
        }
        let associations = self
            .ctx
            .get::<WorktreeAssociations>()
            .ok_or_else(|| HostError::failed("Worktree association storage is unavailable"))?;
        let target = path.clone();
        let directory = blocking(move || existing_directory(&target)).await?;
        let mut receiver = if let Some(receiver) = state.probes.get(&directory) {
            receiver.clone()
        } else {
            if self.stopping.is_cancelled() {
                return Err(cancelled());
            }
            let (sender, receiver) = watch::channel(None);
            state.probes.insert(directory.clone(), receiver.clone());
            let owner = self.clone();
            self.tasks.spawn(async move {
                let result = owner.probe(&directory).await;
                sender.send_replace(Some(result));
                let mut state = owner.state.lock().await;
                if state.generation == probe_generation {
                    state.probes.remove(&directory);
                }
            });
            receiver
        };
        drop(state);
        let discovered = receiver
            .wait_for(|value| value.is_some())
            .await
            .map_err(|_| HostError::failed("Worktree discovery ended without a result"))?
            .as_ref()
            .expect("the probe published its result")
            .clone()?;
        let Some(root) = discovered else {
            return Ok(false);
        };
        if !path.starts_with(&root.subtree) {
            return Ok(false);
        }
        let mut state = self.state.lock().await;
        let current_ws = self.current_workspace();
        if state.sync_workspace(&current_ws) != probe_generation {
            return Ok(false);
        }
        self.refresh(&mut state).await?;
        if state
            .roots
            .iter()
            .any(|root| path.starts_with(&root.subtree))
        {
            return Ok(true);
        }
        if !self.valid(&root).await {
            return Ok(false);
        }
        if self.stopping.is_cancelled() || self.scope.phase() != SessionPhase::Active {
            return Err(cancelled());
        }
        let request = association(&self.session, &root)?;
        associations
            .associate(request)
            .await
            .map_err(|error| HostError::failed(error.to_string()))?;
        if self.stopping.is_cancelled() || self.scope.phase() != SessionPhase::Active {
            return Err(cancelled());
        }
        let current_ws = self.current_workspace();
        if state.sync_workspace(&current_ws) != probe_generation {
            return Ok(false);
        }
        if !self.valid(&root).await {
            return Ok(false);
        }
        state.roots.push(root);
        Ok(true)
    }

    async fn refresh(&self, state: &mut State) -> Result<(), HostError> {
        let mut kept = Vec::with_capacity(state.roots.len());
        for root in std::mem::take(&mut state.roots) {
            if self.valid(&root).await {
                kept.push(root);
            }
        }
        state.roots = kept;
        Ok(())
    }

    async fn roots(
        self: &Arc<Self>,
        cwd: &Path,
        cancel: CancellationToken,
    ) -> Result<Vec<PathBuf>, HostError> {
        let cwd = cwd.to_path_buf();
        let initial_ws = self.current_workspace();
        let (cwd, mut workspace) = blocking({
            let initial_ws = initial_ws.clone();
            move || {
                Ok((
                    canonical_prefix(cwd).map_err(HostError::failed)?,
                    canonical_prefix(initial_ws).map_err(HostError::failed)?,
                ))
            }
        })
        .await?;
        if !cwd.starts_with(&workspace) {
            self.contains(&cwd, cancel.clone()).await?;
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(cancelled()),
            _ = self.stopping.cancelled() => Err(cancelled()),
            _ = self.lifecycle.closing() => Err(cancelled()),
            result = async {
                let mut state = self.state.lock().await;
                let current_ws = self.current_workspace();
                state.sync_workspace(&current_ws);
                if current_ws != initial_ws {
                    workspace = blocking(move || {
                        canonical_prefix(current_ws).map_err(HostError::failed)
                    })
                    .await?;
                }
                self.refresh(&mut state).await?;
                Ok(std::iter::once(workspace)
                    .chain(state.roots.iter().map(|root| root.subtree.clone()))
                    .collect())
            } => result,
        }
    }

    async fn probe(&self, directory: &Path) -> ProbeResult {
        if self.stopping.is_cancelled() || self.scope.phase() != SessionPhase::Active {
            return Err(cancelled());
        }
        let roots = {
            let state = self.state.lock().await;
            state.roots.iter().map(Root::input).collect()
        };
        let reply = self
            .resolve(
                directory.to_string_lossy().into_owned(),
                roots,
                true,
                self.stopping.clone(),
            )
            .await?;
        if let Some(error) = reply.discovery_error {
            return Err(HostError::failed(error));
        }
        let Some(worktree) = reply.worktree else {
            return Ok(None);
        };
        let root = PathBuf::from(&worktree.root);
        let subtree = PathBuf::from(&worktree.subtree);
        let pin = Root::pin(&root);
        Ok(Some(Root {
            directory: WorktreeDirectory {
                repository: PathBuf::from(&worktree.repository),
                root,
            },
            subtree,
            identity: worktree.root_identity,
            pin,
        }))
    }
}

fn existing_directory(path: &Path) -> Result<PathBuf, HostError> {
    let mut path = path;
    loop {
        match std::fs::metadata(path) {
            Ok(metadata) if metadata.is_dir() => return Ok(path.to_path_buf()),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(failed(error)),
        }
        path = path
            .parent()
            .ok_or_else(|| HostError::failed("No existing directory for worktree discovery"))?;
    }
}
fn association(session: &str, root: &Root) -> Result<WorktreeAssociation, HostError> {
    let path = |path: &Path| {
        path.to_str().map(str::to_owned).ok_or_else(|| {
            HostError::failed(format!("worktree path is not UTF-8: {}", path.display()))
        })
    };
    Ok(WorktreeAssociation {
        session_id: session.to_owned(),
        repository: path(&root.directory.repository)?,
        root: path(&root.directory.root)?,
        subtree: path(&root.subtree)?,
    })
}
fn failed(error: impl std::fmt::Display) -> HostError {
    HostError::failed(format!("Worktree discovery unavailable: {error}"))
}
fn cancelled() -> HostError {
    HostError::Cancelled("Worktree discovery cancelled".into())
}
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, HostError> + Send + 'static,
) -> Result<T, HostError> {
    tokio::task::spawn_blocking(work).await.map_err(failed)?
}
