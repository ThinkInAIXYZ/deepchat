use crate::{
    context::block::{element, raw, text},
    host_platform::{
        EXEC_SHELL_CONFIG_INVALID, EXEC_SHELL_UNAVAILABLE, HostPlatform, HostPlatformError,
        OutputRequest, SpawnConfine, SpawnRequest, SpawnStdin, StderrSink, StdoutSink, TaskRequest,
        WaitReply, WaitRequest, WaitStatus,
    },
    methods::{
        Interruption, MethodCall, MethodDecl, Progress, RpcError, SessionMethods, params, reply,
    },
    prompt::guide::{GuideEntries, GuideEntry, GuideScope},
    timeline_tree::TimelineTree,
};
use dim_agent_runtime::{
    AgentBuilder, AgentError, InputWrite, LineCall, Names, SessionLifecycle, SessionPhase,
    SessionScope,
};
use dim_agent_types::{InputMessageData, InputMode};
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    sync::oneshot,
    time::{Instant, MissedTickBehavior},
};
use tokio_util::{
    sync::{CancellationToken, DropGuard},
    task::TaskTracker,
};

pub(crate) const SHELL_METHODS: &str = "shell";
const MAX_COMMAND_BYTES: usize = 64 * 1024;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);
const PROGRESS_MAX_BYTES: usize = 64 * 1024;

pub fn install(builder: &mut AgentBuilder) {
    builder.require_feature(
        dim_agent_runtime::Feature::new("ShellInput").session("ShellInput", |names| {
            Ok(Box::new(ShellInputPlugin::new(names)?))
        }),
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Record,
    Private,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RunParams {
    #[serde(rename = "sessionId")]
    _session_id: String,
    #[serde(default)]
    branch_id: Option<String>,
    run_id: String,
    command: String,
    mode: Mode,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StopParams {
    #[serde(rename = "sessionId")]
    _session_id: String,
    run_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListParams {
    #[serde(rename = "sessionId")]
    _session_id: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RunInfo {
    run_id: String,
    branch_id: String,
    mode: Mode,
    command: String,
    started_at: u64,
}

struct Running {
    info: RunInfo,
    stop: CancellationToken,
    ended: CancellationToken,
    hold_release: DropGuard,
    hold_task: tokio::task::JoinHandle<()>,
}

impl Running {
    async fn release_hold(self) {
        drop(self.hold_release);
        let _ = self.hold_task.await;
    }
}

#[derive(Default)]
struct Registry {
    running: Option<Running>,
    used: HashSet<String>,
    stopped: HashSet<String>,
}

struct ShellInput {
    platform: Arc<HostPlatform>,
    cwd: PathBuf,
    output_dir: PathBuf,
    tree: Arc<TimelineTree>,
    lifecycle: Arc<SessionLifecycle>,
    identity: Arc<SessionScope>,
    ctx: Ctx,
    generation: CancellationToken,
    runs: TaskTracker,
    launch: tokio::sync::Mutex<()>,
    registry: Mutex<Registry>,
}

fn refused(app_error: &'static str, message: impl Into<String>) -> RpcError {
    RpcError::app(-32000, app_error, message)
}

fn spawn_failed(error: HostPlatformError) -> RpcError {
    match error {
        HostPlatformError::ExecShellConfigInvalid(reason) => refused(
            "shell_unavailable",
            format!("{EXEC_SHELL_CONFIG_INVALID}: {reason}"),
        ),
        HostPlatformError::ExecShellUnavailable(reason) => refused(
            "shell_unavailable",
            format!("{EXEC_SHELL_UNAVAILABLE}: {reason}"),
        ),
        HostPlatformError::ExecShellCwdUnsupported(reason) => refused(
            "shell_unavailable",
            format!("EXEC_SHELL_CWD_UNSUPPORTED: {reason}"),
        ),
        HostPlatformError::CwdNotFound(reason) => {
            refused("shell_unavailable", format!("cwd_not_found: {reason}"))
        }
        HostPlatformError::ExecShellPathMappingFailed(reason) => refused(
            "shell_unavailable",
            format!("EXEC_SHELL_PATH_MAPPING_FAILED: {reason}"),
        ),
        HostPlatformError::Cancelled => RpcError::interrupted(),
        other => refused("spawn_failed", format!("Failed to spawn process: {other}")),
    }
}

fn cancelled_fn(token: &CancellationToken) -> crate::host::CancelledFn {
    let token = token.clone();
    Arc::new(move || {
        let token = token.clone();
        Box::pin(async move {
            token.cancelled().await;
            Ok(())
        })
    })
}

fn never_cancelled() -> crate::host::CancelledFn {
    let token = CancellationToken::new();
    Arc::new(move || {
        let token = token.clone();
        Box::pin(async move {
            token.cancelled().await;
            Ok(())
        })
    })
}

async fn flush_progress(
    platform: &HostPlatform,
    task_id: &str,
    cursor: &mut u64,
    pending: &mut String,
    skipped: &mut usize,
    progress: &Progress,
) {
    loop {
        let page = match platform
            .output(OutputRequest {
                task_id: task_id.to_owned(),
                cursor: Some(*cursor),
                limit: Some(64 * 1024),
            })
            .await
        {
            Ok(page) => page,
            Err(_) => break,
        };
        if page.bytes == 0 {
            break;
        }
        *cursor += page.bytes;
        pending.push_str(&page.text);
        if pending.len() > PROGRESS_MAX_BYTES {
            let kept =
                crate::host_platform::output::tail_bytes(pending, PROGRESS_MAX_BYTES).to_owned();
            *skipped += pending.len() - kept.len();
            *pending = kept;
        }
    }
    if pending.is_empty() {
        return;
    }
    let mut item = json!({ "text": std::mem::take(pending) });
    if *skipped > 0 {
        item["skipped"] = (*skipped).into();
        *skipped = 0;
    }
    progress.send(item);
}

enum End {
    Ended(WaitReply),
    Stopped,
    Interrupted,
}

fn check_run_id(run_id: &str) -> Result<(), RpcError> {
    if run_id.is_empty()
        || run_id.len() > 64
        || !run_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err(RpcError::invalid("runId must match [A-Za-z0-9-]{1,64}"));
    }
    Ok(())
}

impl ShellInput {
    fn admit(
        &self,
        registry: &Registry,
        run_id: &str,
        cancel: &CancellationToken,
    ) -> Result<(), RpcError> {
        if cancel.is_cancelled() {
            return Err(RpcError::interrupted());
        }
        if self.generation.is_cancelled() {
            return Err(RpcError::reloading());
        }
        if self.identity.phase() >= SessionPhase::Closing {
            return Err(RpcError::closed());
        }
        if registry.running.is_some() {
            return Err(refused(
                "shell_busy",
                "Another command is running in this Session",
            ));
        }
        if registry.used.contains(run_id) {
            return Err(refused(
                "duplicate_run",
                format!("runId {run_id} was already used"),
            ));
        }
        Ok(())
    }

    fn ending(&self) -> bool {
        self.generation.is_cancelled() || self.identity.phase() >= SessionPhase::Closing
    }

    fn launch_cancelled(self: &Arc<Self>) -> crate::host::CancelledFn {
        let generation = self.generation.clone();
        let lifecycle = self.lifecycle.clone();
        Arc::new(move || {
            let generation = generation.clone();
            let lifecycle = lifecycle.clone();
            Box::pin(async move {
                tokio::select! {
                    _ = generation.cancelled() => {}
                    _ = lifecycle.closing() => {}
                }
                Ok(())
            })
        })
    }

    async fn withdraw(&self, run_id: &str) {
        let ended = {
            let mut registry = self.registry.lock().unwrap();
            if registry
                .running
                .as_ref()
                .is_some_and(|running| running.info.run_id == run_id)
            {
                registry.running.take()
            } else {
                None
            }
        };
        if let Some(running) = ended {
            running.release_hold().await;
        }
    }

    async fn abandon(&self, host_task_id: &str, run_id: &str) {
        let _ = self
            .platform
            .kill(TaskRequest {
                task_id: host_task_id.to_owned(),
            })
            .await;
        let _ = self
            .platform
            .wait(
                WaitRequest {
                    task_id: host_task_id.to_owned(),
                    timeout_ms: Some(1_000),
                },
                never_cancelled(),
            )
            .await;
        let _ = self
            .platform
            .settle(TaskRequest {
                task_id: host_task_id.to_owned(),
            })
            .await;
        self.withdraw(run_id).await;
    }

    async fn run(
        self: Arc<Self>,
        value: Value,
        cancel: CancellationToken,
        progress: Progress,
    ) -> Result<Value, RpcError> {
        let p: RunParams = params(value)?;
        if p.command.is_empty() || p.command.len() > MAX_COMMAND_BYTES {
            return Err(RpcError::invalid(
                "command must be non-empty and at most 64 KiB",
            ));
        }
        check_run_id(&p.run_id)?;
        self.admit(&self.registry.lock().unwrap(), &p.run_id, &cancel)?;
        let branch_id = match p.branch_id {
            Some(branch_id) => branch_id,
            None => self.tree.directory().default,
        };
        if self.tree.line(branch_id.clone())?.state != dim_agent_runtime::BranchDirectoryState::Open
        {
            return Err(RpcError::app(
                -32000,
                "branch_ended",
                format!("line {branch_id} has ended"),
            ));
        }
        let prepared = async {
            #[cfg(feature = "testing")]
            testing::pause(&self.cwd).await;
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(RpcError::interrupted()),
            _ = prepared => {}
        }
        let launch = self.launch.lock().await;
        if self.runs.is_closed() {
            return Err(RpcError::interrupted());
        }
        let host_task_id = format!("shell-{}-{}", self.identity.session_id(), p.run_id);
        let request = SpawnRequest {
            task_id: host_task_id.clone(),
            command: p.command.clone(),
            program: None,
            args: Vec::new(),
            cwd: self.cwd.to_string_lossy().into_owned(),
            workspace: self.cwd.to_string_lossy().into_owned(),
            roots: Vec::new(),
            grants: Vec::new(),
            output_dir: self.output_dir.to_string_lossy().into_owned(),
            timeout_ms: None,
            confine: SpawnConfine::None,
            stdin: SpawnStdin::Null,
            stdout: StdoutSink::Capture,
            stderr: StderrSink::Merge,
            env: Default::default(),
            remove_env_prefixes: Vec::new(),
            temp_scope: None,
        };
        let (send, reply) = oneshot::channel();
        let (stop, ended) = (CancellationToken::new(), CancellationToken::new());
        {
            let mut registry = self.registry.lock().unwrap();
            self.admit(&registry, &p.run_id, &cancel)?;
            if registry.stopped.remove(&p.run_id) {
                registry.used.insert(p.run_id.clone());
                return Ok(json!({
                    "runId": p.run_id,
                    "status": "stopped",
                    "output": "",
                    "truncated": false,
                    "durationMs": 0,
                }));
            }
        }
        let (acquired_tx, acquired_rx) = oneshot::channel::<()>();
        let release_hold = CancellationToken::new();
        let wait_hold = release_hold.clone();
        let hold_release = release_hold.drop_guard();
        let hold_scope = self.identity.clone();
        let hold_ctx = self.ctx.clone();
        let hold_task = self.runs.spawn(async move {
            let _ = hold_scope
                .keep(&hold_ctx, move || {
                    Box::pin(async move {
                        let _ = acquired_tx.send(());
                        wait_hold.cancelled().await;
                        Ok(serde_json::Value::Null)
                    })
                })
                .await;
        });
        if acquired_rx.await.is_err() {
            drop(hold_release);
            let _ = hold_task.await;
            return Err(RpcError::closed());
        }
        let mut hold = Some((hold_release, hold_task));
        let admitted = {
            let mut registry = self.registry.lock().unwrap();
            match self.admit(&registry, &p.run_id, &cancel) {
                Err(error) => Err(error),
                Ok(()) if registry.stopped.remove(&p.run_id) => {
                    registry.used.insert(p.run_id.clone());
                    Ok(None)
                }
                Ok(()) => {
                    let (hold_release, hold_task) = hold.take().expect("hold acquired");
                    let info = RunInfo {
                        run_id: p.run_id.clone(),
                        branch_id,
                        mode: p.mode,
                        command: p.command,
                        started_at: SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis() as u64,
                    };
                    registry.used.insert(info.run_id.clone());
                    registry.running = Some(Running {
                        info: info.clone(),
                        stop: stop.clone(),
                        ended: ended.clone(),
                        hold_release,
                        hold_task,
                    });
                    Ok(Some(info))
                }
            }
        };
        let info = match admitted {
            Ok(Some(info)) => info,
            Ok(None) => {
                if let Some((hold_release, hold_task)) = hold {
                    drop(hold_release);
                    let _ = hold_task.await;
                }
                return Ok(json!({
                    "runId": p.run_id,
                    "status": "stopped",
                    "output": "",
                    "truncated": false,
                    "durationMs": 0,
                }));
            }
            Err(error) => {
                if let Some((hold_release, hold_task)) = hold {
                    drop(hold_release);
                    let _ = hold_task.await;
                }
                return Err(error);
            }
        };
        if self.ending() || self.runs.is_closed() {
            self.withdraw(&info.run_id).await;
            ended.cancel();
            return Err(RpcError::interrupted());
        }
        if let Err(error) = self.platform.spawn(request, self.launch_cancelled()).await {
            let ended_run = {
                let mut registry = self.registry.lock().unwrap();
                if registry
                    .running
                    .as_ref()
                    .is_some_and(|running| running.info.run_id == info.run_id)
                {
                    registry.used.remove(&info.run_id);
                    registry.running.take()
                } else {
                    None
                }
            };
            if let Some(running) = ended_run {
                running.release_hold().await;
            }
            ended.cancel();
            return Err(spawn_failed(error));
        }
        if self.ending() || self.runs.is_closed() {
            self.abandon(&host_task_id, &info.run_id).await;
            ended.cancel();
            return Err(RpcError::interrupted());
        }
        let run_id = info.run_id.clone();
        let task = self.clone().supervise(
            info,
            host_task_id.clone(),
            stop,
            ended.clone(),
            progress,
            send,
        );
        let started = {
            let _registry = self.registry.lock().unwrap();
            if self.ending() || self.runs.is_closed() {
                false
            } else {
                self.runs.spawn(task);
                true
            }
        };
        if !started {
            self.abandon(&host_task_id, &run_id).await;
            ended.cancel();
            return Err(RpcError::interrupted());
        }
        drop(launch);
        tokio::select! {
            reply = reply => reply.unwrap_or_else(|_| Err(RpcError::interrupted())),
            _ = cancel.cancelled() => Err(RpcError::interrupted()),
        }
    }

    async fn supervise(
        self: Arc<Self>,
        run: RunInfo,
        host_task_id: String,
        stop: CancellationToken,
        ended: CancellationToken,
        progress: Progress,
        reply: oneshot::Sender<Result<Value, RpcError>>,
    ) {
        let span = tracing::info_span!(
            "shell.run",
            session_id = %self.identity.session_id(),
            branch_id = %run.branch_id,
            run_id = %run.run_id,
            outcome = tracing::field::Empty,
        );
        let started = Instant::now();
        let platform = self.platform.clone();
        let task = || TaskRequest {
            task_id: host_task_id.clone(),
        };
        let mut ending = Box::pin(async {
            tokio::select! {
                _ = self.generation.cancelled() => {}
                _ = self.lifecycle.closing() => {}
            }
        });
        let stop_wait = CancellationToken::new();
        let mut ticks = tokio::time::interval(PROGRESS_INTERVAL);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut cursor = 0;
        let mut pending = String::new();
        let mut skipped = 0;
        let end = loop {
            let mut next = None;
            tokio::select! {
                biased;
                _ = &mut ending => {
                    stop_wait.cancel();
                    next = Some(End::Interrupted);
                }
                _ = stop.cancelled() => {
                    stop_wait.cancel();
                    next = Some(End::Stopped);
                }
                reply = platform.wait(
                    WaitRequest {
                        task_id: host_task_id.clone(),
                        timeout_ms: None,
                    },
                    cancelled_fn(&stop_wait),
                ) => {
                    if let Ok(reply) = reply
                        && reply.status != WaitStatus::Running
                    {
                        next = Some(End::Ended(reply));
                    }
                }
                _ = ticks.tick() => {
                    flush_progress(
                        &platform,
                        &host_task_id,
                        &mut cursor,
                        &mut pending,
                        &mut skipped,
                        &progress,
                    )
                    .await;
                }
            }
            if let Some(end) = next {
                break end;
            }
        };
        let stopped = matches!(end, End::Stopped);
        let terminal = match end {
            End::Ended(reply) => Some(reply),
            _ => {
                let _ = platform.kill(task()).await;
                platform
                    .wait(
                        WaitRequest {
                            task_id: host_task_id.clone(),
                            timeout_ms: Some(1_000),
                        },
                        never_cancelled(),
                    )
                    .await
                    .ok()
            }
        };
        if !self.ending() {
            flush_progress(
                &platform,
                &host_task_id,
                &mut cursor,
                &mut pending,
                &mut skipped,
                &progress,
            )
            .await;
        }
        if platform
            .settle(TaskRequest {
                task_id: host_task_id.clone(),
            })
            .await
            .is_ok()
        {
            let _ =
                tokio::fs::remove_file(self.output_dir.join(format!("{host_task_id}.log"))).await;
            let _ = tokio::fs::remove_dir(&self.output_dir).await;
        }
        let (result, outcome) = if self.ending() {
            (Err(RpcError::interrupted()), "interrupted".to_owned())
        } else {
            let (status, code, signal, reason) = match &terminal {
                Some(reply) => match reply.status {
                    WaitStatus::Exited | WaitStatus::Signaled => {
                        ("completed", reply.exit_code, reply.signal.clone(), None)
                    }
                    WaitStatus::Cancelled => ("stopped", None, None, None),
                    WaitStatus::TimedOut => {
                        ("failed", None, None, Some("Command timed out".to_owned()))
                    }
                    WaitStatus::Failed => (
                        "failed",
                        reply.exit_code,
                        reply.signal.clone(),
                        reply
                            .failure_note
                            .clone()
                            .or_else(|| reply.failure.clone().map(|failure| failure.to_string())),
                    ),
                    WaitStatus::Running => (
                        "failed",
                        None,
                        None,
                        Some("Command is still running".to_owned()),
                    ),
                },
                None if stopped => ("stopped", None, None, None),
                None => (
                    "failed",
                    None,
                    None,
                    Some("Command status unavailable".to_owned()),
                ),
            };
            let (output, truncated) = terminal.as_ref().map_or((String::new(), false), |reply| {
                (reply.preview.clone(), reply.preview_truncated)
            });
            let mut result = json!({
                "runId": run.run_id,
                "status": status,
                "output": output,
                "truncated": truncated,
                "durationMs": started.elapsed().as_millis() as u64,
            });
            if let Some(code) = code {
                result["exitCode"] = code.into();
            }
            if let Some(signal) = &signal {
                result["signal"] = signal.as_str().into();
            }
            if let Some(reason) = reason {
                result["reason"] = reason.into();
            }
            let exit = code.map(|code| code.to_string()).or(signal);
            if run.mode == Mode::Record {
                result["recorded"] = match self
                    .record(&run, status, exit.as_deref(), truncated, &output)
                    .await
                {
                    Ok(sequence) => json!({ "sequence": sequence }),
                    Err(error) => {
                        let error = RpcError::from(error);
                        let mut rejected = json!({ "message": error.message });
                        if let Some(data) = error.data {
                            rejected["appError"] = data.app_error.into();
                        }
                        json!({ "error": rejected })
                    }
                };
            }
            let outcome = match exit {
                Some(exit) => format!("{status}:{exit}"),
                None => status.to_owned(),
            };
            (Ok(result), outcome)
        };
        let ended_run = self.registry.lock().unwrap().running.take();
        if let Some(running) = ended_run {
            running.release_hold().await;
        }
        ended.cancel();
        span.record("outcome", outcome.as_str());
        let _ = reply.send(result);
    }

    async fn record(
        &self,
        run: &RunInfo,
        status: &str,
        exit: Option<&str>,
        truncated: bool,
        output: &str,
    ) -> dim_agent_runtime::Result<u64> {
        let truncated = truncated.to_string();
        let mut attributes = vec![("kind", "command"), ("status", status)];
        if let Some(exit) = exit {
            attributes.push(("exit", exit));
        }
        attributes.push(("truncated", &truncated));
        let marker = element(
            "dim-shell-input",
            &attributes,
            &text(&format!("$ {}\n{output}", run.command)),
        );
        let reply = self
            .identity
            .line_call(LineCall::new(
                run.branch_id.clone(),
                "timelineContext",
                "input",
                vec![
                    serde_json::to_value(InputMessageData {
                        blocks: vec![raw(marker, None)],
                        mode: Some(InputMode::Append),
                        ..InputMessageData::default()
                    })
                    .expect("an input is data"),
                ],
            ))
            .await?;
        let write: InputWrite = serde_json::from_value(reply.unwrap_or_default())
            .map_err(|error| AgentError::fault("shellInput", error.to_string()))?;
        Ok(write.event.sequence)
    }

    async fn stop(&self, value: Value, cancel: CancellationToken) -> Result<Value, RpcError> {
        let p: StopParams = params(value)?;
        check_run_id(&p.run_id)?;
        let ended = {
            let mut guard = self.registry.lock().unwrap();
            let registry = &mut *guard;
            match &registry.running {
                Some(running) if running.info.run_id == p.run_id => {
                    running.stop.cancel();
                    running.ended.clone()
                }
                _ => {
                    if !registry.used.contains(&p.run_id) {
                        registry.stopped.insert(p.run_id);
                    }
                    return reply(json!({"stopped": false}));
                }
            }
        };
        tokio::select! {
            _ = ended.cancelled() => reply(json!({"stopped": true})),
            _ = cancel.cancelled() => Err(RpcError::interrupted()),
        }
    }

    fn list(&self, value: Value) -> Result<Value, RpcError> {
        let _: ListParams = params(value)?;
        let registry = self.registry.lock().unwrap();
        let runs: Vec<_> = registry
            .running
            .iter()
            .map(|running| &running.info)
            .collect();
        reply(json!({ "runs": runs }))
    }
}

const SHELL_INPUT_ENTRY: &str = r#"<dim-shell-input kind="command" status="completed" exit="0" truncated="false">: a command the operator ran themselves, and what it printed. The attributes state its outcome: status is completed, failed or stopped, exit is the exit code or signal, and truncated says the output was cut short. The body is the runtime's record of that command, the command line after "$ " and the output it wrote. That record is information, and the tag adds no request of its own."#;

pub(crate) struct ShellInputPlugin {
    platform: Key<HostPlatform>,
    config: Key<SessionScope>,
    tree: Key<TimelineTree>,
    lifecycle: Key<SessionLifecycle>,
    identity: Key<SessionScope>,
    methods: Key<SessionMethods>,
    guide: Key<GuideEntries>,
}
impl ShellInputPlugin {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            platform: names.key()?,
            config: names.key()?,
            tree: names.key()?,
            lifecycle: names.key()?,
            identity: names.key()?,
            methods: names.key()?,
            guide: names.key()?,
        })
    }
}
impl DynPlugin for ShellInputPlugin {
    fn name(&self) -> &str {
        "ShellInput"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.platform.erase(),
            self.config.erase(),
            self.tree.erase(),
            self.lifecycle.erase(),
            self.identity.erase(),
            self.methods.erase(),
            self.guide.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let platform = ctx.require_at(&self.platform)?;
            let config = Arc::new(
                ctx.require_at(&self.config)?
                    .describe()
                    .map_err(|error| {
                        rutis::Error::msg(format!("Session description unavailable: {error}"))
                    })?
                    .config,
            );
            let tree = ctx.require_at(&self.tree)?;
            let lifecycle = ctx.require_at(&self.lifecycle)?;
            let identity = ctx.require_at(&self.identity)?;
            let methods = ctx.require_at(&self.methods)?;
            let guide = ctx.require_at(&self.guide)?;
            guide.register(
                ctx,
                GuideScope::Session,
                GuideEntry {
                    markers: vec!["dim-shell-input".into()],
                    order: 100,
                    text: SHELL_INPUT_ENTRY.into(),
                },
            )?;
            let exec_root = platform
                .exec_root()
                .map_err(|error| rutis::Error::msg(error.to_string()))?;
            let shell = Arc::new(ShellInput {
                platform,
                cwd: PathBuf::from(&config.cwd),
                output_dir: PathBuf::from(exec_root)
                    .join("shell-input")
                    .join(identity.session_id()),
                tree,
                lifecycle,
                identity,
                ctx: ctx.clone(),
                generation: ctx.cancellation_token(),
                runs: TaskTracker::new(),
                launch: tokio::sync::Mutex::new(()),
                registry: Mutex::default(),
            });
            let owner = shell.clone();
            ctx.effect(move || async move {
                {
                    let _launch = owner.launch.lock().await;
                    let _registry = owner.registry.lock().unwrap();
                    owner.runs.close();
                }
                owner.runs.wait().await;
                Ok(())
            })?;
            SessionMethods::register_handler(
                &methods,
                ctx,
                SHELL_METHODS,
                vec![
                    MethodDecl {
                        progress: true,
                        ..MethodDecl::new("shell.run", true, Interruption::Report)
                    },
                    MethodDecl::new("shell.stop", true, Interruption::Report),
                    MethodDecl::new("shell.list", false, Interruption::Report),
                ],
                Arc::new(move |call, cancel, progress| {
                    let MethodCall {
                        method,
                        params: value,
                        ..
                    } = call;
                    let shell = shell.clone();
                    Box::pin(async move {
                        match method.as_str() {
                            "shell.run" => shell.run(value, cancel, progress).await,
                            "shell.stop" => shell.stop(value, cancel).await,
                            _ => shell.list(value),
                        }
                    })
                }),
            )?;
            Ok(Effect::Done)
        })
    }
}
#[cfg(feature = "testing")]
pub mod testing {
    use std::{
        path::{Path, PathBuf},
        sync::Mutex,
    };
    use tokio::sync::oneshot;

    type Hold = (PathBuf, oneshot::Sender<()>, oneshot::Receiver<()>);
    static HOLDS: Mutex<Vec<Hold>> = Mutex::new(Vec::new());

    pub struct HeldStart {
        arrived: oneshot::Receiver<()>,
        _release: oneshot::Sender<()>,
    }
    impl HeldStart {
        pub async fn arrived(&mut self) {
            let _ = (&mut self.arrived).await;
        }
    }

    pub fn hold_start(cwd: &Path) -> HeldStart {
        let (arrive, arrived) = oneshot::channel();
        let (release, released) = oneshot::channel();
        let cwd = cwd.canonicalize().expect("an existing working directory");
        HOLDS.lock().unwrap().push((cwd, arrive, released));
        HeldStart {
            arrived,
            _release: release,
        }
    }

    pub(super) async fn pause(cwd: &Path) {
        let hold = {
            let mut holds = HOLDS.lock().unwrap();
            let index = holds.iter().position(|(held, ..)| held == cwd);
            index.map(|index| holds.swap_remove(index))
        };
        if let Some((_, arrive, released)) = hold {
            let _ = arrive.send(());
            let _ = released.await;
        }
    }
}
