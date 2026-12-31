use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use dim_agent_runtime::{SessionConfig, SessionEnvEntry, SessionEnvironmentsConfig};
use dim_agent_types::ToolResult;
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, ErrorKind, Key};
use rutis_bridge::session::{
    Error as SessionError, HostDispatch, Value as SessionValue, call_service, code, host_key,
    host_key_in, settle,
};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::file_storage::{
    Bytes, MentionsReply, MentionsRequest, ReadReply, ReadRequest, StageSessionFileReply,
    StageSessionFileRequest, WorkspaceEditRequest, WorkspaceResolveReply, WorkspaceResolveRequest,
    WorkspaceToolRequest, WorkspaceWriteRequest,
};
use crate::host_platform::command::OutputTail;
use crate::host_platform::{
    ExecShellRuntime, HostPlatformError, Os, OutputFileRequest, OutputPageReply, OutputPathReply,
    OutputRequest, ReadOutputReply, ReadOutputRequest, ShellRequest, ShellWrite, SpawnReply,
    SpawnRequest, StderrTailReply, StderrTailRequest, TaskRequest, WaitReply, WaitRequest,
};
use crate::workspace_tools::files::{WorkspaceReadReply, WorkspaceWriteReply};

pub const LOCAL_TARGET: &str = "local";

#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub const SERVICE_FILE_STORAGE: &str = "fileStorage";
pub const SERVICE_HOST_PLATFORM: &str = "hostPlatform";
pub const SERVICE_ENVIRONMENT_WAKE: &str = "environmentWake";
pub const ENV_MANIFEST_PREFIX: &str = "env@";
pub const DEFAULT_WAKE_TIMEOUT_MS: u64 = 60_000;
pub const MAX_WAKE_TIMEOUT_MS: u64 = 3_600_000;
const MAX_TARGET_LEN: usize = 64;
pub(crate) const REMOTE_DESCRIBE_TIMEOUT: Duration = Duration::from_secs(5);
const STAGE_CHUNK_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum EnvService {
    #[serde(rename = "fileStorage")]
    FileStorage,
    #[serde(rename = "hostPlatform")]
    HostPlatform,
}

impl EnvService {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FileStorage => SERVICE_FILE_STORAGE,
            Self::HostPlatform => SERVICE_HOST_PLATFORM,
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            SERVICE_FILE_STORAGE => Some(Self::FileStorage),
            SERVICE_HOST_PLATFORM => Some(Self::HostPlatform),
            _ => None,
        }
    }
}

impl std::fmt::Display for EnvService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EnvironmentWakeRequest {
    pub target: String,
    pub service: EnvService,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum EnvironmentWakeReply {
    Ready,
    NotRegistered,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case", deny_unknown_fields)]
pub enum EnvironmentWakeError {
    #[error("invalid environment wake request: {message}")]
    Invalid { message: String },
    #[error("wake of {service} on environment `{target}` timed out")]
    Timeout { target: String, service: EnvService },
    #[error("wake of {service} on environment `{target}` was cancelled")]
    Cancelled { target: String, service: EnvService },
    #[error("failed to wake {service} on environment `{target}`: {message}")]
    Failed {
        target: String,
        service: EnvService,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MountTargetError {
    #[error("environment target must not be empty")]
    Empty,
    #[error("environment target {0:?} exceeds {MAX_TARGET_LEN} bytes")]
    TooLong(String),
    #[error("environment target {0:?} is reserved for the local environment")]
    ReservedLocal(String),
    #[error("invalid environment target {0:?}: use lowercase ASCII letters, digits, and `-`")]
    InvalidCharacters(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MountTarget {
    Local,
    Remote(String),
}

impl MountTarget {
    pub fn remote(id: impl Into<String>) -> Result<Self, MountTargetError> {
        let id = id.into();
        if id.is_empty() {
            return Err(MountTargetError::Empty);
        }
        if id.len() > MAX_TARGET_LEN {
            return Err(MountTargetError::TooLong(id));
        }
        if id == LOCAL_TARGET {
            return Err(MountTargetError::ReservedLocal(id));
        }
        if !id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        {
            return Err(MountTargetError::InvalidCharacters(id));
        }
        Ok(Self::Remote(id))
    }

    pub fn parse(raw: &str) -> Result<Self, MountTargetError> {
        if raw == LOCAL_TARGET {
            Ok(Self::Local)
        } else {
            Self::remote(raw)
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Local => LOCAL_TARGET,
            Self::Remote(id) => id.as_str(),
        }
    }

    pub fn is_local(&self) -> bool {
        matches!(self, Self::Local)
    }

    pub fn service_name(&self, canonical_service: &str) -> String {
        format!("{canonical_service}@{}", self.as_str())
    }

    pub fn manifest_name(&self) -> String {
        format!("{ENV_MANIFEST_PREFIX}{}", self.as_str())
    }

    pub fn plugin_name(&self, canonical_plugin: &str) -> String {
        match self {
            Self::Local => canonical_plugin.to_owned(),
            Self::Remote(id) => format!("{canonical_plugin}@{id}"),
        }
    }
}

impl std::fmt::Display for MountTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for MountTarget {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for MountTarget {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

pub fn parse_env_manifest_name(service_name: &str) -> Option<MountTarget> {
    let raw = service_name.strip_prefix(ENV_MANIFEST_PREFIX)?;
    MountTarget::parse(raw).ok()
}

pub fn parse_env_service_name(service_name: &str) -> Option<(&str, MountTarget)> {
    let (service, raw_target) = service_name.split_once('@')?;
    if service.is_empty() || service == "env" {
        return None;
    }
    let target = MountTarget::parse(raw_target).ok()?;
    Some((service, target))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentManifest {
    pub target: String,
    pub os: Os,
    pub arch: String,
    pub home: String,
    pub roots: Vec<String>,
    pub services: Vec<String>,
}

impl EnvironmentManifest {
    pub fn mount_target(&self) -> Result<MountTarget, MountTargetError> {
        MountTarget::parse(&self.target)
    }
}

const ENV_MANIFEST_INTERNAL_SERVICE: &str = "envManifest";

pub struct EnvManifestService {
    manifest: EnvironmentManifest,
}

#[rutis::service(name = "envManifest")]
impl EnvManifestService {
    pub fn describe(&self) -> EnvironmentManifest {
        self.manifest.clone()
    }
}

#[derive(Clone)]
pub struct EnvManifestPlugin {
    target: MountTarget,
    plugin_name: String,
    manifest: EnvironmentManifest,
}

impl EnvManifestPlugin {
    pub fn new(target: MountTarget, mut manifest: EnvironmentManifest) -> Self {
        manifest.target = target.as_str().to_owned();
        let plugin_name = target.plugin_name("EnvManifest");
        Self {
            target,
            plugin_name,
            manifest,
        }
    }
}

impl DynPlugin for EnvManifestPlugin {
    fn name(&self) -> &str {
        &self.plugin_name
    }

    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        let target = self.target.clone();
        let manifest = self.manifest.clone();
        Box::pin(async move {
            let service_name = target.manifest_name();
            let scope = ctx.instance();
            ctx.provide_at(
                Key::<EnvManifestService>::of().instance(scope),
                Arc::new(EnvManifestService { manifest }),
            )?;
            let dispatch = ctx
                .get_at::<dyn HostDispatch>(&host_key_in(ENV_MANIFEST_INTERNAL_SERVICE, scope))
                .ok_or_else(|| {
                    rutis::Error::from(ErrorKind::PluginFailed(Box::new(std::io::Error::other(
                        "envManifest service was not exposed",
                    ))))
                })?;
            ctx.provide_at(host_key(&service_name), dispatch)?;
            Ok(Effect::Done)
        })
    }
}

pub fn provide_targeted_marked_service<T: Send + Sync + 'static>(
    ctx: &Ctx,
    target: &MountTarget,
    canonical_name: &str,
    service: Arc<T>,
) -> rutis::Result<()> {
    let targeted_name = target.service_name(canonical_name);
    match target {
        MountTarget::Local => {
            ctx.provide_as::<T>(service)?;
            if let Some(dispatch) = ctx.get_at::<dyn HostDispatch>(&host_key(canonical_name)) {
                ctx.provide_at(host_key(&targeted_name), dispatch)?;
            }
        }
        MountTarget::Remote(_) => {
            let scope = ctx.instance();
            ctx.provide_at(Key::<T>::of().instance(scope), service)?;
            let dispatch = ctx
                .get_at::<dyn HostDispatch>(&host_key_in(canonical_name, scope))
                .ok_or_else(|| {
                    rutis::Error::from(ErrorKind::PluginFailed(Box::new(std::io::Error::other(
                        format!("marked service {canonical_name} was not exposed"),
                    ))))
                })?;
            ctx.provide_at(host_key(&targeted_name), dispatch)?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum SessionEnvError {
    #[error("environment `{target}` is not allowed in this session")]
    NotAllowed { target: String },
    #[error("environment `{target}` is offline")]
    Offline { target: String },
    #[error("cannot remove the last environment from a session")]
    LastEnvironment,
    #[error("invalid environment configuration: {message}")]
    Invalid { message: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionEnvSnapshot {
    pub envs: BTreeMap<MountTarget, SessionEnvEntry>,
    pub default_env: MountTarget,
    pub version: u64,
    pub on_demand_envs: BTreeSet<MountTarget>,
}

impl SessionEnvSnapshot {
    pub fn is_local_only(&self) -> bool {
        self.envs.len() == 1 && self.envs.contains_key(&MountTarget::Local)
    }

    pub fn to_config(&self) -> SessionEnvironmentsConfig {
        SessionEnvironmentsConfig {
            envs: self
                .envs
                .iter()
                .map(|(target, entry)| (target.as_str().to_owned(), entry.clone()))
                .collect(),
            default_env: self.default_env.as_str().to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSessionEnv {
    pub target: MountTarget,
    pub cwd: String,
    pub on_demand: bool,
}

pub struct SessionEnvState {
    envs: BTreeMap<MountTarget, SessionEnvEntry>,
    default_env: MountTarget,
    on_demand_envs: BTreeSet<String>,
    version: u64,
    versions: tokio::sync::watch::Sender<u64>,
    invalid: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnEnvironmentsCheck;

pub struct SessionEnvironments {
    state: Arc<Mutex<SessionEnvState>>,
    check: Option<TurnEnvironmentsCheck>,
}

impl SessionEnvironments {
    fn listed_on_demand_envs(&self, state: &SessionEnvState) -> BTreeSet<String> {
        state
            .on_demand_envs
            .iter()
            .filter(|raw| {
                MountTarget::parse(raw.as_str())
                    .is_ok_and(|target| !target.is_local() && state.envs.contains_key(&target))
            })
            .cloned()
            .collect()
    }

    pub fn from_config(config: &SessionConfig) -> Self {
        Self::from_shared(Self::fresh_state(config), None)
    }

    pub fn from_shared(
        state: Arc<Mutex<SessionEnvState>>,
        check: Option<TurnEnvironmentsCheck>,
    ) -> Self {
        Self { state, check }
    }

    pub fn fresh_state(config: &SessionConfig) -> Arc<Mutex<SessionEnvState>> {
        let versions = tokio::sync::watch::channel(0).0;
        if let Some(configured) = &config.environments {
            return Arc::new(Mutex::new(match parse_session_env_config(configured) {
                Ok((envs, default_env)) => SessionEnvState {
                    on_demand_envs: config.on_demand_envs.clone(),
                    envs,
                    default_env,
                    version: 0,
                    versions,
                    invalid: None,
                },
                Err(error) => SessionEnvState {
                    envs: BTreeMap::new(),
                    default_env: MountTarget::Local,
                    on_demand_envs: BTreeSet::new(),
                    version: 0,
                    versions,
                    invalid: Some(error.to_string()),
                },
            }));
        }
        let mut envs = BTreeMap::new();
        envs.insert(
            MountTarget::Local,
            SessionEnvEntry {
                cwd: config.cwd.clone(),
            },
        );
        Arc::new(Mutex::new(SessionEnvState {
            envs,
            default_env: MountTarget::Local,
            on_demand_envs: BTreeSet::new(),
            version: 0,
            versions,
            invalid: None,
        }))
    }

    fn render_state(&self, state: &SessionEnvState) -> SessionEnvironmentsState {
        SessionEnvironmentsState {
            envs: state
                .envs
                .iter()
                .map(|(target, entry)| (target.as_str().to_owned(), entry.clone()))
                .collect(),
            default_env: state.default_env.as_str().to_owned(),
            on_demand_envs: self.listed_on_demand_envs(state),
            version: state.version,
            invalid: state.invalid.clone(),
        }
    }
}

#[derive(Default)]
pub struct SessionEnvironmentResolver {
    families: Mutex<HashMap<String, String>>,
    states: Mutex<HashMap<String, Weak<Mutex<SessionEnvState>>>>,
}

pub fn shared_state(environments: &SessionEnvironments) -> Arc<Mutex<SessionEnvState>> {
    environments.state.clone()
}

pub fn managed_parent(environments: &SessionEnvironments) -> Option<&TurnEnvironmentsCheck> {
    environments.check.as_ref()
}

pub(crate) fn resolve_session_environments(
    ctx: &Ctx,
    session_id: &str,
    config: &SessionConfig,
) -> rutis::Result<SessionEnvironments> {
    match ctx.root_ctx().get::<SessionEnvironmentResolver>() {
        Some(resolver) => resolver
            .environments_for(session_id, config)
            .map_err(rutis::Error::msg),
        None => Ok(SessionEnvironments::from_config(config)),
    }
}

pub(crate) fn resolve_managed_session_environments(
    ctx: &Ctx,
    session_id: &str,
) -> rutis::Result<Option<SessionEnvironments>> {
    match ctx.root_ctx().get::<SessionEnvironmentResolver>() {
        Some(resolver) => resolver
            .managed_environments_for(session_id)
            .map_err(rutis::Error::msg),
        None => Ok(None),
    }
}

impl SessionEnvironmentResolver {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn managed_environments_for(
        &self,
        session: &str,
    ) -> Result<Option<SessionEnvironments>, String> {
        let Some(leader) = self.leader_of(session) else {
            return Ok(None);
        };
        let state = self.live_state(&leader).ok_or_else(|| {
            format!(
                "member session {session} requires the shared environment state of parent {leader}"
            )
        })?;
        Ok(Some(SessionEnvironments::from_shared(
            state,
            Some(TurnEnvironmentsCheck),
        )))
    }

    pub fn environments_for(
        &self,
        session: &str,
        config: &SessionConfig,
    ) -> Result<SessionEnvironments, String> {
        if let Some(managed) = self.managed_environments_for(session)? {
            return Ok(managed);
        }
        let state = self.get_or_insert_state(session, || SessionEnvironments::fresh_state(config));
        Ok(SessionEnvironments::from_shared(state, None))
    }

    pub fn link(&self, member: &str, leader: &str) {
        self.families
            .lock()
            .expect("session environment families")
            .insert(member.to_owned(), leader.to_owned());
    }

    pub fn unlink(&self, member: &str) {
        self.families
            .lock()
            .expect("session environment families")
            .remove(member);
    }

    pub fn leader_of(&self, session: &str) -> Option<String> {
        self.families
            .lock()
            .expect("session environment families")
            .get(session)
            .cloned()
    }

    pub fn members_of(&self, leader: &str) -> Vec<String> {
        self.families
            .lock()
            .expect("session environment families")
            .iter()
            .filter(|(_, parent)| parent.as_str() == leader)
            .map(|(member, _)| member.clone())
            .collect()
    }

    pub fn live_state(&self, key: &str) -> Option<Arc<Mutex<SessionEnvState>>> {
        let mut states = self.states.lock().expect("session environment states");
        if let Some(state) = states.get(key).and_then(Weak::upgrade) {
            return Some(state);
        }
        states.remove(key);
        None
    }

    pub fn get_or_insert_state(
        &self,
        key: &str,
        build: impl FnOnce() -> Arc<Mutex<SessionEnvState>>,
    ) -> Arc<Mutex<SessionEnvState>> {
        let mut states = self.states.lock().expect("session environment states");
        if let Some(existing) = states.get(key).and_then(Weak::upgrade) {
            return existing;
        }
        states.retain(|_, weak| weak.strong_count() > 0);
        let state = build();
        states.insert(key.to_owned(), Arc::downgrade(&state));
        state
    }

    pub fn prune(&self) {
        self.states
            .lock()
            .expect("session environment states")
            .retain(|_, weak| weak.strong_count() > 0);
    }

    pub fn state_for(&self, session: &str) -> Option<Arc<Mutex<SessionEnvState>>> {
        let key = self
            .leader_of(session)
            .unwrap_or_else(|| session.to_owned());
        self.live_state(&key)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionEnvironmentsState {
    pub envs: BTreeMap<String, SessionEnvEntry>,
    pub default_env: String,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub on_demand_envs: BTreeSet<String>,
    pub version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invalid: Option<String>,
}

impl SessionEnvironmentsState {
    pub fn snapshot(&self) -> SessionEnvSnapshot {
        let envs: BTreeMap<MountTarget, SessionEnvEntry> = self
            .envs
            .iter()
            .filter_map(|(target, entry)| {
                MountTarget::parse(target)
                    .ok()
                    .map(|parsed| (parsed, entry.clone()))
            })
            .collect();
        let default_env = MountTarget::parse(&self.default_env).unwrap_or(MountTarget::Local);
        SessionEnvSnapshot {
            envs,
            default_env,
            on_demand_envs: self
                .on_demand_envs
                .iter()
                .filter_map(|raw| MountTarget::parse(raw).ok())
                .collect(),
            version: self.version,
        }
    }

    pub fn resolve(&self, requested: Option<&str>) -> Result<ResolvedSessionEnv, SessionEnvError> {
        if let Some(message) = &self.invalid {
            return Err(SessionEnvError::Invalid {
                message: message.clone(),
            });
        }
        let target = match requested {
            None => MountTarget::parse(&self.default_env).unwrap_or(MountTarget::Local),
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(SessionEnvError::NotAllowed {
                        target: raw.to_owned(),
                    });
                }
                MountTarget::parse(trimmed).map_err(|_| SessionEnvError::NotAllowed {
                    target: raw.to_owned(),
                })?
            }
        };
        let Some(entry) = self.envs.get(target.as_str()) else {
            return Err(SessionEnvError::NotAllowed {
                target: target.as_str().to_owned(),
            });
        };
        let on_demand = self.on_demand_envs.contains(target.as_str());
        Ok(ResolvedSessionEnv {
            target,
            cwd: entry.cwd.clone(),
            on_demand,
        })
    }
}

pub fn replace_session_environments(
    environments: &SessionEnvironments,
    config: SessionEnvironmentsConfig,
    on_demand_envs: BTreeSet<String>,
) -> Result<SessionEnvironmentsState, SessionEnvError> {
    if environments.check.is_some() {
        return Err(SessionEnvError::Invalid {
            message: "a member session follows its parent session's environments".into(),
        });
    }
    let (envs, default_env) = parse_session_env_config(&config)?;
    let mut state = environments.state.lock().expect("session environments");
    state.on_demand_envs = on_demand_envs;
    state.envs = envs;
    state.default_env = default_env;
    state.version += 1;
    let _ = state.versions.send(state.version);
    state.invalid = None;
    Ok(environments.render_state(&state))
}

pub async fn wait_for_version_change(environments: &SessionEnvironments, version: u64) {
    let mut rx = {
        let state = environments.state.lock().expect("session environments");
        if state.version != version {
            return;
        }
        state.versions.subscribe()
    };
    while *rx.borrow_and_update() == version {
        if rx.changed().await.is_err() {
            return;
        }
    }
}

#[rutis::service]
impl SessionEnvironments {
    pub fn get(&self) -> SessionEnvironmentsState {
        let state = self.state.lock().expect("session environments");
        self.render_state(&state)
    }

    pub fn set(
        &self,
        config: SessionEnvironmentsConfig,
    ) -> Result<SessionEnvironmentsState, SessionEnvError> {
        let marks = self.get().on_demand_envs;
        replace_session_environments(self, config, marks)
    }
}

pub fn parse_session_env_config(
    config: &SessionEnvironmentsConfig,
) -> Result<(BTreeMap<MountTarget, SessionEnvEntry>, MountTarget), SessionEnvError> {
    if config.envs.is_empty() {
        return Err(SessionEnvError::Invalid {
            message: "environments.envs must not be empty".into(),
        });
    }
    let mut parsed = BTreeMap::new();
    for (raw_target, entry) in &config.envs {
        let target = MountTarget::parse(raw_target).map_err(|error| SessionEnvError::Invalid {
            message: error.to_string(),
        })?;
        let cwd = entry.cwd.trim();
        if cwd.is_empty() {
            return Err(SessionEnvError::Invalid {
                message: format!("cwd for environment `{target}` must not be empty"),
            });
        }
        parsed.insert(
            target,
            SessionEnvEntry {
                cwd: cwd.to_owned(),
            },
        );
    }
    let default_env =
        MountTarget::parse(&config.default_env).map_err(|error| SessionEnvError::Invalid {
            message: error.to_string(),
        })?;
    if !parsed.contains_key(&default_env) {
        return Err(SessionEnvError::Invalid {
            message: format!("defaultEnv `{default_env}` must be present in envs"),
        });
    }
    Ok((parsed, default_env))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum RemoteShellStatus {
    Available(ExecShellRuntime),
    Unavailable { code: String, reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteHostInfo {
    pub os: Os,
    pub arch: String,
    pub home: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timezone: Option<String>,
    pub exec_root: String,
    #[serde(default)]
    pub platform_roots: Vec<String>,
    pub exec_shell: RemoteShellStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RemoteEnvError {
    #[error("environment `{target}` is offline")]
    Offline { target: MountTarget },
    #[error("remote call {service}@{target}.{method} failed: {message}")]
    CallFailed {
        target: MountTarget,
        service: &'static str,
        method: &'static str,
        message: String,
        code: Option<String>,
    },
    #[error("remote operation cancelled")]
    Cancelled,
}

impl RemoteEnvError {
    pub fn is_disconnected(&self) -> bool {
        matches!(self, Self::Offline { .. })
            || matches!(self, Self::CallFailed { code: Some(c), .. } if c == code::PEER_GONE)
    }
}

#[derive(Clone)]
pub enum EnvMountIdentity {
    Local,
    Remote {
        service: EnvService,
        dispatch: Arc<dyn HostDispatch>,
        manifest: Arc<dyn HostDispatch>,
    },
}

impl EnvMountIdentity {
    pub fn same_mount(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Local, Self::Local) => true,
            (
                Self::Remote {
                    service,
                    dispatch,
                    manifest,
                },
                Self::Remote {
                    service: other_service,
                    dispatch: other_dispatch,
                    manifest: other_manifest,
                },
            ) => {
                service == other_service
                    && Arc::ptr_eq(dispatch, other_dispatch)
                    && Arc::ptr_eq(manifest, other_manifest)
            }
            _ => false,
        }
    }

    pub fn matches(&self, root: &Ctx, target: &MountTarget) -> bool {
        match (self, target) {
            (Self::Local, MountTarget::Local) => true,
            (
                Self::Remote {
                    service,
                    dispatch,
                    manifest,
                },
                MountTarget::Remote(_),
            ) => {
                let root = root.root_ctx();
                let cur_dispatch = root
                    .get_at::<dyn HostDispatch>(&host_key(&target.service_name(service.as_str())));
                let cur_manifest =
                    root.get_at::<dyn HostDispatch>(&host_key(&target.manifest_name()));
                matches!(
                    (cur_dispatch, cur_manifest),
                    (Some(a), Some(b)) if Arc::ptr_eq(dispatch, &a) && Arc::ptr_eq(manifest, &b)
                )
            }
            _ => false,
        }
    }
}

pub fn env_service_mount_identity(
    root: &Ctx,
    target: &MountTarget,
    service: EnvService,
) -> Option<EnvMountIdentity> {
    if target.is_local() {
        return Some(EnvMountIdentity::Local);
    }
    let root = root.root_ctx();
    let dispatch =
        root.get_at::<dyn HostDispatch>(&host_key(&target.service_name(service.as_str())))?;
    let manifest = root.get_at::<dyn HostDispatch>(&host_key(&target.manifest_name()))?;
    Some(EnvMountIdentity::Remote {
        service,
        dispatch,
        manifest,
    })
}

pub fn env_service_online(root: &Ctx, target: &MountTarget, service: EnvService) -> bool {
    if target.is_local() {
        return root
            .root_ctx()
            .get_at::<dyn HostDispatch>(&host_key(&target.service_name(service.as_str())))
            .is_some();
    }
    env_service_mount_identity(root, target, service).is_some()
}

pub fn env_online(root: &Ctx, target: &MountTarget) -> bool {
    env_service_online(root, target, EnvService::FileStorage)
        || env_service_online(root, target, EnvService::HostPlatform)
}

pub async fn wake_env_service(
    ctx: &Ctx,
    request: &EnvironmentWakeRequest,
    cancel: &CancellationToken,
) -> Result<EnvironmentWakeReply, EnvironmentWakeError> {
    if cancel.is_cancelled() {
        return Err(EnvironmentWakeError::Cancelled {
            target: request.target.clone(),
            service: request.service,
        });
    }
    let root = ctx.root_ctx();
    let Some(dispatch) = root.get_at::<dyn HostDispatch>(&host_key(SERVICE_ENVIRONMENT_WAKE))
    else {
        return Ok(EnvironmentWakeReply::NotRegistered);
    };
    let arg = serde_json::to_value(request).map_err(|error| EnvironmentWakeError::Invalid {
        message: error.to_string(),
    })?;
    let reply = dispatch
        .invoke(
            "wake",
            SessionValue::List(vec![arg.into(), cancel_callback(cancel.clone())]),
        )
        .map_err(|error| map_wake_session_error(request, error))?;
    let settled = settle(reply)
        .await
        .map_err(|error| map_wake_session_error(request, error))?;
    let json = settled
        .json()
        .map_err(|error| map_wake_session_error(request, error))?;
    serde_json::from_value(json).map_err(|error| EnvironmentWakeError::Failed {
        target: request.target.clone(),
        service: request.service,
        message: error.to_string(),
    })
}

fn map_wake_session_error(
    request: &EnvironmentWakeRequest,
    error: SessionError,
) -> EnvironmentWakeError {
    if let Some(data) = error.data()
        && let Ok(parsed) = serde_json::from_value::<EnvironmentWakeError>(data.clone())
    {
        return parsed;
    }
    let message = error
        .data()
        .and_then(|value| {
            value
                .get("message")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| error.to_string());
    match error.code() {
        Some("cancelled") => EnvironmentWakeError::Cancelled {
            target: request.target.clone(),
            service: request.service,
        },
        Some("timeout") => EnvironmentWakeError::Timeout {
            target: request.target.clone(),
            service: request.service,
        },
        Some("invalid") => EnvironmentWakeError::Invalid { message },
        _ => EnvironmentWakeError::Failed {
            target: request.target.clone(),
            service: request.service,
            message,
        },
    }
}

pub async fn describe_env(root: &Ctx, target: &MountTarget) -> Option<EnvironmentManifest> {
    let root = root.root_ctx();
    let name = target.manifest_name();
    root.get_at::<dyn HostDispatch>(&host_key(&name))?;
    tokio::time::timeout(
        REMOTE_DESCRIBE_TIMEOUT,
        call_service::<EnvironmentManifest>(&root, &name, "describe", ()),
    )
    .await
    .ok()?
    .ok()
}

pub fn sanitize_stage_name(name: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("file");
    let mut cleaned = String::with_capacity(base.len().min(96));
    let mut previous_dot = false;
    for ch in base.chars() {
        let mapped = if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            ch
        } else {
            '_'
        };
        if mapped == '.' && (cleaned.is_empty() || previous_dot) {
            continue;
        }
        previous_dot = mapped == '.';
        if cleaned.len() >= 96 {
            break;
        }
        cleaned.push(mapped);
    }
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        "file".to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub fn may_be_remote_session_owned_path(resolved_path: &str) -> bool {
    resolved_path.contains("/.dim/exec/")
        || resolved_path.contains("/.dim/session-files/")
        || resolved_path.contains("\\.dim\\exec\\")
        || resolved_path.contains("\\.dim\\session-files\\")
}

pub fn is_remote_session_owned_path(
    remote_home: &str,
    session_id: &str,
    resolved_path: &str,
) -> bool {
    if remote_home.is_empty() || session_id.is_empty() || resolved_path.is_empty() {
        return false;
    }
    let home = Path::new(remote_home);
    let path = Path::new(resolved_path);
    let exec_dir = home.join(".dim").join("exec").join(session_id);
    if path.starts_with(&exec_dir) && path != exec_dir {
        return true;
    }
    let files_dir = home.join(".dim").join("session-files").join(session_id);
    if path.starts_with(&files_dir) && path != files_dir {
        return true;
    }
    let sanitized = sanitize_stage_name(session_id);
    let sanitized_files_dir = home.join(".dim").join("session-files").join(sanitized);
    path.starts_with(&sanitized_files_dir) && path != sanitized_files_dir
}

pub fn resolve_remote_path(cwd: &str, home: &str, input: &str) -> Result<String, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("path must not be empty".into());
    }
    if trimmed.contains('\0') {
        return Err("path must not contain NUL bytes".into());
    }
    let expanded = if trimmed == "~" {
        home.to_owned()
    } else if let Some(rest) = trimmed.strip_prefix("~/") {
        format!("{}/{}", home.trim_end_matches('/'), rest)
    } else if trimmed.starts_with('/') {
        trimmed.to_owned()
    } else {
        format!("{}/{}", cwd.trim_end_matches('/'), trimmed)
    };
    let mut parts: Vec<&str> = Vec::new();
    for segment in expanded.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    Ok(format!("/{}", parts.join("/")))
}

fn cancel_callback(cancel: CancellationToken) -> SessionValue {
    SessionValue::callback(move |_| {
        let cancel = cancel.clone();
        Ok(SessionValue::future(async move {
            cancel.cancelled().await;
            Ok(SessionValue::from(serde_json::Value::Null))
        }))
    })
}

fn never_cancel_callback() -> SessionValue {
    SessionValue::callback(move |_| {
        Ok(SessionValue::future(std::future::pending::<
            Result<SessionValue, SessionError>,
        >()))
    })
}

fn map_session_error(
    target: &MountTarget,
    service: &'static str,
    method: &'static str,
    error: SessionError,
) -> RemoteEnvError {
    if error.code() == Some("cancelled") {
        return RemoteEnvError::Cancelled;
    }
    if matches!(
        error.code(),
        Some("closed" | "disconnected" | "unavailable")
    ) {
        return RemoteEnvError::Offline {
            target: target.clone(),
        };
    }
    RemoteEnvError::CallFailed {
        target: target.clone(),
        service,
        method,
        message: error.to_string(),
        code: error.code().map(str::to_owned),
    }
}

#[derive(Clone)]
pub struct RemoteFsClient {
    target: MountTarget,
    dispatch: Arc<dyn HostDispatch>,
}

impl RemoteFsClient {
    pub fn resolve(ctx: &Ctx, target: &MountTarget) -> Result<Self, RemoteEnvError> {
        let root = ctx.root_ctx();
        let dispatch = root
            .get_at::<dyn HostDispatch>(&host_key(&target.service_name(SERVICE_FILE_STORAGE)))
            .ok_or_else(|| RemoteEnvError::Offline {
                target: target.clone(),
            })?;
        Ok(Self {
            target: target.clone(),
            dispatch,
        })
    }

    pub fn target(&self) -> &MountTarget {
        &self.target
    }

    pub fn same_dispatch(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.dispatch, &other.dispatch)
    }

    async fn call<Req: Serialize, Res: serde::de::DeserializeOwned>(
        &self,
        method: &'static str,
        request: &Req,
        cancel: Option<&CancellationToken>,
    ) -> Result<Res, RemoteEnvError> {
        if cancel.is_some_and(CancellationToken::is_cancelled) {
            return Err(RemoteEnvError::Cancelled);
        }
        let value = serde_json::to_value(request).map_err(|error| RemoteEnvError::CallFailed {
            target: self.target.clone(),
            service: SERVICE_FILE_STORAGE,
            method,
            message: error.to_string(),
            code: None,
        })?;
        let reply = self
            .dispatch
            .invoke(method, SessionValue::List(vec![value.into()]))
            .map_err(|error| {
                map_session_error(&self.target, SERVICE_FILE_STORAGE, method, error)
            })?;
        let settled = match cancel {
            Some(token) => tokio::select! {
                settled = settle(reply) => settled,
                _ = token.cancelled() => return Err(RemoteEnvError::Cancelled),
            },
            None => settle(reply).await,
        }
        .map_err(|error| map_session_error(&self.target, SERVICE_FILE_STORAGE, method, error))?;
        let json = settled.json().map_err(|error| {
            map_session_error(&self.target, SERVICE_FILE_STORAGE, method, error)
        })?;
        serde_json::from_value(json).map_err(|error| RemoteEnvError::CallFailed {
            target: self.target.clone(),
            service: SERVICE_FILE_STORAGE,
            method,
            message: error.to_string(),
            code: None,
        })
    }

    pub async fn read(
        &self,
        path: String,
        cancel: Option<&CancellationToken>,
    ) -> Result<ReadReply, RemoteEnvError> {
        self.call(
            "read",
            &ReadRequest {
                path,
                offset: None,
                length: None,
            },
            cancel,
        )
        .await
    }

    pub async fn workspace_resolve(
        &self,
        request: &WorkspaceResolveRequest,
        cancel: &CancellationToken,
    ) -> Result<WorkspaceResolveReply, RemoteEnvError> {
        self.call("resolve", request, Some(cancel)).await
    }

    pub async fn workspace_read(
        &self,
        request: &WorkspaceToolRequest,
        cancel: &CancellationToken,
    ) -> Result<WorkspaceReadReply, RemoteEnvError> {
        self.call("workspaceRead", request, Some(cancel)).await
    }

    pub async fn workspace_write(
        &self,
        request: &WorkspaceWriteRequest,
        cancel: &CancellationToken,
    ) -> Result<WorkspaceWriteReply, RemoteEnvError> {
        self.call("workspaceWrite", request, Some(cancel)).await
    }

    pub async fn workspace_edit(
        &self,
        request: &WorkspaceEditRequest,
        cancel: &CancellationToken,
    ) -> Result<WorkspaceWriteReply, RemoteEnvError> {
        self.call("edit", request, Some(cancel)).await
    }

    pub async fn workspace_glob(
        &self,
        request: &WorkspaceToolRequest,
        cancel: &CancellationToken,
    ) -> Result<ToolResult, RemoteEnvError> {
        self.call("glob", request, Some(cancel)).await
    }

    pub async fn workspace_grep(
        &self,
        request: &WorkspaceToolRequest,
        cancel: &CancellationToken,
    ) -> Result<ToolResult, RemoteEnvError> {
        self.call("grep", request, Some(cancel)).await
    }

    pub async fn workspace_mentions(
        &self,
        request: &MentionsRequest,
        cancel: &CancellationToken,
    ) -> Result<MentionsReply, RemoteEnvError> {
        self.call("mentions", request, Some(cancel)).await
    }

    pub async fn stage_session_file(
        &self,
        request: &StageSessionFileRequest,
        data: Vec<u8>,
        cancel: &CancellationToken,
    ) -> Result<StageSessionFileReply, RemoteEnvError> {
        if cancel.is_cancelled() {
            return Err(RemoteEnvError::Cancelled);
        }
        let value = serde_json::to_value(request).map_err(|error| RemoteEnvError::CallFailed {
            target: self.target.clone(),
            service: SERVICE_FILE_STORAGE,
            method: "stageSessionFile",
            message: error.to_string(),
            code: None,
        })?;
        let data = Arc::new(data);
        let offset = Arc::new(Mutex::new(0usize));
        let pull_cancel = cancel.clone();
        let source = SessionValue::callback(move |_| {
            let data = Arc::clone(&data);
            let offset = Arc::clone(&offset);
            let pull_cancel = pull_cancel.clone();
            Ok(SessionValue::future(async move {
                if pull_cancel.is_cancelled() {
                    return Err(SessionError::Remote {
                        name: "cancelled".into(),
                        message: "staged file write cancelled".into(),
                        graph: None,
                    });
                }
                let mut cursor = offset.lock().expect("stage chunk offset");
                if *cursor >= data.len() {
                    return Ok(SessionValue::from(serde_json::Value::Null));
                }
                let end = (*cursor + STAGE_CHUNK_BYTES).min(data.len());
                let chunk = Bytes::new(&data[*cursor..end]);
                *cursor = end;
                Ok(SessionValue::from(serde_json::Value::String(
                    chunk.as_str().to_owned(),
                )))
            }))
        });
        let reply = self
            .dispatch
            .invoke(
                "stageSessionFile",
                SessionValue::List(vec![value.into(), source]),
            )
            .map_err(|error| {
                map_session_error(
                    &self.target,
                    SERVICE_FILE_STORAGE,
                    "stageSessionFile",
                    error,
                )
            })?;
        let settled = tokio::select! {
            settled = settle(reply) => settled,
            _ = cancel.cancelled() => return Err(RemoteEnvError::Cancelled),
        }
        .map_err(|error| {
            map_session_error(
                &self.target,
                SERVICE_FILE_STORAGE,
                "stageSessionFile",
                error,
            )
        })?;
        let json = settled.json().map_err(|error| {
            map_session_error(
                &self.target,
                SERVICE_FILE_STORAGE,
                "stageSessionFile",
                error,
            )
        })?;
        serde_json::from_value(json).map_err(|error| RemoteEnvError::CallFailed {
            target: self.target.clone(),
            service: SERVICE_FILE_STORAGE,
            method: "stageSessionFile",
            message: error.to_string(),
            code: None,
        })
    }
}

#[derive(Clone)]
pub struct RemotePlatformClient {
    target: MountTarget,
    dispatch: Arc<dyn HostDispatch>,
}

impl RemotePlatformClient {
    pub fn from_dispatch(target: MountTarget, dispatch: Arc<dyn HostDispatch>) -> Self {
        Self { target, dispatch }
    }

    pub fn resolve(ctx: &Ctx, target: &MountTarget) -> Result<Self, RemoteEnvError> {
        let root = ctx.root_ctx();
        let dispatch = root
            .get_at::<dyn HostDispatch>(&host_key(&target.service_name(SERVICE_HOST_PLATFORM)))
            .ok_or_else(|| RemoteEnvError::Offline {
                target: target.clone(),
            })?;
        Ok(Self {
            target: target.clone(),
            dispatch,
        })
    }

    pub fn target(&self) -> &MountTarget {
        &self.target
    }

    pub fn same_dispatch(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.dispatch, &other.dispatch)
    }

    async fn call_raw(
        &self,
        method: &'static str,
        args: Vec<SessionValue>,
    ) -> Result<serde_json::Value, RemoteEnvError> {
        let reply = self
            .dispatch
            .invoke(method, SessionValue::List(args))
            .map_err(|error| {
                map_session_error(&self.target, SERVICE_HOST_PLATFORM, method, error)
            })?;
        let settled = settle(reply).await.map_err(|error| {
            map_session_error(&self.target, SERVICE_HOST_PLATFORM, method, error)
        })?;
        settled
            .json()
            .map_err(|error| map_session_error(&self.target, SERVICE_HOST_PLATFORM, method, error))
    }

    fn serialize_arg<T: Serialize>(
        &self,
        method: &'static str,
        value: &T,
    ) -> Result<SessionValue, RemoteEnvError> {
        serde_json::to_value(value)
            .map(Into::into)
            .map_err(|error| RemoteEnvError::CallFailed {
                target: self.target.clone(),
                service: SERVICE_HOST_PLATFORM,
                method,
                message: error.to_string(),
                code: None,
            })
    }

    fn deserialize_reply<T: serde::de::DeserializeOwned>(
        &self,
        method: &'static str,
        value: serde_json::Value,
    ) -> Result<T, RemoteEnvError> {
        serde_json::from_value(value).map_err(|error| RemoteEnvError::CallFailed {
            target: self.target.clone(),
            service: SERVICE_HOST_PLATFORM,
            method,
            message: error.to_string(),
            code: None,
        })
    }

    pub async fn info(&self) -> Result<RemoteHostInfo, RemoteEnvError> {
        let value = self.call_raw("info", Vec::new()).await?;
        self.deserialize_reply("info", value)
    }

    pub async fn exec_shell(&self) -> Result<RemoteShellStatus, RemoteEnvError> {
        let value = self.call_raw("execShell", Vec::new()).await?;
        self.deserialize_reply("execShell", value)
    }

    pub async fn persistent_shell(&self) -> Result<RemoteShellStatus, RemoteEnvError> {
        let value = self.call_raw("persistentShell", Vec::new()).await?;
        self.deserialize_reply("persistentShell", value)
    }

    pub async fn spawn(&self, request: &SpawnRequest) -> Result<SpawnReply, RemoteEnvError> {
        self.spawn_cancellable(request, None).await
    }

    pub async fn spawn_cancellable(
        &self,
        request: &SpawnRequest,
        cancel: Option<CancellationToken>,
    ) -> Result<SpawnReply, RemoteEnvError> {
        if cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
            return Err(RemoteEnvError::Cancelled);
        }
        let arg = self.serialize_arg("spawn", request)?;
        let cb = match cancel.clone() {
            Some(token) => cancel_callback(token),
            None => never_cancel_callback(),
        };
        let value = match cancel {
            Some(token) => tokio::select! {
                biased;
                _ = token.cancelled() => return Err(RemoteEnvError::Cancelled),
                result = self.call_raw("spawn", vec![arg, cb]) => result?,
            },
            None => self.call_raw("spawn", vec![arg, cb]).await?,
        };
        self.deserialize_reply("spawn", value)
    }

    pub async fn close_stdin(&self, task_id: String) -> Result<(), RemoteEnvError> {
        let arg = self.serialize_arg("closeStdin", &TaskRequest { task_id })?;
        let _ = self.call_raw("closeStdin", vec![arg]).await?;
        Ok(())
    }

    pub async fn read_output(
        &self,
        request: &ReadOutputRequest,
        cancel: Option<CancellationToken>,
    ) -> Result<ReadOutputReply, RemoteEnvError> {
        let arg = self.serialize_arg("readOutput", request)?;
        let cb = match cancel.clone() {
            Some(token) => cancel_callback(token),
            None => never_cancel_callback(),
        };
        let value = match cancel {
            Some(token) => tokio::select! {
                biased;
                _ = token.cancelled() => return Err(RemoteEnvError::Cancelled),
                result = self.call_raw("readOutput", vec![arg, cb]) => result?,
            },
            None => self.call_raw("readOutput", vec![arg, cb]).await?,
        };
        self.deserialize_reply("readOutput", value)
    }

    pub async fn stderr_tail(
        &self,
        request: &StderrTailRequest,
    ) -> Result<StderrTailReply, RemoteEnvError> {
        let arg = self.serialize_arg("stderrTail", request)?;
        let value = self.call_raw("stderrTail", vec![arg]).await?;
        self.deserialize_reply("stderrTail", value)
    }

    pub async fn wait(
        &self,
        request: &WaitRequest,
        cancel: Option<CancellationToken>,
    ) -> Result<WaitReply, RemoteEnvError> {
        let arg = self.serialize_arg("wait", request)?;
        let cb = match cancel {
            Some(token) => cancel_callback(token),
            None => never_cancel_callback(),
        };
        let value = self.call_raw("wait", vec![arg, cb]).await?;
        self.deserialize_reply("wait", value)
    }

    pub async fn kill(&self, task_id: String) -> Result<(), RemoteEnvError> {
        let arg = self.serialize_arg("kill", &TaskRequest { task_id })?;
        let _ = self.call_raw("kill", vec![arg]).await?;
        Ok(())
    }

    pub async fn settle(&self, task_id: String) -> Result<(), RemoteEnvError> {
        let arg = self.serialize_arg("settle", &TaskRequest { task_id })?;
        let _ = self.call_raw("settle", vec![arg]).await?;
        Ok(())
    }

    pub async fn output(&self, request: &OutputRequest) -> Result<OutputPageReply, RemoteEnvError> {
        let arg = self.serialize_arg("output", request)?;
        let value = self.call_raw("output", vec![arg]).await?;
        self.deserialize_reply("output", value)
    }

    pub async fn output_file(
        &self,
        request: &OutputFileRequest,
    ) -> Result<OutputPageReply, RemoteEnvError> {
        let arg = self.serialize_arg("outputFile", request)?;
        let value = self.call_raw("outputFile", vec![arg]).await?;
        self.deserialize_reply("outputFile", value)
    }

    pub async fn shell(&self, request: &ShellRequest) -> Result<SpawnReply, RemoteEnvError> {
        let arg = self.serialize_arg("shell", request)?;
        let value = self.call_raw("shell", vec![arg]).await?;
        self.deserialize_reply("shell", value)
    }

    pub async fn write(&self, request: &ShellWrite) -> Result<(), RemoteEnvError> {
        let arg = self.serialize_arg("write", request)?;
        let _ = self.call_raw("write", vec![arg]).await?;
        Ok(())
    }

    pub async fn tail(&self, task_id: String) -> Result<OutputTail, RemoteEnvError> {
        let arg = self.serialize_arg("tail", &TaskRequest { task_id })?;
        let value = self.call_raw("tail", vec![arg]).await?;
        self.deserialize_reply("tail", value)
    }

    pub async fn retain_output(&self, task_id: String) -> Result<OutputPathReply, RemoteEnvError> {
        let arg = self.serialize_arg("retainOutput", &TaskRequest { task_id })?;
        let value = self.call_raw("retainOutput", vec![arg]).await?;
        self.deserialize_reply("retainOutput", value)
    }
}

pub fn remote_error_to_platform_error(error: RemoteEnvError) -> HostPlatformError {
    match error {
        RemoteEnvError::Cancelled => HostPlatformError::Cancelled,
        RemoteEnvError::Offline { target } => {
            HostPlatformError::Failed(format!("environment `{target}` is offline"))
        }
        RemoteEnvError::CallFailed { message, .. } => HostPlatformError::Failed(message),
    }
}
