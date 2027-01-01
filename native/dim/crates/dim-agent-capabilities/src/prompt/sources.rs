use crate::{
    context::block as context_block,
    environment::{
        EnvService, MountTarget, REMOTE_DESCRIBE_TIMEOUT, RemoteFsClient, RemoteHostInfo,
        RemotePlatformClient, RemoteShellStatus, SERVICE_FILE_STORAGE, SERVICE_HOST_PLATFORM,
        SessionEnvSnapshot, SessionEnvironments, describe_env, env_service_online,
        resolve_managed_session_environments, resolve_remote_path, resolve_session_environments,
    },
    host::{
        CancelledFn, HostError, HostErrorKind, HostFuture, LoadPrompt, call_until_cancelled,
        cancelled_on,
    },
    host_platform::{
        ExecShellRuntime, HostInfo, HostPlatform, Os, OutputEncoding, ShellEdition, ShellStatus,
    },
    prompt::Prompt,
    prompt::settings::{PromptSettingsError, PromptTexts, read_texts},
    prompt::state::PromptSnapshot,
    tool_registry::{
        ToolRegistry,
        host_config::{self, BasePromptError, InstructionGate, InstructionSource},
    },
};
use dim_agent_runtime::{
    AgentBuilder, AgentError, BranchLifecycle, BranchPhase, ConfigureUpdate, InstructionMode,
    Names, PromptSourceTarget, Registrations, ReplyLanguage, SESSION_GROUP, Session, SessionConfig,
    SessionScope, StateCell,
};
use dim_agent_types::*;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, ErrorKind, InstanceId, Key, TypeKey};
use rutis::{Ctx, Error};
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

pub const BASE: &str = "dim/base";
pub const PROJECT_INSTRUCTIONS: &str = "dim/instructions/project";
pub const USER_INSTRUCTIONS: &str = "dim/instructions/user";
pub const SESSION: &str = "dim/session";
pub const ENVIRONMENT: &str = "dim/environment/context";
pub const DATE: &str = "dim/environment/date";
pub const LANGUAGE: &str = "dim/language";
const CHECKED: [&str; 5] = [
    PROJECT_INSTRUCTIONS,
    USER_INSTRUCTIONS,
    ENVIRONMENT,
    DATE,
    LANGUAGE,
];

pub type Today = Arc<dyn Fn() -> String + Send + Sync>;

pub(crate) const DATE_CHECK: Duration = Duration::from_secs(60);

pub fn install(builder: &mut AgentBuilder) {
    install_with_clock(builder, Arc::new(local_today), DATE_CHECK);
}

pub fn install_with_clock(builder: &mut AgentBuilder, today: Today, every: Duration) {
    install_with_config(builder, today, every, PromptSourcesConfig::default());
}

const REGISTRY_READY_KEY: &str = "dim/prompt_sources/registry";

pub(crate) struct PromptRegistryReady;

pub(crate) fn registry_ready_key(session: InstanceId) -> Key<PromptRegistryReady> {
    Key::named(REGISTRY_READY_KEY).instance(session)
}

pub fn install_with_config(
    builder: &mut AgentBuilder,
    today: Today,
    every: Duration,
    config: PromptSourcesConfig,
) {
    crate::register_names(builder);
    builder.require_feature(
        dim_agent_runtime::Feature::new("PromptSources")
            .session("PromptSources", move |names| {
                Ok(Box::new(PromptSourcesPlugin::with_config(
                    names,
                    today.clone(),
                    config.clone(),
                )?))
            })
            .branch("PromptSourcesBranch", move |names| {
                Ok(Box::new(PromptSourcesBranchPlugin {
                    branch: names.key()?,
                    sources: names.key()?,
                    configure: names.key()?,
                    prompts: names.state_cell()?,
                    language: names.key()?,
                    environments: names.key()?,
                    every,
                }))
            }),
    );
}

pub fn install_empty(builder: &mut AgentBuilder) {
    crate::register_names(builder);
    builder.require_feature(
        dim_agent_runtime::Feature::new("PromptSources").session("PromptSources", |names| {
            Ok(Box::new(EmptyPromptSourcesPlugin::new(names)?))
        }),
    );
}

pub fn install_fixed(
    builder: &mut AgentBuilder,
    host: Arc<dyn LoadPrompt>,
    initial: Option<ConfigureUpdate>,
) {
    install_fixed_inner(builder, host, initial, true);
}

pub(crate) fn install_fixed_raw(
    builder: &mut AgentBuilder,
    host: Arc<dyn LoadPrompt>,
    initial: Option<ConfigureUpdate>,
) {
    install_fixed_inner(builder, host, initial, false);
}

fn install_fixed_inner(
    builder: &mut AgentBuilder,
    host: Arc<dyn LoadPrompt>,
    initial: Option<ConfigureUpdate>,
    default_initial: bool,
) {
    crate::register_names(builder);
    builder.require_feature(dim_agent_runtime::Feature::new("PromptSources").session(
        "PromptSources",
        move |names| {
            Ok(Box::new(FixedPromptSourcesPlugin {
                config: names.key()?,
                sources: names.key()?,
                environments: names.key()?,
                host: host.clone(),
                initial: initial.clone(),
                default_initial,
            }))
        },
    ));
}

const SOURCES: [&str; 7] = [
    BASE,
    SESSION,
    PROJECT_INSTRUCTIONS,
    USER_INSTRUCTIONS,
    ENVIRONMENT,
    DATE,
    LANGUAGE,
];

pub fn refresh() -> crate::prompt::PromptConfigure {
    crate::prompt::PromptConfigure {
        reload: targets(CHECKED),
        ..Default::default()
    }
}

pub fn language_update() -> crate::prompt::PromptConfigure {
    crate::prompt::PromptConfigure {
        reload: targets([LANGUAGE]),
        ..Default::default()
    }
}

pub fn environments_update() -> crate::prompt::PromptConfigure {
    crate::prompt::PromptConfigure {
        reload: targets([ENVIRONMENT, PROJECT_INSTRUCTIONS, USER_INSTRUCTIONS]),
        ..Default::default()
    }
}

pub fn language_body(language: ReplyLanguage) -> String {
    format!(
        "The operator set this session's reply language to {}.",
        language.name()
    )
}

pub fn language_entry(language: Option<ReplyLanguage>, scope: PromptScope) -> Option<PromptEntry> {
    let body = language.map(language_body)?;
    Some(PromptEntry {
        source: LANGUAGE.into(),
        version: sha256_version(&body),
        body,
        scope,
        delivery: PromptDelivery::State,
        order: 220,
    })
}

pub fn session_entry(body: String, scope: PromptScope) -> Option<PromptEntry> {
    (!body.trim().is_empty()).then(|| PromptEntry {
        source: SESSION.into(),
        version: sha256_version(&body),
        body,
        scope,
        delivery: PromptDelivery::System,
        order: 50,
    })
}

pub fn local_today() -> String {
    jiff::Zoned::now().strftime("%Y-%m-%d").to_string()
}

pub(crate) fn sha256_version(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut version = String::with_capacity(7 + digest.len() * 2);
    version.push_str("sha256:");
    for byte in digest {
        version.push_str(&format!("{byte:02x}"));
    }
    version
}

const IDENTITY: &str = "You are DimAgent. You and the user work together in their workspace toward whatever they're trying to get done.";
const DEFAULTS: &str = "Safety:
Never introduce code that exposes, logs, or commits secrets, tokens, or credentials.
Do not weaken existing authentication, authorization, or input validation unless the user explicitly asks.

Tone and communication:
Think and respond in the same language as the user unless asked otherwise.
When a tool has a title field, always write it in the same language as the user's input.
Tool call details are not always visible to the user; state what they need to know in your reply text.
Keep responses concise; add detail only when it materially helps; skip unnecessary preamble and wrap-up; use emojis only when asked.

Objectivity:
Accuracy over agreement; disagree when warranted. Never fabricate facts, capabilities, results, or test outcomes; verify if unsure. Tool-compute delivered numbers, not by hand; source-limited output is partial, not a total.

Engineering:
Follow the user's request and the repository's existing conventions, libraries, and patterns.
Make the smallest change that fully solves the problem; avoid unrelated refactors.
Fail fast on invalid input and surface clear errors.
Run relevant tests or checks after code changes, using repository-documented commands.

Git:
Stage only files you intentionally changed for the current task, using explicit paths.
Protect unrelated user changes when editing, resolving conflicts, staging, or committing.
Avoid `git add -A`, `git add .`, `git stash`, `git reset --hard`, `git checkout .`, `git clean -fd`, `git commit --no-verify`, and force push.
Do not commit unless the user asks you to.

Working method:
If the user only needs information or explanation, answer directly.

Ending a turn:
Finish any independent work that can be done now before ending the turn.
When only background tasks or agent notifications remain, end the turn or use `wait` if offered. Do not poll or sleep.
Otherwise continue until the task is complete, explicit user input is required, or a real external blocker prevents further progress.

Other:
When referencing specific code, include `file_path:line_number`.
When mentioning a file, especially a local file, render it as a markdown link (e.g. `[name](path)`) so the client can display it. To link to a specific line, append `#L{line}` to the href (e.g. `[name](path/to/file#L42)`). `:{line}` is also supported as a fallback.
When linking to a local file outside the current workspace, preserve the complete absolute path or use an exact workspace-relative path including every required `..` segment (for example, `../Documents/file.md`); never shorten it to a workspace-relative-looking path such as `Documents/file.md`.";

const POSIX_GUIDANCE: &str = "Use POSIX shell syntax. Quote paths with single quotes and escape an embedded single quote as '\\''.";

const FILE_ENCODING_GUIDANCE: &str = "The read, edit, and write tools receive text as Unicode strings and do not pass it through the shell code page. Shell encoding concerns do not change the dedicated file tool selection rules. If read returns text_encoding_required, retry with an explicit read.encoding such as gbk or cp936; do not guess legacy encodings.";

fn builtin_base() -> String {
    format!("{IDENTITY}\n{DEFAULTS}")
}

fn shell_guidance(edition: ShellEdition) -> (&'static str, &'static str) {
    match edition {
        ShellEdition::Pwsh => (
            "pwsh",
            "Use PowerShell 7 syntax: $env:NAME; invoke a quoted executable path with & 'C:\\path with spaces\\app.exe'; && is supported.",
        ),
        ShellEdition::WindowsPowershell => (
            "windows-powershell",
            "Use Windows PowerShell 5.1 syntax: $env:NAME; invoke a quoted executable path with & 'C:\\path with spaces\\app.exe'; do not use &&.",
        ),
        ShellEdition::Cmd => (
            "cmd",
            "Use cmd.exe syntax: %NAME%; quote paths with double quotes; escape metacharacters with ^; %NAME% expands even inside quotes; delayed ! expansion is disabled; do not use PowerShell syntax.",
        ),
        ShellEdition::GitBash => (
            "git-bash",
            "Use Git Bash POSIX syntax. Quote paths with single quotes and escape an embedded single quote as '\\''. Shell commands use Git Bash paths such as /c/path; read, write, and edit keep native Windows paths.",
        ),
        ShellEdition::Bash => ("bash", POSIX_GUIDANCE),
        ShellEdition::Zsh => ("zsh", POSIX_GUIDANCE),
        ShellEdition::Sh => ("sh", POSIX_GUIDANCE),
        ShellEdition::Dash => ("dash", POSIX_GUIDANCE),
        ShellEdition::Ksh => ("ksh", POSIX_GUIDANCE),
    }
}

fn xml_tag(name: &str, value: &str) -> String {
    format!("<{name}>{}</{name}>", context_block::text(value))
}

fn environment(
    platform: &HostInfo,
    cwd: &str,
    policy: &PromptSourcesConfig,
    shell_mode: bool,
) -> String {
    let os = match platform.os {
        Os::Macos => "darwin",
        Os::Linux => "linux",
        Os::Windows => "win32",
    };
    let mut entries = vec![xml_tag("cwd", cwd), xml_tag("home", &platform.home)];
    match &platform.exec_shell {
        ShellStatus::Available(ExecShellRuntime {
            executable_path,
            edition,
            output_encoding,
            ..
        }) => {
            let shell = *edition;
            let (edition, built_in) = shell_guidance(shell);
            let guidance = match &policy.shell_guidance {
                Some(custom) => custom(shell),
                None => built_in.to_owned(),
            };
            entries.push(xml_tag("shell", executable_path));
            entries.push(xml_tag("shell_edition", edition));
            entries.push(xml_tag("shell_guidance", &guidance));
            entries.push(xml_tag(
                "shell_output_encoding",
                match output_encoding {
                    OutputEncoding::Utf8 => "utf8",
                    OutputEncoding::Unknown => "unknown",
                },
            ));
            if platform.os == Os::Windows && !shell_mode {
                let guidance = policy
                    .file_encoding_guidance
                    .as_deref()
                    .unwrap_or(FILE_ENCODING_GUIDANCE);
                entries.push(xml_tag("file_encoding_guidance", guidance));
            }
        }
        ShellStatus::Unavailable { reason, .. } => {
            entries.push(xml_tag("shell", &format!("unavailable: {reason}")));
        }
    }
    entries.push(xml_tag("platform", os));
    if let Some(timezone) = &platform.timezone {
        entries.push(xml_tag("timezone", timezone));
    }
    format!("\n{}\n", entries.join("\n"))
}

fn push_remote_shell_entries(
    entries: &mut Vec<String>,
    os: Os,
    exec_shell: &RemoteShellStatus,
    policy: &PromptSourcesConfig,
    shell_mode: bool,
) {
    match exec_shell {
        RemoteShellStatus::Available(ExecShellRuntime {
            executable_path,
            edition,
            output_encoding,
            ..
        }) => {
            let shell = *edition;
            let (edition, built_in) = shell_guidance(shell);
            let guidance = match &policy.shell_guidance {
                Some(custom) => custom(shell),
                None => built_in.to_owned(),
            };
            entries.push(xml_tag("shell", executable_path));
            entries.push(xml_tag("shell_edition", edition));
            entries.push(xml_tag("shell_guidance", &guidance));
            entries.push(xml_tag(
                "shell_output_encoding",
                match output_encoding {
                    OutputEncoding::Utf8 => "utf8",
                    OutputEncoding::Unknown => "unknown",
                },
            ));
            if os == Os::Windows && !shell_mode {
                let guidance = policy
                    .file_encoding_guidance
                    .as_deref()
                    .unwrap_or(FILE_ENCODING_GUIDANCE);
                entries.push(xml_tag("file_encoding_guidance", guidance));
            }
        }
        RemoteShellStatus::Unavailable { reason, .. } => {
            entries.push(xml_tag("shell", &format!("unavailable: {reason}")));
        }
    }
}

async fn render_session_environments(
    ctx: &Ctx,
    platform: &HostPlatform,
    snapshot: &SessionEnvSnapshot,
    policy: &PromptSourcesConfig,
    shell_mode: bool,
) -> Result<String, HostError> {
    if snapshot.is_local_only() {
        let info = platform
            .info()
            .await
            .map_err(|error| HostError::failed(error.to_string()))?;
        let cwd = snapshot
            .envs
            .get(&MountTarget::Local)
            .map(|entry| entry.cwd.as_str())
            .unwrap_or(".");
        return Ok(environment(&info, cwd, policy, shell_mode));
    }

    let mut sections = Vec::new();
    let mut has_partial = false;
    for (target, entry) in &snapshot.envs {
        let is_default = target == &snapshot.default_env;
        let mut fields = vec![xml_tag("cwd", &entry.cwd)];
        let status = match target {
            MountTarget::Local => {
                if let Ok(info) = platform.info().await {
                    fields.push(xml_tag("home", &info.home));
                    let remote_shell = match &info.exec_shell {
                        ShellStatus::Available(runtime) => {
                            RemoteShellStatus::Available(runtime.clone())
                        }
                        ShellStatus::Unavailable { code, reason } => {
                            RemoteShellStatus::Unavailable {
                                code: (*code).to_owned(),
                                reason: reason.clone(),
                            }
                        }
                    };
                    push_remote_shell_entries(
                        &mut fields,
                        info.os,
                        &remote_shell,
                        policy,
                        shell_mode,
                    );
                    fields.push(xml_tag("platform", info.os.node_platform()));
                    fields.push(xml_tag("arch", &info.arch));
                    if let Some(timezone) = &info.timezone {
                        fields.push(xml_tag("timezone", timezone));
                    }
                    "online"
                } else {
                    "offline"
                }
            }
            MountTarget::Remote(_) => {
                let has_fs = env_service_online(ctx, target, EnvService::FileStorage);
                let has_platform = env_service_online(ctx, target, EnvService::HostPlatform);
                let on_demand = snapshot.on_demand_envs.contains(target);
                if has_fs || has_platform {
                    if has_platform
                        && let Ok(remote) = RemotePlatformClient::resolve(ctx, target)
                        && let Ok(Ok(RemoteHostInfo {
                            os,
                            arch,
                            home,
                            timezone,
                            exec_shell,
                            ..
                        })) = tokio::time::timeout(REMOTE_DESCRIBE_TIMEOUT, remote.info()).await
                    {
                        fields.push(xml_tag("home", &home));
                        push_remote_shell_entries(&mut fields, os, &exec_shell, policy, shell_mode);
                        fields.push(xml_tag("platform", os.node_platform()));
                        fields.push(xml_tag("arch", &arch));
                        if let Some(timezone) = &timezone {
                            fields.push(xml_tag("timezone", timezone));
                        }
                    } else if let Some(manifest) = describe_env(ctx, target).await {
                        fields.push(xml_tag("home", &manifest.home));
                        fields.push(xml_tag("platform", manifest.os.node_platform()));
                        fields.push(xml_tag("arch", &manifest.arch));
                    }
                    if has_fs && has_platform {
                        "online"
                    } else {
                        has_partial = true;
                        let absent = if on_demand { "not_started" } else { "offline" };
                        let services = if has_fs {
                            SERVICE_FILE_STORAGE
                        } else {
                            SERVICE_HOST_PLATFORM
                        };
                        fields.push(xml_tag("services", services));
                        fields.push(xml_tag("files", if has_fs { "online" } else { absent }));
                        fields.push(xml_tag(
                            "execution",
                            if has_platform { "online" } else { absent },
                        ));
                        "partial"
                    }
                } else if on_demand {
                    "not_started"
                } else {
                    "offline"
                }
            }
        };
        let attrs = format!(
            "id=\"{}\" status=\"{status}\" default=\"{is_default}\"",
            context_block::text(target.as_str())
        );
        sections.push(format!(
            "<environment {attrs}>\n{}\n</environment>",
            fields.join("\n")
        ));
    }

    let mut rules = Vec::new();
    if snapshot.envs.len() == 1 {
        rules.push(format!(
            "All file and command tools in this session run exclusively in environment `{}`.",
            snapshot.default_env
        ));
    } else {
        rules.push(format!(
            "File and command tools run in default environment `{}` unless you pass the optional `env` parameter matching one of the allowed environment IDs listed above.",
            snapshot.default_env
        ));
    }
    if !snapshot.envs.contains_key(&MountTarget::Local) {
        rules.push(
            "Local host access is disabled for this session. Do not target `local` or assume local filesystem paths exist."
                .into(),
        );
    }
    if snapshot.on_demand_envs.is_empty() {
        rules.push(
            "If a target environment is offline, report it to the user instead of falling back to another environment."
                .into(),
        );
    } else {
        rules.push(
            "If a target environment's status is `offline`, report it to the user instead of falling back to another environment."
                .into(),
        );
        for target in &snapshot.on_demand_envs {
            rules.push(format!(
                "Environment `{target}` starts on demand; a `not_started` status is its normal idle state, not a failure, and does not need the user to reconnect anything. Start it per the host's instructions and then use it directly. Do not fall back to another environment."
            ));
        }
    }
    if has_partial {
        rules.push(
            "When an environment's status is `partial`, only services marked `online` are currently mounted (`files`: read/write/edit/glob/grep; `execution`: exec/execute)."
                .into(),
        );
    }
    rules.push(
        "Tool outputs and attachments annotated with `Env: <id>` or `env: <id>` exist on that environment; pass `env: \"<id>\"` when reading or inspecting them."
            .into(),
    );

    Ok(format!(
        "\n<execution_environments default=\"{}\">\n{}\n{}\n</execution_environments>\n",
        context_block::text(snapshot.default_env.as_str()),
        sections.join("\n"),
        xml_tag("environment_rules", &rules.join(" ")),
    ))
}

#[derive(Clone, Debug)]
pub(crate) struct InstructionStamp {
    pub source: InstructionSource,
    pub gate: InstructionGate,
    pub start_seq: u64,
    pub turn_adoption: bool,
    pub dedupes_user: bool,
    pub project_open_at_read: bool,
    pub project_token_open_at_read: bool,
    pub owed: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct InstructionLoad {
    pub entry: Option<PromptEntry>,
    pub stamp: InstructionStamp,
}

enum InstructionRead {
    Stale,
    Loaded(Option<String>, bool),
}

impl InstructionRead {
    fn skipped() -> Self {
        Self::Loaded(None, false)
    }
}

pub(crate) struct InstructionAdmission {
    pub gate: InstructionGate,
    pub start_seq: u64,
    pub project_open_at_read: bool,
    pub project_token_open_at_read: bool,
    pub turn_adoption: bool,
    pub owed: u64,
}

fn load_cancelled() -> PromptLoadError {
    PromptLoadError::Cancelled {
        message: "prompt source load cancelled".into(),
    }
}

fn load_failed(message: impl Into<String>) -> PromptLoadError {
    PromptLoadError::Failed {
        message: message.into(),
        cause_code: None,
        cause_data: None,
    }
}

fn read_local_instructions(source_name: &str, path: &Path) -> Option<String> {
    #[cfg(feature = "testing")]
    crate::prompt::testing::instruction_read(path);
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
        Err(error) => {
            tracing::warn!(
                source = source_name,
                path = %path.display(),
                error = %error.kind(),
                "AGENTS.md not readable"
            );
            return None;
        }
    };
    match String::from_utf8(bytes) {
        Ok(content) => Some(content),
        Err(_) => {
            tracing::warn!(
                source = source_name,
                path = %path.display(),
                "AGENTS.md not valid UTF-8"
            );
            None
        }
    }
}

fn format_instruction_body(source: InstructionSource, path: &str, content: &str) -> Option<String> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return None;
    }
    if source == InstructionSource::User {
        Some(format!(
            "# User instructions (~/AGENTS.md)\n{}",
            context_block::text(trimmed)
        ))
    } else {
        Some(format!(
            "# Project instructions ({}; applies to this directory and below)\n{}",
            context_block::text(path),
            context_block::text(trimmed)
        ))
    }
}

fn local_project_path(cwd: &Path) -> Option<PathBuf> {
    cwd.ancestors()
        .map(|dir| dir.join("AGENTS.md"))
        .find(|candidate| candidate.exists())
}

fn same_local_file(left: &Path, right: &Path) -> bool {
    matches!(
        (left.canonicalize(), right.canonicalize()),
        (Ok(a), Ok(b)) if a == b
    )
}

fn read_instructions_checked(
    cwd: &Path,
    home: &Path,
    source: InstructionSource,
    project_open_at_read: bool,
    off_token: &CancellationToken,
) -> InstructionRead {
    if off_token.is_cancelled() {
        return InstructionRead::Stale;
    }
    let user_path = home.join("AGENTS.md");
    match source {
        InstructionSource::Project => {
            let Some(path) = local_project_path(cwd) else {
                return InstructionRead::skipped();
            };
            let dedupes_user = same_local_file(&path, &user_path);
            if off_token.is_cancelled() {
                return InstructionRead::Stale;
            }
            let body = read_local_instructions(PROJECT_INSTRUCTIONS, &path).and_then(|content| {
                format_instruction_body(source, &path.display().to_string(), &content)
            });
            InstructionRead::Loaded(body, dedupes_user)
        }
        InstructionSource::User => {
            if project_open_at_read
                && local_project_path(cwd).is_some_and(|path| same_local_file(&path, &user_path))
            {
                return InstructionRead::skipped();
            }
            if off_token.is_cancelled() {
                return InstructionRead::Stale;
            }
            let body = read_local_instructions(USER_INSTRUCTIONS, &user_path)
                .and_then(|content| format_instruction_body(source, "", &content));
            InstructionRead::Loaded(body, false)
        }
    }
}

#[derive(Clone, Default)]
pub struct PromptSourcesConfig {
    pub base: Option<Arc<str>>,
    pub shell_guidance: Option<Arc<dyn Fn(ShellEdition) -> String + Send + Sync>>,
    pub file_encoding_guidance: Option<Arc<str>>,
}

#[derive(Clone, Copy)]
pub(crate) enum PromptSetting {
    Base,
    Skills,
}

impl PromptSetting {
    pub(crate) async fn read(
        self,
        ctx: &Ctx,
        key: Option<&Key<crate::prompt::settings::PromptSettings>>,
        cancel: CancellationToken,
    ) -> std::result::Result<Option<String>, crate::prompt::settings::PromptSettingsError> {
        let Some(settings) = key.and_then(|key| ctx.get_at(key)) else {
            return Ok(None);
        };
        let reply = match self {
            Self::Base => settings.base(cancelled_on(&cancel)).await?,
            Self::Skills => settings.skills(cancelled_on(&cancel)).await?,
        };
        Ok(reply.text)
    }
}

struct LanguageState {
    language: Option<ReplyLanguage>,
    version: u64,
}

pub struct SessionLanguage {
    state: std::sync::Mutex<LanguageState>,
}
impl SessionLanguage {
    pub fn new(language: Option<ReplyLanguage>) -> Self {
        Self {
            state: std::sync::Mutex::new(LanguageState {
                language,
                version: 0,
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionLanguageReply {
    pub language: Option<ReplyLanguage>,
    pub version: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionLanguageChange {
    pub previous: Option<ReplyLanguage>,
    pub version: u64,
}

#[rutis::service]
impl SessionLanguage {
    pub fn get(&self) -> SessionLanguageReply {
        let state = self.state.lock().expect("session language");
        SessionLanguageReply {
            language: state.language,
            version: state.version,
        }
    }

    pub fn set(&self, language: Option<ReplyLanguage>) -> SessionLanguageChange {
        let mut state = self.state.lock().expect("session language");
        let previous = std::mem::replace(&mut state.language, language);
        state.version += 1;
        SessionLanguageChange {
            previous,
            version: state.version,
        }
    }
}

pub(crate) fn targets<'a>(sources: impl IntoIterator<Item = &'a str>) -> Vec<PromptSourceTarget> {
    sources
        .into_iter()
        .map(|source| PromptSourceTarget {
            source: source.into(),
            scope: PromptScope::Branch {
                timeline: ROOT_BRANCH_ID.into(),
            },
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum PromptLoadError {
    #[error("unknown prompt source: {name}")]
    Unknown { name: String },
    #[error("{message}")]
    Cancelled { message: String },
    #[error("{message}")]
    Closed { message: String },
    #[error("{message}")]
    Failed {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none", rename = "causeCode")]
        cause_code: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none", rename = "causeData")]
        cause_data: Option<serde_json::Value>,
    },
}

impl PromptLoadError {
    fn from_host(source: &str, error: HostError) -> Self {
        match error {
            HostError::Cancelled(message) => Self::Cancelled { message },
            HostError::Failed {
                kind: HostErrorKind::OwnerClosed,
                message,
                ..
            } => Self::Closed { message },
            HostError::Failed {
                kind: HostErrorKind::UnknownSource,
                ..
            } => Self::Unknown {
                name: source.to_owned(),
            },
            other => Self::Failed {
                message: other.to_string(),
                cause_code: None,
                cause_data: None,
            },
        }
    }
}

impl From<rutis::host::CallError> for PromptLoadError {
    fn from(error: rutis::host::CallError) -> Self {
        if let Some(remote) = error
            .raw()
            .and_then(|raw| raw.downcast_ref::<rutis_bridge::session::Error>())
        {
            return match remote {
                rutis_bridge::session::Error::Remote { message, .. }
                    if remote.code() == Some("cancelled") =>
                {
                    Self::Cancelled {
                        message: message.clone(),
                    }
                }
                rutis_bridge::session::Error::Remote { message, .. }
                    if remote.code() == Some("closed") =>
                {
                    Self::Closed {
                        message: message.clone(),
                    }
                }
                rutis_bridge::session::Error::Remote { message, .. } => Self::Failed {
                    message: message.clone(),
                    cause_code: remote.code().map(str::to_owned),
                    cause_data: remote.data(),
                },
                other => Self::Failed {
                    message: other.to_string(),
                    cause_code: other.code().map(str::to_owned),
                    cause_data: other.data(),
                },
            };
        }
        Self::Failed {
            message: error.to_string(),
            cause_code: None,
            cause_data: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum PromptRegistrationError {
    #[error("prompt source {name} is registered already")]
    Duplicate { name: String },
    #[error("{message}")]
    Closed { message: String },
    #[error("{message}")]
    Fixed { message: String },
}

type SourceLoadFn = Arc<
    dyn Fn(
            PromptSourceTarget,
            String,
        ) -> BoxFuture<'static, std::result::Result<Option<PromptEntry>, PromptLoadError>>
        + Send
        + Sync,
>;

struct ActiveLoad {
    cancel: CancellationToken,
    done: CancellationToken,
}

#[derive(Default)]
struct ActiveLoads {
    next: std::sync::atomic::AtomicU64,
    entries: std::sync::Mutex<std::collections::HashMap<String, ActiveLoad>>,
}

struct ActiveLoadGuard {
    active: Arc<ActiveLoads>,
    id: String,
    done: CancellationToken,
}

impl Drop for ActiveLoadGuard {
    fn drop(&mut self) {
        self.active
            .entries
            .lock()
            .expect("active prompt loads")
            .remove(&self.id);
        self.done.cancel();
    }
}

impl ActiveLoads {
    fn begin(self: &Arc<Self>, cancel: CancellationToken) -> (String, ActiveLoadGuard) {
        let sequence = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let id = format!("prompt-load-{sequence}");
        let done = CancellationToken::new();
        self.entries.lock().expect("active prompt loads").insert(
            id.clone(),
            ActiveLoad {
                cancel,
                done: done.clone(),
            },
        );
        (
            id.clone(),
            ActiveLoadGuard {
                active: self.clone(),
                id,
                done,
            },
        )
    }

    fn get(&self, id: &str) -> Option<(CancellationToken, CancellationToken)> {
        self.entries
            .lock()
            .expect("active prompt loads")
            .get(id)
            .map(|entry| (entry.cancel.clone(), entry.done.clone()))
    }
}

#[derive(Clone)]
struct CallbackPrompt {
    load: SourceLoadFn,
    active: Arc<ActiveLoads>,
}

impl CallbackPrompt {
    fn load(
        &self,
        target: PromptSourceTarget,
        cancel: CancellationToken,
    ) -> BoxFuture<'static, std::result::Result<Option<PromptEntry>, PromptLoadError>> {
        let load = self.load.clone();
        let active = self.active.clone();
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(PromptLoadError::Cancelled {
                    message: "prompt load cancelled".into(),
                });
            }
            let (load_id, _guard) = active.begin(cancel);
            load(target, load_id).await
        })
    }
}

pub(crate) fn source_callback(
    prompts: &Arc<PromptSources>,
    source: Arc<dyn LoadPrompt>,
) -> impl Fn(
    PromptSourceTarget,
    String,
) -> BoxFuture<'static, std::result::Result<Option<PromptEntry>, PromptLoadError>>
+ Send
+ Sync
+ 'static {
    let prompts = Arc::downgrade(prompts);
    move |target, load_id| {
        let prompts = prompts.clone();
        let source = source.clone();
        Box::pin(async move {
            let source_name = target.source.clone();
            let cancel = CancellationToken::new();
            let _done = cancel.clone().drop_guard();
            let watch_cancel = cancel.clone();
            let watch = async move {
                let cancelled = match prompts.upgrade() {
                    Some(prompts) => prompts.cancelled(load_id).await,
                    None => true,
                };
                if cancelled {
                    watch_cancel.cancel();
                }
            };
            let load = source.load(target, cancel);
            tokio::pin!(load);
            let result = tokio::select! {
                biased;
                () = watch => load.await,
                result = &mut load => result,
            };
            result.map_err(|error| PromptLoadError::from_host(&source_name, error))
        })
    }
}

enum SourceBacking {
    Registry {
        sources: Arc<Registrations<CallbackPrompt>>,
        config: Arc<SessionConfig>,
    },
    Fixed {
        host: Arc<dyn LoadPrompt>,
        initial: Option<Box<ConfigureUpdate>>,
    },
}

pub struct PromptSources {
    backing: SourceBacking,
    builtin: Option<Arc<Sources>>,
    active: Arc<ActiveLoads>,
    closed: CancellationToken,
    provides_environments: bool,
}

impl PromptSources {
    pub fn registry(config: Arc<SessionConfig>, closed: CancellationToken) -> Self {
        Self {
            backing: SourceBacking::Registry {
                sources: Arc::default(),
                config,
            },
            builtin: None,
            active: Arc::default(),
            closed,
            provides_environments: false,
        }
    }

    pub fn over(
        host: Arc<dyn LoadPrompt>,
        initial: Option<ConfigureUpdate>,
        closed: CancellationToken,
    ) -> Self {
        Self {
            backing: SourceBacking::Fixed {
                host,
                initial: initial.map(Box::new),
            },
            builtin: None,
            active: Arc::default(),
            closed,
            provides_environments: false,
        }
    }
}

fn environment_context_off(sources: &PromptSources) -> bool {
    match &sources.backing {
        SourceBacking::Registry { config, .. } => {
            config.environment_context == InstructionMode::Off
        }
        SourceBacking::Fixed { .. } => false,
    }
}

pub fn provides_environments(sources: &PromptSources) -> bool {
    sources.provides_environments
}

pub(crate) fn has_builtin_instructions(sources: &PromptSources) -> bool {
    sources.builtin.is_some()
}

pub(crate) fn instruction_gate(
    sources: &PromptSources,
    source: InstructionSource,
) -> dim_agent_runtime::Result<InstructionGate> {
    let Some(builtin) = &sources.builtin else {
        return Err(dim_agent_runtime::AgentError::Closed(
            "builtin prompt sources unavailable".into(),
        ));
    };
    host_config::instruction_gate(&builtin.tools, source)
}

pub(crate) async fn load_instruction(
    sources: &PromptSources,
    target: PromptSourceTarget,
    source: InstructionSource,
    admission: InstructionAdmission,
    cancel: CancellationToken,
) -> std::result::Result<Option<InstructionLoad>, PromptLoadError> {
    if sources.closed.is_cancelled() {
        return Err(PromptLoadError::Closed {
            message: "prompt sources are closed".into(),
        });
    }
    let Some(builtin) = &sources.builtin else {
        return Err(PromptLoadError::Unknown {
            name: target.source,
        });
    };
    builtin
        .load_instruction(target, source, admission, cancel)
        .await
}

#[rutis::service]
impl PromptSources {
    pub fn register(
        &self,
        ctx: &Ctx,
        name: String,
        load: impl Fn(
            PromptSourceTarget,
            String,
        )
            -> BoxFuture<'static, std::result::Result<Option<PromptEntry>, PromptLoadError>>
        + Send
        + Sync
        + 'static,
    ) -> std::result::Result<(), PromptRegistrationError> {
        if self.closed.is_cancelled() {
            return Err(PromptRegistrationError::Closed {
                message: "prompt sources are closed".into(),
            });
        }
        let SourceBacking::Registry { sources, .. } = &self.backing else {
            return Err(PromptRegistrationError::Fixed {
                message: "fixed prompt sources do not accept registrations".into(),
            });
        };
        sources
            .register(
                ctx,
                name.clone(),
                CallbackPrompt {
                    load: Arc::new(load),
                    active: self.active.clone(),
                },
            )
            .map(|_| ())
            .map_err(|error| match error.kind() {
                Some(ErrorKind::PluginFailed(_)) => PromptRegistrationError::Duplicate { name },
                _ => PromptRegistrationError::Closed {
                    message: error.to_string(),
                },
            })
    }

    pub async fn load(
        &self,
        target: PromptSourceTarget,
        cancelled: CancelledFn,
    ) -> std::result::Result<Option<PromptEntry>, PromptLoadError> {
        if self.closed.is_cancelled() {
            return Err(PromptLoadError::Closed {
                message: "prompt sources are closed".into(),
            });
        }
        let cancel = self.closed.child_token();
        let finish = cancel.clone().drop_guard();
        let result = match &self.backing {
            SourceBacking::Registry { sources, .. } => match sources.get(&target.source) {
                Some(registration) => {
                    let source = registration.value.clone();
                    call_until_cancelled(cancelled, cancel.clone(), source.load(target, cancel))
                        .await
                }
                None => Err(PromptLoadError::Unknown {
                    name: target.source,
                }),
            },
            SourceBacking::Fixed { host, .. } => {
                let host = host.clone();
                let source_name = target.source.clone();
                call_until_cancelled(cancelled, cancel.clone(), host.load(target, cancel))
                    .await
                    .map_err(|error| PromptLoadError::from_host(&source_name, error))
            }
        };
        finish.disarm();
        result
    }

    pub async fn cancelled(&self, load_id: String) -> bool {
        let Some((cancel, done)) = self.active.get(&load_id) else {
            return false;
        };
        tokio::select! {
            biased;
            _ = cancel.cancelled() => true,
            _ = done.cancelled() => false,
        }
    }

    pub fn initial(&self) -> Option<ConfigureUpdate> {
        match &self.backing {
            SourceBacking::Fixed { initial, .. } => initial.as_deref().cloned(),
            SourceBacking::Registry { sources, config } => {
                let names: Vec<String> = sources
                    .all()
                    .iter()
                    .filter(|entry| {
                        !(entry.name == ENVIRONMENT
                            && config.environment_context == InstructionMode::Off)
                    })
                    .map(|entry| entry.name.clone())
                    .collect();
                Some(ConfigureUpdate {
                    sources: targets(names.iter().map(String::as_str)),
                    model: Some(config.model.clone()),
                })
            }
        }
    }
}

struct FixedPromptSourcesPlugin {
    config: Key<SessionScope>,
    sources: Key<PromptSources>,
    environments: Key<SessionEnvironments>,
    host: Arc<dyn LoadPrompt>,
    initial: Option<ConfigureUpdate>,
    default_initial: bool,
}

impl DynPlugin for FixedPromptSourcesPlugin {
    fn name(&self) -> &str {
        "PromptSources"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.config.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let scope = ctx.require_at(&self.config)?;
            let initial = match &self.initial {
                Some(initial) => Some(initial.clone()),
                None if self.default_initial => {
                    let names = self.host.default_sources();
                    if names.is_empty() {
                        None
                    } else {
                        let config = scope
                            .describe()
                            .map_err(|error| {
                                rutis::Error::msg(format!(
                                    "Session description unavailable: {error}"
                                ))
                            })?
                            .config;
                        Some(ConfigureUpdate {
                            sources: targets(names.iter().map(String::as_str)),
                            model: Some(config.model),
                        })
                    }
                }
                None => None,
            };
            let environments = resolve_managed_session_environments(ctx, &scope.session_id())?;
            ctx.provide_at(
                self.sources.clone(),
                Arc::new(PromptSources::over(
                    self.host.clone(),
                    initial,
                    ctx.cancellation_token(),
                )),
            )?;
            if let Some(environments) = environments {
                ctx.provide_at(self.environments.clone(), Arc::new(environments))?;
            }
            Ok(Effect::Done)
        })
    }
}

struct EmptyPromptSourcesPlugin {
    config: Key<SessionScope>,
    sources: Key<PromptSources>,
    registry: Key<PromptRegistryReady>,
    environments: Key<SessionEnvironments>,
}

impl EmptyPromptSourcesPlugin {
    fn new(names: &Names<'_>) -> Result<Self, Error> {
        let session = names.instance(SESSION_GROUP)?;
        Ok(Self {
            config: names.key()?,
            sources: names.key()?,
            registry: registry_ready_key(session),
            environments: names.key()?,
        })
    }
}

impl DynPlugin for EmptyPromptSourcesPlugin {
    fn name(&self) -> &str {
        "PromptSources"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.config.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let scope = ctx.require_at(&self.config)?;
            let config = Arc::new(
                scope
                    .describe()
                    .map_err(|error| {
                        rutis::Error::msg(format!("Session description unavailable: {error}"))
                    })?
                    .config,
            );
            let environments = resolve_managed_session_environments(ctx, &scope.session_id())?;
            ctx.provide_at(
                self.sources.clone(),
                Arc::new(PromptSources::registry(config, ctx.cancellation_token())),
            )?;
            ctx.provide_at(self.registry.clone(), Arc::new(PromptRegistryReady))?;
            if let Some(environments) = environments {
                ctx.provide_at(self.environments.clone(), Arc::new(environments))?;
            }
            Ok(Effect::Done)
        })
    }
}

struct Sources {
    ctx: Ctx,
    platform: Arc<HostPlatform>,
    config: Arc<SessionConfig>,
    tools: Arc<ToolRegistry>,
    today: Today,
    stopped: CancellationToken,
    policy: PromptSourcesConfig,
    settings: Option<Key<crate::prompt::settings::PromptSettings>>,
    initial_base: Arc<str>,
    language: Arc<SessionLanguage>,
    environments: Arc<SessionEnvironments>,
}

pub(crate) struct ResolvedBasePrompts {
    pub base: String,
    pub skills: Option<String>,
}

pub(crate) async fn resolve_base_prompts(
    session: &Session,
) -> std::result::Result<Option<ResolvedBasePrompts>, BasePromptError> {
    let sources = session.session_service::<PromptSources>()?;
    let Some(builtin) = &sources.builtin else {
        return Ok(None);
    };
    let cancel = builtin.ctx.cancellation_token().child_token();
    let skills = Key::<crate::skills::SessionSkills>::of().instance(session.instance()?);
    let skills = builtin.ctx.get_at(&skills);
    let texts = match builtin
        .settings
        .as_ref()
        .and_then(|key| builtin.ctx.get_at(key))
    {
        Some(settings) => read_texts(&settings, cancelled_on(&cancel))
            .await
            .map_err(|error| match error {
                PromptSettingsError::Cancelled { message } => {
                    BasePromptError::Runtime(AgentError::Cancelled(message))
                }
                PromptSettingsError::Failed { message } => BasePromptError::Settings { message },
            })?,
        None => PromptTexts::default(),
    };
    #[cfg(feature = "testing")]
    crate::prompt::testing::read_checked(session.id(), "base-prompt-pair").await;
    let base = builtin.resolve_base_from(texts.base.as_ref());
    let skills = skills.and_then(|skills| skills.resolve_instructions_from(texts.skills.as_ref()));
    Ok(Some(ResolvedBasePrompts { base, skills }))
}

impl Sources {
    fn resolve_base_from(&self, text: Option<&String>) -> String {
        if let Some(base) = &self.policy.base {
            return base.to_string();
        }
        text.cloned().unwrap_or_else(builtin_base)
    }

    async fn load_remote(
        &self,
        target: &MountTarget,
        cwd: &str,
        stamp: &InstructionStamp,
        project_open_at_read: bool,
        cancel: &CancellationToken,
    ) -> std::result::Result<InstructionRead, PromptLoadError> {
        let off_token = &stamp.gate.off_token;
        if cancel.is_cancelled() {
            return Err(load_cancelled());
        }
        if off_token.is_cancelled() {
            return Ok(InstructionRead::Stale);
        }
        let Ok(fs) = RemoteFsClient::resolve(&self.ctx, target) else {
            return Ok(InstructionRead::skipped());
        };
        let manifest = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(load_cancelled()),
            _ = off_token.cancelled() => return Ok(InstructionRead::Stale),
            manifest = describe_env(&self.ctx, target) => manifest,
        };
        let Some(manifest) = manifest else {
            return Ok(InstructionRead::skipped());
        };
        if off_token.is_cancelled() {
            return Ok(InstructionRead::Stale);
        }
        let (path, dedupes_user) = match stamp.source {
            InstructionSource::Project => {
                let Ok(path) = resolve_remote_path(cwd, &manifest.home, "AGENTS.md") else {
                    return Ok(InstructionRead::skipped());
                };
                let dedupes_user = resolve_remote_path(cwd, &manifest.home, "~/AGENTS.md")
                    .ok()
                    .as_deref()
                    == Some(path.as_str());
                (path, dedupes_user)
            }
            InstructionSource::User => {
                let Ok(user) = resolve_remote_path(cwd, &manifest.home, "~/AGENTS.md") else {
                    return Ok(InstructionRead::skipped());
                };
                if project_open_at_read
                    && resolve_remote_path(cwd, &manifest.home, "AGENTS.md")
                        .ok()
                        .as_deref()
                        == Some(user.as_str())
                {
                    return Ok(InstructionRead::skipped());
                }
                (user, false)
            }
        };
        if off_token.is_cancelled() {
            return Ok(InstructionRead::Stale);
        }
        #[cfg(feature = "testing")]
        crate::prompt::testing::instruction_read(Path::new(&path));
        let combined = cancel.child_token();
        let read_fut = fs.read(path.clone(), Some(&combined));
        tokio::pin!(read_fut);
        let reply = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                combined.cancel();
                return Err(load_cancelled());
            }
            _ = off_token.cancelled() => {
                combined.cancel();
                return Ok(InstructionRead::Stale);
            }
            reply = tokio::time::timeout(REMOTE_DESCRIBE_TIMEOUT, &mut read_fut) => match reply {
                Ok(reply) => reply,
                Err(_) => {
                    combined.cancel();
                    if off_token.is_cancelled() {
                        return Ok(InstructionRead::Stale);
                    }
                    tracing::warn!(
                        target = %target,
                        path = %path,
                        timeout_secs = REMOTE_DESCRIBE_TIMEOUT.as_secs(),
                        "timed out reading remote AGENTS.md"
                    );
                    return Ok(InstructionRead::skipped());
                }
            },
        };
        if off_token.is_cancelled() {
            return Ok(InstructionRead::Stale);
        }
        let body = reply
            .ok()
            .and_then(|reply| reply.data)
            .and_then(|data| data.decode().ok())
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .and_then(|content| format_instruction_body(stamp.source, &path, &content));
        Ok(InstructionRead::Loaded(body, dedupes_user))
    }

    async fn load_instruction(
        &self,
        target: PromptSourceTarget,
        source: InstructionSource,
        admission: InstructionAdmission,
        cancel: CancellationToken,
    ) -> std::result::Result<Option<InstructionLoad>, PromptLoadError> {
        if cancel.is_cancelled() {
            return Err(load_cancelled());
        }
        if self.stopped.is_cancelled() {
            return Err(load_failed("prompt sources reloading"));
        }
        let InstructionAdmission {
            gate,
            start_seq,
            project_open_at_read,
            project_token_open_at_read,
            turn_adoption,
            owed,
        } = admission;
        let env_state = self.environments.get();
        let mut stamp = InstructionStamp {
            source,
            gate,
            start_seq,
            turn_adoption,
            dedupes_user: false,
            project_open_at_read: source == InstructionSource::User && project_open_at_read,
            project_token_open_at_read: source == InstructionSource::User
                && project_token_open_at_read,
            owed,
        };
        if stamp.gate.mode == InstructionMode::Off {
            return Ok(Some(InstructionLoad { entry: None, stamp }));
        }
        let off_token = &stamp.gate.off_token;
        if off_token.is_cancelled() {
            return Ok(None);
        }
        let (body, dedupes_user) = if env_state.invalid.is_some() {
            (None, false)
        } else {
            let snapshot = env_state.snapshot();
            match (
                &snapshot.default_env,
                snapshot.envs.get(&snapshot.default_env),
            ) {
                (MountTarget::Local, Some(entry)) => {
                    let info = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return Err(load_cancelled()),
                        _ = off_token.cancelled() => return Ok(None),
                        result = self.platform.info() => match result {
                            Ok(info) => info,
                            Err(_) if off_token.is_cancelled() => return Ok(None),
                            Err(error) => return Err(load_failed(error.to_string())),
                        }
                    };
                    if off_token.is_cancelled() {
                        return Ok(None);
                    }
                    let (cwd, home, token) = (
                        PathBuf::from(&entry.cwd),
                        PathBuf::from(&info.home),
                        off_token.clone(),
                    );
                    #[cfg(feature = "testing")]
                    let read_key = format!("{:?}:{:?}", self.config.collaboration_role, cwd);
                    let outcome = tokio::task::spawn_blocking(move || {
                        #[cfg(feature = "testing")]
                        crate::prompt::testing::read_stage(&read_key, "review-before-open");
                        let result = read_instructions_checked(
                            &cwd,
                            &home,
                            source,
                            project_open_at_read,
                            &token,
                        );
                        #[cfg(feature = "testing")]
                        crate::prompt::testing::read_stage(&read_key, "review-worker-done");
                        result
                    })
                    .await
                    .map_err(|_| load_failed("AGENTS.md read task failed"))?;
                    if off_token.is_cancelled() {
                        return Ok(None);
                    }
                    match outcome {
                        InstructionRead::Loaded(body, dedupes_user) => (body, dedupes_user),
                        InstructionRead::Stale => return Ok(None),
                    }
                }
                (remote, Some(entry)) => {
                    match self
                        .load_remote(remote, &entry.cwd, &stamp, project_open_at_read, &cancel)
                        .await?
                    {
                        InstructionRead::Loaded(body, dedupes_user) => (body, dedupes_user),
                        InstructionRead::Stale => return Ok(None),
                    }
                }
                (_, None) => (None, false),
            }
        };
        if off_token.is_cancelled() {
            return Ok(None);
        }
        let order = if source == InstructionSource::Project {
            100
        } else {
            110
        };
        stamp.dedupes_user = dedupes_user;
        let entry = body.map(|body| PromptEntry {
            source: target.source,
            version: sha256_version(&body),
            body,
            scope: target.scope,
            delivery: PromptDelivery::Context,
            order,
        });
        Ok(Some(InstructionLoad { entry, stamp }))
    }
}

impl LoadPrompt for Sources {
    fn load(
        &self,
        target: PromptSourceTarget,
        cancel: CancellationToken,
    ) -> HostFuture<'_, Option<PromptEntry>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(HostError::Cancelled("prompt source load cancelled".into()));
            }
            if self.stopped.is_cancelled() {
                return Err(HostError::failed("prompt sources reloading"));
            }
            let (body, delivery, order) = match target.source.as_str() {
                BASE => (
                    Some(self.initial_base.to_string()),
                    PromptDelivery::System,
                    0,
                ),
                PROJECT_INSTRUCTIONS | USER_INSTRUCTIONS => {
                    let source = InstructionSource::from_name(&target.source)
                        .expect("matched instruction source");
                    let gate =
                        host_config::instruction_gate(&self.tools, source).map_err(|error| {
                            match error {
                                dim_agent_runtime::AgentError::Closed(message)
                                | dim_agent_runtime::AgentError::BranchEnded(message) => {
                                    HostError::classified(HostErrorKind::OwnerClosed, message)
                                }
                                dim_agent_runtime::AgentError::Cancelled(message) => {
                                    HostError::Cancelled(message)
                                }
                                other => HostError::failed(other.to_string()),
                            }
                        })?;
                    let project_open_at_read = !gate.tokens.lock().unwrap()
                        [InstructionSource::Project.index()]
                    .is_cancelled();
                    return match self
                        .load_instruction(
                            target,
                            source,
                            InstructionAdmission {
                                gate,
                                start_seq: 0,
                                project_open_at_read,
                                project_token_open_at_read: project_open_at_read,
                                turn_adoption: false,
                                owed: 0,
                            },
                            cancel,
                        )
                        .await
                    {
                        Ok(loaded) => Ok(loaded.and_then(|value| value.entry)),
                        Err(PromptLoadError::Cancelled { message }) => {
                            Err(HostError::Cancelled(message))
                        }
                        Err(PromptLoadError::Closed { message }) => {
                            Err(HostError::classified(HostErrorKind::OwnerClosed, message))
                        }
                        Err(other) => Err(HostError::failed(other.to_string())),
                    };
                }
                ENVIRONMENT => {
                    if self.config.environment_context == InstructionMode::Off {
                        return Ok(None);
                    }
                    let snapshot = self.environments.get().snapshot();
                    let body = render_session_environments(
                        &self.ctx,
                        &self.platform,
                        &snapshot,
                        &self.policy,
                        self.tools.effective_mode() == dim_agent_types::ToolMode::Shell,
                    )
                    .await?;
                    (Some(body), PromptDelivery::State, 200)
                }
                DATE => (
                    Some(context_block::text(&(self.today)())),
                    PromptDelivery::State,
                    210,
                ),
                LANGUAGE => (
                    self.language.get().language.map(language_body),
                    PromptDelivery::State,
                    220,
                ),
                SESSION => {
                    return Ok(session_entry(
                        self.config.system_prompt.clone(),
                        target.scope,
                    ));
                }
                other => {
                    return Err(HostError::classified(
                        HostErrorKind::UnknownSource,
                        format!("unknown prompt source: {other}"),
                    ));
                }
            };
            Ok(body.map(|body| PromptEntry {
                source: target.source,
                version: sha256_version(&body),
                body,
                scope: target.scope,
                delivery,
                order,
            }))
        })
    }
}

pub struct PromptSourcesPlugin {
    platform: Key<HostPlatform>,
    config: Key<SessionScope>,
    tools: Key<ToolRegistry>,
    sources: Key<PromptSources>,
    registry: Key<PromptRegistryReady>,
    language: Key<SessionLanguage>,
    environments: Key<SessionEnvironments>,
    settings: Option<Key<crate::prompt::settings::PromptSettings>>,
    pub today: Today,
    policy: PromptSourcesConfig,
}
impl PromptSourcesPlugin {
    pub fn new(names: &Names<'_>, today: Today) -> rutis::Result<Self> {
        Self::with_config(names, today, PromptSourcesConfig::default())
    }
    pub fn with_config(
        names: &Names<'_>,
        today: Today,
        policy: PromptSourcesConfig,
    ) -> rutis::Result<Self> {
        let session = names.instance(SESSION_GROUP)?;
        Ok(Self {
            platform: names.key()?,
            config: names.key()?,
            tools: names.key()?,
            sources: names.key()?,
            registry: registry_ready_key(session),
            language: names.key()?,
            environments: names.key()?,
            settings: names
                .registered::<crate::prompt::settings::PromptSettings>()
                .then(|| names.key::<crate::prompt::settings::PromptSettings>())
                .transpose()?,
            today,
            policy,
        })
    }
}
impl DynPlugin for PromptSourcesPlugin {
    fn name(&self) -> &str {
        "PromptSources"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.platform.erase(),
            self.config.erase(),
            self.tools.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let platform = ctx.require_at(&self.platform)?;
            let scope = ctx.require_at(&self.config)?;
            let config = Arc::new(
                scope
                    .describe()
                    .map_err(|error| {
                        rutis::Error::msg(format!("Session description unavailable: {error}"))
                    })?
                    .config,
            );
            let tools = ctx.require_at(&self.tools)?;
            let language = Arc::new(SessionLanguage::new(config.language));
            let environments = Arc::new(resolve_session_environments(
                ctx,
                &scope.session_id(),
                &config,
            )?);
            let initial_base = match &self.policy.base {
                Some(base) => base.clone(),
                None => match PromptSetting::Base
                    .read(
                        ctx,
                        self.settings.as_ref(),
                        ctx.cancellation_token().child_token(),
                    )
                    .await
                {
                    Ok(Some(text)) => Arc::from(text),
                    Ok(None) => Arc::from(builtin_base()),
                    Err(error) => {
                        tracing::warn!(%error, "base prompt setting was not read");
                        Arc::from(builtin_base())
                    }
                },
            };
            let builtin = Arc::new(Sources {
                ctx: ctx.clone(),
                platform,
                config: config.clone(),
                tools,
                today: self.today.clone(),
                stopped: ctx.cancellation_token(),
                policy: self.policy.clone(),
                settings: self.settings.clone(),
                initial_base,
                language: language.clone(),
                environments: environments.clone(),
            });
            let sources: Arc<dyn LoadPrompt> = builtin.clone();
            let prompt_sources = Arc::new(PromptSources {
                backing: SourceBacking::Registry {
                    sources: Arc::default(),
                    config,
                },
                builtin: Some(builtin),
                active: Arc::default(),
                closed: ctx.cancellation_token(),
                provides_environments: true,
            });
            for name in SOURCES {
                prompt_sources.register(
                    ctx,
                    name.to_owned(),
                    source_callback(&prompt_sources, sources.clone()),
                )?;
            }
            ctx.provide_at(self.sources.clone(), prompt_sources)?;
            ctx.provide_at(self.registry.clone(), Arc::new(PromptRegistryReady))?;
            ctx.provide_at(self.language.clone(), language)?;
            ctx.provide_at(self.environments.clone(), environments)?;
            Ok(Effect::Done)
        })
    }
}

pub struct PromptSourcesBranchPlugin {
    branch: Key<BranchLifecycle>,
    sources: Key<PromptSources>,
    configure: Key<Prompt>,
    prompts: Key<StateCell<PromptSnapshot>>,
    language: Key<SessionLanguage>,
    environments: Key<SessionEnvironments>,
    every: Duration,
}
impl DynPlugin for PromptSourcesBranchPlugin {
    fn name(&self) -> &str {
        "PromptSourcesBranch"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.branch.erase(),
            self.sources.erase(),
            self.configure.erase(),
            self.prompts.erase(),
            self.language.erase(),
            self.environments.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let branch = ctx.require_at(&self.branch)?;
            let host = ctx.require_at(&self.sources)?;
            let configure = ctx.require_at(&self.configure)?;
            let prompts = ctx.require_at(&self.prompts)?;
            let language = ctx.require_at(&self.language)?;
            let environments = ctx.require_at(&self.environments)?;
            let managed_environments = crate::environment::managed_parent(&environments).is_some();
            let skip_environment = environment_context_off(&host);
            let (every, lifecycle) = (self.every, ctx.cancellation_token());
            let initial_opening = branch.phase() != BranchPhase::Active;
            let prompts = prompts.subscribe();
            let tasks = TaskTracker::new();
            tasks.spawn(async move {
                tokio::select! {
                    _ = lifecycle.cancelled() => return,
                    active = branch.activated() => if !active { return },
                }
                if initial_opening {
                    if !reconcile_language(&lifecycle, &branch, &configure, &prompts, &language)
                        .await
                    {
                        return;
                    }
                    if !managed_environments
                        && !skip_environment
                        && !reconcile_environments(
                            &lifecycle,
                            &branch,
                            &host,
                            &configure,
                            &environments,
                        )
                        .await
                    {
                        return;
                    }
                    tokio::select! {
                        _ = lifecycle.cancelled() => return,
                        _ = branch.closing() => return,
                        _ = tokio::time::sleep(every) => {}
                    }
                }
                loop {
                    let mut changed = Vec::new();
                    for target in targets(CHECKED).into_iter().filter(|target| {
                        target.source != LANGUAGE
                            && !(skip_environment && target.source == ENVIRONMENT)
                    }) {
                        if has_builtin_instructions(&host)
                            && let Some(source) = InstructionSource::from_name(&target.source)
                        {
                            let Some(admission) =
                                crate::prompt::prepare_instruction_read(&configure, source)
                            else {
                                continue;
                            };
                            let loaded = tokio::select! {
                                _ = lifecycle.cancelled() => return,
                                _ = branch.closing() => return,
                                loaded = load_instruction(
                                    &host,
                                    target.clone(),
                                    source,
                                    admission,
                                    lifecycle.clone(),
                                ) => loaded,
                            };
                            match loaded {
                                Ok(None) => {}
                                Ok(Some(loaded)) => {
                                    if loaded.entry.as_ref()
                                        == prompts
                                            .borrow()
                                            .entries
                                            .get(&(target.source.clone(), target.scope.clone()))
                                    {
                                        crate::prompt::settle_instruction_unchanged(
                                            &configure, loaded,
                                        );
                                    } else {
                                        changed.push((
                                            target,
                                            crate::prompt::LoadedValue::Instruction(Some(loaded)),
                                        ));
                                    }
                                }
                                Err(error) => {
                                    tracing::warn!(%error, source = target.source, "prompt source was not checked");
                                }
                            }
                            continue;
                        }
                        let current = tokio::select! {
                            _ = lifecycle.cancelled() => return,
                            loaded = host.load(target.clone(), cancelled_on(&lifecycle)) => loaded,
                        };
                        match current {
                            Ok(current)
                                if current.as_ref()
                                    != prompts
                                        .borrow()
                                        .entries
                                        .get(&(target.source.clone(), target.scope.clone())) =>
                            {
                                changed.push((target, crate::prompt::LoadedValue::Plain(current)));
                            }
                            Ok(_) => {}
                            Err(error) => tracing::warn!(%error, source = target.source, "prompt source was not checked"),
                        }
                    }
                    if !changed.is_empty() {
                        tokio::select! {
                            _ = lifecycle.cancelled() => return,
                            result = crate::prompt::configure_periodic(&configure, changed) => {
                                if let Err(error) = result {
                                    tracing::warn!(%error, "changed prompt sources were not adopted");
                                }
                            }
                        }
                    }
                    if !reconcile_language(&lifecycle, &branch, &configure, &prompts, &language)
                        .await
                    {
                        return;
                    }
                    if !managed_environments
                        && !skip_environment
                        && !reconcile_environments(
                            &lifecycle,
                            &branch,
                            &host,
                            &configure,
                            &environments,
                        )
                        .await
                    {
                        return;
                    }
                    #[cfg(feature = "testing")]
                    crate::prompt::test_pause(&configure, "periodic-reconciled").await;
                    tokio::select! {
                        _ = lifecycle.cancelled() => return,
                        _ = branch.closing() => return,
                        _ = tokio::time::sleep(every) => {}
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

async fn reconcile_language(
    lifecycle: &CancellationToken,
    branch: &BranchLifecycle,
    configure: &Prompt,
    prompts: &tokio::sync::watch::Receiver<PromptSnapshot>,
    language: &SessionLanguage,
) -> bool {
    let language_target = targets([LANGUAGE]).pop().expect("language target");
    loop {
        let current = language.get();
        let adopted = configure.adopted_version(language_target.clone());
        if adopted == Some(current.version) {
            return true;
        }
        let desired = language_entry(current.language, language_target.scope.clone());
        let existing = prompts
            .borrow()
            .entries
            .get(&(
                language_target.source.clone(),
                language_target.scope.clone(),
            ))
            .cloned();
        if adopted.is_none() && current.version == 0 && desired == existing {
            return true;
        }
        let request = crate::prompt::PromptConfigure {
            model: None,
            sources: vec![crate::prompt::PromptSourceAdoption {
                target: language_target.clone(),
                entry: desired,
                version: Some(current.version),
            }],
            reload: Vec::new(),
        };
        let outcome = tokio::select! {
            _ = lifecycle.cancelled() => return false,
            _ = branch.closing() => return false,
            result = configure.configure(request) => result,
        };
        match outcome {
            Ok(_) if language.get().version != current.version => continue,
            Ok(_) => return true,
            Err(error) => {
                tracing::warn!(%error, source = LANGUAGE, "language prompt source was not adopted");
                return true;
            }
        }
    }
}

async fn reconcile_environments(
    lifecycle: &CancellationToken,
    branch: &BranchLifecycle,
    host: &PromptSources,
    configure: &Prompt,
    environments: &SessionEnvironments,
) -> bool {
    let env_target = targets([ENVIRONMENT]).pop().expect("environment target");
    loop {
        let current = environments.get();
        let adopted = configure.adopted_version(env_target.clone());
        if adopted == Some(current.version) {
            return true;
        }
        if adopted.is_none() && current.version == 0 {
            return true;
        }
        let loaded = tokio::select! {
            _ = lifecycle.cancelled() => return false,
            _ = branch.closing() => return false,
            result = host.load(env_target.clone(), cancelled_on(lifecycle)) => result,
        };
        let desired = match loaded {
            Ok(entry) => entry,
            Err(error) => {
                tracing::warn!(%error, source = ENVIRONMENT, "environment prompt source was not loaded");
                return true;
            }
        };
        let request = crate::prompt::PromptConfigure {
            model: None,
            sources: vec![crate::prompt::PromptSourceAdoption {
                target: env_target.clone(),
                entry: desired,
                version: Some(current.version),
            }],
            reload: Vec::new(),
        };
        let outcome = tokio::select! {
            _ = lifecycle.cancelled() => return false,
            _ = branch.closing() => return false,
            result = configure.configure(request) => result,
        };
        match outcome {
            Ok(_) if environments.get().version != current.version => continue,
            Ok(_) => return true,
            Err(error) => {
                tracing::warn!(%error, source = ENVIRONMENT, "environment prompt source was not adopted");
                return true;
            }
        }
    }
}
