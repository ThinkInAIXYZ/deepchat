use super::{FileError, FileStorage};
use crate::host::CancelledFn;
use crate::host_platform::{
    FileToolBoundary, HostPlatform, HostPlatformError, OutputLimits, SpawnWithStdinRequest,
    SpawnWithStdinStatus, canonical_prefix, path::Access,
};
use crate::workspace_tools::files::{
    WorkspaceFs, WorkspaceReadReply, WorkspaceWriteReply, WriteBindingInput,
};
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use dim_agent_types::{JsonObject, ToolResult};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DirectoryIdentity {
    pub device: u64,
    pub inode: u64,
}

pub fn directory_identity(path: &Path) -> Option<DirectoryIdentity> {
    let file = open_directory(path).ok()?;
    let (device, inode) = identity(&file).ok()?;
    Some(DirectoryIdentity { device, inode })
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceResolveRootInput {
    pub root: String,
    pub subtree: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<DirectoryIdentity>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceResolveRequest {
    pub path: String,
    pub cwd: String,
    pub workspace: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roots: Vec<WorkspaceResolveRootInput>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recognize: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boundary: Option<WorkspaceBoundary>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceResolveRootReply {
    pub root: String,
    pub contains: bool,
    pub valid: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeCandidate {
    pub repository: String,
    pub root: String,
    pub subtree: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_identity: Option<DirectoryIdentity>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceResolveReply {
    pub path: String,
    pub workspace: bool,
    pub system: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roots: Vec<WorkspaceResolveRootReply>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<WorktreeCandidate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovery_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceToolRequest {
    pub cwd: String,
    pub input: JsonObject,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boundary: Option<WorkspaceBoundary>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceWriteRequest {
    pub cwd: String,
    pub input: JsonObject,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<WriteBindingInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boundary: Option<WorkspaceBoundary>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceEditRequest {
    pub cwd: String,
    pub input: JsonObject,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binding: Option<crate::workspace_tools::file_reads::TextFileBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boundary: Option<WorkspaceBoundary>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MentionsRequest {
    pub cwd: String,
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MentionCandidate {
    pub relative_path: String,
    pub absolute_path: String,
    pub dir: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MentionsReply {
    pub candidates: Vec<MentionCandidate>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StageSessionFileRequest {
    pub session_id: String,
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub read_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StageSessionFileReply {
    pub path: String,
    pub bytes: u64,
}

pub const MAX_STAGED_SESSION_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_STAGE_SEGMENT_BYTES: usize = 128;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkspaceBoundary {
    pub workspace: String,
    pub home: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub write_roots: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_only_roots: Vec<String>,
}
impl WorkspaceBoundary {
    fn boundary(&self) -> Result<FileToolBoundary, FileError> {
        let path = |display: &str, what: &str| {
            if display.is_empty() || !Path::new(display).is_absolute() {
                return Err(FileError::invalid(format!(
                    "workspace boundary {what} must be an absolute path"
                )));
            }
            Ok(PathBuf::from(display))
        };
        Ok(FileToolBoundary {
            workspace: path(&self.workspace, "workspace")?,
            home: path(&self.home, "home")?,
            write_roots: self
                .write_roots
                .iter()
                .map(|root| path(root, "write root"))
                .collect::<Result<Vec<_>, _>>()?,
            read_only_roots: self
                .read_only_roots
                .iter()
                .map(|root| path(root, "read-only root"))
                .collect::<Result<Vec<_>, _>>()?,
        })
    }
}
impl From<&FileToolBoundary> for WorkspaceBoundary {
    fn from(boundary: &FileToolBoundary) -> Self {
        Self {
            workspace: boundary.workspace.to_string_lossy().into_owned(),
            home: boundary.home.to_string_lossy().into_owned(),
            write_roots: boundary
                .write_roots
                .iter()
                .map(|root| root.to_string_lossy().into_owned())
                .collect(),
            read_only_roots: boundary
                .read_only_roots
                .iter()
                .map(|root| root.to_string_lossy().into_owned())
                .collect(),
        }
    }
}

pub(crate) fn host_error(error: crate::host::HostError) -> FileError {
    match error {
        crate::host::HostError::Cancelled(_) => FileError::cancelled(),
        crate::host::HostError::Failed { message, .. } => FileError::Io { message },
    }
}

impl FileStorage {}

pub async fn effective_resolution_home(storage: &FileStorage) -> PathBuf {
    if storage.resolution_home_explicit {
        return storage.resolution_home.clone();
    }
    if let Some(platform) = host_platform(storage)
        && let Ok(info) = platform.info().await
        && !info.home.is_empty()
    {
        return PathBuf::from(info.home);
    }
    storage.resolution_home.clone()
}

pub(crate) async fn workspace_fs(
    storage: &FileStorage,
    boundary: Option<&WorkspaceBoundary>,
) -> Result<Arc<WorkspaceFs>, FileError> {
    let host = super::verify_pinned_boundary(storage)?;
    let locks = storage.write_locks.clone();
    let decode_budget = storage
        .ctx
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|ctx| ctx.get::<crate::file_storage::images::ImageDecodeBudget>())
        .unwrap_or_else(|| storage.image_decode_budget.clone());
    let requested = boundary.map(|boundary| boundary.boundary()).transpose()?;
    let effective = match (host, requested) {
        (None, None) => None,
        (None, Some(mut boundary)) => {
            let roots = super::verify_registered_roots(storage);
            boundary = canonicalize_boundary(&boundary)?;
            let covered = |target: &PathBuf| roots.iter().any(|root| target.starts_with(root));
            if !covered(&boundary.workspace) {
                return Err(FileError::invalid(
                    "the workspace boundary is outside the authorized file roots",
                ));
            }
            if !covered(&boundary.home) {
                return Err(FileError::invalid(
                    "the workspace boundary home is outside the authorized file roots",
                ));
            }
            boundary.write_roots.retain(covered);
            boundary.read_only_roots.retain(covered);
            Some((boundary, true))
        }
        (Some(host), None) => Some((host, false)),
        (Some(host), Some(boundary)) => Some((
            intersect_boundaries(&host, &canonicalize_boundary(&boundary)?)?,
            true,
        )),
    };
    Ok(match effective {
        Some((boundary, use_request_home)) => {
            let home = if use_request_home {
                boundary.home.clone()
            } else {
                effective_resolution_home(storage).await
            };
            Arc::new(
                WorkspaceFs::with_locks(home, locks, Some(boundary))
                    .with_image_decode_budget(decode_budget),
            )
        }
        None => {
            let home = effective_resolution_home(storage).await;
            let mut slot = storage.workspace.lock().unwrap();
            if let Some(existing) = slot.as_ref()
                && existing.home() == home
                && Arc::ptr_eq(existing.image_decode_budget(), &decode_budget)
            {
                existing.clone()
            } else {
                let created = Arc::new(
                    WorkspaceFs::with_locks(home, locks, None)
                        .with_image_decode_budget(decode_budget),
                );
                *slot = Some(created.clone());
                created
            }
        }
    })
}

fn canonicalize_boundary(boundary: &FileToolBoundary) -> Result<FileToolBoundary, FileError> {
    boundary
        .canonicalize()
        .map_err(|error| FileError::invalid(format!("workspace boundary cannot resolve: {error}")))
}

pub(crate) fn intersect_boundaries(
    host: &FileToolBoundary,
    boundary: &FileToolBoundary,
) -> Result<FileToolBoundary, FileError> {
    let covered = |target: &PathBuf| {
        host.write_space().any(|root| target.starts_with(root))
            || target.starts_with(&host.home)
            || host
                .read_only_roots
                .iter()
                .any(|root| target.starts_with(root))
    };
    if !host
        .write_space()
        .any(|root| boundary.workspace.starts_with(root))
    {
        return Err(FileError::invalid(
            "the workspace boundary is outside the host file boundary",
        ));
    }
    if !covered(&boundary.home) {
        return Err(FileError::invalid(
            "the workspace boundary home is outside the host file boundary",
        ));
    }
    let write_roots = boundary
        .write_space()
        .filter(|root| {
            **root != boundary.workspace
                && host
                    .write_space()
                    .any(|host_root| root.starts_with(host_root))
        })
        .cloned()
        .collect();
    let read_only_roots = boundary
        .read_only_roots
        .iter()
        .filter(|root| covered(root))
        .cloned()
        .collect();
    Ok(FileToolBoundary {
        workspace: boundary.workspace.clone(),
        home: boundary.home.clone(),
        write_roots,
        read_only_roots,
    })
}

pub(crate) fn host_platform(storage: &FileStorage) -> Option<Arc<HostPlatform>> {
    if !storage.target.is_local() {
        return None;
    }
    storage
        .ctx
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|ctx| ctx.get::<HostPlatform>())
}

async fn platform_roots(storage: &FileStorage) -> Vec<PathBuf> {
    if let Some(platform) = host_platform(storage)
        && let Ok(info) = platform.info().await
    {
        return info.platform_roots.iter().map(PathBuf::from).collect();
    }
    let ctx = storage.ctx.lock().unwrap().clone();
    if let Some(ctx) = ctx
        && !storage.target.is_local()
    {
        #[derive(Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct PlatformRootsReply {
            platform_roots: Vec<String>,
        }
        let service = storage
            .target
            .service_name(crate::environment::SERVICE_HOST_PLATFORM);
        if let Ok(info) =
            rutis_bridge::session::call_service::<PlatformRootsReply>(&ctx, &service, "info", ())
                .await
        {
            return info.platform_roots.iter().map(PathBuf::from).collect();
        }
    }
    Vec::new()
}

pub(crate) async fn workspace_resolve(
    storage: &FileStorage,
    request: WorkspaceResolveRequest,
    cancel: CancellationToken,
) -> Result<WorkspaceResolveReply, FileError> {
    let fs = workspace_fs(storage, request.boundary.as_ref()).await?;
    if request.path.is_empty() {
        return Err(FileError::invalid("resolve requires a non-empty path"));
    }
    let cwd = PathBuf::from(&request.cwd);
    if !cwd.is_absolute() {
        return Err(FileError::invalid("resolve cwd must be an absolute path"));
    }
    let workspace = PathBuf::from(&request.workspace);
    if !workspace.is_absolute() {
        return Err(FileError::invalid(
            "resolve workspace must be an absolute path",
        ));
    }
    let (home, boundary, path_input, workspace_input) = (
        fs.home().to_owned(),
        fs.boundary().cloned(),
        request.path.clone(),
        workspace.clone(),
    );
    let cwd_blocking = cwd.clone();
    let boundary_blocking = boundary.clone();
    let resolved = tokio::task::spawn_blocking(move || -> Result<(PathBuf, PathBuf), String> {
        let path = crate::host_platform::path::resolve_path(
            &cwd_blocking,
            &home,
            boundary_blocking.as_ref(),
            Access::Read,
            &path_input,
        )
        .map_err(|error| error.to_string())?;
        let workspace = canonical_prefix(workspace_input).map_err(|error| error.to_string())?;
        if let Some(boundary) = boundary_blocking.as_ref()
            && !boundary.allows(&workspace, Access::Read)
        {
            return Err(format!(
                "Path is outside the configured file roots: {}",
                workspace.display()
            ));
        }
        Ok((path, workspace))
    })
    .await
    .map_err(|error| FileError::Io {
        message: format!("resolve task failed: {error}"),
    })?
    .map_err(FileError::invalid)?;
    if cancel.is_cancelled() {
        return Err(FileError::cancelled());
    }
    let (path, workspace) = resolved;
    let platform_roots = platform_roots(storage).await;
    let workspace_inside = path.starts_with(&workspace);
    let system = platform_roots.iter().any(|root| path.starts_with(root));
    let mut roots = Vec::with_capacity(request.roots.len());
    let mut inside_roots = false;
    for input in &request.roots {
        let root = input.clone();
        let target = path.clone();
        let boundary_check = boundary.clone();
        let checked = tokio::task::spawn_blocking(move || -> Result<(bool, bool), String> {
            let root_path = PathBuf::from(&root.root);
            let subtree = PathBuf::from(&root.subtree);
            if let Some(boundary) = boundary_check.as_ref() {
                let root_canonical =
                    canonical_prefix(root_path.clone()).map_err(|error| error.to_string())?;
                let subtree_canonical =
                    canonical_prefix(subtree.clone()).map_err(|error| error.to_string())?;
                if !boundary.allows(&root_canonical, Access::Read)
                    || !boundary.allows(&subtree_canonical, Access::Read)
                {
                    return Err(format!(
                        "Path is outside the configured file roots: {}",
                        root.root
                    ));
                }
            }
            let valid = std::fs::canonicalize(&root_path).is_ok_and(|canonical| {
                canonical == root_path
                    && boundary_check
                        .as_ref()
                        .is_none_or(|b| b.allows(&canonical, Access::Read))
            }) && canonical_prefix(subtree.clone()).is_ok_and(|canonical| {
                canonical == subtree
                    && boundary_check
                        .as_ref()
                        .is_none_or(|b| b.allows(&canonical, Access::Read))
            }) && root
                .identity
                .is_none_or(|expected| directory_identity(&root_path) == Some(expected));
            Ok((valid, target.starts_with(&subtree)))
        })
        .await
        .map_err(|error| FileError::Io {
            message: format!("resolve task failed: {error}"),
        })?
        .map_err(FileError::invalid)?;
        let (valid, contains) = checked;
        inside_roots |= valid && contains;
        roots.push(WorkspaceResolveRootReply {
            root: input.root.clone(),
            contains: valid && contains,
            valid,
        });
    }
    let mut worktree = None;
    let mut discovery_error = None;
    if request.recognize && !workspace_inside && !system && !inside_roots {
        match recognize(&host_platform(storage), &path, &workspace, &cancel).await {
            Ok(Some(candidate)) => {
                let allowed = match boundary.as_ref() {
                    Some(b) => {
                        b.allows(Path::new(&candidate.root), Access::Read)
                            && b.allows(Path::new(&candidate.subtree), Access::Read)
                    }
                    None => true,
                };
                if allowed {
                    worktree = Some(candidate);
                }
            }
            Ok(None) => {}
            Err(error) => discovery_error = Some(error),
        }
    }
    let path = path
        .into_os_string()
        .into_string()
        .map_err(|_| FileError::invalid("the resolved path is not representable text"))?;
    Ok(WorkspaceResolveReply {
        path,
        workspace: workspace_inside,
        system,
        roots,
        worktree,
        discovery_error,
    })
}

async fn recognize(
    platform: &Option<Arc<HostPlatform>>,
    path: &Path,
    workspace: &Path,
    cancel: &CancellationToken,
) -> Result<Option<WorktreeCandidate>, String> {
    let Some(platform) = platform.clone() else {
        return Err("HostPlatform is unavailable for worktree recognition".into());
    };
    let directory = tokio::task::spawn_blocking({
        let target = path.to_owned();
        move || existing_directory(&target)
    })
    .await
    .map_err(|error| format!("worktree discovery task failed: {error}"))??;
    let source = probe(&platform, workspace, None, cancel).await?;
    let Some(source) = source else {
        return Ok(None);
    };
    let relative = workspace
        .strip_prefix(&source.root)
        .map_err(|_| "the source workspace is outside its Git root".to_owned())?
        .to_path_buf();
    let Some(directory) = probe(&platform, &directory, Some(&source.repository), cancel).await?
    else {
        return Ok(None);
    };
    let subtree = if relative.as_os_str().is_empty() {
        directory.root.clone()
    } else {
        directory.root.join(&relative)
    };
    let (candidate_root, subtree_check) = (directory.root.clone(), subtree.clone());
    let verified =
        tokio::task::spawn_blocking(move || -> Result<Option<DirectoryIdentity>, String> {
            if canonical_prefix(subtree_check.clone()).map_err(|error| error.to_string())?
                != subtree_check
            {
                return Ok(None);
            }
            Ok(directory_identity(&candidate_root))
        })
        .await
        .map_err(|error| format!("worktree discovery task failed: {error}"))??;
    let Some(identity) = verified else {
        return Ok(None);
    };
    let (Ok(repository), Ok(root), Ok(subtree)) = (
        directory.repository.into_os_string().into_string(),
        directory.root.into_os_string().into_string(),
        subtree.into_os_string().into_string(),
    ) else {
        return Ok(None);
    };
    Ok(Some(WorktreeCandidate {
        repository,
        root,
        subtree,
        root_identity: Some(identity),
    }))
}

pub(crate) async fn workspace_read_op(
    storage: &FileStorage,
    request: WorkspaceToolRequest,
    cancel: CancellationToken,
) -> Result<WorkspaceReadReply, FileError> {
    workspace_tool_input(&request)?;
    workspace_fs(storage, request.boundary.as_ref())
        .await?
        .workspace_read(Path::new(&request.cwd), &request.input, cancel.clone())
        .await
        .map_err(host_error)
}

pub(crate) async fn workspace_write_op(
    storage: &FileStorage,
    request: WorkspaceWriteRequest,
    cancel: CancellationToken,
) -> Result<WorkspaceWriteReply, FileError> {
    workspace_tool_input_cwd(&request.cwd)?;
    let binding = request.binding.unwrap_or(WriteBindingInput::None);
    workspace_fs(storage, request.boundary.as_ref())
        .await?
        .workspace_write(
            Path::new(&request.cwd),
            &request.input,
            binding,
            cancel.clone(),
        )
        .await
        .map_err(host_error)
}

pub(crate) async fn workspace_edit_op(
    storage: &FileStorage,
    request: WorkspaceEditRequest,
    cancel: CancellationToken,
) -> Result<WorkspaceWriteReply, FileError> {
    workspace_tool_input_cwd(&request.cwd)?;
    workspace_fs(storage, request.boundary.as_ref())
        .await?
        .workspace_edit(
            Path::new(&request.cwd),
            &request.input,
            request.binding,
            cancel.clone(),
        )
        .await
        .map_err(host_error)
}

pub(crate) async fn workspace_glob_op(
    storage: &FileStorage,
    request: WorkspaceToolRequest,
    cancel: CancellationToken,
) -> Result<ToolResult, FileError> {
    workspace_tool_input_cwd(&request.cwd)?;
    workspace_fs(storage, request.boundary.as_ref())
        .await?
        .glob(Path::new(&request.cwd), &request.input, cancel.clone())
        .await
        .map_err(host_error)
}

pub(crate) async fn workspace_grep_op(
    storage: &FileStorage,
    request: WorkspaceToolRequest,
    cancel: CancellationToken,
) -> Result<ToolResult, FileError> {
    workspace_tool_input_cwd(&request.cwd)?;
    workspace_fs(storage, request.boundary.as_ref())
        .await?
        .grep(Path::new(&request.cwd), &request.input, cancel.clone())
        .await
        .map_err(host_error)
}

pub(crate) async fn workspace_mentions_op(
    storage: &FileStorage,
    request: MentionsRequest,
    cancel: CancellationToken,
) -> Result<MentionsReply, FileError> {
    let fs = workspace_fs(storage, None).await?;
    let cwd = PathBuf::from(&request.cwd);
    if !cwd.is_absolute() {
        return Err(FileError::invalid("mentions cwd must be an absolute path"));
    }
    if let Some(boundary) = fs.boundary() {
        let scoped = tokio::task::spawn_blocking({
            let cwd = cwd.clone();
            move || canonical_prefix(cwd)
        })
        .await
        .map_err(|error| FileError::Io {
            message: format!("mentions cwd task failed: {error}"),
        })?
        .map_err(FileError::invalid)?;
        if !boundary.allows(&scoped, Access::Read) {
            return Err(FileError::invalid(
                "mentions cwd is outside the host file boundary",
            ));
        }
    }
    let index = storage
        .ctx
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|ctx| {
            storage
                .target
                .is_local()
                .then(|| ctx.get::<crate::workspace_tools::mentions::MentionIndex>())
                .flatten()
        })
        .unwrap_or_else(|| storage.mentions.clone());
    let query = request.query.clone();
    let limit = crate::workspace_tools::mentions::parse_limit(request.limit);
    let token = cancel.clone();
    let found = tokio::task::spawn_blocking(move || {
        if token.is_cancelled() {
            return Err(FileError::cancelled());
        }
        Ok(index.search(&cwd, &query, limit))
    })
    .await
    .map_err(|error| FileError::Io {
        message: format!("mentions task failed: {error}"),
    })??;
    Ok(MentionsReply {
        candidates: found
            .iter()
            .filter_map(|candidate| {
                let absolute_path = candidate
                    .absolute_path
                    .clone()
                    .into_os_string()
                    .into_string()
                    .ok()?;
                Some(MentionCandidate {
                    relative_path: candidate.relative_path.clone(),
                    absolute_path,
                    dir: candidate.dir,
                })
            })
            .collect(),
    })
}

fn workspace_tool_input(request: &WorkspaceToolRequest) -> Result<(), FileError> {
    workspace_tool_input_cwd(&request.cwd)
}

fn workspace_tool_input_cwd(cwd: &str) -> Result<(), FileError> {
    if !Path::new(cwd).is_absolute() {
        return Err(FileError::invalid(
            "workspace operation cwd must be an absolute path",
        ));
    }
    Ok(())
}

const METADATA_LIMIT_BYTES: u64 = 64 * 1024;

#[derive(Clone)]
struct ProbedDirectory {
    repository: PathBuf,
    root: PathBuf,
}

async fn probe(
    platform: &Arc<HostPlatform>,
    cwd: &Path,
    expected: Option<&Path>,
    cancel: &CancellationToken,
) -> Result<Option<ProbedDirectory>, String> {
    let Some(root) = git_path(platform, cwd, "--show-toplevel", cancel).await? else {
        return Ok(None);
    };
    let repository = git_path(platform, cwd, "--git-common-dir", cancel)
        .await?
        .ok_or_else(|| "Git did not report a common directory".to_owned())?;
    let repository = blocking_canonicalize(repository).await?;
    if expected.is_some_and(|expected| expected != repository) {
        return Ok(None);
    }
    let git_dir = git_path(platform, cwd, "--git-dir", cancel)
        .await?
        .ok_or_else(|| "Git did not report an administrative directory".to_owned())?;
    let repository_check = repository.clone();
    tokio::task::spawn_blocking(move || {
        verify(root, git_dir, repository_check).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("worktree discovery task failed: {error}"))?
}

fn verify(
    root: PathBuf,
    git_dir: PathBuf,
    repository: PathBuf,
) -> Result<Option<ProbedDirectory>, io::Error> {
    let failed = |error: io::Error| error;
    let root = std::fs::canonicalize(&root).map_err(failed)?;
    let git_dir = std::fs::canonicalize(&git_dir).map_err(failed)?;
    let entry = root.join(".git");
    let actual = if std::fs::metadata(&entry).map_err(failed)?.is_dir() {
        std::fs::canonicalize(&entry).map_err(failed)?
    } else {
        let text = metadata_text(&entry)?;
        let value = text.strip_prefix("gitdir: ").ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "invalid worktree gitfile")
        })?;
        let value = path_line(value).map_err(|message| invalid_data(message.as_str()))?;
        std::fs::canonicalize(root.join(value)).map_err(failed)?
    };
    let invalid = |message: &'static str| io::Error::new(io::ErrorKind::InvalidData, message);
    if actual != git_dir {
        return Err(invalid("worktree Git directory does not match its gitfile"));
    }
    if git_dir == repository {
        if root.join(".git") != repository {
            return Err(invalid("the main worktree relationship cannot be verified"));
        }
    } else {
        if git_dir.parent() != Some(repository.join("worktrees").as_path()) {
            return Err(invalid("invalid linked worktree administrative directory"));
        }
        let back = path_line(&metadata_text(&git_dir.join("gitdir"))?)
            .map_err(|message| invalid_data(message.as_str()))?;
        let back = git_dir.join(back);
        if back.file_name() != Some(std::ffi::OsStr::new(".git"))
            || back
                .parent()
                .and_then(|parent| std::fs::canonicalize(parent).ok())
                .as_ref()
                != Some(&root)
        {
            return Err(invalid("worktree Git backlink names another root"));
        }
        if std::fs::canonicalize(&back).map_err(failed)?
            != std::fs::canonicalize(&entry).map_err(failed)?
        {
            return Err(invalid("worktree Git backlink does not match"));
        }
        let common = path_line(&metadata_text(&git_dir.join("commondir"))?)
            .map_err(|message| invalid_data(message.as_str()))?;
        if std::fs::canonicalize(git_dir.join(common)).map_err(failed)? != repository {
            return Err(invalid("worktree common directory does not match"));
        }
    }
    Ok(Some(ProbedDirectory { repository, root }))
}

async fn blocking_canonicalize(path: PathBuf) -> Result<PathBuf, String> {
    tokio::task::spawn_blocking(move || {
        std::fs::canonicalize(path).map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| format!("worktree discovery task failed: {error}"))?
}

async fn git_path(
    platform: &Arc<HostPlatform>,
    cwd: &Path,
    option: &str,
    cancel: &CancellationToken,
) -> Result<Option<PathBuf>, String> {
    if cancel.is_cancelled() {
        return Err("worktree discovery cancelled".into());
    }
    let cwd_text = cwd.to_string_lossy().into_owned();
    let request = SpawnWithStdinRequest {
        command: String::new(),
        program: Some("git".into()),
        args: vec![
            "-C".into(),
            cwd_text.clone(),
            "rev-parse".into(),
            "--path-format=absolute".into(),
            option.into(),
        ],
        cwd: cwd_text,
        env: [("LC_ALL".to_owned(), Some("C".to_owned()))].into(),
        remove_env_prefixes: vec!["GIT_".into()],
        stdin: None,
        timeout_ms: 3_000,
        limits: OutputLimits {
            stdout: METADATA_LIMIT_BYTES as usize,
            stderr: 16 * 1024,
        },
    };
    let stopped = cancel.clone();
    let cancelled: CancelledFn = Arc::new(move || {
        let stopped = stopped.clone();
        Box::pin(async move {
            stopped.cancelled().await;
            Ok(())
        })
    });
    let reply = match platform.spawn_with_stdin(request, cancelled).await {
        Ok(reply) => reply,
        Err(HostPlatformError::Cancelled) => return Err("worktree discovery cancelled".into()),
        Err(error) => return Err(format!("Worktree discovery unavailable: {error}")),
    };
    match reply.status {
        SpawnWithStdinStatus::Exited => {}
        SpawnWithStdinStatus::Cancelled => return Err("worktree discovery cancelled".into()),
        SpawnWithStdinStatus::TimedOut => {
            return Err("Git worktree discovery timed out".into());
        }
        SpawnWithStdinStatus::Signaled => {
            return Err("Git worktree discovery was killed".into());
        }
    }
    if reply.stdout_truncated {
        return Err("Git metadata exceeds the path limit".into());
    }
    if reply.exit_code != Some(0) {
        let errors = BASE64.decode(&reply.stderr).unwrap_or_default();
        let diagnostic = String::from_utf8_lossy(&errors);
        if diagnostic.contains("not a git repository")
            || diagnostic.contains("must be run in a work tree")
        {
            return Ok(None);
        }
        return Err(format!(
            "Git rejected worktree metadata: exited with {}",
            reply
                .exit_code
                .map_or_else(|| "unknown status".to_owned(), |code| code.to_string())
        ));
    }
    let output = BASE64.decode(&reply.stdout).unwrap_or_default();
    let text = String::from_utf8(output).map_err(|error| error.to_string())?;
    let path = path_line(&text)?;
    if !path.is_absolute() {
        return Err("Git returned a relative directory".into());
    }
    Ok(Some(path))
}

fn invalid_data(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

fn metadata_text(path: &Path) -> Result<String, io::Error> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Git metadata is not a regular file",
        ));
    }
    let mut text = String::new();
    file.take(METADATA_LIMIT_BYTES + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > METADATA_LIMIT_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Git metadata exceeds the path limit",
        ));
    }
    Ok(text)
}

fn path_line(text: &str) -> Result<PathBuf, String> {
    let text = text.trim_suffix('\n');
    #[cfg(windows)]
    let text = text.trim_suffix('\r');
    if text.is_empty() || text.contains(['\n', '\r', '\0']) {
        return Err("Git path cannot be represented without ambiguity".into());
    }
    Ok(PathBuf::from(text))
}

fn existing_directory(path: &Path) -> Result<PathBuf, String> {
    let mut path = path;
    loop {
        match std::fs::metadata(path) {
            Ok(metadata) if metadata.is_dir() => return Ok(path.to_path_buf()),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
        path = path
            .parent()
            .ok_or_else(|| "no existing directory for worktree discovery".to_owned())?;
    }
}

pub(crate) fn open_directory(path: &Path) -> io::Result<File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS);
    }
    options.open(path)
}

#[cfg(unix)]
pub(crate) fn identity(file: &File) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let metadata = file.metadata()?;
    Ok((metadata.dev(), metadata.ino()))
}
#[cfg(windows)]
pub(crate) fn identity(file: &File) -> io::Result<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: the file owns a live handle and info is writable for the call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the successful call initialized info.
    let info = unsafe { info.assume_init() };
    Ok((
        u64::from(info.dwVolumeSerialNumber),
        (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
    ))
}

fn valid_stage_segment(value: &str) -> bool {
    (1..=MAX_STAGE_SEGMENT_BYTES).contains(&value.len())
        && !value.starts_with('.')
        && !value.contains("..")
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn ensure_private_directory(parent: &Path, segment: &str) -> Result<PathBuf, FileError> {
    let dir = parent.join(segment);
    match std::fs::symlink_metadata(&dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(FileError::rejected(
                    "symlink_not_supported",
                    format!("refusing to traverse symlink directory: {}", dir.display()),
                ));
            }
            if !meta.is_dir() {
                return Err(FileError::invalid(format!(
                    "expected directory at {}",
                    dir.display()
                )));
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let mut builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&dir) {
                Ok(()) => {}
                Err(create_err) if create_err.kind() == io::ErrorKind::AlreadyExists => {
                    let meta = std::fs::symlink_metadata(&dir)?;
                    if meta.file_type().is_symlink() || !meta.is_dir() {
                        return Err(FileError::rejected(
                            "symlink_not_supported",
                            format!("refusing to traverse non-directory: {}", dir.display()),
                        ));
                    }
                }
                Err(create_err) => return Err(FileError::from(create_err)),
            }
        }
        Err(error) => return Err(FileError::from(error)),
    }
    Ok(dir)
}

struct StagedTempGuard {
    path: Option<PathBuf>,
}

impl StagedTempGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for StagedTempGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

pub(crate) async fn stage_session_file_op<F>(
    storage: &FileStorage,
    request: StageSessionFileRequest,
    source: F,
    cancel: CancellationToken,
) -> Result<StageSessionFileReply, FileError>
where
    F: Fn() -> rutis::host::BoxFuture<'static, Result<Option<super::Bytes>, FileError>>,
{
    if cancel.is_cancelled() {
        return Err(FileError::cancelled());
    }
    if !valid_stage_segment(&request.session_id) {
        return Err(FileError::invalid("invalid sessionId for staged file"));
    }
    if !valid_stage_segment(&request.key) {
        return Err(FileError::invalid("invalid key for staged file"));
    }
    if !valid_stage_segment(&request.name) {
        return Err(FileError::invalid("invalid file name for staged file"));
    }
    let home = effective_resolution_home(storage).await;
    let base_root = if home.as_os_str().is_empty() {
        std::env::temp_dir()
    } else {
        home
    };
    let session_id = request.session_id.clone();
    let key = request.key.clone();
    let dir = tokio::task::spawn_blocking(move || -> Result<PathBuf, FileError> {
        let base_root = std::fs::canonicalize(&base_root)?;
        let dim_dir = ensure_private_directory(&base_root, ".dim")?;
        let files_dir = ensure_private_directory(&dim_dir, "session-files")?;
        let session_dir = ensure_private_directory(&files_dir, &session_id)?;
        let key_dir = ensure_private_directory(&session_dir, &key)?;
        Ok(std::fs::canonicalize(&key_dir)?)
    })
    .await??;

    let temp_path = dir.join(format!(".tmp-{}", uuid::Uuid::new_v4()));
    let create_path = temp_path.clone();
    let mut temp_file = tokio::task::spawn_blocking(move || -> Result<File, FileError> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        Ok(options.open(&create_path)?)
    })
    .await??;
    let mut guard = StagedTempGuard::new(temp_path.clone());
    let mut total_bytes: u64 = 0;

    loop {
        if cancel.is_cancelled() {
            return Err(FileError::cancelled());
        }
        let chunk = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(FileError::cancelled()),
            next = source() => next?,
        };
        let Some(encoded) = chunk else {
            break;
        };
        let decoded = encoded.decode()?;
        if decoded.is_empty() {
            continue;
        }
        total_bytes = total_bytes.saturating_add(decoded.len() as u64);
        if total_bytes > MAX_STAGED_SESSION_FILE_BYTES {
            return Err(FileError::too_large(format!(
                "staged session file exceeds {MAX_STAGED_SESSION_FILE_BYTES} bytes"
            )));
        }
        let write_result = tokio::task::spawn_blocking(move || -> Result<File, FileError> {
            use std::io::Write;
            temp_file.write_all(&decoded)?;
            Ok(temp_file)
        })
        .await??;
        temp_file = write_result;
    }

    if cancel.is_cancelled() {
        return Err(FileError::cancelled());
    }

    let read_only = request.read_only;
    let final_path = dir.join(&request.name);
    let move_src = temp_path.clone();
    let move_dst = final_path.clone();
    tokio::task::spawn_blocking(move || -> Result<(), FileError> {
        temp_file.sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = if read_only { 0o400 } else { 0o600 };
            temp_file.set_permissions(std::fs::Permissions::from_mode(mode))?;
        }
        #[cfg(windows)]
        if read_only {
            let mut perms = temp_file.metadata()?.permissions();
            perms.set_readonly(true);
            temp_file.set_permissions(perms)?;
        }
        drop(temp_file);
        match std::fs::symlink_metadata(&move_dst) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(FileError::rejected(
                        "symlink_not_supported",
                        format!("refusing to replace symlink: {}", move_dst.display()),
                    ));
                }
                if meta.is_dir() {
                    return Err(FileError::rejected(
                        "is_directory",
                        format!("refusing to replace directory: {}", move_dst.display()),
                    ));
                }
                #[cfg(windows)]
                {
                    let mut perms = meta.permissions();
                    if perms.readonly() {
                        perms.set_readonly(false);
                        let _ = std::fs::set_permissions(&move_dst, perms);
                    }
                    let _ = std::fs::remove_file(&move_dst);
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(FileError::from(error)),
        }
        std::fs::rename(&move_src, &move_dst)?;
        Ok(())
    })
    .await??;

    guard.disarm();
    let path = final_path
        .to_str()
        .ok_or_else(|| FileError::invalid("staged session file path is not UTF-8"))?
        .to_owned();
    Ok(StageSessionFileReply {
        path,
        bytes: total_bytes,
    })
}
