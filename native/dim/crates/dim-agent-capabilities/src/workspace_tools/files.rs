#![expect(
    clippy::result_large_err,
    reason = "the `Err` variant is `ToolResult`, the model-facing failure reply; boxing it would change the tools' contract"
)]

mod change;
mod codec;
mod edit;
mod read;
#[cfg(feature = "search")]
mod search;
mod write;

pub use read::WorkspaceReadReply;
pub use write::WorkspaceWriteReply;

pub(super) fn scope_code(error: &std::io::Error) -> &'static str {
    match error.kind() {
        std::io::ErrorKind::NotFound => "file_not_found",
        std::io::ErrorKind::PermissionDenied => "permission_denied",
        std::io::ErrorKind::InvalidInput | std::io::ErrorKind::InvalidFilename => "invalid_input",
        _ => "read_error",
    }
}

pub(crate) fn scope_failure_text(error: &std::io::Error, path: &Path, cwd: &Path) -> String {
    let message = match scope_code(error) {
        "file_not_found" => format!("Search path not found: {}", display_path(path)),
        "permission_denied" => {
            format!("Search path permission denied: {}", display_path(path))
        }
        "invalid_input" => format!(
            "Search path is not a valid path: {}: {error}",
            display_path(path)
        ),
        _ => format!("Search path is unreadable: {}: {error}", display_path(path)),
    };
    format!("{message}\nSearched from: {}", display_path(cwd))
}

use super::file_reads::{FileReads, TextFileBinding, WriteBinding};
use crate::environment::{EnvService, MountTarget, RemoteEnvError, RemoteFsClient};
use crate::file_storage::{
    WorkspaceBoundary, WorkspaceEditRequest, WorkspaceToolRequest, WorkspaceWriteRequest,
};
use crate::host::{HostError, SessionFiles};
#[cfg(feature = "search")]
use crate::host_platform::path::{
    PathFailure, expand_tilde, inside, join_lexical, resolve_bounded_path, windows_path,
};
use crate::host_platform::{
    FileToolBoundary,
    path::{Access, PathError, display_path, resolve_path},
};
use dim_agent_types::{JsonObject, ToolCall, ToolDefinition, ToolEffect, ToolResult};
use serde_json::{Value, json};
use sha2::Digest;
use std::{
    collections::HashMap,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio::sync::OwnedMutexGuard;
use tokio_util::sync::CancellationToken;

const TOOL_NAMES: [&str; 5] = ["read", "write", "edit", "glob", "grep"];
const CANCELLED: &str = "Tool execution cancelled.";

#[cfg(target_os = "macos")]
static PROCESS_UMASK: std::sync::OnceLock<u32> = std::sync::OnceLock::new();

#[cfg(target_os = "macos")]
pub fn install_process_umask() {
    // SAFETY: `umask` has no preconditions; the value is restored immediately.
    let umask = unsafe {
        let current = libc::umask(0o077);
        libc::umask(current);
        current
    };
    let _ = PROCESS_UMASK.set(umask.into());
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn creation_umask() -> Option<u32> {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/self/status")
            .ok()?
            .lines()
            .find_map(|line| line.strip_prefix("Umask:"))
            .and_then(|value| u32::from_str_radix(value.trim(), 8).ok())
    }
    #[cfg(target_os = "macos")]
    {
        PROCESS_UMASK.get().copied()
    }
}

pub struct WorkspaceFs {
    home: PathBuf,
    boundary: Option<FileToolBoundary>,
    locks: Arc<FileWriteCoordinator>,
    image_decode_budget: Arc<crate::file_storage::images::ImageDecodeBudget>,
    #[cfg(test)]
    before_lock: Option<ResolveHook>,
    #[cfg(test)]
    before_commit: Option<CommitHook>,
    #[cfg(all(test, unix))]
    before_sync: Option<CommitHook>,
    #[cfg(all(test, feature = "search"))]
    before_search: Option<SearchHook>,
}

#[cfg(test)]
type CommitHook = Arc<dyn Fn(&Path) + Send + Sync>;
#[cfg(test)]
#[derive(Clone)]
pub(crate) struct MutationHooks {
    pub(crate) before_commit: Option<CommitHook>,
    #[cfg(unix)]
    pub(crate) before_sync: Option<CommitHook>,
}
#[cfg(test)]
type ResolveHook = Arc<dyn Fn(&Path) + Send + Sync>;
#[cfg(all(test, feature = "search"))]
type SearchHook = Arc<dyn Fn(&Path) + Send + Sync>;

impl WorkspaceFs {
    pub fn new(home: PathBuf, boundary: Option<FileToolBoundary>) -> Self {
        Self::with_locks(home, Arc::default(), boundary)
    }

    pub fn boundary(&self) -> Option<&FileToolBoundary> {
        self.boundary.as_ref()
    }

    pub fn with_locks(
        home: PathBuf,
        locks: Arc<FileWriteCoordinator>,
        boundary: Option<FileToolBoundary>,
    ) -> Self {
        Self {
            home,
            boundary,
            locks,
            image_decode_budget: Arc::default(),
            #[cfg(test)]
            before_lock: None,
            #[cfg(test)]
            before_commit: None,
            #[cfg(all(test, unix))]
            before_sync: None,
            #[cfg(all(test, feature = "search"))]
            before_search: None,
        }
    }

    pub fn with_image_decode_budget(
        mut self,
        image_decode_budget: Arc<crate::file_storage::images::ImageDecodeBudget>,
    ) -> Self {
        self.image_decode_budget = image_decode_budget;
        self
    }

    pub(crate) fn image_decode_budget(
        &self,
    ) -> &Arc<crate::file_storage::images::ImageDecodeBudget> {
        &self.image_decode_budget
    }

    pub(crate) fn home(&self) -> &Path {
        &self.home
    }

    pub async fn workspace_read(
        &self,
        cwd: &Path,
        input: &JsonObject,
        cancel: CancellationToken,
    ) -> Result<read::WorkspaceReadReply, HostError> {
        read::op(self, cwd, input, cancel).await
    }

    pub async fn workspace_write(
        &self,
        cwd: &Path,
        input: &JsonObject,
        binding: WriteBindingInput,
        cancel: CancellationToken,
    ) -> Result<write::WorkspaceWriteReply, HostError> {
        write::op(self, cwd, input, binding, cancel).await
    }

    pub async fn workspace_edit(
        &self,
        cwd: &Path,
        input: &JsonObject,
        binding: Option<TextFileBinding>,
        cancel: CancellationToken,
    ) -> Result<write::WorkspaceWriteReply, HostError> {
        edit::op(self, cwd, input, binding, cancel).await
    }

    pub async fn glob(
        &self,
        cwd: &Path,
        input: &JsonObject,
        cancel: CancellationToken,
    ) -> Result<ToolResult, HostError> {
        #[cfg(feature = "search")]
        {
            search::op_glob(self, cwd, input, cancel).await
        }
        #[cfg(not(feature = "search"))]
        {
            let _ = (cwd, input, cancel);
            Ok(failed(
                "workspace search tools require the `search` feature",
                json!({ "code": "feature_disabled" }),
            ))
        }
    }

    pub async fn grep(
        &self,
        cwd: &Path,
        input: &JsonObject,
        cancel: CancellationToken,
    ) -> Result<ToolResult, HostError> {
        #[cfg(feature = "search")]
        {
            search::op_grep(self, cwd, input, cancel).await
        }
        #[cfg(not(feature = "search"))]
        {
            let _ = (cwd, input, cancel);
            Ok(failed(
                "workspace search tools require the `search` feature",
                json!({ "code": "feature_disabled" }),
            ))
        }
    }
}

pub(crate) fn env_offline_result(target: &MountTarget) -> ToolResult {
    failed(
        format!(
            "Environment `{target}` is currently offline. Do not fall back to another environment; ask the user to reconnect or switch environments."
        ),
        json!({ "code": "env_offline", "env": target.as_str() }),
    )
}

pub(crate) fn not_sent_message(target: &MountTarget) -> String {
    format!(
        "Environment `{target}` is not connected right now, which is its normal on-demand state, not a failure. The call was not sent and will not be replayed. Do not ask the user to reconnect it and do not fall back to another environment; start it per the host's instructions, then call the tool again."
    )
}

pub(crate) fn env_not_started_result(target: &MountTarget) -> ToolResult {
    failed(
        not_sent_message(target),
        json!({ "code": "env_offline", "env": target.as_str() }),
    )
}

pub(crate) fn env_service_unavailable_result(
    target: &MountTarget,
    service: EnvService,
) -> ToolResult {
    let capability = match service {
        EnvService::FileStorage => "file access",
        EnvService::HostPlatform => "command execution",
    };
    failed(
        format!(
            "Service `{}` ({capability}) is unavailable on environment `{target}`. Do not fall back to another environment; ask the user to enable or reconnect it, or switch environments.",
            service.as_str()
        ),
        json!({
            "code": "env_offline",
            "env": target.as_str(),
            "service": service.as_str(),
        }),
    )
}

pub(crate) fn env_service_not_started_result(
    target: &MountTarget,
    service: EnvService,
) -> ToolResult {
    failed(
        format!(
            "Service `{}` on environment `{target}` is not connected right now, which is its normal on-demand state, not a failure. The call was not sent and will not be replayed. Do not ask the user to reconnect it and do not fall back to another environment; start it per the host's instructions, then call the tool again.",
            service.as_str()
        ),
        json!({
            "code": "env_offline",
            "env": target.as_str(),
            "service": service.as_str(),
        }),
    )
}

pub(crate) fn env_wake_timeout_result(target: &MountTarget, service: EnvService) -> ToolResult {
    failed(
        format!(
            "Timed out waiting for service `{}` on on-demand environment `{target}` to start. The call was not executed and will not be replayed. Do not fall back to another environment.",
            service.as_str()
        ),
        json!({
            "code": "env_wake_timeout",
            "env": target.as_str(),
            "service": service.as_str(),
        }),
    )
}

pub(crate) fn env_wake_failed_result(
    target: &MountTarget,
    service: EnvService,
    message: &str,
) -> ToolResult {
    failed(
        format!(
            "Failed to start service `{}` on on-demand environment `{target}`: {message}. The call was not executed and will not be replayed. Do not fall back to another environment.",
            service.as_str()
        ),
        json!({
            "code": "env_wake_failed",
            "env": target.as_str(),
            "service": service.as_str(),
        }),
    )
}

pub(crate) fn unknown_outcome_message(target: &MountTarget) -> String {
    format!(
        "Environment `{target}` is not connected now. If this call was already sent, its outcome is unknown; check the result before deciding to repeat it. Do not ask the user to reconnect, do not fall back to another environment, and start it per the host's instructions."
    )
}

pub(crate) fn disconnected_command_message(target: &MountTarget, on_demand: bool) -> String {
    if on_demand {
        return unknown_outcome_message(target);
    }
    format!(
        "Environment `{target}` is currently offline. The command was already sent, so its outcome is unknown; check the result before deciding to repeat it. Do not fall back to another environment; ask the user to reconnect or switch environments."
    )
}

pub(crate) fn env_unknown_result(target: &MountTarget) -> ToolResult {
    failed(
        unknown_outcome_message(target),
        json!({ "code": "env_offline", "env": target.as_str() }),
    )
}

pub(crate) fn env_not_allowed_result(target: &str) -> ToolResult {
    failed(
        format!("Environment `{target}` is not allowed in this session."),
        json!({ "code": "env_not_allowed", "env": target }),
    )
}

pub(crate) fn reads_key(target: &MountTarget, path: &str) -> PathBuf {
    match target {
        MountTarget::Local => PathBuf::from(path),
        MountTarget::Remote(name) => {
            PathBuf::from(format!("env://{name}/{}", path.trim_start_matches('/')))
        }
    }
}

pub(crate) enum FsHostError {
    Offline(MountTarget),
    Host(HostError),
}

impl FsHostError {
    pub(crate) fn into_host_error(self) -> HostError {
        match self {
            Self::Offline(target) => {
                HostError::failed(format!("environment `{target}` is offline"))
            }
            Self::Host(error) => error,
        }
    }
}

#[derive(Clone)]
pub enum FsHost {
    Local(Arc<crate::file_storage::FileStorage>),
    Remote(RemoteFsClient),
}
impl FsHost {
    pub(crate) async fn resolve(
        &self,
        path: &str,
        cwd: &Path,
        workspace: &Path,
        boundary: Option<crate::file_storage::WorkspaceBoundary>,
        cancel: CancellationToken,
    ) -> Result<crate::file_storage::WorkspaceResolveReply, FsHostError> {
        let request = crate::file_storage::WorkspaceResolveRequest {
            path: path.to_owned(),
            cwd: cwd.to_string_lossy().into_owned(),
            workspace: workspace.to_string_lossy().into_owned(),
            roots: Vec::new(),
            recognize: false,
            boundary,
        };
        match self {
            Self::Local(storage) => {
                crate::file_storage::workspace::workspace_resolve(storage, request, cancel)
                    .await
                    .map_err(|error| FsHostError::Host(file_host_error(error)))
            }
            Self::Remote(client) => client
                .workspace_resolve(&request, &cancel)
                .await
                .map_err(remote_host_error),
        }
    }

    pub(crate) async fn read(
        &self,
        cwd: &Path,
        input: JsonObject,
        boundary: Option<WorkspaceBoundary>,
        cancel: CancellationToken,
    ) -> Result<WorkspaceReadReply, FsHostError> {
        let request = WorkspaceToolRequest {
            cwd: cwd.to_string_lossy().into_owned(),
            input,
            boundary,
        };
        match self {
            Self::Local(storage) => {
                crate::file_storage::workspace::workspace_read_op(storage, request, cancel)
                    .await
                    .map_err(|error| FsHostError::Host(file_host_error(error)))
            }
            Self::Remote(client) => client
                .workspace_read(&request, &cancel)
                .await
                .map_err(remote_host_error),
        }
    }

    pub(crate) async fn write(
        &self,
        cwd: &Path,
        input: JsonObject,
        binding: WriteBindingInput,
        boundary: Option<WorkspaceBoundary>,
        cancel: CancellationToken,
    ) -> Result<WorkspaceWriteReply, FsHostError> {
        let request = WorkspaceWriteRequest {
            cwd: cwd.to_string_lossy().into_owned(),
            input,
            binding: Some(binding),
            boundary,
        };
        match self {
            Self::Local(storage) => {
                crate::file_storage::workspace::workspace_write_op(storage, request, cancel)
                    .await
                    .map_err(|error| FsHostError::Host(file_host_error(error)))
            }
            Self::Remote(client) => client
                .workspace_write(&request, &cancel)
                .await
                .map_err(remote_host_error),
        }
    }

    pub(crate) async fn edit(
        &self,
        cwd: &Path,
        input: JsonObject,
        binding: Option<TextFileBinding>,
        boundary: Option<WorkspaceBoundary>,
        cancel: CancellationToken,
    ) -> Result<WorkspaceWriteReply, FsHostError> {
        let request = WorkspaceEditRequest {
            cwd: cwd.to_string_lossy().into_owned(),
            input,
            binding,
            boundary,
        };
        match self {
            Self::Local(storage) => {
                crate::file_storage::workspace::workspace_edit_op(storage, request, cancel)
                    .await
                    .map_err(|error| FsHostError::Host(file_host_error(error)))
            }
            Self::Remote(client) => client
                .workspace_edit(&request, &cancel)
                .await
                .map_err(remote_host_error),
        }
    }

    #[cfg(feature = "search")]
    pub(crate) async fn glob(
        &self,
        cwd: &Path,
        input: JsonObject,
        boundary: Option<WorkspaceBoundary>,
        cancel: CancellationToken,
    ) -> Result<ToolResult, FsHostError> {
        let request = WorkspaceToolRequest {
            cwd: cwd.to_string_lossy().into_owned(),
            input,
            boundary,
        };
        match self {
            Self::Local(storage) => {
                crate::file_storage::workspace::workspace_glob_op(storage, request, cancel)
                    .await
                    .map_err(|error| FsHostError::Host(file_host_error(error)))
            }
            Self::Remote(client) => client
                .workspace_glob(&request, &cancel)
                .await
                .map_err(remote_host_error),
        }
    }

    #[cfg(feature = "search")]
    pub(crate) async fn grep(
        &self,
        cwd: &Path,
        input: JsonObject,
        boundary: Option<WorkspaceBoundary>,
        cancel: CancellationToken,
    ) -> Result<ToolResult, FsHostError> {
        let request = WorkspaceToolRequest {
            cwd: cwd.to_string_lossy().into_owned(),
            input,
            boundary,
        };
        match self {
            Self::Local(storage) => {
                crate::file_storage::workspace::workspace_grep_op(storage, request, cancel)
                    .await
                    .map_err(|error| FsHostError::Host(file_host_error(error)))
            }
            Self::Remote(client) => client
                .workspace_grep(&request, &cancel)
                .await
                .map_err(remote_host_error),
        }
    }

    pub(crate) async fn mentions(
        &self,
        cwd: &Path,
        query: String,
        limit: Option<usize>,
        cancel: CancellationToken,
    ) -> Result<crate::file_storage::MentionsReply, FsHostError> {
        let request = crate::file_storage::MentionsRequest {
            cwd: cwd.to_string_lossy().into_owned(),
            query,
            limit,
        };
        match self {
            Self::Local(storage) => {
                crate::file_storage::workspace::workspace_mentions_op(storage, request, cancel)
                    .await
                    .map_err(|error| FsHostError::Host(file_host_error(error)))
            }
            Self::Remote(client) => client
                .workspace_mentions(&request, &cancel)
                .await
                .map_err(remote_host_error),
        }
    }
}

fn file_host_error(error: crate::file_storage::FileError) -> HostError {
    use crate::file_storage::FileError;
    match error {
        FileError::Cancelled { .. } => cancelled(),
        other => HostError::failed(other.to_string()),
    }
}

fn remote_host_error(error: RemoteEnvError) -> FsHostError {
    match error {
        RemoteEnvError::Cancelled => FsHostError::Host(cancelled()),
        RemoteEnvError::Offline { target } => FsHostError::Offline(target),
        RemoteEnvError::CallFailed { message, .. } => FsHostError::Host(HostError::failed(message)),
    }
}

pub struct FileExecutionEnv<'a> {
    pub target: &'a MountTarget,
    pub cwd: &'a Path,
    pub remote_host: Option<FsHost>,
    pub session_files: Option<&'a SessionFiles>,
    pub session_id: &'a str,
    pub show_env: bool,
    pub on_demand: bool,
}

pub(crate) struct FileEnv<'a> {
    pub(crate) target: &'a MountTarget,
    pub(crate) cwd: &'a Path,
    pub(crate) host: Option<FsHost>,
    pub(crate) session_files: Option<&'a SessionFiles>,
    pub(crate) boundary: Option<WorkspaceBoundary>,
    pub(crate) session_id: &'a str,
    pub(crate) show_env: bool,
    pub(crate) on_demand: bool,
}

pub(crate) type FsHostResolver = Arc<
    dyn Fn(
            CancellationToken,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<FsHost>> + Send>>
        + Send
        + Sync,
>;

pub struct FileTools {
    cwd: PathBuf,
    output_dir: PathBuf,
    fs: WorkspaceFs,
    fs_host: Option<FsHost>,
    fs_host_resolver: Option<FsHostResolver>,
}
impl std::ops::Deref for FileTools {
    type Target = WorkspaceFs;
    fn deref(&self) -> &WorkspaceFs {
        &self.fs
    }
}
#[cfg(test)]
impl std::ops::DerefMut for FileTools {
    fn deref_mut(&mut self) -> &mut WorkspaceFs {
        &mut self.fs
    }
}

impl FileTools {
    pub fn new(cwd: PathBuf, home: PathBuf, output_dir: PathBuf) -> Self {
        Self::with_coordinator(cwd, home, output_dir, Arc::default(), None)
    }

    pub fn with_boundary(cwd: PathBuf, output_dir: PathBuf, boundary: FileToolBoundary) -> Self {
        Self::with_coordinator(
            cwd,
            boundary.home.clone(),
            output_dir,
            Arc::default(),
            Some(boundary),
        )
    }

    pub fn with_coordinator(
        cwd: PathBuf,
        home: PathBuf,
        output_dir: PathBuf,
        locks: Arc<FileWriteCoordinator>,
        boundary: Option<FileToolBoundary>,
    ) -> Self {
        Self {
            cwd,
            output_dir,
            fs: WorkspaceFs::with_locks(home, locks, boundary),
            fs_host: None,
            fs_host_resolver: None,
        }
    }

    pub fn with_fs_host(mut self, fs_host: Option<FsHost>) -> Self {
        self.fs_host = fs_host;
        self
    }

    pub fn with_fs_host_resolver(mut self, resolver: FsHostResolver) -> Self {
        self.fs_host_resolver = Some(resolver);
        self
    }

    pub fn with_image_decode_budget(
        mut self,
        image_decode_budget: Arc<crate::file_storage::images::ImageDecodeBudget>,
    ) -> Self {
        self.fs = self.fs.with_image_decode_budget(image_decode_budget);
        self
    }

    pub(crate) async fn resolve_fs_host(&self, cancel: &CancellationToken) -> Option<FsHost> {
        match self.fs_host_resolver.as_ref() {
            Some(resolve) => (resolve)(cancel.clone())
                .await
                .or_else(|| self.fs_host.clone()),
            None => self.fs_host.clone(),
        }
    }

    pub(crate) async fn resolve_write_target_in(
        &self,
        cwd: &Path,
        host: Option<&FsHost>,
        input_path: &str,
        cancel: &CancellationToken,
    ) -> Result<PathBuf, PathError> {
        let resolved_host = match host {
            Some(host) => Some(host.clone()),
            None => self.resolve_fs_host(cancel).await,
        };
        if let Some(host) = resolved_host {
            let boundary = matches!(host, FsHost::Local(_))
                .then(|| self.wire_boundary())
                .flatten();
            match host
                .resolve(input_path, cwd, cwd, boundary, cancel.clone())
                .await
            {
                Ok(reply) => return Ok(PathBuf::from(reply.path)),
                Err(error) => {
                    let message = error.into_host_error().to_string();
                    if message.contains("outside the configured file roots") {
                        return Err(PathError::Refused(PathBuf::from(input_path)));
                    }
                    return Err(PathError::Message(message));
                }
            }
        }
        let (cwd, home, path) = (
            cwd.to_owned(),
            self.home().to_owned(),
            input_path.to_owned(),
        );
        blocking(move || resolve_path(&cwd, &home, None, Access::Write, &path))
            .await
            .map_err(|error| PathError::Message(error.to_string()))?
    }

    pub(crate) fn wire_boundary(&self) -> Option<crate::file_storage::WorkspaceBoundary> {
        self.fs
            .boundary()
            .map(crate::file_storage::WorkspaceBoundary::from)
    }

    pub fn definitions() -> Vec<ToolDefinition> {
        #[cfg_attr(
            not(feature = "search"),
            allow(
                unused_mut,
                reason = "search feature appends glob and grep definitions"
            )
        )]
        let mut raw = vec![read::definition(), write::definition(), edit::definition()];
        #[cfg(feature = "search")]
        {
            raw.push(search::glob_definition());
            raw.push(search::grep_definition());
        }
        raw.into_iter()
            .map(|value| serde_json::from_value(value).expect("built-in tool definition is valid"))
            .collect()
    }

    pub fn handles(name: &str) -> bool {
        TOOL_NAMES.contains(&name)
    }

    pub async fn execute(
        &self,
        call: &ToolCall,
        reads: &FileReads,
        cancel: CancellationToken,
    ) -> Result<ToolResult, HostError> {
        self.execute_for_env(
            FileExecutionEnv {
                target: &MountTarget::Local,
                cwd: &self.cwd,
                remote_host: None,
                session_files: None,
                session_id: "",
                show_env: false,
                on_demand: false,
            },
            call,
            reads,
            cancel,
        )
        .await
    }

    pub async fn execute_for_env(
        &self,
        request: FileExecutionEnv<'_>,
        call: &ToolCall,
        reads: &FileReads,
        cancel: CancellationToken,
    ) -> Result<ToolResult, HostError> {
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        let host = match request.remote_host {
            Some(host) => Some(host),
            None if request.target.is_local() => self.resolve_fs_host(&cancel).await,
            None if request.on_demand => return Ok(env_unknown_result(request.target)),
            None => return Ok(env_offline_result(request.target)),
        };
        let boundary = if request.target.is_local() {
            self.wire_boundary()
        } else {
            None
        };
        let env = FileEnv {
            target: request.target,
            cwd: request.cwd,
            host,
            session_files: request.session_files,
            boundary,
            session_id: request.session_id,
            show_env: request.show_env,
            on_demand: request.on_demand,
        };
        let input = &call.input;
        let outcome = match call.name.as_str() {
            "read" => read::run(self, &env, &call.id, input, reads, cancel).await,
            "write" => write::run(self, &env, input, reads, cancel).await,
            "edit" => edit::run(self, &env, input, reads, cancel).await,
            #[cfg(feature = "search")]
            "glob" => search::glob(self, &env, input, cancel).await,
            #[cfg(feature = "search")]
            "grep" => search::grep(self, &env, input, cancel).await,
            #[cfg(not(feature = "search"))]
            "glob" | "grep" => Ok(failed(
                "workspace search tools require the `search` feature",
                json!({ "code": "feature_disabled" }),
            )),
            name => Err(FsHostError::Host(HostError::failed(format!(
                "unknown file tool: {name}"
            )))),
        };
        match outcome {
            Ok(result) => Ok(result),
            Err(FsHostError::Offline(target)) if env.on_demand => Ok(env_unknown_result(&target)),
            Err(FsHostError::Offline(target)) => Ok(env_offline_result(&target)),
            Err(FsHostError::Host(error)) => Err(error),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum WriteBindingInput {
    None,
    Compacted,
    Text { binding: TextFileBinding },
}
impl From<WriteBinding> for WriteBindingInput {
    fn from(binding: WriteBinding) -> Self {
        match binding {
            WriteBinding::None => Self::None,
            WriteBinding::Compacted => Self::Compacted,
            WriteBinding::Text(binding) => Self::Text { binding },
        }
    }
}
impl From<WriteBindingInput> for WriteBinding {
    fn from(input: WriteBindingInput) -> Self {
        match input {
            WriteBindingInput::None => Self::None,
            WriteBindingInput::Compacted => Self::Compacted,
            WriteBindingInput::Text { binding } => Self::Text(binding),
        }
    }
}

pub(crate) fn cancelled() -> HostError {
    HostError::Cancelled(CANCELLED.into())
}

struct Cancelled;
impl Cancelled {
    fn check(cancel: &CancellationToken) -> Result<(), Cancelled> {
        if cancel.is_cancelled() {
            Err(Cancelled)
        } else {
            Ok(())
        }
    }
}

pub(crate) fn refused(path: &Path) -> ToolResult {
    failed(
        format!(
            "Path is outside the configured file roots: {}",
            path.display()
        ),
        json!({
            "code": "outside_file_roots",
            "path": path.to_string_lossy(),
        }),
    )
}

fn revision(bytes: &[u8]) -> [u8; 32] {
    sha2::Sha256::digest(bytes).into()
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, HostError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| HostError::failed(format!("file tool task failed: {error}")))
}

fn failed(message: impl Into<String>, structured: Value) -> ToolResult {
    ToolResult {
        is_error: Some(true),
        structured_content: Some(object(structured)),
        ..ToolResult::text(message)
    }
}

fn invalid_input(message: impl Into<String>) -> ToolResult {
    failed(message, json!({ "code": "invalid_input" }))
}

fn succeeded(content: impl Into<String>, structured: Value) -> ToolResult {
    ToolResult {
        structured_content: Some(object(structured)),
        ..ToolResult::text(content)
    }
}

fn wrote(content: impl Into<String>, structured: Value, path: &str) -> ToolResult {
    ToolResult {
        structured_content: Some(object(structured)),
        effects: Some(vec![ToolEffect::FileWritten {
            path: path.to_owned(),
        }]),
        ..ToolResult::text(content)
    }
}

fn object(value: Value) -> JsonObject {
    match value {
        Value::Object(map) => map,
        _ => unreachable!("structured content is an object"),
    }
}

fn field<'a>(input: &'a JsonObject, key: &str) -> Option<&'a Value> {
    input.get(key).filter(|value| !value.is_null())
}

fn js_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn local_boundary(ctx: &rutis::Ctx) -> Option<FileToolBoundary> {
    let storage = ctx
        .get::<crate::file_storage::FileStorage>()
        .and_then(|storage| crate::file_storage::pinned_boundary(&storage));
    let tools = ctx
        .get::<crate::workspace_tools::ConfiguredToolBoundary>()
        .and_then(|configured| configured.0.clone())
        .map(|boundary| boundary.canonicalize().unwrap_or(boundary));
    match (storage, tools) {
        (Some(host), Some(tools)) => {
            crate::file_storage::workspace::intersect_boundaries(&host, &tools)
                .ok()
                .or(Some(host))
        }
        (Some(boundary), None) | (None, Some(boundary)) => Some(boundary),
        (None, None) => None,
    }
}

#[cfg_attr(
    windows,
    expect(unused_mut, reason = "only the unix branch sets the open flags")
)]
fn open_options() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NOFOLLOW);
    options
}

pub(crate) struct NotRegular;

fn open_regular(path: &Path) -> std::io::Result<Result<std::fs::File, NotRegular>> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NOFOLLOW | libc::O_NONBLOCK,
    );
    let file = options.open(path)?;
    Ok(if file.metadata()?.is_file() {
        Ok(file)
    } else {
        Err(NotRegular)
    })
}

/// Reads a bounded raster image without following symlinks below the workspace.
/// Relative paths start at the workspace; absolute paths must name its descendants.
pub fn read_workspace_image(
    workspace: &Path,
    path: &Path,
    limit: usize,
) -> Option<(crate::file_storage::images::ImageKind, Vec<u8>)> {
    use crate::file_storage::images::{Sniffed, sniff};
    use std::io::{BufRead, BufReader, Read};

    let root = workspace.canonicalize().ok()?;
    let relative = if path.is_absolute() {
        path.strip_prefix(workspace)
            .or_else(|_| path.strip_prefix(&root))
            .ok()?
    } else {
        path
    };
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
    {
        return None;
    }
    let mut joined = root;
    for part in relative.components() {
        if let Component::Normal(name) = part {
            joined.push(name);
        }
    }
    let file = Target::for_read(&joined, true)
        .ok()?
        .open_regular()
        .ok()?
        .ok()?;
    if file.metadata().ok()?.len() > limit as u64 {
        return None;
    }
    let mut reader = BufReader::new(file);
    let Sniffed::Image(kind) = sniff(reader.fill_buf().ok()?)? else {
        return None;
    };
    let mut bytes = Vec::new();
    reader
        .take((limit as u64).saturating_add(1))
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= limit).then_some((kind, bytes))
}

fn not_regular(display: &str) -> ToolResult {
    failed(
        format!("Not a regular file: {display}"),
        json!({ "code": "not_regular_file" }),
    )
}

fn owned_temporary(path: &Path, owned: &std::fs::File) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (owned.metadata(), std::fs::symlink_metadata(path)) {
            (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
            _ => false,
        }
    }
    #[cfg(windows)]
    {
        open_regular(path)
            .ok()
            .and_then(Result::ok)
            .is_some_and(|current| write::same_identity(owned, &current).unwrap_or(false))
    }
}

pub(crate) struct Stat {
    pub(crate) directory: bool,
    pub(crate) size_bytes: u64,
}

pub(crate) enum TargetError {
    Refused,
    Io(std::io::Error),
}
impl From<std::io::Error> for TargetError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

pub(crate) enum Target {
    Path(PathBuf),
    #[cfg(any(unix, windows))]
    Handle(Parent),
}

#[cfg(any(unix, windows))]
pub(crate) struct Parent {
    path: PathBuf,
    dir: std::fs::File,
    name: std::ffi::OsString,
}

#[cfg(unix)]
fn c_name(name: &std::ffi::OsStr) -> std::io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(name.as_bytes()).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a path component holds a NUL byte",
        )
    })
}

#[cfg(unix)]
fn open_relative(
    parent: &std::fs::File,
    name: &std::ffi::OsStr,
    flags: libc::c_int,
    mode: libc::c_uint,
) -> std::io::Result<std::fs::File> {
    use std::os::fd::{AsRawFd, FromRawFd};
    let name = c_name(name)?;
    // SAFETY: `parent` is an open directory handle for the duration of the
    // call and `name` is a live NUL-terminated string.
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK,
            mode,
        )
    };
    if fd < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        // SAFETY: `fd` is non-negative (checked above) and was just returned
        // by `openat`, so this takes ownership of a fresh descriptor no other
        // owner holds.
        Ok(unsafe { std::fs::File::from_raw_fd(fd) })
    }
}

#[cfg(unix)]
fn classify(error: std::io::Error) -> TargetError {
    match error.raw_os_error() {
        Some(libc::ELOOP | libc::ENOTDIR) => TargetError::Refused,
        _ => TargetError::Io(error),
    }
}

#[cfg(unix)]
fn create_staged_at(dir: &std::fs::File, name: &std::ffi::OsStr) -> std::io::Result<std::fs::File> {
    open_relative(
        dir,
        name,
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
        0o600,
    )
}

#[cfg(unix)]
fn staged_owned_at(dir: &std::fs::File, name: &std::ffi::OsStr, file: &std::fs::File) -> bool {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;
    let (Ok(metadata), Ok(name)) = (file.metadata(), c_name(name)) else {
        return false;
    };
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: the handle and the NUL-terminated name are live for the call,
    // and `stat` is a valid uninitialized `libc::stat` buffer.
    let result = unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if result < 0 {
        return false;
    }
    // SAFETY: `fstatat` returned 0 (checked above), so it initialized the
    // struct.
    let stat = unsafe { stat.assume_init() };
    #[expect(
        clippy::unnecessary_cast,
        reason = "`st_dev` is 32-bit on macOS and 64-bit on Linux, so its cast is needed on one and lints on the other; `st_ino` is 64-bit on both"
    )]
    let (device, inode) = (stat.st_dev as u64, stat.st_ino as u64);
    stat.st_mode & libc::S_IFMT == libc::S_IFREG
        && (device, inode) == (metadata.dev(), metadata.ino())
}

#[cfg(unix)]
fn remove_staged_at(dir: &std::fs::File, name: &std::ffi::OsStr) {
    use std::os::fd::AsRawFd;
    if let Ok(name) = c_name(name) {
        // SAFETY: the handle and the NUL-terminated name are live for the
        // call.
        unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) };
    }
}

#[cfg(unix)]
fn link_new_at(
    dir: &std::fs::File,
    staged: &std::ffi::OsStr,
    name: &std::ffi::OsStr,
) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    let staged = c_name(staged)?;
    let name = c_name(name)?;
    // SAFETY: both names are live NUL-terminated strings and `dir` is an open
    // directory handle for the call.
    let result = unsafe {
        libc::linkat(
            dir.as_raw_fd(),
            staged.as_ptr(),
            dir.as_raw_fd(),
            name.as_ptr(),
            0,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(unix)]
impl Parent {
    fn open(path: &Path, create: bool) -> Result<Self, TargetError> {
        use std::os::fd::AsRawFd;
        let invalid = |message| {
            TargetError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                message,
            ))
        };
        let name = path
            .file_name()
            .ok_or_else(|| invalid("a file target names a file"))?
            .to_owned();
        let parent = path
            .parent()
            .ok_or_else(|| invalid("a file target has a parent directory"))?;
        let mut dir = std::fs::File::open("/").map_err(TargetError::Io)?;
        for component in parent.components() {
            let part = match component {
                Component::RootDir => continue,
                Component::Normal(part) => part,
                _ => return Err(TargetError::Refused),
            };
            dir = match open_relative(&dir, part, libc::O_RDONLY | libc::O_DIRECTORY, 0) {
                Ok(next) => next,
                Err(error) if create && error.kind() == std::io::ErrorKind::NotFound => {
                    let part_name = c_name(part)?;
                    // SAFETY: `dir` is an open directory handle and
                    // `part_name` a live NUL-terminated string for the call.
                    if unsafe { libc::mkdirat(dir.as_raw_fd(), part_name.as_ptr(), 0o777) } != 0 {
                        let error = std::io::Error::last_os_error();
                        if error.kind() != std::io::ErrorKind::AlreadyExists {
                            return Err(classify(error));
                        }
                    }
                    open_relative(&dir, part, libc::O_RDONLY | libc::O_DIRECTORY, 0)
                        .map_err(classify)?
                }
                Err(error) => return Err(classify(error)),
            };
        }
        Ok(Self {
            path: path.to_owned(),
            dir,
            name,
        })
    }

    fn stat(&self) -> Result<Option<Stat>, TargetError> {
        use std::os::fd::AsRawFd;
        let name = c_name(&self.name)?;
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: the handle and the NUL-terminated name are live for the
        // call, and `stat` is a valid uninitialized `libc::stat` buffer.
        let result = unsafe {
            libc::fstatat(
                self.dir.as_raw_fd(),
                name.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if result < 0 {
            let error = std::io::Error::last_os_error();
            return match error.kind() {
                std::io::ErrorKind::NotFound => Ok(None),
                _ => Err(classify(error)),
            };
        }
        // SAFETY: `fstatat` returned 0 above, so it initialized the struct.
        let stat = unsafe { stat.assume_init() };
        if stat.st_mode & libc::S_IFMT == libc::S_IFLNK {
            return Err(TargetError::Refused);
        }
        Ok(Some(Stat {
            directory: stat.st_mode & libc::S_IFMT == libc::S_IFDIR,
            size_bytes: stat.st_size as u64,
        }))
    }

    fn open_read(&self) -> Result<Result<std::fs::File, NotRegular>, TargetError> {
        let file = open_relative(&self.dir, &self.name, libc::O_RDONLY, 0).map_err(classify)?;
        Ok(if file.metadata()?.is_file() {
            Ok(file)
        } else {
            Err(NotRegular)
        })
    }

    fn open_write(&self) -> Result<std::fs::File, TargetError> {
        open_relative(&self.dir, &self.name, libc::O_WRONLY, 0).map_err(classify)
    }

    fn create_staged(&self, name: &std::ffi::OsStr) -> Result<std::fs::File, TargetError> {
        create_staged_at(&self.dir, name).map_err(classify)
    }

    fn staged_owned(&self, name: &std::ffi::OsStr, file: &std::fs::File) -> bool {
        staged_owned_at(&self.dir, name, file)
    }

    fn remove_staged(&self, name: &std::ffi::OsStr) {
        remove_staged_at(&self.dir, name)
    }

    fn install(&self, staged: &std::ffi::OsStr, existing: bool) -> Result<(), TargetError> {
        use std::os::fd::AsRawFd;
        if existing {
            let staged = c_name(staged)?;
            let name = c_name(&self.name)?;
            // SAFETY: both names are live NUL-terminated strings and
            // `self.dir` is an open directory handle for the call.
            let result = unsafe {
                libc::renameat(
                    self.dir.as_raw_fd(),
                    staged.as_ptr(),
                    self.dir.as_raw_fd(),
                    name.as_ptr(),
                )
            };
            if result == 0 {
                return Ok(());
            }
            return Err(TargetError::Io(std::io::Error::last_os_error()));
        }
        link_new_at(&self.dir, staged, &self.name).map_err(TargetError::Io)
    }

    fn final_regular(&self) -> bool {
        use std::os::fd::AsRawFd;
        let Ok(name) = c_name(&self.name) else {
            return false;
        };
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: the handle and the NUL-terminated name are live for the
        // call, and `stat` is a valid uninitialized `libc::stat` buffer.
        let result = unsafe {
            libc::fstatat(
                self.dir.as_raw_fd(),
                name.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        // SAFETY: the `fstatat` above returned 0 (the left conjunct), so it
        // initialized the struct.
        result == 0 && unsafe { stat.assume_init() }.st_mode & libc::S_IFMT == libc::S_IFREG
    }
}

#[cfg(windows)]
impl From<crate::file_storage::windows::WorkspaceOpenError> for TargetError {
    fn from(error: crate::file_storage::windows::WorkspaceOpenError) -> Self {
        match error {
            crate::file_storage::windows::WorkspaceOpenError::Refused => Self::Refused,
            crate::file_storage::windows::WorkspaceOpenError::Io(error) => Self::Io(error),
        }
    }
}

#[cfg(windows)]
impl Parent {
    fn open(path: &Path, create: bool, read_control: bool) -> Result<Self, TargetError> {
        let invalid = |message| {
            TargetError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                message,
            ))
        };
        let name = path
            .file_name()
            .ok_or_else(|| invalid("a file target names a file"))?
            .to_owned();
        let parent = path
            .parent()
            .ok_or_else(|| invalid("a file target has a parent directory"))?;
        let dir =
            crate::file_storage::windows::open_parent_directory(parent, create, read_control)?;
        Ok(Self {
            path: path.to_owned(),
            dir,
            name,
        })
    }

    fn stat(&self) -> Result<Option<Stat>, TargetError> {
        Ok(
            crate::file_storage::windows::stat_relative(&self.dir, &self.name)?.map(
                |(directory, size_bytes)| Stat {
                    directory,
                    size_bytes,
                },
            ),
        )
    }

    fn open_read(&self) -> Result<Result<std::fs::File, NotRegular>, TargetError> {
        Ok(
            crate::file_storage::windows::open_read_relative(&self.dir, &self.name)?
                .map_err(|()| NotRegular),
        )
    }

    fn open_write(&self) -> Result<std::fs::File, TargetError> {
        Ok(crate::file_storage::windows::open_write_relative(
            &self.dir, &self.name,
        )?)
    }

    fn create_staged(&self, name: &std::ffi::OsStr) -> Result<std::fs::File, TargetError> {
        Ok(crate::file_storage::windows::create_staged_relative(
            &self.dir, name, &self.name,
        )?)
    }

    fn staged_owned(&self, name: &std::ffi::OsStr, file: &std::fs::File) -> bool {
        crate::file_storage::windows::staged_owned_relative(&self.dir, name, file)
    }

    fn remove_staged(&self, name: &std::ffi::OsStr) {
        crate::file_storage::windows::remove_staged_relative(&self.dir, name);
    }

    fn install(
        &self,
        _staged: &std::ffi::OsStr,
        file: &std::fs::File,
        existing: bool,
    ) -> Result<(), TargetError> {
        Ok(crate::file_storage::windows::install_relative(
            &self.dir, file, &self.name, existing,
        )?)
    }

    fn final_regular(&self) -> bool {
        crate::file_storage::windows::final_regular_relative(&self.dir, &self.name)
    }
}

impl Target {
    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::Path(path) => path,
            #[cfg(any(unix, windows))]
            Self::Handle(parent) => &parent.path,
        }
    }

    #[cfg(target_os = "linux")]
    fn name(&self) -> Result<&std::ffi::OsStr, TargetError> {
        match self {
            Self::Path(path) => path.file_name().ok_or_else(|| {
                TargetError::Io(std::io::Error::from(std::io::ErrorKind::InvalidInput))
            }),
            Self::Handle(parent) => Ok(&parent.name),
        }
    }

    pub(crate) fn for_read(path: &Path, bounded: bool) -> Result<Self, TargetError> {
        if !bounded {
            return Ok(Self::Path(path.to_owned()));
        }
        #[cfg(unix)]
        {
            Ok(Self::Handle(Parent::open(path, false)?))
        }
        #[cfg(windows)]
        {
            Ok(Self::Handle(Parent::open(path, false, false)?))
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = path;
            Err(TargetError::Refused)
        }
    }

    pub(crate) fn for_mutation(
        path: &Path,
        bounded: bool,
        create: bool,
    ) -> Result<Self, TargetError> {
        if !bounded {
            return Ok(Self::Path(path.to_owned()));
        }
        #[cfg(unix)]
        {
            Ok(Self::Handle(Parent::open(path, create)?))
        }
        #[cfg(windows)]
        {
            Ok(Self::Handle(Parent::open(path, create, true)?))
        }
        #[cfg(not(any(unix, windows)))]
        {
            let (_, _) = (path, create);
            Err(TargetError::Refused)
        }
    }

    pub(crate) fn stat(&self) -> Result<Option<Stat>, TargetError> {
        match self {
            Self::Path(path) => match std::fs::metadata(path) {
                Ok(metadata) => Ok(Some(Stat {
                    directory: metadata.is_dir(),
                    size_bytes: metadata.len(),
                })),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(TargetError::Io(error)),
            },
            #[cfg(any(unix, windows))]
            Self::Handle(parent) => parent.stat(),
        }
    }

    pub(crate) fn open_regular(&self) -> Result<Result<std::fs::File, NotRegular>, TargetError> {
        match self {
            Self::Path(path) => open_regular(path).map_err(TargetError::Io),
            #[cfg(any(unix, windows))]
            Self::Handle(parent) => parent.open_read(),
        }
    }

    pub(crate) fn open_writable(&self) -> Result<std::fs::File, TargetError> {
        match self {
            Self::Path(path) => {
                let mut options = open_options();
                #[cfg(unix)]
                std::os::unix::fs::OpenOptionsExt::custom_flags(
                    &mut options,
                    libc::O_NOFOLLOW | libc::O_NONBLOCK,
                );
                options.write(true).open(path).map_err(TargetError::Io)
            }
            #[cfg(any(unix, windows))]
            Self::Handle(parent) => parent.open_write(),
        }
    }

    pub(crate) fn create_staged(
        &self,
        name: &std::ffi::OsStr,
    ) -> Result<std::fs::File, TargetError> {
        match self {
            Self::Path(path) => {
                #[cfg(windows)]
                {
                    let parent =
                        crate::file_storage::windows::open_root(path.parent().ok_or_else(
                            || TargetError::Io(std::io::Error::other("a target has a parent")),
                        )?)
                        .map_err(|error| TargetError::Io(std::io::Error::other(error)))?;
                    let file = crate::file_storage::windows::create_temp(
                        &parent,
                        &name.to_owned(),
                        &parent,
                        &path
                            .file_name()
                            .ok_or_else(|| {
                                TargetError::Io(std::io::Error::other("a target names a file"))
                            })?
                            .to_owned(),
                        None,
                    );
                    return file.map_err(TargetError::Io);
                }
                #[cfg(not(windows))]
                {
                    let mut options = open_options();
                    options.write(true).create_new(true);
                    #[cfg(unix)]
                    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
                    options
                        .open(path.with_file_name(name))
                        .map_err(TargetError::Io)
                }
            }
            #[cfg(any(unix, windows))]
            Self::Handle(parent) => parent.create_staged(name),
        }
    }

    pub(crate) fn staged_owned(&self, name: &std::ffi::OsStr, file: &std::fs::File) -> bool {
        match self {
            Self::Path(path) => owned_temporary(&path.with_file_name(name), file),
            #[cfg(any(unix, windows))]
            Self::Handle(parent) => parent.staged_owned(name, file),
        }
    }

    pub(crate) fn remove_staged(&self, name: &std::ffi::OsStr) {
        match self {
            Self::Path(path) => {
                let _ = std::fs::remove_file(path.with_file_name(name));
            }
            #[cfg(any(unix, windows))]
            Self::Handle(parent) => parent.remove_staged(name),
        }
    }

    pub(crate) fn install(
        &self,
        staged: &std::ffi::OsStr,
        file: &std::fs::File,
        existing: bool,
    ) -> Result<(), TargetError> {
        let _ = file;
        match self {
            Self::Path(path) => {
                #[cfg(windows)]
                if existing {
                    let parent =
                        crate::file_storage::windows::open_root(path.parent().ok_or_else(
                            || TargetError::Io(std::io::Error::other("a target has a parent")),
                        )?)
                        .map_err(|error| TargetError::Io(std::io::Error::other(error)))?;
                    return crate::file_storage::windows::replace(
                        file,
                        &parent,
                        &staged.to_owned(),
                        &parent,
                        &path
                            .file_name()
                            .ok_or_else(|| {
                                TargetError::Io(std::io::Error::other("a target names a file"))
                            })?
                            .to_owned(),
                    )
                    .map_err(TargetError::Io);
                }
                let result = if existing {
                    std::fs::rename(path.with_file_name(staged), path)
                } else {
                    std::fs::hard_link(path.with_file_name(staged), path)
                };
                result.map_err(TargetError::Io)
            }
            #[cfg(unix)]
            Self::Handle(parent) => parent.install(staged, existing),
            #[cfg(windows)]
            Self::Handle(parent) => parent.install(staged, file, existing),
        }
    }

    #[cfg(unix)]
    pub(crate) fn sync_parent(&self) -> Result<(), TargetError> {
        match self {
            Self::Path(path) => {
                std::fs::File::open(path.parent().expect("resolved target has parent"))
                    .and_then(|parent| parent.sync_all())
                    .map_err(TargetError::Io)
            }
            Self::Handle(parent) => parent.dir.sync_all().map_err(TargetError::Io),
        }
    }

    pub(crate) fn final_regular(&self) -> bool {
        match self {
            Self::Path(path) => std::fs::symlink_metadata(path)
                .is_ok_and(|metadata| metadata.is_file() && !metadata.is_symlink()),
            #[cfg(any(unix, windows))]
            Self::Handle(parent) => parent.final_regular(),
        }
    }
}

#[cfg(unix)]
pub(crate) struct NewFile<'a> {
    target: &'a Target,
    #[cfg(target_os = "linux")]
    parent: std::fs::File,
}

#[cfg(unix)]
impl<'a> NewFile<'a> {
    pub(crate) fn new(target: &'a Target) -> Result<Self, TargetError> {
        #[cfg(target_os = "linux")]
        let parent = match target {
            Target::Path(path) => {
                let parent = path.parent().ok_or_else(|| {
                    TargetError::Io(std::io::Error::from(std::io::ErrorKind::InvalidInput))
                })?;
                let mut options = std::fs::OpenOptions::new();
                options.read(true);
                std::os::unix::fs::OpenOptionsExt::custom_flags(
                    &mut options,
                    libc::O_PATH | libc::O_DIRECTORY,
                );
                options.open(parent).map_err(TargetError::Io)?
            }
            Target::Handle(parent) => parent.dir.try_clone().map_err(TargetError::Io)?,
        };
        Ok(Self {
            target,
            #[cfg(target_os = "linux")]
            parent,
        })
    }

    pub(crate) fn path(&self) -> &Path {
        self.target.path()
    }

    pub(crate) fn published_at_target(&self, file: &std::fs::File) -> bool {
        owned_temporary(self.path(), file)
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn create_anonymous(&self) -> Result<Option<std::fs::File>, TargetError> {
        use std::os::fd::{AsRawFd, FromRawFd};
        #[cfg(any(test, feature = "testing"))]
        if testing::named_staging_forced(self.path()) {
            return Ok(None);
        }
        if !Path::new("/proc/self/fd").is_dir() {
            return Ok(None);
        }
        // SAFETY: `self.parent` is an open directory handle and the path is a
        // live NUL-terminated string for the call.
        let fd = unsafe {
            libc::openat(
                self.parent.as_raw_fd(),
                c".".as_ptr(),
                libc::O_TMPFILE | libc::O_WRONLY | libc::O_CLOEXEC,
                0o666,
            )
        };
        if fd < 0 {
            let error = std::io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(libc::EOPNOTSUPP | libc::EISDIR | libc::EINVAL | libc::ENOENT) => Ok(None),
                _ => Err(TargetError::Io(error)),
            };
        }
        // SAFETY: `fd` is non-negative (checked above) and was just returned
        // by `openat`, so this takes ownership of a fresh descriptor no other
        // owner holds.
        let file = unsafe { std::fs::File::from_raw_fd(fd) };
        #[cfg(any(test, feature = "testing"))]
        if testing::tmpfile_umask_leak(self.path()) {
            // SAFETY: `file` owns an open descriptor for the call.
            if unsafe { libc::fchmod(fd, 0o666) } != 0 {
                return Err(TargetError::Io(std::io::Error::last_os_error()));
            }
        }
        #[cfg(any(test, feature = "testing"))]
        if testing::narrow_tmpfile_mode(self.path()) {
            // SAFETY: `file` owns an open descriptor for the call.
            if unsafe { libc::fchmod(fd, 0o400) } != 0 {
                return Err(TargetError::Io(std::io::Error::last_os_error()));
            }
        }
        Ok(Some(file))
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn strip_tmpfile_umask(&self, file: &std::fs::File) -> Result<(), TargetError> {
        let mode = match self.parent_default_acl()? {
            Some(true) => return Ok(()),
            Some(false) => match self.new_file_umask() {
                Some(umask) => 0o666 & !umask,
                None => private_mode(file)?,
            },
            None => private_mode(file)?,
        };
        use std::os::fd::AsRawFd;
        // SAFETY: `file` is an open descriptor owned for the call.
        if unsafe { libc::fchmod(file.as_raw_fd(), mode as libc::mode_t) } != 0 {
            return Err(TargetError::Io(std::io::Error::last_os_error()));
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn publish_anonymous(&self, file: &std::fs::File) -> Result<(), TargetError> {
        use std::os::fd::AsRawFd;
        #[cfg(any(test, feature = "testing"))]
        if testing::anonymous_publication_unsupported(self.path()) {
            return Err(TargetError::Io(std::io::Error::from_raw_os_error(
                libc::EOPNOTSUPP,
            )));
        }
        let name = c_name(self.target.name()?)?;
        let source = std::ffi::CString::new(format!("/proc/self/fd/{}", file.as_raw_fd()))
            .map_err(|_| TargetError::Io(std::io::Error::other("an anonymous file has an fd")))?;
        // SAFETY: both names are live NUL-terminated strings, `self.parent` is
        // an open directory handle and `file` owns its descriptor for the
        // call.
        let result = unsafe {
            libc::linkat(
                libc::AT_FDCWD,
                source.as_ptr(),
                self.parent.as_raw_fd(),
                name.as_ptr(),
                libc::AT_SYMLINK_FOLLOW,
            )
        };
        if result == 0 {
            Ok(())
        } else {
            Err(TargetError::Io(std::io::Error::last_os_error()))
        }
    }

    pub(crate) fn create_staged(
        &self,
        name: &std::ffi::OsStr,
    ) -> Result<std::fs::File, TargetError> {
        #[cfg(target_os = "linux")]
        {
            create_staged_at(&self.parent, name).map_err(classify)
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.target.create_staged(name)
        }
    }

    pub(crate) fn staged_owned(&self, name: &std::ffi::OsStr, file: &std::fs::File) -> bool {
        #[cfg(target_os = "linux")]
        {
            staged_owned_at(&self.parent, name, file)
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.target.staged_owned(name, file)
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn remove_staged(&self, name: &std::ffi::OsStr) {
        remove_staged_at(&self.parent, name)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn prepare(&self, file: &std::fs::File) -> Result<Option<u32>, TargetError> {
        #[cfg(target_os = "linux")]
        match self.parent_default_acl()? {
            Some(false) => {}
            Some(true) | None => return Ok(None),
        }
        let Some(mode) = self.new_file_umask().map(|umask| 0o666 & !umask) else {
            return Ok(None);
        };
        let staging = staged_mode(file)?;
        if staging == mode {
            return Ok(None);
        }
        use std::os::fd::AsRawFd;
        // SAFETY: `file` is an open descriptor owned for the call.
        if unsafe { libc::fchmod(file.as_raw_fd(), mode as libc::mode_t) } != 0 {
            return Err(TargetError::Io(std::io::Error::last_os_error()));
        }
        Ok(Some(staging))
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn restore_staging_mode(
        &self,
        file: &std::fs::File,
        mode: u32,
    ) -> std::io::Result<()> {
        use std::os::fd::AsRawFd;
        // SAFETY: `file` is an open descriptor owned for the call.
        if unsafe { libc::fchmod(file.as_raw_fd(), mode as libc::mode_t) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    pub(crate) fn install(
        &self,
        staged: &std::ffi::OsStr,
        file: &std::fs::File,
    ) -> Result<(), TargetError> {
        #[cfg(target_os = "linux")]
        let _ = file;
        #[cfg(target_os = "linux")]
        {
            link_new_at(&self.parent, staged, self.target.name()?).map_err(TargetError::Io)
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.target.install(staged, file, false)
        }
    }

    pub(crate) fn sync(&self) -> Result<(), TargetError> {
        #[cfg(target_os = "linux")]
        {
            open_relative(
                &self.parent,
                std::ffi::OsStr::new("."),
                libc::O_RDONLY | libc::O_DIRECTORY,
                0,
            )
            .map_err(TargetError::Io)?
            .sync_all()
            .map_err(TargetError::Io)
        }
        #[cfg(not(target_os = "linux"))]
        {
            self.target.sync_parent()
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn new_file_umask(&self) -> Option<u32> {
        #[cfg(all(target_os = "linux", any(test, feature = "testing")))]
        if testing::tmpfile_umask_leak(self.path()) || testing::narrow_tmpfile_mode(self.path()) {
            return None;
        }
        creation_umask()
    }

    #[cfg(target_os = "linux")]
    fn parent_default_acl(&self) -> Result<Option<bool>, TargetError> {
        #[cfg(any(test, feature = "testing"))]
        if testing::tmpfile_umask_leak(self.path()) {
            return Ok(Some(false));
        }
        #[cfg(any(test, feature = "testing"))]
        if testing::narrow_tmpfile_mode(self.path()) {
            return Ok(None);
        }
        let parent = match open_relative(
            &self.parent,
            std::ffi::OsStr::new("."),
            libc::O_RDONLY | libc::O_DIRECTORY,
            0,
        ) {
            Ok(parent) => parent,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => return Ok(None),
            Err(error) => return Err(TargetError::Io(error)),
        };
        use std::os::fd::AsRawFd;
        // SAFETY: `parent` is an open directory handle and the name is a live
        // NUL-terminated string for the call.
        let result = unsafe {
            libc::fgetxattr(
                parent.as_raw_fd(),
                c"system.posix_acl_default".as_ptr(),
                std::ptr::null_mut(),
                0,
            )
        };
        if result >= 0 {
            return Ok(Some(true));
        }
        Ok(match std::io::Error::last_os_error().raw_os_error() {
            Some(libc::ENODATA | libc::EOPNOTSUPP) => Some(false),
            _ => None,
        })
    }
}

#[cfg(any(target_os = "linux", all(test, unix)))]
fn owner_bits(observed: u32) -> u32 {
    observed & 0o600
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn staged_mode(file: &std::fs::File) -> Result<u32, TargetError> {
    use std::os::unix::fs::PermissionsExt;
    Ok(file
        .metadata()
        .map_err(TargetError::Io)?
        .permissions()
        .mode()
        & 0o7777)
}

#[cfg(target_os = "linux")]
fn private_mode(file: &std::fs::File) -> Result<u32, TargetError> {
    Ok(owner_bits(staged_mode(file)?))
}

#[cfg(all(target_os = "linux", any(test, feature = "testing")))]
pub mod testing {
    use std::{
        path::{Path, PathBuf},
        sync::{LazyLock, Mutex},
    };

    static NAMED_STAGING: LazyLock<Mutex<Vec<PathBuf>>> = LazyLock::new(Mutex::default);

    static TMPFILE_UMASK_LEAK: LazyLock<Mutex<Vec<PathBuf>>> = LazyLock::new(Mutex::default);

    static NARROW_TMPFILE_MODE: LazyLock<Mutex<Vec<PathBuf>>> = LazyLock::new(Mutex::default);

    static ANONYMOUS_PUBLICATION_UNSUPPORTED: LazyLock<Mutex<Vec<PathBuf>>> =
        LazyLock::new(Mutex::default);

    pub fn force_named_staging(parent: &Path) {
        NAMED_STAGING.lock().unwrap().push(parent.to_owned());
    }

    pub fn allow_anonymous_staging(parent: &Path) {
        NAMED_STAGING
            .lock()
            .unwrap()
            .retain(|forced| forced != parent);
    }

    pub(crate) fn named_staging_forced(path: &Path) -> bool {
        let forced = NAMED_STAGING.lock().unwrap();
        path.parent()
            .is_some_and(|parent| forced.iter().any(|entry| entry == parent))
    }

    pub fn force_tmpfile_umask_leak(parent: &Path) {
        TMPFILE_UMASK_LEAK.lock().unwrap().push(parent.to_owned());
    }

    pub fn release_tmpfile_umask_leak(parent: &Path) {
        TMPFILE_UMASK_LEAK
            .lock()
            .unwrap()
            .retain(|forced| forced != parent);
    }

    pub(crate) fn tmpfile_umask_leak(path: &Path) -> bool {
        forced(&TMPFILE_UMASK_LEAK, path)
    }

    pub fn force_narrow_tmpfile_mode(parent: &Path) {
        NARROW_TMPFILE_MODE.lock().unwrap().push(parent.to_owned());
    }

    pub fn release_narrow_tmpfile_mode(parent: &Path) {
        NARROW_TMPFILE_MODE
            .lock()
            .unwrap()
            .retain(|forced| forced != parent);
    }

    pub(crate) fn narrow_tmpfile_mode(path: &Path) -> bool {
        forced(&NARROW_TMPFILE_MODE, path)
    }

    pub fn force_anonymous_publication_unsupported(parent: &Path) {
        ANONYMOUS_PUBLICATION_UNSUPPORTED
            .lock()
            .unwrap()
            .push(parent.to_owned());
    }

    pub fn allow_anonymous_publication(parent: &Path) {
        ANONYMOUS_PUBLICATION_UNSUPPORTED
            .lock()
            .unwrap()
            .retain(|forced| forced != parent);
    }

    pub(crate) fn anonymous_publication_unsupported(path: &Path) -> bool {
        forced(&ANONYMOUS_PUBLICATION_UNSUPPORTED, path)
    }

    fn forced(entries: &LazyLock<Mutex<Vec<PathBuf>>>, path: &Path) -> bool {
        let forced = entries.lock().unwrap();
        path.parent()
            .is_some_and(|parent| forced.iter().any(|entry| entry == parent))
    }
}

#[derive(Default)]
pub struct FileWriteCoordinator {
    entries: Mutex<HashMap<PathBuf, Arc<tokio::sync::Mutex<()>>>>,
}
struct PathLock {
    locks: Arc<FileWriteCoordinator>,
    path: PathBuf,
    entry: Option<Arc<tokio::sync::Mutex<()>>>,
    guard: Option<OwnedMutexGuard<()>>,
}
impl FileWriteCoordinator {
    async fn lock(
        self: &Arc<Self>,
        path: &Path,
        cancel: &CancellationToken,
    ) -> Result<PathLock, HostError> {
        let entry = self
            .entries
            .lock()
            .unwrap()
            .entry(path.to_owned())
            .or_default()
            .clone();
        let mut lock = PathLock {
            locks: self.clone(),
            path: path.to_owned(),
            entry: Some(entry),
            guard: None,
        };
        let acquire = lock.entry.as_ref().unwrap().clone().lock_owned();
        lock.guard = tokio::select! {
            biased;
            _ = cancel.cancelled() => None,
            guard = acquire => Some(guard),
        };
        if lock.guard.is_none() {
            return Err(cancelled());
        }
        Ok(lock)
    }
}
impl Drop for PathLock {
    fn drop(&mut self) {
        let mut entries = self.locks.entries.lock().unwrap();
        self.guard.take();
        self.entry.take();
        if entries
            .get(&self.path)
            .is_some_and(|entry| Arc::strong_count(entry) == 1)
        {
            entries.remove(&self.path);
        }
    }
}

#[cfg(all(test, unix))]
mod mutation_tests {
    use super::*;
    use dim_agent_runtime::{MemoryTimelineStore, Timeline, TimelineKey};
    use rutis::host::CtxHost;

    fn branch() -> FileReads {
        FileReads::new(Arc::new(Timeline::new(
            rutis::Ctx::root().unwrap(),
            TimelineKey {
                session_id: "mutation".into(),
                branch_id: "main".into(),
            },
            Vec::new(),
            Arc::new(MemoryTimelineStore::default()),
        )))
    }

    async fn call(
        tools: &FileTools,
        reads: &FileReads,
        name: &str,
        input: Value,
        cancel: CancellationToken,
    ) -> Result<ToolResult, HostError> {
        tools
            .execute(
                &ToolCall {
                    id: "mutation".into(),
                    name: name.into(),
                    input: input.as_object().unwrap().clone(),
                },
                reads,
                cancel,
            )
            .await
    }

    #[tokio::test]
    async fn staged_mutations_fail_closed() {
        for name in ["write", "edit"] {
            for scenario in [
                "external",
                "replacement",
                "cancel",
                "absent",
                "commit_failure",
                "permissions",
                "temp_swap",
                #[cfg(target_os = "macos")]
                "metadata",
            ] {
                if name == "edit" && scenario == "absent" {
                    continue;
                }
                let root = std::env::temp_dir().join(format!("dim-stage-{}", uuid::Uuid::new_v4()));
                std::fs::create_dir(&root).unwrap();
                let root = root.canonicalize().unwrap();
                let target = root.join("file");
                let mut tools = FileTools::new(root.clone(), root.clone(), root.join("out"));
                let reads = branch();
                if scenario != "absent" {
                    std::fs::write(&target, b"before\r\n").unwrap();
                    call(
                        &tools,
                        &reads,
                        "read",
                        json!({"path": "file"}),
                        CancellationToken::new(),
                    )
                    .await
                    .unwrap();
                }
                let cancel = CancellationToken::new();
                let cancellation = cancel.clone();
                tools.before_commit = Some(Arc::new(move |path| match scenario {
                    "external" | "absent" => std::fs::write(path, b"external").unwrap(),
                    "replacement" => {
                        let replacement = path.with_file_name("replacement");
                        std::fs::write(&replacement, b"before\r\n").unwrap();
                        std::fs::rename(replacement, path).unwrap();
                    }
                    "cancel" => cancellation.cancel(),
                    "permissions" => {
                        use std::os::unix::fs::PermissionsExt;
                        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o400))
                            .unwrap();
                    }
                    #[cfg(target_os = "macos")]
                    "metadata" => {
                        assert!(
                            std::process::Command::new("xattr")
                                .args(["-w", "com.dim.concurrent", "changed"])
                                .arg(path)
                                .status()
                                .unwrap()
                                .success()
                        );
                    }
                    "temp_swap" => {
                        for entry in std::fs::read_dir(path.parent().unwrap()).unwrap() {
                            let entry = entry.unwrap();
                            if entry
                                .file_name()
                                .to_string_lossy()
                                .starts_with(".dim-write-")
                            {
                                std::fs::remove_file(entry.path()).unwrap();
                                std::fs::write(entry.path(), b"foreign").unwrap();
                            }
                        }
                    }
                    "commit_failure" => {
                        for entry in std::fs::read_dir(path.parent().unwrap()).unwrap() {
                            let entry = entry.unwrap();
                            if entry
                                .file_name()
                                .to_string_lossy()
                                .starts_with(".dim-write-")
                            {
                                std::fs::remove_file(entry.path()).unwrap();
                            }
                        }
                    }
                    _ => unreachable!(),
                }));
                let input = if name == "write" {
                    json!({"path": "file", "content": "after\n"})
                } else {
                    json!({"path": "file", "oldText": "before", "newText": "after"})
                };
                let result = call(&tools, &reads, name, input, cancel).await;
                if scenario == "cancel" {
                    assert!(matches!(result, Err(HostError::Cancelled(_))));
                } else {
                    let result = result.unwrap();
                    assert_eq!(result.is_error, Some(true));
                    assert_eq!(
                        result.structured_content.unwrap()["code"],
                        if scenario == "absent" {
                            "text_binding_required"
                        } else if matches!(scenario, "commit_failure" | "temp_swap") {
                            "write_error"
                        } else {
                            "file_modified_since_read"
                        }
                    );
                }
                assert_eq!(
                    std::fs::read(&target).unwrap(),
                    if matches!(scenario, "external" | "absent") {
                        b"external".as_slice()
                    } else {
                        b"before\r\n".as_slice()
                    }
                );
                assert_eq!(
                    std::fs::read_dir(&root).unwrap().count(),
                    if scenario == "temp_swap" { 2 } else { 1 },
                    "temporary artifact in {scenario}"
                );
                if scenario == "temp_swap" {
                    let foreign = std::fs::read_dir(&root)
                        .unwrap()
                        .map(Result::unwrap)
                        .find(|entry| {
                            entry
                                .file_name()
                                .to_string_lossy()
                                .starts_with(".dim-write-")
                        })
                        .unwrap();
                    assert_eq!(std::fs::read(foreign.path()).unwrap(), b"foreign");
                }
                std::fs::remove_dir_all(root).unwrap();
            }
        }
    }

    #[cfg(target_os = "linux")]
    struct ForcedNamedStaging(PathBuf);
    #[cfg(target_os = "linux")]
    impl ForcedNamedStaging {
        fn new(parent: &Path) -> Self {
            testing::force_named_staging(parent);
            Self(parent.to_owned())
        }
    }
    #[cfg(target_os = "linux")]
    impl Drop for ForcedNamedStaging {
        fn drop(&mut self) {
            testing::allow_anonymous_staging(&self.0);
        }
    }

    #[cfg(target_os = "linux")]
    struct ForcedTmpfileUmaskLeak(PathBuf);
    #[cfg(target_os = "linux")]
    impl ForcedTmpfileUmaskLeak {
        fn new(parent: &Path) -> Self {
            testing::force_tmpfile_umask_leak(parent);
            Self(parent.to_owned())
        }
    }
    #[cfg(target_os = "linux")]
    impl Drop for ForcedTmpfileUmaskLeak {
        fn drop(&mut self) {
            testing::release_tmpfile_umask_leak(&self.0);
        }
    }

    #[cfg(target_os = "linux")]
    struct ForcedNarrowTmpfileMode(PathBuf);
    #[cfg(target_os = "linux")]
    impl ForcedNarrowTmpfileMode {
        fn new(parent: &Path) -> Self {
            testing::force_narrow_tmpfile_mode(parent);
            Self(parent.to_owned())
        }
    }
    #[cfg(target_os = "linux")]
    impl Drop for ForcedNarrowTmpfileMode {
        fn drop(&mut self) {
            testing::release_narrow_tmpfile_mode(&self.0);
        }
    }

    #[cfg(target_os = "linux")]
    struct ForcedAnonymousPublicationUnsupported(PathBuf);
    #[cfg(target_os = "linux")]
    impl ForcedAnonymousPublicationUnsupported {
        fn new(parent: &Path) -> Self {
            testing::force_anonymous_publication_unsupported(parent);
            Self(parent.to_owned())
        }
    }
    #[cfg(target_os = "linux")]
    impl Drop for ForcedAnonymousPublicationUnsupported {
        fn drop(&mut self) {
            testing::allow_anonymous_publication(&self.0);
        }
    }

    #[cfg(target_os = "linux")]
    fn require_anonymous_staging(parent: &Path) {
        use std::os::fd::{AsRawFd, FromRawFd};
        assert!(
            Path::new("/proc/self/fd").is_dir(),
            "this test needs /proc/self/fd to publish an O_TMPFILE inode"
        );
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        std::os::unix::fs::OpenOptionsExt::custom_flags(
            &mut options,
            libc::O_PATH | libc::O_DIRECTORY,
        );
        let directory = options.open(parent).unwrap();
        // SAFETY: `directory` is an open directory handle and the path is a
        // live NUL-terminated string for the call.
        let fd = unsafe {
            libc::openat(
                directory.as_raw_fd(),
                c".".as_ptr(),
                libc::O_TMPFILE | libc::O_WRONLY | libc::O_CLOEXEC,
                0o600,
            )
        };
        if fd < 0 {
            panic!(
                "this test needs a filesystem with O_TMPFILE: {}",
                std::io::Error::last_os_error()
            );
        }
        // SAFETY: `fd` is non-negative (checked above) and was just returned
        // by `openat`, so this closes a fresh descriptor no other owner holds.
        drop(unsafe { std::fs::File::from_raw_fd(fd) });
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_named_staging_new_file_is_private_until_publication() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("dim-new-file-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let mut tools = FileTools::new(root.clone(), root.clone(), root.join("out"));
        let prepared = root.clone();
        tools.before_commit = Some(Arc::new(move |path| {
            let staged: Vec<_> = std::fs::read_dir(&prepared)
                .unwrap()
                .map(Result::unwrap)
                .filter(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".dim-write-")
                })
                .collect();
            assert_eq!(staged.len(), 1, "the fallback stages one named sibling");
            assert_eq!(
                staged[0].metadata().unwrap().permissions().mode() & 0o777,
                0o600,
                "the staged new file stays private"
            );
            assert!(!path.exists(), "preparation does not create the target");
        }));
        let _forced = ForcedNamedStaging::new(&root);
        let result = call(
            &tools,
            &branch(),
            "write",
            json!({"path": "new", "content": "text\n"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(result.is_error, None);
        assert_eq!(std::fs::read(root.join("new")).unwrap(), b"text\n");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o666);
        options.open(root.join("control")).unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode(&root.join("new")),
            mode(&root.join("control")),
            "the fallback publishes the creation mode"
        );
        let leftovers: Vec<_> = std::fs::read_dir(&root)
            .unwrap()
            .map(Result::unwrap)
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".dim-write-")
            })
            .collect();
        assert!(
            leftovers.is_empty(),
            "a successful fallback write leaves no staging entry: {leftovers:?}"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_cancelled_named_staging_new_file_leaves_no_entry() {
        let root = std::env::temp_dir().join(format!("dim-new-file-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let mut tools = FileTools::new(root.clone(), root.clone(), root.join("out"));
        let cancel = CancellationToken::new();
        let cancellation = cancel.clone();
        tools.before_commit = Some(Arc::new(move |_| cancellation.cancel()));
        let _forced = ForcedNamedStaging::new(&root);
        let result = call(
            &tools,
            &branch(),
            "write",
            json!({"path": "new", "content": "text\n"}),
            cancel,
        )
        .await;
        assert!(matches!(result, Err(HostError::Cancelled(_))));
        assert!(!root.join("new").exists());
        assert_eq!(
            std::fs::read_dir(&root).unwrap().count(),
            0,
            "cancellation removes the staging entry"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_unread_umask_keeps_an_anonymous_new_file_private() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("dim-new-file-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        require_anonymous_staging(&root);
        let tools = FileTools::new(root.clone(), root.clone(), root.join("out"));
        let _leak = ForcedTmpfileUmaskLeak::new(&root);
        let result = call(
            &tools,
            &branch(),
            "write",
            json!({"path": "new", "content": "text\n"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(result.is_error, None);
        assert_eq!(std::fs::read(root.join("new")).unwrap(), b"text\n");
        assert_eq!(
            std::fs::metadata(root.join("new"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600,
            "an unread umask publishes an anonymous new file as 0600"
        );
        assert_eq!(
            std::fs::read_dir(&root).unwrap().count(),
            1,
            "a successful anonymous write leaves no staging entry"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_anonymous_new_file_has_no_entry_and_does_not_overwrite() {
        let root = std::env::temp_dir().join(format!("dim-new-file-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        require_anonymous_staging(&root);
        let mut tools = FileTools::new(root.clone(), root.clone(), root.join("out"));
        let prepared = root.clone();
        tools.before_commit = Some(Arc::new(move |path| {
            assert_eq!(
                std::fs::read_dir(&prepared).unwrap().count(),
                0,
                "an O_TMPFILE inode has no directory entry during preparation"
            );
            std::fs::write(path, b"external").unwrap();
        }));
        let result = call(
            &tools,
            &branch(),
            "write",
            json!({"path": "new", "content": "text\n"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(result.is_error, Some(true));
        assert_eq!(
            result.structured_content.unwrap()["code"],
            "text_binding_required"
        );
        assert_eq!(std::fs::read(root.join("new")).unwrap(), b"external");
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_new_file_stays_on_its_opened_parent_through_publication() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("dim-new-file-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(root.join("parent")).unwrap();
        let root = root.canonicalize().unwrap();
        let (parent, moved) = (root.join("parent"), root.join("moved"));
        let mut tools = FileTools::new(root.clone(), root.clone(), root.join("out"));
        let swap = (parent.clone(), moved.clone());
        tools.before_commit = Some(Arc::new(move |path| {
            assert_eq!(path, swap.0.join("new"));
            std::fs::rename(&swap.0, &swap.1).unwrap();
            std::fs::create_dir(&swap.0).unwrap();
            std::fs::set_permissions(&swap.0, std::fs::Permissions::from_mode(0o300)).unwrap();
        }));
        let reads = branch();
        let result = call(
            &tools,
            &reads,
            "write",
            json!({"path": "parent/new", "content": "text\n"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(result.is_error, Some(true), "{result:?}");
        assert_eq!(
            result.structured_content.as_ref().unwrap()["code"],
            "write_error"
        );
        assert_eq!(result.effects, None, "the old path was not written");
        assert!(
            reads.get(&parent.join("new")).is_none(),
            "the old path gained no text binding"
        );
        assert_eq!(std::fs::read(moved.join("new")).unwrap(), b"text\n");
        std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(
            std::fs::read_dir(&parent).unwrap().count(),
            0,
            "the directory now at the old path receives nothing"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_bounded_new_file_records_no_success_after_a_parent_rename() {
        let root = std::env::temp_dir().join(format!("dim-new-file-{}", uuid::Uuid::new_v4()));
        for dir in ["workspace/sub", "home"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let root = root.canonicalize().unwrap();
        let workspace = root.join("workspace");
        let boundary = FileToolBoundary {
            workspace: workspace.clone(),
            home: root.join("home"),
            write_roots: Vec::new(),
            read_only_roots: Vec::new(),
        };
        let mut tools =
            FileTools::with_boundary(workspace.clone(), workspace.join("out"), boundary);
        let (parent, moved) = (workspace.join("sub"), workspace.join("moved"));
        let swap = (parent.clone(), moved.clone());
        tools.before_commit = Some(Arc::new(move |path| {
            assert_eq!(path, swap.0.join("new"));
            std::fs::rename(&swap.0, &swap.1).unwrap();
            std::fs::create_dir(&swap.0).unwrap();
        }));
        let reads = branch();
        let result = call(
            &tools,
            &reads,
            "write",
            json!({"path": "sub/new", "content": "text\n"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(result.is_error, Some(true), "{result:?}");
        assert_eq!(
            result.structured_content.as_ref().unwrap()["code"],
            "write_error"
        );
        assert_eq!(result.effects, None, "the admitted path was not written");
        assert!(
            reads.get(&parent.join("new")).is_none(),
            "the admitted path gained no text binding"
        );
        assert_eq!(std::fs::read(moved.join("new")).unwrap(), b"text\n");
        assert_eq!(
            std::fs::read_dir(&parent).unwrap().count(),
            0,
            "the directory now at the admitted path receives nothing"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    struct ParentMovedAtSync {
        parent: PathBuf,
        moved: PathBuf,
    }

    #[cfg(unix)]
    impl ParentMovedAtSync {
        fn new(parent: PathBuf, moved: PathBuf) -> Self {
            Self { parent, moved }
        }

        fn hook(&self, sync_fails: bool) -> CommitHook {
            use std::os::unix::fs::PermissionsExt;
            let (parent, moved) = (self.parent.clone(), self.moved.clone());
            Arc::new(move |path| {
                assert_eq!(path, parent.join("new"));
                std::fs::rename(&parent, &moved).unwrap();
                if sync_fails {
                    std::fs::set_permissions(&moved, std::fs::Permissions::from_mode(0o300))
                        .unwrap();
                } else {
                    std::fs::create_dir(&parent).unwrap();
                }
            })
        }

        fn assert_not_recorded(&self, result: &ToolResult, reads: &FileReads, sync_fails: bool) {
            assert_eq!(
                result.is_error,
                Some(true),
                "sync_fails={sync_fails}: {result:?}"
            );
            assert_eq!(
                result.structured_content.as_ref().unwrap()["code"],
                "write_error"
            );
            assert_eq!(
                result.effects, None,
                "sync_fails={sync_fails}: the old path was not written"
            );
            assert!(
                reads.get(&self.parent.join("new")).is_none(),
                "sync_fails={sync_fails}: the old path gained no text binding"
            );
            assert_eq!(std::fs::read(self.moved.join("new")).unwrap(), b"text\n");
        }

        fn finish(self) {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&self.moved, std::fs::Permissions::from_mode(0o700)).unwrap();
            std::fs::remove_dir_all(self.parent.parent().unwrap()).unwrap();
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_named_new_file_records_no_success_after_a_parent_moves_during_sync() {
        for sync_fails in [false, true] {
            let root = std::env::temp_dir().join(format!("dim-new-file-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(root.join("parent")).unwrap();
            let root = root.canonicalize().unwrap();
            let moved = ParentMovedAtSync::new(root.join("parent"), root.join("moved"));
            let mut tools = FileTools::new(root.clone(), root.clone(), root.join("out"));
            tools.before_sync = Some(moved.hook(sync_fails));
            let reads = branch();
            let result = call(
                &tools,
                &reads,
                "write",
                json!({"path": "parent/new", "content": "text\n"}),
                CancellationToken::new(),
            )
            .await
            .unwrap();
            moved.assert_not_recorded(&result, &reads, sync_fails);
            moved.finish();
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_anonymous_new_file_records_no_success_after_a_parent_moves_during_sync() {
        for sync_fails in [false, true] {
            let root = std::env::temp_dir().join(format!("dim-new-file-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(root.join("parent")).unwrap();
            let root = root.canonicalize().unwrap();
            require_anonymous_staging(&root.join("parent"));
            let moved = ParentMovedAtSync::new(root.join("parent"), root.join("moved"));
            let mut tools = FileTools::new(root.clone(), root.clone(), root.join("out"));
            tools.before_sync = Some(moved.hook(sync_fails));
            let reads = branch();
            let result = call(
                &tools,
                &reads,
                "write",
                json!({"path": "parent/new", "content": "text\n"}),
                CancellationToken::new(),
            )
            .await
            .unwrap();
            moved.assert_not_recorded(&result, &reads, sync_fails);
            moved.finish();
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_fallback_new_file_records_no_success_after_a_parent_moves_during_sync() {
        for sync_fails in [false, true] {
            let root = std::env::temp_dir().join(format!("dim-new-file-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(root.join("parent")).unwrap();
            let root = root.canonicalize().unwrap();
            let _forced = ForcedNamedStaging::new(&root.join("parent"));
            let moved = ParentMovedAtSync::new(root.join("parent"), root.join("moved"));
            let mut tools = FileTools::new(root.clone(), root.clone(), root.join("out"));
            tools.before_sync = Some(moved.hook(sync_fails));
            let reads = branch();
            let result = call(
                &tools,
                &reads,
                "write",
                json!({"path": "parent/new", "content": "text\n"}),
                CancellationToken::new(),
            )
            .await
            .unwrap();
            moved.assert_not_recorded(&result, &reads, sync_fails);
            moved.finish();
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_unsupported_anonymous_publication_falls_back_to_named_staging() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("dim-new-file-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        require_anonymous_staging(&root);
        let tools = FileTools::new(root.clone(), root.clone(), root.join("out"));
        let _forced = ForcedAnonymousPublicationUnsupported::new(&root);
        let result = call(
            &tools,
            &branch(),
            "write",
            json!({"path": "new", "content": "text\n"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(result.is_error, None, "{result:?}");
        assert_eq!(std::fs::read(root.join("new")).unwrap(), b"text\n");
        assert_eq!(
            std::fs::read_dir(&root).unwrap().count(),
            1,
            "a successful fallback leaves no staging entry"
        );
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o666);
        options.open(root.join("control")).unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode(&root.join("new")),
            mode(&root.join("control")),
            "the fallback publishes the creation mode"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_fallback_publication_does_not_replace_an_existing_entry() {
        let root = std::env::temp_dir().join(format!("dim-new-file-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        require_anonymous_staging(&root);
        let mut tools = FileTools::new(root.clone(), root.clone(), root.join("out"));
        let existing = root.join("new");
        tools.before_commit = Some(Arc::new(move |path| {
            std::fs::write(path, b"external").unwrap();
        }));
        let _forced = ForcedAnonymousPublicationUnsupported::new(&root);
        let result = call(
            &tools,
            &branch(),
            "write",
            json!({"path": "new", "content": "text\n"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(result.is_error, Some(true));
        assert_eq!(
            result.structured_content.unwrap()["code"],
            "text_binding_required"
        );
        assert_eq!(std::fs::read(existing).unwrap(), b"external");
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_unknown_policy_keeps_only_the_observed_owner_bits() {
        assert_eq!(owner_bits(0o644), 0o600);
        assert_eq!(owner_bits(0o400), 0o400);
        assert_eq!(owner_bits(0o040), 0);
        assert_eq!(owner_bits(0o600), 0o600);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn an_unknown_policy_clamps_an_anonymous_new_file_to_its_owner_bits() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("dim-new-file-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        require_anonymous_staging(&root);
        let tools = FileTools::new(root.clone(), root.clone(), root.join("out"));
        let _forced = ForcedNarrowTmpfileMode::new(&root);
        let result = call(
            &tools,
            &branch(),
            "write",
            json!({"path": "new", "content": "text\n"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(result.is_error, None, "{result:?}");
        assert_eq!(std::fs::read(root.join("new")).unwrap(), b"text\n");
        assert_eq!(
            std::fs::metadata(root.join("new"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o400,
            "an unknown policy never adds owner bits to a narrower inode"
        );
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_failed_publication_does_not_leave_a_widened_staging_entry() {
        use std::os::unix::fs::PermissionsExt;
        const UNSET: &str = "DIM_TEST_FAILED_PUBLICATION_UMASK";
        if std::env::var_os(UNSET).is_none() {
            let binary = std::env::current_exe().unwrap();
            let script = r#"umask "$1" && exec "$0" a_failed_publication_does_not_leave_a_widened_staging_entry --nocapture"#;
            let child = std::process::Command::new("sh")
                .args(["-c", script])
                .arg(&binary)
                .arg("022")
                .env(UNSET, "022")
                .output()
                .unwrap();
            assert!(
                child.status.success(),
                "{}{}",
                String::from_utf8_lossy(&child.stdout),
                String::from_utf8_lossy(&child.stderr)
            );
            return;
        }
        install_process_umask();
        let root = std::env::temp_dir().join(format!("dim-new-file-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let group = std::process::Command::new("id")
            .arg("-gn")
            .output()
            .unwrap();
        let group = String::from_utf8_lossy(&group.stdout).trim().to_owned();
        assert!(
            std::process::Command::new("chmod")
                .arg("+a")
                .arg(format!(
                    "group:{group} deny delete,file_inherit,only_inherit"
                ))
                .arg(&root)
                .status()
                .unwrap()
                .success()
        );
        let mut tools = FileTools::new(root.clone(), root.clone(), root.join("out"));
        let existing = root.join("new");
        tools.before_commit = Some(Arc::new(move |path| {
            std::fs::write(path, b"external").unwrap();
        }));
        let result = call(
            &tools,
            &branch(),
            "write",
            json!({"path": "new", "content": "text\n"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(result.is_error, Some(true));
        assert_eq!(
            result.structured_content.unwrap()["code"],
            "text_binding_required"
        );
        assert_eq!(std::fs::read(&existing).unwrap(), b"external");
        let staged = std::fs::read_dir(&root)
            .unwrap()
            .map(Result::unwrap)
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".dim-write-")
            })
            .expect("the denied delete keeps the failed staging entry")
            .path();
        assert_eq!(
            std::fs::metadata(&staged).unwrap().permissions().mode() & 0o777,
            0o600,
            "a failed publication restores the private staging mode"
        );
        for path in [&staged, &existing, &root] {
            let _ = std::process::Command::new("chmod")
                .arg("-N")
                .arg(path)
                .status();
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_failed_publication_restores_the_staging_entrys_starting_mode() {
        use std::os::unix::fs::PermissionsExt;
        const UNSET: &str = "DIM_TEST_FAILED_PUBLICATION_NARROW_UMASK";
        if std::env::var_os(UNSET).is_none() {
            let binary = std::env::current_exe().unwrap();
            let script = r#"umask "$1" && exec "$0" a_failed_publication_restores_the_staging_entrys_starting_mode --nocapture"#;
            let child = std::process::Command::new("sh")
                .args(["-c", script])
                .arg(&binary)
                .arg("277")
                .env(UNSET, "277")
                .output()
                .unwrap();
            assert!(
                child.status.success(),
                "{}{}",
                String::from_utf8_lossy(&child.stdout),
                String::from_utf8_lossy(&child.stderr)
            );
            return;
        }
        install_process_umask();
        let root = std::env::temp_dir().join(format!("dim-new-file-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let group = std::process::Command::new("id")
            .arg("-gn")
            .output()
            .unwrap();
        let group = String::from_utf8_lossy(&group.stdout).trim().to_owned();
        assert!(
            std::process::Command::new("chmod")
                .arg("+a")
                .arg(format!(
                    "group:{group} deny delete,file_inherit,only_inherit"
                ))
                .arg(&root)
                .status()
                .unwrap()
                .success()
        );
        let mut tools = FileTools::new(root.clone(), root.clone(), root.join("out"));
        let existing = root.join("new");
        let starting = Arc::new(Mutex::new(None));
        let observed = starting.clone();
        tools.before_commit = Some(Arc::new(move |path| {
            std::fs::write(path, b"external").unwrap();
            let mode = std::fs::read_dir(path.parent().unwrap())
                .unwrap()
                .map(Result::unwrap)
                .find(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".dim-write-")
                })
                .map(|entry| entry.metadata().unwrap().permissions().mode() & 0o777);
            *observed.lock().unwrap() = mode;
        }));
        let result = call(
            &tools,
            &branch(),
            "write",
            json!({"path": "new", "content": "text\n"}),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(result.is_error, Some(true));
        assert_eq!(
            result.structured_content.unwrap()["code"],
            "text_binding_required"
        );
        assert_eq!(std::fs::read(&existing).unwrap(), b"external");
        let starting = *starting
            .lock()
            .unwrap()
            .as_ref()
            .expect("the hook sees the staging entry before preparation");
        assert_eq!(
            starting,
            0o600 & !0o277,
            "the umask narrows the staging entry below 0600"
        );
        let staged = std::fs::read_dir(&root)
            .unwrap()
            .map(Result::unwrap)
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".dim-write-")
            })
            .expect("the denied delete keeps the failed staging entry")
            .path();
        assert_eq!(
            std::fs::metadata(&staged).unwrap().permissions().mode() & 0o777,
            starting,
            "a failed publication keeps the staging entry's starting mode"
        );
        for path in [&staged, &existing, &root] {
            let _ = std::process::Command::new("chmod")
                .arg("-N")
                .arg(path)
                .status();
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn coordinated_sessions_wait_through_preparation() {
        let root = std::env::temp_dir().join(format!("dim-coordinate-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        std::fs::write(root.join("file"), b"before").unwrap();
        let coordinator: Arc<FileWriteCoordinator> = Arc::default();
        let mut first = FileTools::with_coordinator(
            root.clone(),
            root.clone(),
            root.join("out"),
            coordinator.clone(),
            None,
        );
        let second = FileTools::with_coordinator(
            root.clone(),
            root.clone(),
            root.join("out"),
            coordinator,
            None,
        );
        let (a, b) = (branch(), branch());
        for (tools, reads) in [(&first, &a), (&second, &b)] {
            call(
                tools,
                reads,
                "read",
                json!({"path": "file"}),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        }
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let release = barrier.clone();
        let (ready, prepared) = tokio::sync::oneshot::channel();
        let ready = Mutex::new(Some(ready));
        first.before_commit = Some(Arc::new(move |_| {
            ready.lock().unwrap().take().unwrap().send(()).unwrap();
            release.wait();
        }));
        let first = tokio::spawn(async move {
            call(
                &first,
                &a,
                "write",
                json!({"path": "file", "content": "one"}),
                CancellationToken::new(),
            )
            .await
        });
        prepared.await.unwrap();
        let second_result = tokio::time::timeout(
            std::time::Duration::from_millis(100),
            call(
                &second,
                &b,
                "write",
                json!({"path": "file", "content": "two"}),
                CancellationToken::new(),
            ),
        )
        .await;
        barrier.wait();
        let first_result = first.await.unwrap().unwrap();
        std::fs::remove_dir_all(root).unwrap();
        assert!(
            second_result.is_err(),
            "another Session entered during preparation"
        );
        assert_eq!(first_result.is_error, None);
    }
}

#[cfg(all(test, unix))]
mod queued_boundary_tests {
    use super::*;
    use crate::host_platform::FileToolBoundary;
    use dim_agent_runtime::{MemoryTimelineStore, Timeline, TimelineKey};
    use rutis::host::CtxHost;

    fn reads() -> FileReads {
        FileReads::new(Arc::new(Timeline::new(
            rutis::Ctx::root().unwrap(),
            TimelineKey {
                session_id: "queued".into(),
                branch_id: "main".into(),
            },
            Vec::new(),
            Arc::new(MemoryTimelineStore::default()),
        )))
    }

    struct Fixture {
        root: PathBuf,
        workspace: PathBuf,
        outside: PathBuf,
        boundary: FileToolBoundary,
    }

    fn fixture() -> Fixture {
        let root = std::env::temp_dir().join(format!("dim-queued-{}", uuid::Uuid::new_v4()));
        for dir in ["workspace/sub", "home", "outside"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(root.join("workspace/sub/note.txt"), "before").unwrap();
        std::fs::write(root.join("outside/note.txt"), "before").unwrap();
        let root = root.canonicalize().unwrap();
        let workspace = root.join("workspace");
        Fixture {
            boundary: FileToolBoundary {
                workspace: workspace.clone(),
                home: root.join("home"),
                write_roots: Vec::new(),
                read_only_roots: Vec::new(),
            },
            workspace,
            outside: root.join("outside"),
            root,
        }
    }

    fn tools(fixture: &Fixture, coordinator: Arc<FileWriteCoordinator>) -> FileTools {
        FileTools::with_coordinator(
            fixture.workspace.clone(),
            fixture.boundary.home.clone(),
            fixture.workspace.join("out"),
            coordinator,
            Some(fixture.boundary.clone()),
        )
    }

    async fn call(tools: &FileTools, reads: &FileReads, name: &str, input: Value) -> ToolResult {
        tools
            .execute(
                &ToolCall {
                    id: "queued".into(),
                    name: name.into(),
                    input: input.as_object().unwrap().clone(),
                },
                reads,
                CancellationToken::new(),
            )
            .await
            .unwrap()
    }

    fn assert_refused(result: &ToolResult) {
        assert_eq!(result.is_error, Some(true), "{result:?}");
        assert_eq!(
            result.structured_content.as_ref().unwrap()["code"],
            "outside_file_roots",
            "{result:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_queued_write_refuses_a_parent_swap() {
        let fixture = fixture();
        let coordinator: Arc<FileWriteCoordinator> = Arc::default();
        let mut tools = tools(&fixture, coordinator.clone());
        let reads = reads();
        let target = fixture.workspace.join("sub/escaped.txt");
        let cancel = CancellationToken::new();
        let held = coordinator.lock(&target, &cancel).await.unwrap();
        let (queued, release) = tokio::sync::oneshot::channel();
        let queued = Mutex::new(Some(queued));
        tools.before_lock = Some(Arc::new(move |_| {
            if let Some(queued) = queued.lock().unwrap().take() {
                let _ = queued.send(());
            }
        }));
        let (workspace, outside) = (fixture.workspace.clone(), fixture.outside.clone());
        let task = tokio::spawn(async move {
            call(
                &tools,
                &reads,
                "write",
                json!({"path": "sub/escaped.txt", "content": "escaped\n"}),
            )
            .await
        });
        release.await.unwrap();
        std::fs::rename(workspace.join("sub"), workspace.join("sub-moved")).unwrap();
        std::os::unix::fs::symlink(&outside, workspace.join("sub")).unwrap();
        drop(held);
        let result = task.await.unwrap();
        assert_refused(&result);
        assert!(
            !outside.join("escaped.txt").exists(),
            "the outside file must not be created"
        );
        assert!(
            !workspace.join("sub-moved/escaped.txt").exists(),
            "the moved directory must not receive the write"
        );
        std::fs::remove_dir_all(&fixture.root).unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_queued_edit_refuses_a_parent_swap() {
        let fixture = fixture();
        let coordinator: Arc<FileWriteCoordinator> = Arc::default();
        let mut tools = tools(&fixture, coordinator.clone());
        let reads = reads();
        let binding = call(&tools, &reads, "read", json!({"path": "sub/note.txt"})).await;
        assert_ne!(binding.is_error, Some(true), "{binding:?}");
        let target = fixture.workspace.join("sub/note.txt");
        let cancel = CancellationToken::new();
        let held = coordinator.lock(&target, &cancel).await.unwrap();
        let (queued, release) = tokio::sync::oneshot::channel();
        let queued = Mutex::new(Some(queued));
        tools.before_lock = Some(Arc::new(move |_| {
            if let Some(queued) = queued.lock().unwrap().take() {
                let _ = queued.send(());
            }
        }));
        let (workspace, outside) = (fixture.workspace.clone(), fixture.outside.clone());
        let task = tokio::spawn(async move {
            call(
                &tools,
                &reads,
                "edit",
                json!({"path": "sub/note.txt", "oldText": "before", "newText": "changed"}),
            )
            .await
        });
        release.await.unwrap();
        std::fs::rename(workspace.join("sub"), workspace.join("sub-moved")).unwrap();
        std::os::unix::fs::symlink(&outside, workspace.join("sub")).unwrap();
        drop(held);
        let result = task.await.unwrap();
        assert_refused(&result);
        assert_eq!(
            std::fs::read_to_string(outside.join("note.txt")).unwrap(),
            "before",
            "the outside bytes must be unchanged"
        );
        std::fs::remove_dir_all(&fixture.root).unwrap();
    }
}

#[cfg(all(test, unix, feature = "search"))]
mod bounded_search_tests {
    use super::*;
    use crate::host_platform::FileToolBoundary;
    use dim_agent_runtime::{MemoryTimelineStore, Timeline, TimelineKey};
    use rutis::host::CtxHost;

    fn reads() -> FileReads {
        FileReads::new(Arc::new(Timeline::new(
            rutis::Ctx::root().unwrap(),
            TimelineKey {
                session_id: "search".into(),
                branch_id: "main".into(),
            },
            Vec::new(),
            Arc::new(MemoryTimelineStore::default()),
        )))
    }

    async fn call(tools: &FileTools, input: Value) -> ToolResult {
        tools
            .execute(
                &ToolCall {
                    id: "search".into(),
                    name: "grep".into(),
                    input: input.as_object().unwrap().clone(),
                },
                &reads(),
                CancellationToken::new(),
            )
            .await
            .unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_bounded_grep_reads_no_file_outside_the_roots() {
        let root = std::env::temp_dir().join(format!("dim-search-{}", uuid::Uuid::new_v4()));
        for dir in ["workspace/sub", "home", "outside"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(root.join("workspace/sub/note.txt"), "NEEDLE inside").unwrap();
        std::fs::write(root.join("outside/note.txt"), "NEEDLE outside").unwrap();
        let root = root.canonicalize().unwrap();
        let workspace = root.join("workspace");
        let outside = root.join("outside");
        let boundary = FileToolBoundary {
            workspace: workspace.clone(),
            home: root.join("home"),
            write_roots: Vec::new(),
            read_only_roots: Vec::new(),
        };
        let mut tools =
            FileTools::with_boundary(workspace.clone(), workspace.join("out"), boundary);
        let found = call(&tools, json!({"pattern": "NEEDLE", "path": "sub"})).await;
        let matches = found.structured_content.as_ref().unwrap()["matches"]
            .as_array()
            .unwrap()
            .clone();
        assert_eq!(matches.len(), 1, "{found:?}");
        assert_eq!(matches[0]["content"], "NEEDLE inside");
        let link = workspace.join("sub");
        tools.before_search = Some(Arc::new(move |path| {
            if path == link.as_path() && !link.is_symlink() {
                let _ = std::fs::remove_file(link.join("note.txt"));
                let _ = std::fs::remove_dir(&link);
                let _ = std::os::unix::fs::symlink(&outside, &link);
            }
        }));
        let escaped = call(&tools, json!({"pattern": "NEEDLE", "path": "."})).await;
        let structured = escaped.structured_content.as_ref().unwrap().clone();
        assert!(
            structured["matches"].as_array().unwrap().is_empty(),
            "no match may come from outside the roots: {structured:?}"
        );
        assert!(
            !serde_json::to_string(&structured)
                .unwrap()
                .contains("NEEDLE outside"),
            "{structured:?}"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dim_agent_types::ToolContent;

    #[test]
    fn the_unknown_outcome_text_names_the_risk_and_the_next_step() {
        let target = MountTarget::remote("box").expect("valid target");
        let result = env_unknown_result(&target);
        let ToolContent::Text(text) = &result.content else {
            panic!("text content");
        };
        assert_eq!(
            text,
            "Environment `box` is not connected now. If this call was already sent, its outcome is unknown; check the result before deciding to repeat it. Do not ask the user to reconnect, do not fall back to another environment, and start it per the host's instructions."
        );
        let structured = result.structured_content.expect("structured content");
        assert_eq!(
            serde_json::to_value(structured).expect("structured content is JSON")["code"],
            "env_offline"
        );
    }
}
