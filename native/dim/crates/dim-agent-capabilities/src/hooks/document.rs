use super::sources::{HookSourceId, HookSourceState, HookSourcesSnapshot};
use std::{
    collections::{BTreeMap, HashSet},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HookEvent {
    SessionStart,
    UserPromptSubmit,
    PreToolUse,
    PermissionRequest,
    PostToolUse,
    PostToolUseFailure,
    Stop,
    Notification,
}
impl HookEvent {
    pub const ALL: [Self; 8] = [
        Self::SessionStart,
        Self::UserPromptSubmit,
        Self::PreToolUse,
        Self::PermissionRequest,
        Self::PostToolUse,
        Self::PostToolUseFailure,
        Self::Stop,
        Self::Notification,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Self::SessionStart => "SessionStart",
            Self::UserPromptSubmit => "UserPromptSubmit",
            Self::PreToolUse => "PreToolUse",
            Self::PermissionRequest => "PermissionRequest",
            Self::PostToolUse => "PostToolUse",
            Self::PostToolUseFailure => "PostToolUseFailure",
            Self::Stop => "Stop",
            Self::Notification => "Notification",
        }
    }
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|event| event.name() == name)
    }
    pub fn matcher_input(self) -> Option<&'static str> {
        match self {
            Self::SessionStart => Some("startup"),
            Self::Notification => Some("permission_prompt"),
            _ => None,
        }
    }
    pub fn default_timeout(self) -> Duration {
        Duration::from_secs(if self == Self::UserPromptSubmit {
            30
        } else {
            600
        })
    }
    pub fn matcher_ignored(self) -> bool {
        matches!(self, Self::UserPromptSubmit | Self::Stop)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnFailure {
    #[default]
    Continue,
    Block,
}
impl OnFailure {
    pub fn name(self) -> &'static str {
        match self {
            Self::Continue => "continue",
            Self::Block => "block",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HookState {
    Ok,
    Unsupported,
    Invalid,
}

pub use crate::agent_loop::input_queue::CheckCancelled as HookCallbackCancelled;

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum CallbackHookEvent {
    PreToolUse,
    PostToolUse,
    SessionStart,
    Stop,
}
impl CallbackHookEvent {
    pub fn into_hook_event(self) -> HookEvent {
        match self {
            Self::PreToolUse => HookEvent::PreToolUse,
            Self::PostToolUse => HookEvent::PostToolUse,
            Self::SessionStart => HookEvent::SessionStart,
            Self::Stop => HookEvent::Stop,
        }
    }
}
impl From<CallbackHookEvent> for HookEvent {
    fn from(event: CallbackHookEvent) -> Self {
        event.into_hook_event()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HookKind {
    Command,
    Callback,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HookCallbackDecision {
    Allow,
    Deny,
    Ask,
    Defer,
    Approve,
    Block,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookCallbackToolResponse {
    pub content: dim_agent_types::ToolContent,
    pub is_error: bool,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookCallbackEvent {
    pub event: CallbackHookEvent,
    pub session_id: String,
    pub cwd: String,
    pub permission_mode: String,
    pub branch_id: String,
    pub collaboration_role: String,
    pub dim_source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_input: Option<dim_agent_types::JsonObject>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_decision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_response: Option<HookCallbackToolResponse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_hook_active: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct HookCallbackReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<HookCallbackDecision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub additional_context: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RegisterHookCallback {
    pub plugin: String,
    pub event: CallbackHookEvent,
    #[serde(default)]
    pub matcher: Option<String>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub on_failure: Option<OnFailure>,
}

pub type HookCallbackFn = std::sync::Arc<
    dyn Fn(
            HookCallbackEvent,
            HookCallbackCancelled,
        )
            -> rutis::host::BoxFuture<'static, Result<HookCallbackReply, crate::host::HostError>>
        + Send
        + Sync,
>;

#[derive(Clone)]
pub struct HookCallbackRegistration {
    pub id: u64,
    pub plugin: String,
    pub event: CallbackHookEvent,
    pub matcher: Option<String>,
    pub timeout_ms: Option<u64>,
    pub on_failure: OnFailure,
    pub lifetime: CancellationToken,
    pub callback: HookCallbackFn,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HooksDocument {
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    pub hooks: BTreeMap<String, Vec<HookGroup>>,
    pub disable_all_hooks: bool,
}
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HookGroup {
    pub matcher: Option<String>,
    pub hooks: Vec<HookHandlerSetting>,
}
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HookHandlerSetting {
    #[serde(rename = "type")]
    pub kind: Option<String>,
    pub command: Option<String>,
    pub command_windows: Option<String>,
    pub timeout: Option<u64>,
    pub on_failure: Option<OnFailure>,
    pub r#async: bool,
    pub args: Option<serde_json::Value>,
    #[serde(rename = "if")]
    pub condition: Option<serde_json::Value>,
}
impl HookHandlerSetting {
    fn state(&self, event_supported: bool) -> HookState {
        if !event_supported || self.args.is_some() || self.condition.is_some() {
            return HookState::Unsupported;
        }
        if self.kind.as_deref() != Some("command") {
            return if self.kind.is_none() {
                HookState::Invalid
            } else {
                HookState::Unsupported
            };
        }
        if self
            .command
            .as_deref()
            .is_none_or(|command| command.trim().is_empty())
            || self.timeout == Some(0)
        {
            return HookState::Invalid;
        }
        HookState::Ok
    }
}

enum Matcher {
    All,
    Names(Vec<String>),
    Pattern(regex::Regex),
}
impl Matcher {
    fn parse(value: Option<&str>) -> Result<Self, String> {
        let value = value.unwrap_or("").trim();
        if value.is_empty() || value == "*" {
            return Ok(Self::All);
        }
        let exact = value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ' ' | ',' | '|'));
        if exact {
            return Ok(Self::Names(
                value
                    .split(['|', ','])
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
                    .collect(),
            ));
        }
        regex::Regex::new(value)
            .map(Self::Pattern)
            .map_err(|error| error.to_string())
    }
    fn matches(&self, name: &str, aliases: &[String]) -> bool {
        let aliased = |candidate: &str| aliases.iter().any(|alias| candidate == alias);
        match self {
            Self::All => true,
            Self::Names(names) => names.iter().any(|candidate| {
                (candidate == name
                    && !crate::tool_registry::mcp_names::is_legacy_spelling(candidate))
                    || aliased(candidate)
            }),
            Self::Pattern(pattern) => {
                pattern.is_match(name) || aliases.iter().any(|alias| pattern.is_match(alias))
            }
        }
    }
}

pub fn validate_matcher(value: Option<&str>) -> Result<(), String> {
    Matcher::parse(value).map(|_| ())
}

#[derive(Clone)]
pub enum HookExecution {
    Command {
        plugin_root: Option<std::path::PathBuf>,
        command: String,
        command_windows: Option<String>,
    },
    Callback {
        id: u64,
        lifetime: CancellationToken,
        callback: HookCallbackFn,
    },
}

impl std::fmt::Debug for HookExecution {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Command {
                plugin_root,
                command,
                command_windows,
            } => f
                .debug_struct("Command")
                .field("plugin_root", plugin_root)
                .field("command", command)
                .field("command_windows", command_windows)
                .finish(),
            Self::Callback { id, .. } => f.debug_struct("Callback").field("id", id).finish(),
        }
    }
}

impl PartialEq for HookExecution {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Command {
                    plugin_root: a_root,
                    command: a_cmd,
                    command_windows: a_win,
                },
                Self::Command {
                    plugin_root: b_root,
                    command: b_cmd,
                    command_windows: b_win,
                },
            ) => a_root == b_root && a_cmd == b_cmd && a_win == b_win,
            (Self::Callback { id: a, .. }, Self::Callback { id: b, .. }) => a == b,
            _ => false,
        }
    }
}

impl Eq for HookExecution {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HookHandler {
    pub event: HookEvent,
    pub source: HookSourceId,
    pub timeout: Duration,
    pub on_failure: OnFailure,
    pub asynchronous: bool,
    pub execution: HookExecution,
}
impl HookHandler {
    pub fn command(&self, windows: bool) -> Option<&str> {
        match &self.execution {
            HookExecution::Command {
                command,
                command_windows,
                ..
            } => match (windows, command_windows) {
                (true, Some(command)) => Some(command),
                _ => Some(command),
            },
            HookExecution::Callback { .. } => None,
        }
    }

    pub fn plugin_root(&self) -> Option<&std::path::Path> {
        match &self.execution {
            HookExecution::Command { plugin_root, .. } => plugin_root.as_deref(),
            HookExecution::Callback { .. } => None,
        }
    }

    pub fn callback_lifetime(&self) -> Option<&CancellationToken> {
        match &self.execution {
            HookExecution::Callback { lifetime, .. } => Some(lifetime),
            HookExecution::Command { .. } => None,
        }
    }

    pub fn is_retired(&self) -> bool {
        self.callback_lifetime()
            .is_some_and(CancellationToken::is_cancelled)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HookEntry {
    pub source: HookSourceId,
    pub event: String,
    pub matcher: Option<String>,
    pub kind: HookKind,
    pub command: Option<String>,
    pub timeout: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
    pub on_failure: &'static str,
    pub r#async: bool,
    pub state: HookState,
}

pub(crate) fn effective(snapshot: &HookSourcesSnapshot) -> bool {
    !snapshot.sources.iter().any(|source| {
        source.id == HookSourceId::User
            && source
                .document
                .as_ref()
                .is_some_and(|user| user.disable_all_hooks)
    })
}

pub fn handlers(
    snapshot: &HookSourcesSnapshot,
    event: HookEvent,
    name: Option<&str>,
    aliases: &[String],
) -> Vec<HookHandler> {
    if !effective(snapshot) {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    let mut handlers = Vec::new();
    for source in &snapshot.sources {
        if !source.enabled || source.state != HookSourceState::Ok {
            continue;
        }
        let Some(document) = &source.document else {
            continue;
        };
        let Some(groups) = document.hooks.get(event.name()) else {
            continue;
        };
        for group in groups {
            let Ok(matcher) = Matcher::parse(group.matcher.as_deref()) else {
                continue;
            };
            let matches = match (event.matcher_ignored(), event.matcher_input()) {
                (true, _) => true,
                (_, Some(input)) => matcher.matches(input, &[]),
                (_, None) => match name {
                    Some(name) => matcher.matches(name, aliases),
                    None => true,
                },
            };
            if !matches {
                continue;
            }
            for setting in &group.hooks {
                if setting.state(true) != HookState::Ok {
                    continue;
                }
                let Some(command) = setting.command.clone() else {
                    continue;
                };
                let plugin_root = match &source.id {
                    HookSourceId::Plugin(_) => source.path.clone(),
                    HookSourceId::User | HookSourceId::Project => None,
                };
                if !seen.insert((command.clone(), plugin_root.clone())) {
                    continue;
                }
                handlers.push(HookHandler {
                    event,
                    source: source.id.clone(),
                    timeout: setting
                        .timeout
                        .map(Duration::from_secs)
                        .unwrap_or_else(|| event.default_timeout()),
                    on_failure: setting.on_failure.unwrap_or_default(),
                    asynchronous: setting.r#async,
                    execution: HookExecution::Command {
                        plugin_root,
                        command,
                        command_windows: setting.command_windows.clone(),
                    },
                });
            }
        }
    }
    handlers
}

pub(crate) fn callback_handlers(
    snapshot: &HookSourcesSnapshot,
    callbacks: &[HookCallbackRegistration],
    event: HookEvent,
    name: Option<&str>,
    aliases: &[String],
) -> Vec<HookHandler> {
    if !effective(snapshot) {
        return Vec::new();
    }
    let mut matched = Vec::new();
    for registration in callbacks {
        if registration.lifetime.is_cancelled() {
            continue;
        }
        if registration.event.into_hook_event() != event {
            continue;
        }
        let source_id = HookSourceId::Plugin(registration.plugin.clone());
        let source_disabled = snapshot
            .sources
            .iter()
            .find(|source| source.id == source_id)
            .is_some_and(|source| !source.enabled || source.state != HookSourceState::Ok);
        if source_disabled {
            continue;
        }
        let Ok(matcher) = Matcher::parse(registration.matcher.as_deref()) else {
            continue;
        };
        let matches = match (event.matcher_ignored(), event.matcher_input()) {
            (true, _) => true,
            (_, Some(input)) => matcher.matches(input, &[]),
            (_, None) => match name {
                Some(name) => matcher.matches(name, aliases),
                None => true,
            },
        };
        if !matches {
            continue;
        }
        let timeout = registration
            .timeout_ms
            .map(Duration::from_millis)
            .unwrap_or_else(|| event.default_timeout());
        matched.push(HookHandler {
            event,
            source: source_id,
            timeout,
            on_failure: registration.on_failure,
            asynchronous: false,
            execution: HookExecution::Callback {
                id: registration.id,
                lifetime: registration.lifetime.clone(),
                callback: registration.callback.clone(),
            },
        });
    }
    matched
}

pub fn entries(snapshot: &HookSourcesSnapshot) -> Vec<HookEntry> {
    let mut entries = Vec::new();
    for source in &snapshot.sources {
        let Some(document) = &source.document else {
            continue;
        };
        for (event, groups) in &document.hooks {
            let supported = HookEvent::from_name(event).is_some();
            for group in groups {
                let invalid = Matcher::parse(group.matcher.as_deref()).is_err();
                for setting in &group.hooks {
                    let state = match (invalid, setting.state(supported)) {
                        (true, _) => HookState::Invalid,
                        (false, state) => state,
                    };
                    entries.push(HookEntry {
                        source: source.id.clone(),
                        event: event.clone(),
                        matcher: group.matcher.clone(),
                        kind: HookKind::Command,
                        command: setting.command.clone(),
                        timeout: setting.timeout.unwrap_or_else(|| {
                            HookEvent::from_name(event)
                                .map(HookEvent::default_timeout)
                                .unwrap_or(Duration::from_secs(600))
                                .as_secs()
                        }),
                        timeout_ms: None,
                        on_failure: setting.on_failure.unwrap_or_default().name(),
                        r#async: setting.r#async,
                        state,
                    });
                }
            }
        }
    }
    entries
}

pub fn callback_entries(callbacks: &[HookCallbackRegistration]) -> Vec<HookEntry> {
    callbacks
        .iter()
        .map(|registration| {
            let event = registration.event.into_hook_event();
            let timeout = registration
                .timeout_ms
                .map(|ms| ms.div_ceil(1000))
                .unwrap_or_else(|| event.default_timeout().as_secs());
            let state = if Matcher::parse(registration.matcher.as_deref()).is_ok()
                && registration.timeout_ms != Some(0)
            {
                HookState::Ok
            } else {
                HookState::Invalid
            };
            HookEntry {
                source: HookSourceId::Plugin(registration.plugin.clone()),
                event: event.name().to_owned(),
                matcher: registration.matcher.clone(),
                kind: HookKind::Callback,
                command: None,
                timeout,
                timeout_ms: registration.timeout_ms,
                on_failure: registration.on_failure.name(),
                r#async: false,
                state,
            }
        })
        .collect()
}
