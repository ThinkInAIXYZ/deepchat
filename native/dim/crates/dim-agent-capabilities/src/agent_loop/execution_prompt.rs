use crate::host_platform::execution_settings::{ExecutionSettings, SOURCE, Switches};
use crate::{
    agent_loop::branch_input::{append_own, append_own_dispatched},
    host::{ToolConcurrency, ToolExecutionContext, cancelled_on},
    host_platform::{HostPlatform, LaunchBoundary, Os, RefusalKind},
    permission::Permission,
    settings::{SettingsChanged, settings_changes},
    tool_registry::{ToolContribution, ToolHandler, ToolRegistry},
};
use dim_agent_runtime::{
    BRANCH_GROUP, BranchLifecycle, BranchOpening, BranchPhase, Dispatcher, Names, OpeningKind,
    PartRegistry, PartScope, Timeline,
};
use dim_agent_types::*;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use rutis::{Ctx, Error};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

pub const SNAPSHOT_SOURCE: &str = "dim/settings/execution";
const RETRY: std::time::Duration = std::time::Duration::from_secs(1);
const TOOL: &str = "settings";
pub const SESSION_PART: &str = "SettingsTool";
pub const BRANCH_PART: &str = "SettingsSnapshotBranch";

pub fn register_parts(ctx: &Ctx, parts: &Arc<PartRegistry>) -> Result<(), Error> {
    parts.register(ctx, PartScope::Session, SESSION_PART, |mount| {
        Ok(Some(Box::new(SettingsTool::new(mount.names)?)))
    })?;
    parts.register(ctx, PartScope::Branch, BRANCH_PART, |mount| {
        Ok(Some(Box::new(SettingsSnapshotBranch::new(mount.names)?)))
    })
}

const EARLIER_PROCESSES: &str = "A persistent shell or background command that started earlier can keep the boundary it started with.";

async fn boundary(
    platform: Option<&HostPlatform>,
    settings: &Switches,
    preset: PermissionPreset,
    cancel: Option<CancellationToken>,
) -> LaunchBoundary {
    match platform {
        Some(platform)
            if platform.has_strict_boundary() || preset != PermissionPreset::FullAccess =>
        {
            platform.launch_boundary(settings, cancel).await
        }
        None if settings.sandbox && preset != PermissionPreset::FullAccess => {
            LaunchBoundary::Workspace
        }
        _ => LaunchBoundary::Open,
    }
}

pub fn describe_local_boundary(
    settings: &Switches,
    boundary: LaunchBoundary,
    preset: PermissionPreset,
    platform: Option<&HostPlatform>,
) -> String {
    let os = platform.map_or(Os::CURRENT, HostPlatform::os);
    body(settings, boundary, preset, os)
}

fn body(settings: &Switches, boundary: LaunchBoundary, preset: PermissionPreset, os: Os) -> String {
    let (writable, readable, network, temp_lifetime) = match boundary {
        LaunchBoundary::Open => {
            return format!(
                "{}New local commands run without a sandbox, with the host user's access. {EARLIER_PROCESSES}",
                admission(preset)
            );
        }
        LaunchBoundary::Refused {
            kind: RefusalKind::BackendUnavailable,
            reason,
        } => {
            let reason = reason.trim_end_matches('.');
            return format!(
                "{}New local commands are refused: {reason}. {EARLIER_PROCESSES}",
                admission(preset)
            );
        }
        LaunchBoundary::Refused {
            kind: RefusalKind::BackendFailed,
            reason,
        } => {
            return format!(
                "{}New local commands are refused: the host sandbox failed its readiness check ({reason}). {EARLIER_PROCESSES}",
                admission(preset)
            );
        }
        LaunchBoundary::Workspace => (
            if os == Os::Windows {
                "the workspace, its active worktrees, %TEMP% and granted paths"
            } else {
                "the workspace, its active worktrees, /tmp, $TMPDIR and granted paths"
            },
            "everything except credential stores such as ~/.ssh and ~/.config/gh, unless granted",
            if settings.network {
                "on; the sandbox does not restrict it"
            } else {
                "off by user setting; retrying does not help"
            },
            if os == Os::Linux {
                "/tmp is private to each command or persistent shell and deleted when it ends; $TMPDIR is private to this session, shared across commands and persistent shells, and deleted when the session ends."
            } else if os == Os::Windows {
                "%TEMP% is private to this session, shared across commands and persistent shells, and deleted when the session ends."
            } else {
                "/tmp is shared with the host; $TMPDIR is private to this session, shared across commands and persistent shells, and deleted when the session ends."
            },
        ),
        LaunchBoundary::WriteOnlyWorkspace => (
            "the workspace, its active worktrees, %TEMP% and granted write paths",
            "everything the host user can read; this legacy Windows write-only sandbox does not mask credential stores or restrict reads",
            "on; kernel network-off isolation requires Windows 11 container isolation and is unsupported on this legacy Windows sandbox",
            "%TEMP% is private to this session for writes, shared across commands and persistent shells, and deleted when the session ends.",
        ),
        LaunchBoundary::StrictWorkspace => (
            if os == Os::Windows {
                "the workspace, its active worktrees and %TEMP%; path grants do not apply to commands"
            } else {
                "the workspace, its active worktrees and $TMPDIR; path grants do not apply to commands"
            },
            "only those paths and system directories",
            if settings.network {
                "on; the sandbox does not restrict it"
            } else {
                "off by user setting; retrying does not help"
            },
            if os == Os::Windows {
                "%TEMP% is private to this session, shared across commands and persistent shells, and deleted when the session ends."
            } else {
                "$TMPDIR is private to this session, shared across commands and persistent shells, and deleted when the session ends."
            },
        ),
    };
    format!(
        "{}New local commands run in a sandbox. Writable: {writable}. Readable: {readable}. Network: {network}. {temp_lifetime} {EARLIER_PROCESSES}",
        admission(preset)
    )
}

fn admission(preset: PermissionPreset) -> &'static str {
    if preset == PermissionPreset::ReadOnly {
        "The read-only permission mode denies every file-tool write, and denies commands unless the user explicitly allowed the command tool. For an allowed command: "
    } else {
        ""
    }
}

#[cfg(feature = "testing")]
pub fn snapshot_for_test(
    settings: &Switches,
    platform: Option<&HostPlatform>,
    preset: PermissionPreset,
) -> String {
    let os = platform.map_or(Os::CURRENT, HostPlatform::os);
    let boundary = match platform {
        Some(platform)
            if platform.has_strict_boundary() || preset != PermissionPreset::FullAccess =>
        {
            crate::host_platform::launch_boundary(
                platform.sandbox_backend(),
                platform.has_strict_boundary(),
                settings,
            )
        }
        None if settings.sandbox && preset != PermissionPreset::FullAccess => {
            LaunchBoundary::Workspace
        }
        _ => LaunchBoundary::Open,
    };
    format!(
        "<dim-state source=\"{SNAPSHOT_SOURCE}\">{}</dim-state>",
        body(settings, boundary, preset, os)
    )
}

async fn snapshot(
    settings: &Switches,
    platform: Option<&HostPlatform>,
    preset: PermissionPreset,
    cancel: Option<CancellationToken>,
) -> String {
    let os = platform.map_or(Os::CURRENT, HostPlatform::os);
    format!(
        "<dim-state source=\"{SNAPSHOT_SOURCE}\">{}</dim-state>",
        body(
            settings,
            boundary(platform, settings, preset, cancel).await,
            preset,
            os,
        )
    )
}

async fn next_backend_change(rx: Option<&mut tokio::sync::watch::Receiver<u64>>) -> Option<()> {
    match rx {
        Some(rx) => rx.changed().await.ok(),
        None => std::future::pending().await,
    }
}

fn input(text: String) -> InputMessageData {
    InputMessageData {
        blocks: vec![InputBlock::Raw {
            text,
            key: Some(SNAPSHOT_SOURCE.into()),
            retire: false,
        }],
        ..InputMessageData::default()
    }
}

fn settings_view(settings: &Switches) -> Value {
    json!({
        "settings": [
            {
                "name": "execution.sandbox",
                "description": "Run local commands in a sandbox where the permission mode or workspace boundary calls for one; the execution state in context says whether it applies now.",
                "type": "boolean",
                "value": settings.sandbox,
                "writable": false
            },
            {
                "name": "execution.network",
                "description": "Allow network access for sandboxed processes.",
                "type": "boolean",
                "value": settings.network,
                "writable": false
            },
            {
                "name": "execution.env",
                "description": "Host environment variable names explicitly passed through to agent commands and shells.",
                "type": "array",
                "value": settings.env,
                "writable": false
            }
        ]
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    op: String,
    name: Option<String>,
}

struct SettingsHandler {
    host: Arc<ExecutionSettings>,
}
impl SettingsHandler {
    async fn answer(&self, call: &ToolCall, cancel: CancellationToken) -> ToolResult {
        let arguments: Arguments = match serde_json::from_value(Value::Object(call.input.clone())) {
            Ok(arguments) => arguments,
            Err(error) => return ToolResult::error(format!("invalid settings arguments: {error}")),
        };
        let settings = match self.host.read(cancelled_on(&cancel)).await {
            Ok(settings) => settings,
            Err(error) => return ToolResult::error(format!("execution settings: {error}")),
        };
        match arguments.op.as_str() {
            "list" => ToolResult::text(settings_view(&settings).to_string()),
            "get" => {
                let Some(name) = arguments.name else {
                    return ToolResult::error("settings get requires name");
                };
                let view = settings_view(&settings);
                let Some(setting) = view["settings"]
                    .as_array()
                    .and_then(|settings| settings.iter().find(|item| item["name"] == name))
                else {
                    return ToolResult::error(format!("unknown setting {name}; call list"));
                };
                ToolResult::text(setting.to_string())
            }
            other => ToolResult::error(format!("unknown settings op {other}; use list or get")),
        }
    }
}
impl ToolHandler for SettingsHandler {
    fn concurrency(&self, _: &ToolCall) -> ToolConcurrency {
        ToolConcurrency::Concurrent
    }
    fn execute(
        &self,
        call: ToolCall,
        _: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> crate::host::HostFuture<'_, ToolResult> {
        Box::pin(async move { Ok(self.answer(&call, cancel).await) })
    }
}

fn definition() -> ToolDefinition {
    ToolDefinition {
        name: TOOL.into(),
        description: "Read the user's settings. Call op=list first to see each setting's name, meaning, current value, type, and whether it is writable. op=get reads one setting. Never guess a setting name.".into(),
        input_schema: serde_json::from_value(json!({
            "type": "object",
            "properties": {
                "op": {
                    "type": "string",
                    "enum": ["list", "get"],
                    "description": "list: show available settings. get: read one."
                },
                "name": {
                    "type": "string",
                    "description": "A setting name returned by list."
                }
            },
            "required": ["op"],
            "additionalProperties": false
        }))
        .expect("valid settings schema"),
        source: ToolSource::Extension,
        risk: Some("session".into()),
        metadata: None,
        file_changes: None,
    }
}

struct SettingsTool {
    host: Key<ExecutionSettings>,
    tools: Key<ToolRegistry>,
}
impl SettingsTool {
    fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            host: names.key()?,
            tools: names.key()?,
        })
    }
}
impl DynPlugin for SettingsTool {
    fn name(&self) -> &str {
        SESSION_PART
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.host.erase(), self.tools.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let host = ctx.require_at(&self.host)?;
            let tools = ctx.require_at(&self.tools)?;
            ToolRegistry::register_contribution(
                &tools,
                ctx,
                ToolContribution {
                    definition: definition(),
                    handler: Arc::new(SettingsHandler { host }),
                },
            )?;
            Ok(Effect::Done)
        })
    }
}

struct SettingsSnapshotBranch {
    host: Key<ExecutionSettings>,
    platform: Key<HostPlatform>,
    permission: Key<Permission>,
    timeline: Key<Timeline>,
    phase: Key<BranchLifecycle>,
    opening: Key<BranchOpening>,
    dispatcher: Key<Dispatcher>,
}
impl SettingsSnapshotBranch {
    fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            host: names.key()?,
            platform: names.key()?,
            permission: names.key()?,
            timeline: names.key()?,
            phase: names.key()?,
            opening: Key::of().instance(names.instance(BRANCH_GROUP)?),
            dispatcher: names.key()?,
        })
    }
}
impl DynPlugin for SettingsSnapshotBranch {
    fn name(&self) -> &str {
        BRANCH_PART
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.host.erase(),
            self.permission.erase(),
            self.timeline.erase(),
            self.phase.erase(),
            self.opening.erase(),
            self.dispatcher.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let host = ctx.require_at(&self.host)?;
            let platform = ctx.get_at(&self.platform);
            let permission = ctx.require_at(&self.permission)?;
            let mut permission_changes = permission.changes();
            let timeline = ctx.require_at(&self.timeline)?;
            let phase = ctx.require_at(&self.phase)?;
            let opening = ctx.require_at(&self.opening)?;
            let dispatcher = ctx.require_at(&self.dispatcher)?;
            let wake = Arc::new(Notify::new());
            let listener_wake = wake.clone();
            ctx.listen::<SettingsChanged>()
                .name(settings_changes(SOURCE))
                .on(move |_, _| {
                    listener_wake.notify_one();
                    Box::pin(async { Ok(None) })
                })?;

            let lifecycle = ctx.cancellation_token();
            let tasks = TaskTracker::new();
            let shared = Arc::new(std::sync::Mutex::new((None, true)));
            let mut backend_changes = platform
                .as_ref()
                .map(|platform| platform.sandbox_backend_changes());
            let opening_budget = opening.budget();
            if phase.phase() == BranchPhase::Loading {
                let host = host.clone();
                let permission = permission.clone();
                let platform = platform.clone();
                let timeline = timeline.clone();
                let dispatcher = dispatcher.clone();
                let lifecycle = lifecycle.clone();
                let shared = shared.clone();
                let registered = opening.admit_with(Box::new(move |kind| {
                    Box::pin(async move {
                        if kind == OpeningKind::Child {
                            return Ok(());
                        }
                        if lifecycle.is_cancelled() {
                            return Ok(());
                        }
                        let bound = RETRY.min(opening_budget / 2);
                        let read =
                            tokio::time::timeout(bound, host.read(cancelled_on(&lifecycle))).await;
                        match read {
                            Ok(Ok(settings)) => {
                                let current = snapshot(
                                    &settings,
                                    platform.as_deref(),
                                    permission.state().policy.preset,
                                    Some(lifecycle.child_token()),
                                )
                                .await;
                                if lifecycle.is_cancelled() {
                                    return Ok(());
                                }
                                match append_own_dispatched(
                                    &timeline,
                                    &dispatcher,
                                    input(current.clone()),
                                )
                                .await
                                {
                                    Ok(_) => *shared.lock().unwrap() = (Some(current), false),
                                    Err(error) => {
                                        tracing::warn!(
                                            %error,
                                            "execution settings were not appended"
                                        );
                                    }
                                }
                            }
                            Ok(Err(error)) => {
                                tracing::warn!(%error, "execution settings were not read");
                            }
                            Err(_) => {
                                tracing::warn!("execution settings were not read in time");
                            }
                        }
                        Ok(())
                    })
                }));
                if let Err(error) = registered {
                    tracing::warn!(%error, "the opening refused the execution settings");
                }
            }
            tasks.spawn(async move {
                tokio::select! {
                    _ = lifecycle.cancelled() => return,
                    active = phase.activated() => if !active { return },
                }
                if let Some(platform) = platform.as_deref() {
                    platform.watch_sandbox_backend();
                }
                let (mut last, mut pending) = {
                    let shared = shared.lock().unwrap();
                    (shared.0.clone(), shared.1)
                };
                loop {
                    if pending {
                        if let Some(rx) = backend_changes.as_mut() {
                            rx.borrow_and_update();
                        }
                        let read = tokio::select! {
                            _ = phase.closing() => return,
                            result = host.read(cancelled_on(&lifecycle.child_token())) => result,
                        };
                        match read {
                            Ok(settings) => {
                                let current = snapshot(
                                    &settings,
                                    platform.as_deref(),
                                    permission.state().policy.preset,
                                    Some(lifecycle.child_token()),
                                )
                                .await;
                                if last.as_deref() == Some(current.as_str()) {
                                    pending = false;
                                } else if lifecycle.is_cancelled()
                                    || phase.phase() >= BranchPhase::Closing
                                {
                                    return;
                                } else {
                                    match append_own(&timeline, input(current.clone()), Vec::new())
                                    {
                                        Ok(_) => {
                                            last = Some(current);
                                            pending = false;
                                        }
                                        Err(error) => {
                                            tracing::warn!(
                                                %error,
                                                "execution settings were not appended"
                                            );
                                            pending = true;
                                        }
                                    }
                                }
                            }
                            Err(error) => {
                                tracing::warn!(%error, "execution settings were not read");
                                pending = true;
                            }
                        }
                    }
                    tokio::select! {
                        _ = lifecycle.cancelled() => return,
                        _ = phase.closing() => return,
                        _ = wake.notified() => pending = true,
                        Ok(()) = permission_changes.changed() => pending = true,
                        change = next_backend_change(backend_changes.as_mut()) => {
                            match change {
                                Some(()) => pending = true,
                                None => backend_changes = None,
                            }
                        }
                        _ = tokio::time::sleep(RETRY), if pending => {}
                    }
                }
            });
            ctx.effect(move || async move {
                tasks.close();
                tasks.wait().await;
                Ok(())
            })?;
            Ok(Effect::Done)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(input: Value) -> ToolCall {
        ToolCall {
            id: "call".into(),
            name: TOOL.into(),
            input: input.as_object().expect("object").clone(),
        }
    }

    fn handler() -> SettingsHandler {
        SettingsHandler {
            host: Arc::new(ExecutionSettings::fixed(Switches {
                sandbox: true,
                network: false,
                strict: false,
                env: Vec::new(),
            })),
        }
    }

    #[tokio::test]
    async fn the_state_matches_what_the_host_does_with_a_new_command() {
        use crate::host_platform::{HostFacts, ShellStatus, testing};

        let platform = || {
            let mut facts = HostFacts::from_process(ShellStatus::Unavailable {
                code: "test",
                reason: String::new(),
            })
            .unwrap();
            facts.env.clear();
            testing::platform_with(facts)
        };
        let ordinary = platform();
        let rooted = testing::with_strict_boundary(platform());
        let switches = |strict| Switches {
            sandbox: true,
            network: true,
            strict,
            env: Vec::new(),
        };
        async fn state(platform: &HostPlatform, strict: bool, preset: PermissionPreset) -> String {
            let settings = Switches {
                sandbox: true,
                network: true,
                strict,
                env: Vec::new(),
            };
            snapshot(&settings, Some(platform), preset, None).await
        }
        let has_full_sandbox = cfg!(target_os = "macos");
        let is_windows_write_only = matches!(
            ordinary.sandbox_backend(),
            crate::host_platform::SandboxBackend::WriteOnly { .. }
        );

        for (platform, strict, preset, expected) in [
            (
                &ordinary,
                false,
                PermissionPreset::FullAccess,
                "run without a sandbox",
            ),
            (
                &ordinary,
                false,
                PermissionPreset::WorkspaceWrite,
                if has_full_sandbox {
                    "/tmp, $TMPDIR and granted paths."
                } else if is_windows_write_only {
                    "legacy Windows write-only sandbox"
                } else {
                    "run without a sandbox"
                },
            ),
            (
                &ordinary,
                true,
                PermissionPreset::WorkspaceWrite,
                if has_full_sandbox {
                    "/tmp, $TMPDIR and granted paths."
                } else if is_windows_write_only {
                    "legacy Windows write-only sandbox"
                } else {
                    "are refused"
                },
            ),
            (
                &rooted,
                false,
                PermissionPreset::FullAccess,
                if has_full_sandbox {
                    "path grants do not apply to commands"
                } else {
                    "are refused"
                },
            ),
        ] {
            let text = state(platform, strict, preset).await;
            assert!(
                text.contains(expected),
                "{preset:?} strict={strict}: {text}"
            );
            assert!(text.contains(EARLIER_PROCESSES), "{text}");
            assert!(!text.contains("denies commands"), "{text}");
        }
        assert!(
            state(&ordinary, false, PermissionPreset::ReadOnly)
                .await
                .contains(
                    "denies every file-tool write, and denies commands unless the user explicitly allowed"
                ),
            "an explicit allow lifts the command denial only"
        );

        let unavailable_backend = crate::host_platform::SandboxBackend::Unavailable {
            reason: "host sandbox backend unavailable",
        };
        let ordinary_unavailable = testing::with_sandbox_backend(platform(), unavailable_backend);
        let rooted_unavailable = testing::with_strict_boundary(testing::with_sandbox_backend(
            platform(),
            unavailable_backend,
        ));
        let ordinary_unavailable_text = state(
            &ordinary_unavailable,
            false,
            PermissionPreset::WorkspaceWrite,
        )
        .await;
        assert!(
            ordinary_unavailable_text.contains("run without a sandbox"),
            "{ordinary_unavailable_text}"
        );
        let rooted_unavailable_text =
            state(&rooted_unavailable, false, PermissionPreset::FullAccess).await;
        assert!(
            rooted_unavailable_text
                .contains("New local commands are refused: host sandbox backend unavailable."),
            "{rooted_unavailable_text}"
        );

        let linux_ws = body(
            &switches(false),
            LaunchBoundary::Workspace,
            PermissionPreset::WorkspaceWrite,
            Os::Linux,
        );
        assert!(
            linux_ws.contains(
                "Writable: the workspace, its active worktrees, /tmp, $TMPDIR and granted paths."
            ),
            "{linux_ws}"
        );
        assert!(
            linux_ws.contains(
                "/tmp is private to each command or persistent shell and deleted when it ends; $TMPDIR is private to this session, shared across commands and persistent shells, and deleted when the session ends."
            ),
            "{linux_ws}"
        );

        let macos_ws = body(
            &switches(false),
            LaunchBoundary::Workspace,
            PermissionPreset::WorkspaceWrite,
            Os::Macos,
        );
        assert!(
            macos_ws.contains(
                "Writable: the workspace, its active worktrees, /tmp, $TMPDIR and granted paths."
            ),
            "{macos_ws}"
        );
        assert!(
            macos_ws.contains(
                "/tmp is shared with the host; $TMPDIR is private to this session, shared across commands and persistent shells, and deleted when the session ends."
            ),
            "{macos_ws}"
        );
        assert!(
            !macos_ws.contains("/tmp is private to each command"),
            "{macos_ws}"
        );

        let windows_ws = body(
            &switches(false),
            LaunchBoundary::Workspace,
            PermissionPreset::WorkspaceWrite,
            Os::Windows,
        );
        assert!(
            windows_ws.contains(
                "%TEMP% is private to this session, shared across commands and persistent shells, and deleted when the session ends."
            ),
            "{windows_ws}"
        );

        let strict_linux = body(
            &switches(false),
            LaunchBoundary::StrictWorkspace,
            PermissionPreset::WorkspaceWrite,
            Os::Linux,
        );
        assert!(!strict_linux.contains("/tmp"), "{strict_linux}");
        assert!(
            strict_linux.contains(
                "$TMPDIR is private to this session, shared across commands and persistent shells, and deleted when the session ends."
            ),
            "{strict_linux}"
        );

        let strict_macos = body(
            &switches(false),
            LaunchBoundary::StrictWorkspace,
            PermissionPreset::WorkspaceWrite,
            Os::Macos,
        );
        assert!(!strict_macos.contains("/tmp"), "{strict_macos}");
        assert!(
            strict_macos.contains(
                "$TMPDIR is private to this session, shared across commands and persistent shells, and deleted when the session ends."
            ),
            "{strict_macos}"
        );

        let strict_windows = body(
            &switches(false),
            LaunchBoundary::StrictWorkspace,
            PermissionPreset::WorkspaceWrite,
            Os::Windows,
        );
        assert!(
            strict_windows.contains(
                "%TEMP% is private to this session, shared across commands and persistent shells, and deleted when the session ends."
            ),
            "{strict_windows}"
        );

        let windows_write_only = body(
            &switches(false),
            LaunchBoundary::WriteOnlyWorkspace,
            PermissionPreset::WorkspaceWrite,
            Os::Windows,
        );
        assert!(
            windows_write_only.contains(
                "Writable: the workspace, its active worktrees, %TEMP% and granted write paths."
            ),
            "{windows_write_only}"
        );
        assert!(
            windows_write_only.contains(
                "%TEMP% is private to this session for writes, shared across commands and persistent shells, and deleted when the session ends."
            ),
            "{windows_write_only}"
        );
        assert!(
            windows_write_only.contains("legacy Windows write-only sandbox does not mask credential stores or restrict reads"),
            "{windows_write_only}"
        );
        assert!(
            windows_write_only
                .contains("kernel network-off isolation requires Windows 11 container isolation"),
            "{windows_write_only}"
        );
        assert!(!windows_write_only.contains("/tmp"), "{windows_write_only}");

        let windows_refused = body(
            &Switches {
                sandbox: true,
                network: false,
                strict: false,
                env: Vec::new(),
            },
            LaunchBoundary::Refused {
                kind: RefusalKind::BackendUnavailable,
                reason: "Kernel network-off isolation is unsupported on the legacy Windows write-only sandbox",
            },
            PermissionPreset::WorkspaceWrite,
            Os::Windows,
        );
        assert!(
            windows_refused.contains(
                "New local commands are refused: Kernel network-off isolation is unsupported"
            ),
            "{windows_refused}"
        );

        let failed_linux = body(
            &switches(false),
            LaunchBoundary::Refused {
                kind: RefusalKind::BackendFailed,
                reason: "probe rejected",
            },
            PermissionPreset::WorkspaceWrite,
            Os::Linux,
        );
        assert!(
            failed_linux.contains(
                "New local commands are refused: the host sandbox failed its readiness check (probe rejected)."
            ),
            "{failed_linux}"
        );
        assert!(failed_linux.contains(EARLIER_PROCESSES), "{failed_linux}");
    }

    #[tokio::test]
    async fn list_names_both_switches() {
        let result = handler()
            .answer(&call(json!({"op": "list"})), CancellationToken::new())
            .await;
        let ToolContent::Text(text) = result.content else {
            panic!("text result");
        };
        assert!(text.contains("execution.sandbox"));
        assert!(text.contains("execution.network"));
        assert!(text.contains("\"writable\":false"));
    }

    #[tokio::test]
    async fn get_returns_one_setting_and_rejects_unknown_names() {
        let result = handler()
            .answer(
                &call(json!({"op": "get", "name": "execution.sandbox"})),
                CancellationToken::new(),
            )
            .await;
        let ToolContent::Text(text) = result.content else {
            panic!("text result");
        };
        assert!(text.contains("\"value\":true"));

        let result = handler()
            .answer(
                &call(json!({"op": "get", "name": "execution.nope"})),
                CancellationToken::new(),
            )
            .await;
        assert_eq!(result.is_error, Some(true));
    }
}
