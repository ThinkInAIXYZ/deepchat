use crate::workspace_tools::background::{
    AdoptRefusal, AdoptRequest, BackgroundExec, WaitError, adopt_target, stop_remote_without_wait,
};
use crate::workspace_tools::exec::{disconnected_result, start_failed};
use crate::workspace_tools::files::{
    env_not_allowed_result, env_offline_result, env_unknown_result,
};
use crate::{
    environment::{
        MountTarget, RemoteEnvError, RemotePlatformClient, RemoteShellStatus, SessionEnvError,
        SessionEnvironments, remote_error_to_platform_error,
    },
    host::{HostError, SessionFiles},
    host_platform::{
        HostPlatform, HostPlatformError, OutputPageReply, OutputRequest, ShellCommandStart,
        ShellEdition, ShellJobStart, ShellRequest, ShellStatus, ShellWrite, SpawnReply,
        TaskFailure, TaskRequest, WaitReply, WaitRequest, WaitStatus, command::OutputTail,
    },
};
use base64::{Engine, engine::general_purpose::STANDARD};
use dim_agent_runtime::{Names, SessionScope};
use dim_agent_types::{ExecEndedData, JsonObject, ToolContent, ToolEffect, ToolResult};
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde_json::json;
use std::{
    collections::{BTreeMap, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::oneshot;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

const OUTPUT_LIMIT_BYTES: u64 = 16_000;
const MAX_TIMEOUT_MS: u64 = 3_600_000;
pub(crate) const INVALID_TITLE_REASON: &str =
    "execute title must be a nonblank single-line string.";
const DESCRIPTION_CHARS: usize = 200;
const INIT_TIMEOUT: Duration = Duration::from_secs(10);
const INIT_RETRY: Duration = Duration::from_secs(1);
const STOP_WAIT: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub struct ShellSessionConfig {
    pub cwd: PathBuf,
    pub member: bool,
    pub output_dir: PathBuf,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ShellDialect {
    Posix,
    Pwsh,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CallContext {
    pub turn_id: String,
    pub request_id: String,
    pub call_id: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ShellCommandRequest {
    pub command: String,
    pub title: Option<String>,
    pub context: CallContext,
    pub timeout_ms: u64,
    pub run_in_background: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_cwd: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum ShellCommandError {
    #[error("{message}")]
    InvalidTitle { message: String },
    #[error("{message}")]
    Environment { message: String },
    #[error("{message}")]
    Closed { message: String },
    #[error("{message}")]
    Failed { message: String },
}

#[derive(Clone)]
struct QueuedScope {
    target: MountTarget,
    cwd: PathBuf,
    on_demand: bool,
}

enum ShellReady {
    Ready(Option<String>),
    Refused(Box<ToolResult>),
}

struct QueuedCommand {
    command: String,
    title: Option<String>,
    timeout_ms: u64,
    run_in_background: bool,
    cancel: CancellationToken,
    context: CallContext,
    scope: Option<QueuedScope>,
    done: oneshot::Sender<Result<ToolResult, String>>,
}

struct OccupyingTask {
    task_id: String,
    host_task_id: String,
    output_path: PathBuf,
    delivered: usize,
}

#[derive(Clone)]
enum ShellBackend {
    Local(Arc<HostPlatform>),
    Remote {
        target: MountTarget,
        client: RemotePlatformClient,
    },
}

impl ShellBackend {
    fn is_local(&self) -> bool {
        matches!(self, Self::Local(_))
    }

    fn env_name(&self) -> Option<String> {
        match self {
            Self::Local(_) => None,
            Self::Remote { target, .. } => Some(target.as_str().to_owned()),
        }
    }

    fn target(&self) -> MountTarget {
        match self {
            Self::Local(_) => MountTarget::Local,
            Self::Remote { target, .. } => target.clone(),
        }
    }

    fn remote_client(&self) -> Option<RemotePlatformClient> {
        match self {
            Self::Local(_) => None,
            Self::Remote { client, .. } => Some(client.clone()),
        }
    }

    fn matches_remote(&self, other: &RemotePlatformClient) -> bool {
        match self {
            Self::Remote { client, .. } => client.same_dispatch(other),
            Self::Local(_) => false,
        }
    }

    fn task_alive(&self, id: &str) -> bool {
        match self {
            Self::Local(host) => host.task(id).is_some_and(|record| !record.is_terminal()),
            Self::Remote { .. } => true,
        }
    }

    fn task_terminal_note(&self, id: &str) -> Option<String> {
        match self {
            Self::Local(host) => host
                .task(id)
                .and_then(|record| record.terminal())
                .map(|terminal| shell_exit_note(terminal.signal.as_deref(), terminal.exit_code)),
            Self::Remote { .. } => None,
        }
    }

    async fn persistent_shell(&self) -> Result<ShellStatus, RemoteEnvError> {
        match self {
            Self::Local(host) => Ok(host.persistent_shell().await),
            Self::Remote { client, .. } => match client.persistent_shell().await? {
                RemoteShellStatus::Available(runtime) => Ok(ShellStatus::Available(runtime)),
                RemoteShellStatus::Unavailable { reason, .. } => Ok(ShellStatus::Unavailable {
                    code: "remote_shell_unavailable",
                    reason,
                }),
            },
        }
    }

    async fn shell(&self, request: ShellRequest) -> Result<SpawnReply, HostPlatformError> {
        match self {
            Self::Local(host) => host.shell(request).await,
            Self::Remote { client, .. } => client
                .shell(&request)
                .await
                .map_err(remote_error_to_platform_error),
        }
    }

    async fn write(&self, request: ShellWrite) -> Result<(), HostPlatformError> {
        match self {
            Self::Local(host) => host.write(request).await,
            Self::Remote { client, .. } => client
                .write(&request)
                .await
                .map_err(remote_error_to_platform_error),
        }
    }

    async fn wait(
        &self,
        request: WaitRequest,
        cancel: Option<CancellationToken>,
    ) -> Result<WaitReply, HostPlatformError> {
        match self {
            Self::Local(host) => {
                let cancelled = match cancel {
                    Some(token) => cancelled_fn(&token),
                    None => never_cancelled(),
                };
                host.wait(request, cancelled).await
            }
            Self::Remote { client, .. } => client
                .wait(&request, cancel)
                .await
                .map_err(remote_error_to_platform_error),
        }
    }

    async fn kill(&self, request: TaskRequest) -> Result<(), HostPlatformError> {
        match self {
            Self::Local(host) => host.kill(request).await,
            Self::Remote { client, .. } => client
                .kill(request.task_id)
                .await
                .map_err(remote_error_to_platform_error),
        }
    }

    async fn settle(&self, request: TaskRequest) -> Result<(), HostPlatformError> {
        match self {
            Self::Local(host) => host.settle(request).await,
            Self::Remote { client, .. } => client
                .settle(request.task_id)
                .await
                .map_err(remote_error_to_platform_error),
        }
    }

    async fn tail(&self, request: TaskRequest) -> Result<OutputTail, HostPlatformError> {
        match self {
            Self::Local(host) => host.tail(request).await,
            Self::Remote { client, .. } => client
                .tail(request.task_id)
                .await
                .map_err(remote_error_to_platform_error),
        }
    }

    async fn output(&self, request: OutputRequest) -> Result<OutputPageReply, HostPlatformError> {
        match self {
            Self::Local(host) => host.output(request).await,
            Self::Remote { client, .. } => client
                .output(&request)
                .await
                .map_err(remote_error_to_platform_error),
        }
    }
}

enum RemoteShellLookup {
    Ready(Arc<ShellSession>),
    Offline(Box<ToolResult>),
    Failed(ShellCommandError),
}

struct Inner {
    shell: Option<String>,
    cwd: Option<PathBuf>,
    generation: u64,
    grants_revision: u64,
    sandbox_grants: Vec<crate::host_platform::SandboxGrant>,
    confine: crate::host_platform::SpawnConfine,
    boundary: Option<crate::host_platform::EffectiveShellBoundary>,
    dialect: ShellDialect,
    shell_exe: Option<PathBuf>,
    queue: VecDeque<QueuedCommand>,
    queue_running: bool,
    occupying: Option<OccupyingTask>,
    shell_exit: Option<String>,
    had_reset: bool,
}

pub struct ShellSession {
    facts: Option<(Ctx, Key<crate::permission::file_access::FileAccessFacts>)>,
    grants: Option<(Ctx, Key<crate::permission::session_grants::SessionGrants>)>,
    permission: Option<(Ctx, Key<crate::permission::Permission>)>,
    env_routing: Option<(
        Ctx,
        Option<Key<SessionEnvironments>>,
        Arc<SessionEnvironments>,
    )>,
    inner: tokio::sync::Mutex<Inner>,
    remote_shells: tokio::sync::Mutex<BTreeMap<MountTarget, Arc<ShellSession>>>,
    config: ShellSessionConfig,
    lifecycle: CancellationToken,
    host: ShellBackend,
    owner: Option<Arc<SessionFiles>>,
    session_id: String,
    branch_id: String,
    background: Arc<BackgroundExec>,
    tasks: Arc<tokio::sync::Mutex<TaskTracker>>,
    this: std::sync::OnceLock<std::sync::Weak<Self>>,
}

#[rutis::service]
impl ShellSession {
    pub fn new(
        config: ShellSessionConfig,
        host: Arc<HostPlatform>,
        owner: Option<Arc<SessionFiles>>,
        session_id: String,
        background: Arc<BackgroundExec>,
    ) -> Self {
        Self::with_backend(
            config,
            ShellBackend::Local(host),
            owner,
            session_id,
            dim_agent_types::ROOT_BRANCH_ID.to_owned(),
            background,
        )
    }

    fn with_backend(
        config: ShellSessionConfig,
        host: ShellBackend,
        owner: Option<Arc<SessionFiles>>,
        session_id: String,
        branch_id: String,
        background: Arc<BackgroundExec>,
    ) -> Self {
        Self {
            facts: None,
            grants: None,
            permission: None,
            env_routing: None,
            inner: tokio::sync::Mutex::new(Inner {
                shell: None,
                cwd: None,
                generation: 0,
                grants_revision: 0,
                sandbox_grants: Vec::new(),
                confine: crate::host_platform::SpawnConfine::Settings,
                boundary: None,
                dialect: ShellDialect::Posix,
                shell_exe: None,
                queue: VecDeque::new(),
                queue_running: false,
                occupying: None,
                shell_exit: None,
                had_reset: false,
            }),
            remote_shells: tokio::sync::Mutex::new(BTreeMap::new()),
            config,
            lifecycle: CancellationToken::new(),
            host,
            owner,
            session_id,
            branch_id,
            background,
            tasks: Arc::new(tokio::sync::Mutex::new(TaskTracker::new())),
            this: std::sync::OnceLock::new(),
        }
    }

    fn bind(self: &Arc<Self>) {
        let _ = self.this.set(Arc::downgrade(self));
    }

    async fn close_session(&self) {
        self.lifecycle.cancel();
        let children: Vec<Arc<ShellSession>> = {
            let mut map = self.remote_shells.lock().await;
            std::mem::take(&mut *map).into_values().collect()
        };
        for child in children {
            Box::pin(child.close_session()).await;
        }
        {
            let mut inner = self.inner.lock().await;
            let task_id = inner.shell.take();
            inner.cwd = None;
            for queued in inner.queue.drain(..) {
                let _ = queued.done.send(Err("shell session closed".into()));
            }
            drop(inner);
            if let Some(task_id) = task_id {
                self.stop_shell(&task_id).await;
            }
        }
        let tasks = self.tasks.lock().await.clone();
        tasks.close();
        tasks.wait().await;
        if let Some(this) = self.this.get().and_then(std::sync::Weak::upgrade) {
            let generation = self.inner.lock().await.generation;
            this.handle_shell_exit(generation, None).await;
        }
    }

    async fn remote_shell(
        &self,
        ctx: &Ctx,
        target: &MountTarget,
        cwd: &str,
        on_demand: bool,
    ) -> RemoteShellLookup {
        let client = match RemotePlatformClient::resolve(ctx, target) {
            Ok(client) => client,
            Err(_) if on_demand => {
                return RemoteShellLookup::Offline(Box::new(env_unknown_result(target)));
            }
            Err(_) => return RemoteShellLookup::Offline(Box::new(env_offline_result(target))),
        };
        let desired_cwd = PathBuf::from(cwd);
        let stale = {
            let mut map = self.remote_shells.lock().await;
            if let Some(existing) = map.get(target)
                && existing.host.matches_remote(&client)
                && existing.config.cwd == desired_cwd
                && !existing.lifecycle.is_cancelled()
            {
                return RemoteShellLookup::Ready(existing.clone());
            }
            map.remove(target)
        };
        if let Some(stale) = stale {
            stale.close_session().await;
        }
        let info = match client.info().await {
            Ok(info) => info,
            Err(RemoteEnvError::Offline { .. }) if on_demand => {
                return RemoteShellLookup::Offline(Box::new(env_unknown_result(target)));
            }
            Err(RemoteEnvError::Offline { .. }) => {
                return RemoteShellLookup::Offline(Box::new(env_offline_result(target)));
            }
            Err(error) => {
                return RemoteShellLookup::Failed(ShellCommandError::Environment {
                    message: error.to_string(),
                });
            }
        };
        let output_dir = PathBuf::from(format!(
            "{}/.dim/exec/{}/{}",
            info.home.trim_end_matches('/'),
            self.session_id,
            self.branch_id
        ));
        let mut child = ShellSession::with_backend(
            ShellSessionConfig {
                cwd: desired_cwd,
                member: self.config.member,
                output_dir,
            },
            ShellBackend::Remote {
                target: target.clone(),
                client,
            },
            None,
            self.session_id.clone(),
            self.branch_id.clone(),
            self.background.clone(),
        );
        child.env_routing = self.env_routing.clone();
        let child = Arc::new(child);
        child.bind();
        let mut map = self.remote_shells.lock().await;
        if self.lifecycle.is_cancelled() {
            drop(map);
            child.close_session().await;
            return RemoteShellLookup::Failed(ShellCommandError::Closed {
                message: "shell session closed".into(),
            });
        }
        let replaced = map.insert(target.clone(), child.clone());
        drop(map);
        if let Some(replaced) = replaced {
            replaced.close_session().await;
        }
        RemoteShellLookup::Ready(child)
    }

    pub async fn run_command(
        &self,
        request: ShellCommandRequest,
    ) -> Result<ToolResult, ShellCommandError> {
        if request.title.as_deref().is_some_and(|title| {
            title.trim().is_empty()
                || title.contains(['\r', '\n', '\u{0085}', '\u{2028}', '\u{2029}'])
        }) {
            return Err(ShellCommandError::InvalidTitle {
                message: INVALID_TITLE_REASON.into(),
            });
        }
        let scope = if let Some((ctx, key, fallback)) = &self.env_routing {
            let envs = key
                .as_ref()
                .and_then(|key| ctx.get_at(key))
                .unwrap_or_else(|| fallback.clone());
            let resolved = match envs.get().resolve(request.env.as_deref()) {
                Ok(resolved) => resolved,
                Err(SessionEnvError::NotAllowed { target }) => {
                    return Ok(env_not_allowed_result(&target));
                }
                Err(SessionEnvError::Offline { target }) => {
                    return Ok(MountTarget::parse(&target)
                        .map(|parsed| env_offline_result(&parsed))
                        .unwrap_or_else(|_| env_not_allowed_result(&target)));
                }
                Err(error) => {
                    return Err(ShellCommandError::Environment {
                        message: error.to_string(),
                    });
                }
            };
            if let Some(expected_cwd) = request.expected_cwd.as_deref()
                && resolved.cwd != expected_cwd
            {
                return Ok(ToolResult::error(format!(
                    "Execution environment `{}` changed after approval; resend the tool call.",
                    resolved.target
                )));
            }
            let scope = QueuedScope {
                target: resolved.target.clone(),
                cwd: PathBuf::from(&resolved.cwd),
                on_demand: resolved.on_demand,
            };
            if !resolved.target.is_local() {
                let remote = match self
                    .remote_shell(ctx, &resolved.target, &resolved.cwd, resolved.on_demand)
                    .await
                {
                    RemoteShellLookup::Ready(remote) => remote,
                    RemoteShellLookup::Offline(result) => return Ok(*result),
                    RemoteShellLookup::Failed(error) => return Err(error),
                };
                return match remote.run_in_queue(request, Some(scope)).await {
                    Ok(result) => {
                        if !crate::environment::env_service_online(
                            ctx,
                            &resolved.target,
                            crate::environment::EnvService::HostPlatform,
                        ) {
                            let stale = self.remote_shells.lock().await.remove(&resolved.target);
                            if let Some(stale) = stale {
                                stale.close_session().await;
                            }
                        }
                        Ok(result)
                    }
                    Err(error) => {
                        if !crate::environment::env_service_online(
                            ctx,
                            &resolved.target,
                            crate::environment::EnvService::HostPlatform,
                        ) {
                            let stale = self.remote_shells.lock().await.remove(&resolved.target);
                            if let Some(stale) = stale {
                                stale.close_session().await;
                            }
                            Ok(if resolved.on_demand {
                                env_unknown_result(&resolved.target)
                            } else {
                                env_offline_result(&resolved.target)
                            })
                        } else {
                            Err(error)
                        }
                    }
                };
            }
            Some(scope)
        } else {
            None
        };
        let this = self
            .this
            .get()
            .and_then(std::sync::Weak::upgrade)
            .ok_or_else(|| ShellCommandError::Closed {
                message: "shell session closed".into(),
            })?;
        this.run_in_queue(request, scope).await
    }

    async fn run_in_queue(
        self: &Arc<Self>,
        request: ShellCommandRequest,
        scope: Option<QueuedScope>,
    ) -> Result<ToolResult, ShellCommandError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        self.run(
            request.command,
            request.title,
            request.context,
            request.timeout_ms,
            request.run_in_background,
            scope,
            cancel,
        )
        .await
        .map_err(|message| ShellCommandError::Failed { message })
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "enqueues one shell command with its bound scope and cancellation handle"
    )]
    async fn run(
        self: &Arc<Self>,
        command: String,
        title: Option<String>,
        context: CallContext,
        timeout_ms: u64,
        run_in_background: bool,
        scope: Option<QueuedScope>,
        cancel: CancellationToken,
    ) -> Result<ToolResult, String> {
        let timeout_ms = timeout_ms.min(MAX_TIMEOUT_MS);
        let (done_tx, done_rx) = oneshot::channel();
        {
            let mut inner = self.inner.lock().await;
            inner.queue.push_back(QueuedCommand {
                command,
                title,
                timeout_ms,
                run_in_background,
                cancel: cancel.clone(),
                context,
                scope,
                done: done_tx,
            });
        }
        self.ensure_queue_processor().await;
        done_rx
            .await
            .map_err(|_| "shell session closed".to_string())?
    }

    async fn ensure_queue_processor(self: &Arc<Self>) {
        {
            let mut inner = self.inner.lock().await;
            if inner.queue_running {
                return;
            }
            inner.queue_running = true;
        }
        let this = self.clone();
        let tasks = self.tasks.lock().await;
        tasks.spawn(async move {
            this.process_queue().await;
        });
    }

    async fn process_queue(self: &Arc<Self>) {
        loop {
            let queued = {
                let mut inner = self.inner.lock().await;
                inner.queue.pop_front()
            };
            let Some(queued) = queued else {
                let mut inner = self.inner.lock().await;
                inner.queue_running = false;
                break;
            };
            if queued.cancel.is_cancelled() || self.lifecycle.is_cancelled() {
                let _ = queued.done.send(Err("cancelled".into()));
                continue;
            }
            let result = self.execute_queued(&queued).await;
            let _ = queued.done.send(result);
        }
    }

    fn verify_scope(&self, scope: Option<&QueuedScope>) -> Result<PathBuf, Box<ToolResult>> {
        let Some((ctx, key, fallback)) = &self.env_routing else {
            return Ok(scope
                .map(|scope| scope.cwd.clone())
                .unwrap_or_else(|| self.config.cwd.clone()));
        };
        let target = match scope {
            Some(scope) => scope.target.clone(),
            None => match &self.host {
                ShellBackend::Local(_) => MountTarget::Local,
                ShellBackend::Remote { target, .. } => target.clone(),
            },
        };
        let envs = key
            .as_ref()
            .and_then(|key| ctx.get_at(key))
            .unwrap_or_else(|| fallback.clone());
        let resolved = match envs.get().resolve(Some(target.as_str())) {
            Ok(resolved) => resolved,
            Err(SessionEnvError::NotAllowed { target }) => {
                return Err(Box::new(env_not_allowed_result(&target)));
            }
            Err(SessionEnvError::Offline { target }) => {
                return Err(Box::new(
                    MountTarget::parse(&target)
                        .map(|parsed| env_offline_result(&parsed))
                        .unwrap_or_else(|_| env_not_allowed_result(&target)),
                ));
            }
            Err(error) => return Err(Box::new(ToolResult::error(error.to_string()))),
        };
        let live_cwd = PathBuf::from(&resolved.cwd);
        if let Some(scope) = scope
            && live_cwd != scope.cwd
        {
            return Err(Box::new(ToolResult::error(format!(
                "Execution environment `{}` changed after approval; resend the tool call.",
                scope.target
            ))));
        }
        if let ShellBackend::Remote { target, .. } = &self.host {
            match RemotePlatformClient::resolve(ctx, target) {
                Ok(live) if self.host.matches_remote(&live) => {}
                Ok(_) => {
                    return Err(Box::new(ToolResult::error(format!(
                        "Execution environment `{target}` was replaced after approval; resend the tool call."
                    ))));
                }
                Err(_) if resolved.on_demand => {
                    return Err(Box::new(env_unknown_result(target)));
                }
                Err(_) => return Err(Box::new(env_offline_result(target))),
            }
        }
        Ok(live_cwd)
    }

    async fn execute_queued(
        self: &Arc<Self>,
        queued: &QueuedCommand,
    ) -> Result<ToolResult, String> {
        if let Err(refused) = self.verify_scope(queued.scope.as_ref()) {
            return Ok(*refused);
        }
        if let Some(result) = self.occupied_wait(queued).await {
            return result;
        }
        let reset_note = match self
            .ensure_shell(queued.scope.as_ref())
            .await
            .map_err(|e| e.to_string())?
        {
            ShellReady::Ready(note) => note,
            ShellReady::Refused(refused) => return Ok(*refused),
        };
        if let Err(refused) = self.verify_scope(queued.scope.as_ref()) {
            return Ok(*refused);
        }
        let on_demand = queued.scope.as_ref().is_some_and(|scope| scope.on_demand);
        let mut result = if queued.run_in_background && !self.config.member {
            self.run_background(queued, on_demand).await?
        } else {
            self.run_foreground(
                &queued.command,
                queued.title.as_deref(),
                &queued.context,
                queued.timeout_ms,
                &queued.cancel,
                on_demand,
            )
            .await?
        };
        if let (Some(note), ToolContent::Text(text)) = (&reset_note, &mut result.content) {
            text.push('\n');
            text.push_str(note);
        }
        Ok(result)
    }

    async fn occupied_wait(
        self: &Arc<Self>,
        queued: &QueuedCommand,
    ) -> Option<Result<ToolResult, String>> {
        let (task_id, host_task_id, output_path, delivered) = {
            let inner = self.inner.lock().await;
            let task = inner.occupying.as_ref()?;
            (
                task.task_id.clone(),
                task.host_task_id.clone(),
                task.output_path.clone(),
                task.delivered,
            )
        };
        match self.background.wait(task_id.clone(), 0).await {
            Ok(_) => {
                self.clear_occupancy(&task_id).await;
                return None;
            }
            Err(WaitError::Timeout) => {}
            Err(error) => return Some(Err(occupancy_error(&task_id, error))),
        }
        let wait = self
            .background
            .wait(task_id.clone(), queued.timeout_ms.min(86_400_000));
        tokio::pin!(wait);
        let outcome = tokio::select! {
            _ = queued.cancel.cancelled() => {
                return Some(Err("command cancelled while waiting for the shell".into()));
            }
            _ = self.lifecycle.cancelled() => {
                return Some(Err("shell session closed while waiting for the shell".into()));
            }
            outcome = &mut wait => outcome,
        };
        match outcome {
            Ok(ended) => {
                self.clear_occupancy(&task_id).await;
                let mut text = ended_text(&ended);
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(
                    "The command was not executed: the shell was occupied. Resend it now.",
                );
                Some(Ok(ToolResult::text(text)))
            }
            Err(WaitError::Timeout) => {
                let page = self
                    .host
                    .output(OutputRequest {
                        task_id: host_task_id,
                        cursor: Some(delivered as u64),
                        limit: Some(OUTPUT_LIMIT_BYTES),
                    })
                    .await
                    .ok();
                let mut text = String::new();
                if let Some(page) = page {
                    if !page.text.is_empty() {
                        text.push_str(&page.text);
                        if !page.text.ends_with('\n') {
                            text.push('\n');
                        }
                    }
                    let mut inner = self.inner.lock().await;
                    if let Some(task) = inner
                        .occupying
                        .as_mut()
                        .filter(|task| task.task_id == task_id)
                    {
                        task.delivered = page
                            .next_cursor
                            .unwrap_or(task.delivered as u64 + page.bytes)
                            as usize;
                    }
                }
                if let Some(env) = self.env_label() {
                    text.push_str(&format!(
                        "Task {} still occupies the shell. The command was not executed; resend it after the task ends.\nTask ID: {}\nEnv: {}\nOutput: {}",
                        task_id,
                        task_id,
                        env,
                        output_path.display()
                    ));
                } else {
                    text.push_str(&format!(
                        "Task {} still occupies the shell. The command was not executed; resend it after the task ends.\nTask ID: {}\nOutput: {}",
                        task_id,
                        task_id,
                        output_path.display()
                    ));
                }
                Some(Ok(ToolResult::text(text)))
            }
            Err(error) => Some(Err(occupancy_error(&task_id, error))),
        }
    }

    fn env_label(&self) -> Option<String> {
        if let Some(env) = self.host.env_name() {
            return Some(env);
        }
        let show_local = self
            .env_routing
            .as_ref()
            .is_some_and(|(ctx, key, fallback)| {
                let envs = key
                    .as_ref()
                    .and_then(|key| ctx.get_at(key))
                    .unwrap_or_else(|| fallback.clone());
                !envs.get().snapshot().is_local_only()
            });
        show_local.then(|| crate::environment::LOCAL_TARGET.to_owned())
    }

    async fn clear_occupancy(&self, task_id: &str) {
        let mut inner = self.inner.lock().await;
        if inner
            .occupying
            .as_ref()
            .is_some_and(|task| task.task_id == task_id)
        {
            inner.occupying = None;
        }
    }

    async fn write_shell(&self, bytes: &[u8]) -> Result<(), HostError> {
        let inner = self.inner.lock().await;
        let Some(task_id) = inner.shell.clone() else {
            return Err(HostError::failed("Shell is not running"));
        };
        self.host
            .write(ShellWrite {
                task_id,
                data: STANDARD.encode(bytes),
                command: None,
                job: None,
            })
            .await
            .map_err(|error| HostError::failed(format!("Shell write failed: {error}")))
    }

    async fn stop_shell(&self, task_id: &str) {
        let _ = self
            .host
            .kill(TaskRequest {
                task_id: task_id.to_owned(),
            })
            .await;
        let _ = self
            .host
            .settle(TaskRequest {
                task_id: task_id.to_owned(),
            })
            .await;
    }

    fn current_local_confine(&self) -> crate::host_platform::SpawnConfine {
        match &self.host {
            ShellBackend::Local(platform) if !platform.has_strict_boundary() => {}
            _ => return crate::host_platform::SpawnConfine::Settings,
        }
        let full_access = self
            .permission
            .as_ref()
            .and_then(|(ctx, key)| ctx.get_at(key))
            .is_some_and(|permission| {
                permission.state().policy.preset == dim_agent_types::PermissionPreset::FullAccess
            });
        if full_access {
            crate::host_platform::SpawnConfine::Unsandboxed
        } else {
            crate::host_platform::SpawnConfine::Settings
        }
    }

    fn current_grants_revision(&self) -> u64 {
        if !self.host.is_local() {
            return 0;
        }
        self.grants
            .as_ref()
            .and_then(|(ctx, key)| ctx.get_at(key))
            .map_or(0, |grants| {
                crate::permission::session_grants::grants_revision(&grants)
            })
    }

    async fn local_sandbox_grants(
        &self,
    ) -> Result<(u64, Vec<crate::host_platform::SandboxGrant>), HostError> {
        if !self.host.is_local() {
            return Ok((0, Vec::new()));
        }
        let Some(grants) = self.grants.as_ref().and_then(|(ctx, key)| ctx.get_at(key)) else {
            return Ok((0, Vec::new()));
        };
        let revision = crate::permission::session_grants::grants_revision(&grants);
        let active =
            crate::permission::session_grants::read_grants(&grants, self.lifecycle.clone()).await?;
        let entries = crate::permission::session_grants::sandbox_grants(&active);
        Ok((revision, entries))
    }

    async fn run_internal_shell_command(&self, command: &str) -> Option<(i32, String)> {
        let dialect = {
            let inner = self.inner.lock().await;
            inner.shell.as_ref()?;
            inner.dialect
        };
        let (start, end) = marker_pair();
        let start_marker = start.full();
        let end_marker = end.full();
        let wrapped = match dialect {
            ShellDialect::Posix => posix_command(command, &start, &end),
            ShellDialect::Pwsh => pwsh_command(command, &start, &end),
        };
        let command_id = format!("probe-{}", uuid::Uuid::new_v4().simple());
        self.start_command(&command_id, &start_marker, &end_marker, &wrapped)
            .await
            .ok()?;
        let reply = self
            .host
            .wait(
                WaitRequest {
                    task_id: command_id.clone(),
                    timeout_ms: Some(5_000),
                },
                Some(self.lifecycle.clone()),
            )
            .await
            .ok()?;
        let output = self
            .host
            .output(OutputRequest {
                task_id: command_id.clone(),
                cursor: None,
                limit: Some(OUTPUT_LIMIT_BYTES),
            })
            .await
            .ok()
            .map(|page| page.text)
            .unwrap_or_default();
        let _ = self
            .host
            .settle(TaskRequest {
                task_id: command_id,
            })
            .await;
        reply.exit_code.map(|code| (code, output))
    }

    async fn probe_live_cwd(&self) -> Option<PathBuf> {
        let dialect = {
            let inner = self.inner.lock().await;
            inner.dialect
        };
        let command = match dialect {
            ShellDialect::Posix => "pwd -P",
            ShellDialect::Pwsh => "(Get-Location -PSProvider FileSystem).Path",
        };
        let (code, output) = self.run_internal_shell_command(command).await?;
        if code != 0 {
            return None;
        }
        let line = output
            .lines()
            .rev()
            .map(|line| line.trim_end_matches('\r'))
            .find(|line| !line.is_empty())?;
        let path = PathBuf::from(line);
        if !path.is_absolute() {
            return None;
        }
        Some(std::fs::canonicalize(&path).unwrap_or(path))
    }

    async fn restore_live_cwd(&self, dir: &Path) -> bool {
        let Some(dir_str) = dir.to_str() else {
            return false;
        };
        let dialect = {
            let inner = self.inner.lock().await;
            inner.dialect
        };
        let command = match dialect {
            ShellDialect::Posix => format!("cd -- '{}'", dir_str.replace('\'', "'\\''")),
            ShellDialect::Pwsh => {
                format!(
                    "Set-Location -LiteralPath '{}'",
                    dir_str.replace('\'', "''")
                )
            }
        };
        matches!(
            self.run_internal_shell_command(&command).await,
            Some((0, _))
        )
    }

    async fn ensure_shell(
        self: &Arc<Self>,
        scope: Option<&QueuedScope>,
    ) -> Result<ShellReady, HostError> {
        let desired_cwd = match self.verify_scope(scope) {
            Ok(cwd) => cwd,
            Err(refused) => return Ok(ShellReady::Refused(refused)),
        };
        if self.host.is_local() {
            tokio::fs::create_dir_all(&self.config.output_dir)
                .await
                .map_err(|error| HostError::failed(format!("Shell output directory: {error}")))?;
        }
        let live_confine = self.current_local_confine();
        let live_boundary = match &self.host {
            ShellBackend::Local(platform) => {
                match platform.local_shell_boundary(live_confine).await {
                    Ok(boundary) => Some(boundary),
                    Err(_) => Some(crate::host_platform::EffectiveShellBoundary::Refused),
                }
            }
            ShellBackend::Remote { .. } => None,
        };
        let live_grants_revision = match live_confine {
            crate::host_platform::SpawnConfine::Settings => self.current_grants_revision(),
            crate::host_platform::SpawnConfine::Unsandboxed
            | crate::host_platform::SpawnConfine::None => 0,
        };
        let mut prefetched_grants: Option<(u64, Vec<crate::host_platform::SandboxGrant>)> = None;
        let mut boundary_restart = false;
        {
            let inner = self.inner.lock().await;
            if self.lifecycle.is_cancelled() {
                return Err(HostError::Cancelled("shell session closed".into()));
            }
            let alive = inner
                .shell
                .as_ref()
                .is_some_and(|id| self.host.task_alive(id));
            if alive && inner.cwd.as_ref() == Some(&desired_cwd) {
                let boundary_matches = inner.confine == live_confine
                    && inner.boundary == live_boundary
                    && !matches!(
                        live_boundary,
                        Some(crate::host_platform::EffectiveShellBoundary::Refused)
                    );
                if boundary_matches && inner.grants_revision == live_grants_revision {
                    return Ok(ShellReady::Ready(None));
                }
                if boundary_matches && live_confine == crate::host_platform::SpawnConfine::Settings
                {
                    drop(inner);
                    let (rev_now, current_grants) = self.local_sandbox_grants().await?;
                    let mut inner = self.inner.lock().await;
                    if self.lifecycle.is_cancelled() {
                        return Err(HostError::Cancelled("shell session closed".into()));
                    }
                    let still_alive = inner
                        .shell
                        .as_ref()
                        .is_some_and(|id| self.host.task_alive(id));
                    if still_alive
                        && inner.cwd.as_ref() == Some(&desired_cwd)
                        && inner.confine == live_confine
                        && inner.boundary == live_boundary
                        && inner.sandbox_grants == current_grants
                    {
                        inner.grants_revision = rev_now;
                        return Ok(ShellReady::Ready(None));
                    }
                    prefetched_grants = Some((rev_now, current_grants));
                    boundary_restart = still_alive && inner.cwd.as_ref() == Some(&desired_cwd);
                } else {
                    boundary_restart = !matches!(
                        live_boundary,
                        Some(crate::host_platform::EffectiveShellBoundary::Refused)
                    );
                }
            }
        }
        let previous_live_cwd = if boundary_restart && self.host.is_local() {
            self.probe_live_cwd().await
        } else {
            None
        };
        let (previous, stale_shell) = {
            let mut inner = self.inner.lock().await;
            if self.lifecycle.is_cancelled() {
                return Err(HostError::Cancelled("shell session closed".into()));
            }
            let alive = inner
                .shell
                .as_ref()
                .is_some_and(|id| self.host.task_alive(id));
            let stale = if alive { inner.shell.take() } else { None };
            if stale.is_some() {
                inner.cwd = None;
                inner.generation += 1;
            }
            (inner.generation, stale)
        };
        if let Some(old_task) = stale_shell {
            self.stop_shell(&old_task).await;
        } else if previous > 0 {
            self.handle_shell_exit(previous, None).await;
        }
        let reset_note = {
            let inner = self.inner.lock().await;
            inner.had_reset.then(|| "[shell was reset]".to_owned())
        };
        let roots_paths = if self.host.is_local() {
            match self.facts.as_ref().and_then(|(ctx, key)| ctx.get_at(key)) {
                Some(facts) => {
                    facts
                        .0
                        .workspace_roots(&desired_cwd, self.lifecycle.clone())
                        .await?
                }
                None => vec![desired_cwd.clone()],
            }
        } else {
            vec![desired_cwd.clone()]
        };
        let runtime = match self
            .host
            .persistent_shell()
            .await
            .map_err(|error| HostError::failed(error.to_string()))?
        {
            ShellStatus::Available(shell) => shell,
            ShellStatus::Unavailable { code, reason } => {
                return Err(HostError::failed(format!("{code}: {reason}")));
            }
        };
        let id = format!("shell-{}", uuid::Uuid::new_v4());
        let cwd = desired_cwd
            .to_str()
            .ok_or_else(|| HostError::failed("the shell cwd is not UTF-8"))?
            .to_owned();
        let output_dir = self
            .config
            .output_dir
            .to_str()
            .ok_or_else(|| HostError::failed("the shell output directory is not UTF-8"))?
            .to_owned();
        let roots = roots_paths
            .iter()
            .map(|root| {
                root.to_str()
                    .map(str::to_owned)
                    .ok_or_else(|| HostError::failed("a shell workspace root is not UTF-8"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let (grants_revision, sandbox_grants) = match live_confine {
            crate::host_platform::SpawnConfine::Settings => match prefetched_grants {
                Some((rev, grants)) if rev == self.current_grants_revision() => (rev, grants),
                _ => self.local_sandbox_grants().await?,
            },
            crate::host_platform::SpawnConfine::Unsandboxed
            | crate::host_platform::SpawnConfine::None => (0, Vec::new()),
        };
        let mut launch_grants = sandbox_grants.clone();
        if self.host.is_local() && live_confine == crate::host_platform::SpawnConfine::Settings {
            launch_grants.extend(
                crate::permission::session_grants::session_file_grants(
                    self.owner.as_deref(),
                    &self.session_id,
                    &self.config.output_dir,
                )
                .await?,
            );
        }
        if let Err(refused) = self.verify_scope(scope) {
            return Ok(ShellReady::Refused(refused));
        }
        let reply = self
            .host
            .shell(ShellRequest {
                task_id: id.clone(),
                cwd: cwd.clone(),
                workspace: cwd,
                roots,
                grants: launch_grants.clone(),
                output_dir,
                cols: 500,
                rows: 50,
                confine: live_confine,
                temp_scope: self.host.is_local().then(|| self.session_id.clone()),
            })
            .await
            .map_err(|error| HostError::failed(error.to_string()))?;
        let task_id = reply.task_id.clone();
        let output_path = reply
            .output_path
            .as_deref()
            .ok_or_else(|| HostError::failed("the persistent shell has no output path"))?;
        if self.host.is_local()
            && let Err(error) = self
                .register_output(std::path::Path::new(output_path))
                .await
        {
            let _ = self
                .host
                .kill(TaskRequest {
                    task_id: task_id.clone(),
                })
                .await;
            let _ = self
                .host
                .wait(
                    WaitRequest {
                        task_id: task_id.clone(),
                        timeout_ms: None,
                    },
                    None,
                )
                .await;
            let _ = self
                .host
                .settle(TaskRequest {
                    task_id: task_id.clone(),
                })
                .await;
            let _ = std::fs::remove_file(output_path);
            return Err(HostError::failed(error));
        }
        let dialect = match runtime.edition {
            ShellEdition::Pwsh | ShellEdition::WindowsPowershell => ShellDialect::Pwsh,
            _ => ShellDialect::Posix,
        };
        let exe = runtime.executable_path;
        let task_id = reply.task_id;
        let generation = {
            let mut inner = self.inner.lock().await;
            if self.lifecycle.is_cancelled() {
                drop(inner);
                self.stop_shell(&task_id).await;
                return Err(HostError::Cancelled("shell session closed".into()));
            }
            inner.generation += 1;
            inner.grants_revision = grants_revision;
            inner.sandbox_grants = sandbox_grants.clone();
            inner.confine = live_confine;
            inner.boundary = live_boundary;
            inner.shell_exe = Some(PathBuf::from(exe));
            inner.dialect = dialect;
            inner.shell_exit = None;
            inner.had_reset = false;
            inner.shell = Some(task_id.clone());
            inner.cwd = Some(desired_cwd.clone());
            inner.generation
        };
        let this = self.clone();
        {
            let tasks = self.tasks.lock().await;
            tasks.spawn(async move {
                let end = this
                    .host
                    .wait(
                        WaitRequest {
                            task_id,
                            timeout_ms: None,
                        },
                        Some(this.lifecycle.clone()),
                    )
                    .await
                    .ok();
                this.handle_shell_exit(generation, end).await;
            });
        }
        let exe_name = {
            let inner = self.inner.lock().await;
            inner
                .shell_exe
                .as_ref()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_owned()
        };
        let init = match dialect {
            ShellDialect::Posix => {
                "unset HISTFILE; export TERM=dumb PAGER=cat GIT_PAGER=cat NO_COLOR=1"
            }
            ShellDialect::Pwsh => {
                "Remove-Module PSReadLine -ErrorAction SilentlyContinue; $env:GIT_PAGER='cat'; $env:NO_COLOR='1'; if ($PSStyle) { $PSStyle.OutputRendering = 'PlainText' }"
            }
        };
        let shell_extra = match (dialect, exe_name.as_str()) {
            (ShellDialect::Posix, "zsh") => "; setopt NO_BANGHIST; unsetopt zle; stty -icanon",
            (ShellDialect::Posix, _) => "; set +H",
            (ShellDialect::Pwsh, _) => "",
        };
        self.send_initial(&format!("{init}{shell_extra}"))
            .await
            .map_err(HostError::failed)?;
        if boundary_restart && self.host.is_local() {
            let canonical_desired =
                std::fs::canonicalize(&desired_cwd).unwrap_or_else(|_| desired_cwd.clone());
            match previous_live_cwd {
                Some(prev) if prev == canonical_desired => {
                    return Ok(ShellReady::Ready(
                        reset_note.or_else(|| Some("[shell was reset]".to_owned())),
                    ));
                }
                Some(prev) => {
                    if live_cwd_within_boundary(
                        &prev,
                        live_confine,
                        live_boundary,
                        &roots_paths,
                        &launch_grants,
                    ) && self.restore_live_cwd(&prev).await
                    {
                        return Ok(ShellReady::Ready(Some(format!(
                            "[shell was reset; working directory restored to {}]",
                            prev.display()
                        ))));
                    }
                    return Ok(ShellReady::Refused(Box::new(ToolResult::error(format!(
                        "The persistent shell was reset to {} because its access boundary changed and the previous working directory ({}) is outside the new boundary or could not be restored. The command was not executed; verify your working directory and resend it.",
                        desired_cwd.display(),
                        prev.display()
                    )))));
                }
                None => {
                    return Ok(ShellReady::Refused(Box::new(ToolResult::error(format!(
                        "The persistent shell was reset to {} because its access boundary changed and the previous working directory could not be verified. The command was not executed; verify your working directory and resend it.",
                        desired_cwd.display()
                    )))));
                }
            }
        }
        Ok(ShellReady::Ready(reset_note))
    }

    async fn send_initial(self: &Arc<Self>, command: &str) -> Result<(), String> {
        let dialect = {
            let inner = self.inner.lock().await;
            inner.dialect
        };
        let deadline = tokio::time::Instant::now() + INIT_TIMEOUT;
        let mut write_at = tokio::time::Instant::now();
        let mut copies: Vec<(String, String)> = Vec::new();
        loop {
            let task_id = {
                let inner = self.inner.lock().await;
                inner.shell.clone()
            };
            let Some(task_id) = task_id else {
                return Err("shell exited during initialization".into());
            };
            let tail = self
                .host
                .tail(TaskRequest {
                    task_id: task_id.clone(),
                })
                .await;
            if let Ok(tail) = &tail {
                for (start_marker, end_marker) in &copies {
                    if init_complete(&tail.text, start_marker, end_marker) {
                        return Ok(());
                    }
                }
            }
            let started = match &tail {
                Ok(tail) => copies.iter().any(|(start, _)| tail.text.contains(start)),
                Err(_) => false,
            };
            let now = tokio::time::Instant::now();
            if now >= write_at && !started {
                let (start, end) = marker_pair();
                let wrapped = match dialect {
                    ShellDialect::Posix => posix_command(command, &start, &end),
                    ShellDialect::Pwsh => pwsh_command(command, &start, &end),
                };
                self.write_shell(format!("{wrapped}\n").as_bytes())
                    .await
                    .map_err(|error| error.to_string())?;
                copies.push((start.full(), end.full()));
                write_at = now + INIT_RETRY;
            }
            if let Err(_) = &tail
                && (!self.host.task_alive(&task_id) || self.inner.lock().await.shell.is_none())
            {
                return Err("shell exited during initialization".into());
            }
            if tokio::time::Instant::now() >= deadline {
                let captured = tail.map(|tail| tail.text).unwrap_or_default();
                let taken = {
                    let mut inner = self.inner.lock().await;
                    inner.had_reset = true;
                    inner.shell.take()
                };
                if let Some(task_id) = taken {
                    self.stop_shell(&task_id).await;
                }
                return Err(format!(
                    "shell did not initialize; captured output: {captured}"
                ));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn start_command(
        &self,
        command_id: &str,
        start_marker: &str,
        end_marker: &str,
        wrapped: &str,
    ) -> Result<(), HostError> {
        let inner = self.inner.lock().await;
        let Some(task_id) = inner.shell.clone() else {
            return Err(HostError::failed("Shell is not running"));
        };
        let line = format!("{wrapped}\n");
        self.host
            .write(ShellWrite {
                task_id,
                data: STANDARD.encode(line.as_bytes()),
                command: Some(ShellCommandStart {
                    task_id: command_id.to_owned(),
                    start_marker: start_marker.to_owned(),
                    end_marker: end_marker.to_owned(),
                }),
                job: None,
            })
            .await
            .map_err(|e| HostError::failed(format!("Shell write failed: {e}")))?;
        Ok(())
    }

    async fn handle_shell_exit(self: &Arc<Self>, generation: u64, end: Option<WaitReply>) {
        let shell_task = {
            let mut inner = self.inner.lock().await;
            if inner.generation != generation {
                return;
            }
            let task_id = inner.shell.take();
            if task_id.is_some() {
                inner.shell_exit = Some(end.as_ref().map_or_else(
                    || "[shell exited]".to_owned(),
                    |reply| shell_exit_note(reply.signal.as_deref(), reply.exit_code),
                ));
            }
            inner.had_reset = true;
            inner.occupying = None;
            task_id
        };
        if let Some(task_id) = shell_task {
            self.stop_shell(&task_id).await;
        }
    }

    async fn run_foreground(
        self: &Arc<Self>,
        command: &str,
        title: Option<&str>,
        context: &CallContext,
        timeout_ms: u64,
        cancel: &CancellationToken,
        on_demand: bool,
    ) -> Result<ToolResult, String> {
        let (start, end) = marker_pair();
        let start_marker = start.full();
        let end_marker = end.full();
        let dialect = {
            let inner = self.inner.lock().await;
            inner.dialect
        };
        let wrapped = match dialect {
            ShellDialect::Posix => posix_command(command, &start, &end),
            ShellDialect::Pwsh => pwsh_command(command, &start, &end),
        };
        let command_id = format!("exec-{}", uuid::Uuid::new_v4().simple());
        let output_path = self.config.output_dir.join(format!("{command_id}.log"));
        if self.host.is_local() {
            self.register_output(&output_path).await?;
        }
        self.start_command(&command_id, &start_marker, &end_marker, &wrapped)
            .await
            .map_err(|e| e.to_string())?;
        match self
            .host
            .wait(
                WaitRequest {
                    task_id: command_id.clone(),
                    timeout_ms: Some(timeout_ms),
                },
                Some(cancel.clone()),
            )
            .await
        {
            Ok(reply) if reply.status != WaitStatus::Running => {
                if let ShellBackend::Remote { target, .. } = &self.host
                    && matches!(reply.failure, Some(TaskFailure::OwnerUnloaded))
                {
                    let _ = self
                        .host
                        .settle(TaskRequest {
                            task_id: command_id.clone(),
                        })
                        .await;
                    return Ok(ran(disconnected_result(target, on_demand), command, None));
                }
                if reply.status == WaitStatus::Failed
                    && reply.exit_code.is_none()
                    && reply.signal.is_none()
                {
                    let note = match reply.failure_note.clone() {
                        Some(note) => Some(note),
                        None => {
                            let (shell_id, shell_exit) = {
                                let inner = self.inner.lock().await;
                                (inner.shell.clone(), inner.shell_exit.clone())
                            };
                            shell_id
                                .as_deref()
                                .and_then(|id| self.host.task_terminal_note(id))
                                .or(shell_exit)
                        }
                    };
                    if let Some(note) = note {
                        let mut result = ToolResult::text(note);
                        result.is_error = Some(true);
                        let _ = self
                            .host
                            .settle(TaskRequest {
                                task_id: command_id.clone(),
                            })
                            .await;
                        if self.host.is_local() && self.uses_blob_store() {
                            let _ = tokio::fs::remove_file(&output_path).await;
                        }
                        return Ok(ran(result, command, None));
                    }
                }
                let mut text = self.command_result_text(&command_id, &reply).await;
                let mut is_error = reply.exit_code != Some(0);
                let mut structured_content = None;
                let oversized = reply.output_bytes > OUTPUT_LIMIT_BYTES || reply.output_truncated;
                if self.host.is_local()
                    && oversized
                    && let Some(owner) = self.owner.as_ref().filter(|owner| {
                        AsRef::<dyn crate::host::SessionFilesService>::as_ref(&***owner)
                            .uses_blob_store()
                    })
                    && output_path.exists()
                {
                    match AsRef::<dyn crate::host::SessionFilesService>::as_ref(&**owner)
                        .store_output(
                            self.session_id.clone(),
                            format!("{command_id}.log"),
                            output_path.clone(),
                            cancel.clone(),
                        )
                        .await
                    {
                        Ok(Some(blob_ref)) => {
                            text.push_str(&format!("\nFull output saved to: {blob_ref}"));
                            let mut fields = structured(json!({
                                "type": "finished",
                                "status": if reply.exit_code == Some(0) {
                                    "completed"
                                } else {
                                    "failed"
                                },
                                "taskId": command_id,
                                "outputPath": blob_ref,
                                "outputBytes": reply.output_bytes,
                                "outputTruncated": true,
                            }));
                            if let Some(env_name) = self.env_label() {
                                fields.insert("env".into(), env_name.into());
                            }
                            structured_content = Some(fields);
                        }
                        Ok(None) => {}
                        Err(error) => {
                            text.push_str(&format!("\n[exec output offload failed: {error}]"));
                            is_error = true;
                            structured_content =
                                Some(structured(json!({ "code": "exec_output_offload_failed" })));
                        }
                    }
                }
                let mut result = ToolResult::text(text);
                result.is_error = is_error.then_some(true);
                result.structured_content = structured_content;
                let _ = self
                    .host
                    .settle(TaskRequest {
                        task_id: command_id.clone(),
                    })
                    .await;
                if self.host.is_local() && self.uses_blob_store() {
                    let _ = tokio::fs::remove_file(&output_path).await;
                }
                Ok(ran(result, command, reply.exit_code))
            }
            Ok(_) => {
                if self.config.member {
                    self.interrupt(&command_id)
                        .await
                        .map(|result| ran(result, command, None))
                } else {
                    self.occupy_current(
                        command,
                        title,
                        &command_id,
                        &output_path,
                        context,
                        on_demand,
                    )
                    .await
                    .map(|result| ran(result, command, None))
                }
            }
            Err(HostPlatformError::Cancelled) => self
                .interrupt(&command_id)
                .await
                .map(|result| ran(result, command, None)),
            Err(_) => {
                let note = self
                    .inner
                    .lock()
                    .await
                    .shell_exit
                    .clone()
                    .unwrap_or_else(|| "[shell exited]".into());
                let mut result = ToolResult::text(note);
                result.is_error = Some(true);
                let _ = self
                    .host
                    .settle(TaskRequest {
                        task_id: command_id.clone(),
                    })
                    .await;
                if self.host.is_local() && self.uses_blob_store() {
                    let _ = tokio::fs::remove_file(&output_path).await;
                }
                Ok(ran(result, command, None))
            }
        }
    }

    async fn command_result_text(&self, command_id: &str, reply: &WaitReply) -> String {
        let mut text = String::new();
        if let Ok(page) = self
            .host
            .output(OutputRequest {
                task_id: command_id.to_owned(),
                cursor: None,
                limit: Some(OUTPUT_LIMIT_BYTES),
            })
            .await
        {
            push_output(&mut text, &page.text);
        }
        if let Some(signal) = &reply.signal {
            text.push_str(&format!("[Command terminated by signal {signal}]"));
        } else {
            text.push_str(&exit_line(
                &reply
                    .exit_code
                    .map(|code| code.to_string())
                    .unwrap_or_else(|| "unknown".into()),
            ));
        }
        if reply.output_truncated {
            text.push_str(&format!(
                "\n[Output truncated: {} bytes omitted]",
                reply
                    .output_bytes
                    .saturating_sub(OUTPUT_LIMIT_BYTES.min(reply.output_bytes))
            ));
        }
        if reply.exit_code != Some(0)
            && let Some(hint) = &reply.failure_note
        {
            text.push_str(&format!("\n\n{hint}"));
        }
        text
    }

    async fn interrupt(self: &Arc<Self>, command_id: &str) -> Result<ToolResult, String> {
        {
            let inner = self.inner.lock().await;
            if inner.shell.is_some() {
                drop(inner);
                let _ = self.write_shell(b"\x03").await;
            }
        }
        let deadline = tokio::time::Instant::now() + STOP_WAIT;
        loop {
            if self.inner.lock().await.shell.is_none() {
                let _ = self
                    .host
                    .settle(TaskRequest {
                        task_id: command_id.to_owned(),
                    })
                    .await;
                return Ok(ToolResult::error(
                    "[Command interrupted; the shell exited and will be reset]",
                ));
            }
            match self
                .host
                .wait(
                    WaitRequest {
                        task_id: command_id.to_owned(),
                        timeout_ms: Some(10),
                    },
                    None,
                )
                .await
            {
                Ok(reply) if reply.status != WaitStatus::Running => {
                    let mut text = String::new();
                    if let Ok(page) = self
                        .host
                        .output(OutputRequest {
                            task_id: command_id.to_owned(),
                            cursor: None,
                            limit: Some(OUTPUT_LIMIT_BYTES),
                        })
                        .await
                    {
                        push_output(&mut text, &page.text);
                    }
                    text.push_str("[Command interrupted]");
                    let _ = self
                        .host
                        .settle(TaskRequest {
                            task_id: command_id.to_owned(),
                        })
                        .await;
                    if self.host.is_local() && self.uses_blob_store() {
                        let _ = tokio::fs::remove_file(
                            self.config.output_dir.join(format!("{command_id}.log")),
                        )
                        .await;
                    }
                    return Ok(ToolResult::error(text));
                }
                Ok(_) => {}
                Err(_) => {}
            }
            if tokio::time::Instant::now() >= deadline {
                let mut inner = self.inner.lock().await;
                let task_id = inner.shell.take();
                inner.shell_exit = Some("[shell was terminated]".into());
                inner.had_reset = true;
                drop(inner);
                if let Some(task_id) = task_id {
                    self.stop_shell(&task_id).await;
                }
                let _ = self
                    .host
                    .settle(TaskRequest {
                        task_id: command_id.to_owned(),
                    })
                    .await;
                if self.host.is_local() && self.uses_blob_store() {
                    let _ = tokio::fs::remove_file(
                        self.config.output_dir.join(format!("{command_id}.log")),
                    )
                    .await;
                }
                return Ok(ToolResult::error(
                    "[Command interrupted; the shell was terminated and reset]",
                ));
            }
        }
    }

    fn uses_blob_store(&self) -> bool {
        self.owner.as_ref().is_some_and(|owner| {
            AsRef::<dyn crate::host::SessionFilesService>::as_ref(&**owner).uses_blob_store()
        })
    }

    async fn register_output(&self, path: &Path) -> Result<(), String> {
        let Some(owner) = &self.owner else {
            return Ok(());
        };
        if AsRef::<dyn crate::host::SessionFilesService>::as_ref(&**owner).uses_blob_store() {
            return Ok(());
        }
        if !path.starts_with(&self.config.output_dir) {
            return Err(format!(
                "Shell output path {} is outside the branch's output directory",
                path.display()
            ));
        }
        AsRef::<dyn crate::host::SessionFilesService>::as_ref(&**owner)
            .register(self.session_id.clone(), path.to_path_buf())
            .await
            .map_err(|failure| failure.to_string())
    }

    fn adopt_refusal_result(
        &self,
        refusal: AdoptRefusal,
        on_demand: bool,
    ) -> Result<ToolResult, String> {
        match &self.host {
            ShellBackend::Local(_) => Err(match refusal {
                AdoptRefusal::Disconnected | AdoptRefusal::Closing { .. } => {
                    "shell session closed".to_owned()
                }
                AdoptRefusal::Timeline { reason, .. } => reason,
            }),
            ShellBackend::Remote { target, .. } => {
                let mut result = match refusal {
                    AdoptRefusal::Disconnected => disconnected_result(target, on_demand),
                    AdoptRefusal::Closing { stop } => {
                        start_failed("the branch is closing", stop, target, on_demand)
                    }
                    AdoptRefusal::Timeline { reason, stop } => {
                        start_failed(&reason, stop, target, on_demand)
                    }
                };
                if let Some(fields) = result.structured_content.as_mut() {
                    fields.insert("env".into(), target.as_str().into());
                }
                Ok(result)
            }
        }
    }

    async fn occupy_current(
        self: &Arc<Self>,
        command: &str,
        title: Option<&str>,
        command_id: &str,
        output_path: &Path,
        context: &CallContext,
        on_demand: bool,
    ) -> Result<ToolResult, String> {
        if self.lifecycle.is_cancelled() {
            if let ShellBackend::Remote { target, client } = &self.host {
                let stop = stop_remote_without_wait(client, command_id).await;
                let mut result = start_failed("shell session closed", stop, target, on_demand);
                if let Some(fields) = result.structured_content.as_mut() {
                    fields.insert("env".into(), target.as_str().into());
                }
                return Ok(result);
            }
            return Err("shell session closed".into());
        }
        let output_path_text = output_path
            .to_str()
            .ok_or_else(|| "the job output path is not UTF-8".to_owned())?
            .to_owned();
        let page = self
            .host
            .output(OutputRequest {
                task_id: command_id.to_owned(),
                cursor: None,
                limit: Some(OUTPUT_LIMIT_BYTES),
            })
            .await
            .ok();
        let preview = page
            .as_ref()
            .map(|page| page.text.clone())
            .unwrap_or_default();
        let omitted = page.as_ref().is_some_and(|page| page.truncated);
        let adopted = match adopt_target(
            &self.background,
            AdoptRequest {
                turn_id: context.turn_id.clone(),
                request_id: context.request_id.clone(),
                call_id: context.call_id.clone(),
                task_id: command_id.to_owned(),
                host_task_id: command_id.to_owned(),
                description: describe(command),
                title: title.map(str::to_owned),
                output_path: output_path_text.clone(),
                env: self.env_label(),
            },
            self.host.target(),
            on_demand,
            self.host.remote_client(),
        )
        .await
        {
            Ok(adopted) => adopted,
            Err(refusal) => return self.adopt_refusal_result(refusal, on_demand),
        };
        let started = adopted.task_id;
        let recorded_output = adopted.output_path;
        {
            let mut inner = self.inner.lock().await;
            inner.occupying = Some(OccupyingTask {
                task_id: started.clone(),
                host_task_id: command_id.to_owned(),
                output_path: PathBuf::from(&recorded_output),
                delivered: preview.len(),
            });
        }
        let mut text = String::new();
        push_output(&mut text, &preview);
        if omitted {
            text.push_str("[Output truncated]\n");
        }
        let env = self.env_label();
        if let Some(env_name) = &env {
            text.push_str(&format!(
                "Command is still running and occupies the shell.\nTask ID: {started}\nEnv: {env_name}\nOutput: {recorded_output}",
            ));
        } else {
            text.push_str(&format!(
                "Command is still running and occupies the shell.\nTask ID: {started}\nOutput: {recorded_output}",
            ));
        }
        let mut result = ToolResult::text(text);
        let mut fields = structured(json!({
            "type": "started",
            "taskId": started,
            "outputPath": recorded_output,
        }));
        if let Some(env_name) = env {
            fields.insert("env".into(), env_name.into());
        }
        result.structured_content = Some(fields);
        Ok(result)
    }

    async fn run_background(
        self: &Arc<Self>,
        queued: &QueuedCommand,
        on_demand: bool,
    ) -> Result<ToolResult, String> {
        let command = queued.command.as_str();
        let context = &queued.context;
        let task_id = format!("exec-{}", uuid::Uuid::new_v4().simple());
        let output_path = self.config.output_dir.join(format!("{task_id}.log"));
        let output_path_text = output_path
            .to_str()
            .ok_or_else(|| "the job output path is not UTF-8".to_owned())?
            .to_owned();
        if self.host.is_local() {
            self.register_output(&output_path).await?;
        }
        let completion = marker_pair().1;
        let pid_marker = marker_pair().1;
        let description = describe(command);
        let dialect = {
            let inner = self.inner.lock().await;
            inner.dialect
        };
        let (wrapped, pwsh_paths) = match dialect {
            ShellDialect::Posix => (
                posix_background(command, &output_path, &completion, &pid_marker),
                None,
            ),
            ShellDialect::Pwsh => {
                let shell = {
                    let inner = self.inner.lock().await;
                    inner.shell_exe.clone()
                }
                .ok_or("shell executable unknown")?;
                let result_path = self.config.output_dir.join(format!("{task_id}.result"));
                let error_path = self.config.output_dir.join(format!("{task_id}.err"));
                (
                    pwsh_background(
                        command,
                        &shell,
                        &output_path,
                        &error_path,
                        &result_path,
                        &completion,
                        &pid_marker,
                    ),
                    Some((result_path, error_path)),
                )
            }
        };
        self.write_line_job(
            &wrapped,
            ShellJobStart {
                task_id: task_id.clone(),
                end_marker: completion.full(),
                output_path: output_path_text.clone(),
            },
        )
        .await
        .map_err(|error| error.to_string())?;
        let adopted = match adopt_target(
            &self.background,
            AdoptRequest {
                turn_id: context.turn_id.clone(),
                request_id: context.request_id.clone(),
                call_id: context.call_id.clone(),
                task_id: task_id.clone(),
                host_task_id: task_id,
                description,
                title: queued.title.clone(),
                output_path: output_path_text,
                env: self.env_label(),
            },
            self.host.target(),
            on_demand,
            self.host.remote_client(),
        )
        .await
        {
            Ok(adopted) => adopted,
            Err(refusal) => {
                return self
                    .adopt_refusal_result(refusal, on_demand)
                    .map(|result| ran(result, command, None));
            }
        };
        let started = adopted.task_id;
        let recorded_output = adopted.output_path;
        let env = self.env_label();
        let mut text = match &env {
            Some(env_name) => format!(
                "Background command started.\nTask ID: {started}\nEnv: {env_name}\nOutput: {recorded_output}"
            ),
            None => format!(
                "Background command started.\nTask ID: {started}\nOutput: {recorded_output}"
            ),
        };
        if let Some((_, error_path)) = &pwsh_paths {
            text.push_str(&format!("\nStandard error: {}", error_path.display()));
        }
        let mut result = ToolResult::text(text);
        let mut fields = structured(json!({
            "type": "started",
            "taskId": started,
            "outputPath": recorded_output,
        }));
        if let Some(env_name) = env {
            fields.insert("env".into(), env_name.into());
        }
        result.structured_content = Some(fields);
        Ok(ran(result, command, None))
    }

    async fn write_line_job(&self, line: &str, job: ShellJobStart) -> Result<(), HostError> {
        let inner = self.inner.lock().await;
        let Some(task_id) = inner.shell.clone() else {
            return Err(HostError::failed("Shell is not running"));
        };
        self.host
            .write(ShellWrite {
                task_id,
                data: STANDARD.encode(format!("{line}\n").as_bytes()),
                command: None,
                job: Some(job),
            })
            .await
            .map_err(|error| HostError::failed(format!("Shell write failed: {error}")))
    }
}

pub struct ShellSessionPlugin {
    background: Key<BackgroundExec>,
    facts: Key<crate::permission::file_access::FileAccessFacts>,
    grants: Option<Key<crate::permission::session_grants::SessionGrants>>,
    permission: Option<Key<crate::permission::Permission>>,
    environments: Option<Key<SessionEnvironments>>,
    session: Key<ShellSession>,
    host: Key<HostPlatform>,
    session_config: Key<SessionScope>,
    branch_lifecycle: Key<dim_agent_runtime::BranchLifecycle>,
    config: Option<ShellSessionConfig>,
}

impl ShellSessionPlugin {
    pub fn new(names: &Names<'_>, config: ShellSessionConfig) -> rutis::Result<Self> {
        Ok(Self {
            config: Some(config),
            ..Self::session(names)?
        })
    }

    pub fn session(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            background: names.key()?,
            facts: names.key()?,
            grants: names
                .registered::<crate::permission::session_grants::SessionGrants>()
                .then(|| names.key::<crate::permission::session_grants::SessionGrants>())
                .transpose()?,
            permission: names
                .registered::<crate::permission::Permission>()
                .then(|| names.key::<crate::permission::Permission>())
                .transpose()?,
            environments: names
                .registered::<SessionEnvironments>()
                .then(|| names.key::<SessionEnvironments>())
                .transpose()?,
            session: names.key()?,
            host: names.key()?,
            session_config: names.key()?,
            branch_lifecycle: names.key()?,
            config: None,
        })
    }
}

impl DynPlugin for ShellSessionPlugin {
    fn name(&self) -> &str {
        "ShellSession"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.background.erase(),
            self.host.erase(),
            self.session_config.erase(),
            self.branch_lifecycle.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let host = ctx.require_at(&self.host)?;
            let background = ctx.require_at(&self.background)?;
            let config = Arc::new(
                ctx.require_at(&self.session_config)?
                    .describe()
                    .map_err(|error| {
                        rutis::Error::msg(format!("Session description unavailable: {error}"))
                    })?
                    .config,
            );
            let branch_lifecycle = ctx.require_at(&self.branch_lifecycle)?;
            let identity = branch_lifecycle.identity();
            let session_id = identity.session_id.clone();
            let owner = ctx.get::<SessionFiles>();
            let home = host
                .info()
                .await
                .map_err(|error| rutis::Error::msg(error.to_string()))?
                .home;
            let mut session = ShellSession::with_backend(
                self.config.clone().unwrap_or_else(|| ShellSessionConfig {
                    cwd: PathBuf::from(&config.cwd),
                    member: config.collaboration_role
                        == dim_agent_runtime::CollaborationRole::Member,
                    output_dir: Path::new(&home)
                        .join(".dim/exec")
                        .join(&identity.session_id)
                        .join(&identity.branch_id),
                }),
                ShellBackend::Local(host),
                owner,
                identity.session_id,
                identity.branch_id,
                background,
            );
            session.facts = Some((ctx.clone(), self.facts.clone()));
            session.grants = self.grants.clone().map(|key| (ctx.clone(), key));
            session.permission = self.permission.clone().map(|key| (ctx.clone(), key));
            session.env_routing = Some((
                ctx.clone(),
                self.environments.clone(),
                Arc::new(crate::environment::resolve_session_environments(
                    ctx,
                    &session_id,
                    &config,
                )?),
            ));
            let session = Arc::new(session);
            session.bind();
            let service = session.clone();
            ctx.effect(move || async move {
                service.close_session().await;
                Ok(())
            })?;
            ctx.provide_at(
                rutis::host::Key::<ShellSession>::of()
                    .instance(rutis::host::CtxHost::instance(ctx)),
                session.clone(),
            )?;
            ctx.provide_at(self.session.clone(), session)?;
            Ok(Effect::Done)
        })
    }
}

fn init_complete(tail: &str, start: &str, end: &str) -> bool {
    tail.find(start)
        .is_some_and(|at| tail[at + start.len()..].contains(end))
}

fn ran(mut result: ToolResult, command: &str, exit_code: Option<i32>) -> ToolResult {
    result.effects = Some(vec![ToolEffect::CommandRun {
        command: command.to_owned(),
        exit_code,
        signal: None,
    }]);
    result
}

fn describe(command: &str) -> String {
    command
        .lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(DESCRIPTION_CHARS)
        .collect()
}

fn structured(value: serde_json::Value) -> JsonObject {
    value.as_object().cloned().unwrap_or_default()
}

fn push_output(text: &mut String, output: &str) {
    if output.is_empty() {
        return;
    }
    text.push_str(output);
    if !output.ends_with('\n') {
        text.push('\n');
    }
}

fn cancelled_fn(token: &CancellationToken) -> crate::host::CancelledFn {
    let token = token.clone();
    std::sync::Arc::new(move || {
        let token = token.clone();
        Box::pin(async move {
            token.cancelled().await;
            Ok(())
        })
    })
}

fn never_cancelled() -> crate::host::CancelledFn {
    let never = CancellationToken::new();
    std::sync::Arc::new(move || {
        let never = never.clone();
        Box::pin(async move {
            never.cancelled().await;
            Ok(())
        })
    })
}

fn exit_line(code: &str) -> String {
    match code {
        "failed" => "[Command failed]".to_owned(),
        "cancelled" => "[Command cancelled]".to_owned(),
        "unknown" => "[Command finished with unknown exit code]".to_owned(),
        code => format!("[Command finished with exit code {code}]"),
    }
}

fn ended_text(data: &ExecEndedData) -> String {
    match &data.result.content {
        ToolContent::Text(text) => text.clone(),
        ToolContent::Blocks(blocks) => blocks
            .iter()
            .filter_map(dim_agent_types::ToolContentBlock::text)
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn occupancy_error(task_id: &str, error: WaitError) -> String {
    match error {
        WaitError::Unknown => {
            format!("task {task_id} still occupies the shell but has no task facts")
        }
        WaitError::Closed => "shell session closed while waiting for the shell".to_owned(),
        WaitError::Timeout => format!("task {task_id} still occupies the shell"),
        WaitError::Read(error) => error.to_string(),
    }
}

fn shell_exit_note(signal: Option<&str>, exit_code: Option<i32>) -> String {
    match (signal, exit_code) {
        (Some(signal), _) => format!("[shell killed by signal: {signal}]"),
        (_, Some(code)) => format!("[shell exited: code {code}]"),
        _ => "[shell exited]".to_owned(),
    }
}

struct MarkerPair {
    first: String,
    second: String,
}

impl MarkerPair {
    fn first(&self) -> &str {
        &self.first
    }
    fn second(&self) -> &str {
        &self.second
    }
    fn full(&self) -> String {
        format!("{}{}", self.first, self.second)
    }
}

fn marker_pair() -> (MarkerPair, MarkerPair) {
    let id = uuid::Uuid::new_v4().to_string().replace('-', "");
    let start = MarkerPair {
        first: format!("__DIM_START_{}_", &id[..8]),
        second: format!("{}__", &id[8..16]),
    };
    let end = MarkerPair {
        first: format!("__DIM_END_{}_", &id[16..24]),
        second: format!("{}__", &id[24..32]),
    };
    (start, end)
}

fn posix_escape(command: &str) -> String {
    let mut out = String::new();
    for ch in command.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("'\\''"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

fn posix_command(command: &str, start: &MarkerPair, end: &MarkerPair) -> String {
    format!(
        "printf '%s%s' '{}' '{}'; eval $'{}'; printf '%s%s%d\\n' '{}' '{}' \"$?\"",
        start.first(),
        start.second(),
        posix_escape(command),
        end.first(),
        end.second(),
    )
}

fn posix_background(
    command: &str,
    output_path: &Path,
    completion: &MarkerPair,
    pid: &MarkerPair,
) -> String {
    let task_id = output_path
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    format!(
        "{{ {{ eval $'{}'; }} > '{}' 2>&1; printf '%s%s%d\\n' '{}' '{}' \"$?\"; }} & disown\nprintf '%s%s%d %s\\n' '{}' '{}' \"$!\" '{}'",
        posix_escape(command),
        output_path.display(),
        completion.first(),
        completion.second(),
        pid.first(),
        pid.second(),
        task_id,
    )
}

fn pwsh_command(command: &str, start: &MarkerPair, end: &MarkerPair) -> String {
    let encoded = base64_encode(command);
    format!(
        "$__dim_before = $LASTEXITCODE; Write-Output ('{}' + '{}'); Invoke-Expression ([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String(\"{encoded}\"))); $__dim_ok = $?; $__dim_code = $LASTEXITCODE; $__dim_exit = $(if ($__dim_code -ne $__dim_before) {{ $__dim_code }} elseif (-not $__dim_ok) {{ 'failed' }} else {{ 0 }}); Write-Output ('{}' + '{}' + $__dim_exit)",
        start.first(),
        start.second(),
        end.first(),
        end.second(),
    )
}

fn pwsh_background(
    command: &str,
    shell: &Path,
    output_path: &Path,
    error_path: &Path,
    result_path: &Path,
    completion: &MarkerPair,
    pid: &MarkerPair,
) -> String {
    let task_id = output_path
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let encoded = base64_encode(command);
    let mut out = String::new();
    out.push_str("$__dim_p = Start-Process -FilePath '");
    out.push_str(&shell.to_string_lossy());
    out.push_str("' -WorkingDirectory (Get-Location -PSProvider FileSystem).Path -ArgumentList '-NoProfile','-Command','");
    out.push_str(
        "$__dim_before = $LASTEXITCODE; Invoke-Expression ([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String(\"",
    );
    out.push_str(&encoded);
    out.push_str("\"))); $__dim_ok = $?; $__dim_code = $LASTEXITCODE; $__dim_exit = $(if ($__dim_code -ne $__dim_before) { $__dim_code } elseif (-not $__dim_ok) { 'failed' } else { 0 }); Add-Content ''",
    );
    out.push_str(&result_path.to_string_lossy());
    out.push_str("'' (''");
    out.push_str(completion.first());
    out.push_str("'' + ''");
    out.push_str(completion.second());
    out.push_str("'' + $__dim_exit)'");
    out.push_str(" -RedirectStandardOutput '");
    out.push_str(&output_path.to_string_lossy());
    out.push_str("' -RedirectStandardError '");
    out.push_str(&error_path.to_string_lossy());
    out.push_str("' -PassThru\nWrite-Output ('");
    out.push_str(pid.first());
    out.push_str("' + '");
    out.push_str(pid.second());
    out.push_str("' + $__dim_p.Id + ' ' + '");
    out.push_str(task_id);
    out.push_str("')");
    out
}

fn live_cwd_within_boundary(
    live_cwd: &Path,
    confine: crate::host_platform::SpawnConfine,
    boundary: Option<crate::host_platform::EffectiveShellBoundary>,
    roots: &[PathBuf],
    grants: &[crate::host_platform::SandboxGrant],
) -> bool {
    if confine != crate::host_platform::SpawnConfine::Settings
        || matches!(
            boundary,
            Some(
                crate::host_platform::EffectiveShellBoundary::Unconfined
                    | crate::host_platform::EffectiveShellBoundary::Open
            )
        )
    {
        return live_cwd.is_dir();
    }
    let canonical = std::fs::canonicalize(live_cwd).unwrap_or_else(|_| live_cwd.to_path_buf());
    let in_roots = roots.iter().any(|root| {
        let root_canonical = std::fs::canonicalize(root).unwrap_or_else(|_| root.clone());
        canonical.starts_with(&root_canonical)
    });
    if matches!(
        boundary,
        Some(crate::host_platform::EffectiveShellBoundary::StrictWorkspace { .. })
    ) {
        return in_roots;
    }
    let in_dir_grants = grants.iter().any(|grant| {
        grant.kind == dim_agent_types::grant::GrantKind::Dir && {
            let grant_path = PathBuf::from(&grant.path);
            let grant_canonical = std::fs::canonicalize(&grant_path).unwrap_or(grant_path);
            canonical.starts_with(&grant_canonical)
        }
    });
    in_roots || in_dir_grants
}

fn base64_encode(data: &str) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(data.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::init_complete;

    #[test]
    fn an_init_copy_completes_only_after_its_own_start_marker() {
        let start = "__DIM_START_aaaaaaaa_bbbbbbbb__";
        let end = "__DIM_END_cccccccc_dddddddd__";
        assert!(init_complete(
            &format!("noise\n{start}\ninit output\n{end}\n"),
            start,
            end
        ));
        assert!(!init_complete(&format!("{end}\n{start}\n"), start, end));
        assert!(!init_complete(&format!("echo {end}\n"), start, end));
        assert!(!init_complete(&format!("{start}\n"), start, end));
    }
}
