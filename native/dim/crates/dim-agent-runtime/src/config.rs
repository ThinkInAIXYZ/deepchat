use dim_agent_types::ModelSelection;
pub use dim_agent_types::{ModelId, ToolMode};
use rutis::service;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentConfig {
    pub name: String,
    pub system_prompt: String,
    pub model: ModelId,
}
impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            name: "dim-agent".into(),
            system_prompt: String::new(),
            model: ModelId {
                provider_id: "mock".into(),
                model_id: "deterministic".into(),
            },
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionEnvEntry {
    pub cwd: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionEnvironmentsConfig {
    pub envs: BTreeMap<String, SessionEnvEntry>,
    pub default_env: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase", try_from = "String")]
pub enum InstructionMode {
    #[default]
    Auto,
    Off,
}

impl TryFrom<String> for InstructionMode {
    type Error = &'static str;
    fn try_from(value: String) -> Result<Self, Self::Error> {
        match value.as_str() {
            "auto" => Ok(Self::Auto),
            "off" => Ok(Self::Off),
            _ => Err("instruction mode must be auto or off"),
        }
    }
}

impl InstructionMode {
    pub fn is_auto(&self) -> bool {
        *self == Self::Auto
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstructionSources {
    #[serde(default, skip_serializing_if = "InstructionMode::is_auto")]
    pub project_instructions: InstructionMode,
    #[serde(default, skip_serializing_if = "InstructionMode::is_auto")]
    pub user_instructions: InstructionMode,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionConfig {
    #[serde(flatten)]
    pub instructions: InstructionSources,
    #[serde(default, skip_serializing_if = "InstructionMode::is_auto")]
    pub environment_context: InstructionMode,
    #[serde(default, skip_serializing_if = "InstructionMode::is_auto")]
    pub input_guide: InstructionMode,
    #[serde(default)]
    pub permission_policy: crate::PermissionPolicy,
    pub cwd: String,
    pub model: ModelSelection,
    pub system_prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skills: Option<Vec<String>>,
    #[serde(default)]
    pub collaboration_role: CollaborationRole,
    #[serde(
        default = "default_interactive",
        skip_serializing_if = "is_interactive"
    )]
    pub interactive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<ReplyLanguage>,
    #[serde(default, skip_serializing_if = "ToolMode::is_normal")]
    pub tool_mode: ToolMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_title: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub on_demand_envs: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environments: Option<SessionEnvironmentsConfig>,
}

fn default_interactive() -> bool {
    true
}
fn is_interactive(interactive: &bool) -> bool {
    *interactive
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReplyLanguage {
    #[serde(rename = "en")]
    English,
    #[serde(rename = "zh-CN")]
    SimplifiedChinese,
    #[serde(rename = "zh-Hant")]
    TraditionalChinese,
    #[serde(rename = "ja")]
    Japanese,
    #[serde(rename = "ko")]
    Korean,
    #[serde(rename = "id")]
    Indonesian,
    #[serde(rename = "de")]
    German,
    #[serde(rename = "fr")]
    French,
    #[serde(rename = "es")]
    Spanish,
    #[serde(rename = "pt-BR")]
    PortugueseBrazil,
    #[serde(rename = "pt-PT")]
    PortuguesePortugal,
}
impl ReplyLanguage {
    pub const ALL: [Self; 11] = [
        Self::English,
        Self::SimplifiedChinese,
        Self::TraditionalChinese,
        Self::Japanese,
        Self::Korean,
        Self::Indonesian,
        Self::German,
        Self::French,
        Self::Spanish,
        Self::PortugueseBrazil,
        Self::PortuguesePortugal,
    ];
    pub fn code(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::SimplifiedChinese => "zh-CN",
            Self::TraditionalChinese => "zh-Hant",
            Self::Japanese => "ja",
            Self::Korean => "ko",
            Self::Indonesian => "id",
            Self::German => "de",
            Self::French => "fr",
            Self::Spanish => "es",
            Self::PortugueseBrazil => "pt-BR",
            Self::PortuguesePortugal => "pt-PT",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::English => "English",
            Self::SimplifiedChinese => "Simplified Chinese",
            Self::TraditionalChinese => "Traditional Chinese",
            Self::Japanese => "Japanese",
            Self::Korean => "Korean",
            Self::Indonesian => "Bahasa Indonesia",
            Self::German => "German",
            Self::French => "French",
            Self::Spanish => "Spanish",
            Self::PortugueseBrazil => "Portuguese (Brazil)",
            Self::PortuguesePortugal => "Portuguese (Portugal)",
        }
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CollaborationRole {
    #[default]
    Leader,
    Member,
}
impl SessionConfig {
    pub fn exclude_codemode_below(&mut self, protocol_version: u32) {
        if protocol_version < 4 && !self.excluded_tools.iter().any(|name| name == "run_js") {
            self.excluded_tools.push("run_js".into());
        }
    }
}
impl Default for SessionConfig {
    fn default() -> Self {
        let model = AgentConfig::default().model;
        Self {
            tool_mode: ToolMode::Normal,
            permission_policy: crate::PermissionPolicy::default(),
            cwd: ".".into(),
            model: ModelSelection {
                provider_id: model.provider_id,
                model_id: model.model_id,
                capability_snapshot: None,
                config: None,
                metadata: None,
            },
            system_prompt: String::new(),
            tools: Some(vec!["echo".into(), "wait".into(), "branch".into()]),
            excluded_tools: Vec::new(),
            skills: None,
            collaboration_role: CollaborationRole::Leader,
            interactive: default_interactive(),
            language: None,
            initial_title: None,
            on_demand_envs: BTreeSet::new(),
            environments: None,
            instructions: InstructionSources::default(),
            environment_context: InstructionMode::Auto,
            input_guide: InstructionMode::Auto,
        }
    }
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineIdentity {
    pub session_id: String,
    pub branch_id: String,
}
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionDescription {
    pub session_id: String,
    pub restored: bool,
    pub config: SessionConfig,
    pub agent: AgentConfig,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BranchPhase {
    #[default]
    Loading,
    Active,
    Closing,
    Closed,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SessionPhase {
    #[default]
    Loading,
    Active,
    Closing,
    Closed,
}

#[derive(Clone)]
struct Phases<P>(std::sync::Arc<tokio::sync::watch::Sender<P>>);
impl<P: Copy + Ord + Default + Send + Sync + 'static> Phases<P> {
    fn new() -> Self {
        Self(std::sync::Arc::new(
            tokio::sync::watch::channel(P::default()).0,
        ))
    }
    fn get(&self) -> P {
        *self.0.borrow()
    }
    async fn reach(&self, done: impl FnMut(&P) -> bool) -> Option<P> {
        let mut phase = self.0.subscribe();
        phase.wait_for(done).await.map(|phase| *phase).ok()
    }
    fn advance(&self, next: P) {
        self.0.send_if_modified(|phase| {
            let changed = next > *phase;
            if changed {
                *phase = next;
            }
            changed
        });
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpeningKind {
    Root,
    Child,
    Resume,
}

#[derive(Clone)]
pub struct BranchLifecycle {
    phases: Phases<BranchPhase>,
    session_id: String,
    branch_id: String,
    ended: Arc<std::sync::atomic::AtomicU64>,
}

#[derive(Clone)]
pub struct BranchOpening {
    opening: Arc<Mutex<Option<Vec<OpeningCompletion>>>>,
    opening_budget: std::time::Duration,
}
pub type OpeningReceipt = rutis::host::BoxFuture<'static, crate::Result<()>>;
pub type OpeningCompletion = Box<dyn FnOnce(OpeningKind) -> OpeningReceipt + Send>;

impl BranchOpening {
    pub(crate) fn new(opening_budget: std::time::Duration) -> Self {
        Self {
            opening: Arc::new(Mutex::new(Some(Vec::new()))),
            opening_budget,
        }
    }
    pub fn budget(&self) -> std::time::Duration {
        self.opening_budget
    }
    pub fn admit_with(&self, completion: OpeningCompletion) -> crate::Result<()> {
        let mut receipts = self.opening.lock().unwrap();
        receipts
            .as_mut()
            .ok_or_else(|| crate::AgentError::Closed("branch opening".into()))?
            .push(completion);
        Ok(())
    }
    pub fn admit(&self, receipt: OpeningReceipt) -> crate::Result<()> {
        self.admit_with(Box::new(|_| receipt))
    }
    pub(crate) async fn finish(
        &self,
        ctx: &rutis::Ctx,
        scope: rutis::host::PluginId,
        opening: OpeningKind,
    ) -> crate::Result<()> {
        use futures_util::{StreamExt, stream::FuturesUnordered};
        let receipts = self.opening.lock().unwrap().take().unwrap_or_default();
        let mut pending: FuturesUnordered<_> = receipts
            .into_iter()
            .map(|receipt| receipt(opening))
            .collect();
        while let Some(result) = pending.next().await {
            result?;
            ctx.emit(crate::assembly::OpeningAdvanced::Plugin(scope))?;
        }
        Ok(())
    }
}

#[service]
impl BranchLifecycle {
    pub(crate) fn new(
        session_id: String,
        branch_id: String,
        ended: Arc<std::sync::atomic::AtomicU64>,
    ) -> Self {
        Self {
            phases: Phases::new(),
            session_id,
            branch_id,
            ended,
        }
    }
    pub fn ended_committed(&self) -> Option<u64> {
        match self.ended.load(std::sync::atomic::Ordering::Acquire) {
            0 => None,
            sequence => Some(sequence),
        }
    }
    pub fn is_ended(&self) -> bool {
        self.ended_committed().is_some()
    }
    pub(crate) fn ended_handle(&self) -> Arc<std::sync::atomic::AtomicU64> {
        self.ended.clone()
    }
    pub fn identity(&self) -> TimelineIdentity {
        TimelineIdentity {
            session_id: self.session_id.clone(),
            branch_id: self.branch_id.clone(),
        }
    }
    pub fn phase(&self) -> BranchPhase {
        self.phases.get()
    }
    pub async fn activated(&self) -> bool {
        self.phases
            .reach(|phase| *phase != BranchPhase::Loading)
            .await
            == Some(BranchPhase::Active)
    }
    pub async fn closing(&self) {
        self.phases
            .reach(|phase| *phase >= BranchPhase::Closing)
            .await;
    }
    pub(crate) fn advance(&self, next: BranchPhase) {
        self.phases.advance(next);
    }
}

#[derive(Clone)]
pub(crate) struct SessionActivity {
    phases: Phases<SessionPhase>,
    closing: tokio_util::sync::CancellationToken,
    faults: crate::FaultReporter,
    holds: Arc<AtomicUsize>,
    foreign: Arc<Mutex<ForeignResources>>,
}

impl SessionActivity {
    pub(crate) fn new(closing: tokio_util::sync::CancellationToken) -> Self {
        Self {
            phases: Phases::new(),
            closing,
            faults: crate::FaultReporter::default(),
            holds: Arc::default(),
            foreign: Arc::default(),
        }
    }

    pub(crate) fn phase(&self) -> SessionPhase {
        let phase = self.phases.get();
        if phase < SessionPhase::Closing && self.closing.is_cancelled() {
            SessionPhase::Closing
        } else {
            phase
        }
    }

    pub(crate) async fn activated(&self) -> bool {
        tokio::select! {
            phase = self.phases.reach(|phase| *phase != SessionPhase::Loading) => {
                phase == Some(SessionPhase::Active) && !self.closing.is_cancelled()
            }
            _ = self.closing.cancelled() => false,
        }
    }

    pub(crate) async fn closing(&self) {
        tokio::select! {
            _ = self.phases.reach(|phase| *phase >= SessionPhase::Closing) => {}
            _ = self.closing.cancelled() => {}
        }
    }

    pub(crate) fn advance(&self, next: SessionPhase) {
        self.phases.advance(next);
    }

    pub(crate) fn faults(&self) -> &crate::FaultReporter {
        &self.faults
    }

    #[must_use = "dropping the hold releases it"]
    pub(crate) fn take_hold(&self) -> Option<SessionHold> {
        if self.phase() >= SessionPhase::Closing {
            return None;
        }
        self.holds
            .try_update(Ordering::AcqRel, Ordering::Acquire, |holds| {
                (holds & RELEASING == 0).then_some(holds + 1)
            })
            .ok()?;
        Some(SessionHold(self.holds.clone()))
    }

    pub(crate) fn held(&self) -> bool {
        self.holds.load(Ordering::Acquire) != 0
    }

    pub(crate) fn refuse_holds(&self) -> bool {
        self.holds
            .compare_exchange(0, RELEASING, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    pub(crate) fn resume_holds(&self) {
        self.holds.store(0, Ordering::Release);
    }
}

#[derive(Clone)]
pub struct SessionLifecycle {
    activity: SessionActivity,
    unloading: tokio_util::sync::CancellationToken,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FaultQuery {}
#[derive(Default)]
pub(crate) struct ForeignResources {
    next: u64,
    entries: std::collections::HashMap<u64, rutis::Disposer>,
}
pub(crate) type FaultListener = Arc<
    dyn Fn(Option<crate::SessionFault>) -> rutis::host::BoxFuture<'static, Result<(), rutis::Error>>
        + Send
        + Sync,
>;
const RELEASING: usize = 1 << (usize::BITS - 1);
#[service]
impl SessionLifecycle {
    pub(crate) fn new(
        activity: SessionActivity,
        unloading: tokio_util::sync::CancellationToken,
    ) -> Self {
        Self {
            activity,
            unloading,
        }
    }
    pub fn unloading(&self) -> bool {
        self.unloading.is_cancelled()
    }
    pub fn report_fault(&self, error: crate::SessionFault) {
        self.activity.faults().report(error.into());
    }
    pub fn failure(&self, _request: FaultQuery) -> Option<crate::SessionFault> {
        self.activity
            .faults()
            .failure()
            .map(crate::SessionFault::from)
    }
    pub async fn activated(&self) -> bool {
        self.activity.activated().await
    }
    pub async fn closing(&self) {
        self.activity.closing().await
    }
    pub(crate) fn advance(&self, next: SessionPhase) {
        self.activity.advance(next);
    }
    pub fn observe_fault(
        &self,
        ctx: &rutis::Ctx,
        listener: FaultListener,
    ) -> Result<u64, rutis::Error> {
        self.activity.observe_fault(ctx, listener)
    }

    pub async fn release(&self, id: u64) -> std::result::Result<bool, crate::AgentError> {
        self.activity.release_observation(id).await
    }
    pub(crate) fn held(&self) -> bool {
        self.activity.held()
    }
    pub(crate) fn refuse_holds(&self) -> bool {
        self.activity.refuse_holds()
    }

    pub(crate) fn resume_holds(&self) {
        self.activity.resume_holds();
    }
}

impl SessionActivity {
    pub(crate) fn observe_fault(
        &self,
        caller: &rutis::Ctx,
        listener: FaultListener,
    ) -> Result<u64, rutis::Error> {
        let stop = tokio_util::sync::CancellationToken::new();
        let id = self.own(caller, stop.clone().drop_guard())?;
        let mut faults = self.faults.watch();
        tokio::spawn(async move {
            tokio::select! {
                _ = stop.cancelled() => {}
                _ = async {
                    loop {
                        let current = faults.borrow_and_update().clone().map(Into::into);
                        if listener(current).await.is_err() || faults.changed().await.is_err() {
                            return;
                        }
                    }
                } => {}
            }
        });
        Ok(id)
    }

    pub(crate) async fn release_observation(
        &self,
        id: u64,
    ) -> std::result::Result<bool, crate::AgentError> {
        let Some(disposer) = self.foreign.lock().unwrap().entries.remove(&id) else {
            return Ok(false);
        };
        disposer
            .dispose()
            .await
            .map_err(crate::AgentError::Framework)?;
        Ok(true)
    }

    fn own<T: Send + 'static>(
        &self,
        caller: &rutis::Ctx,
        resource: T,
    ) -> Result<u64, rutis::Error> {
        let mut foreign = self.foreign.lock().unwrap();
        foreign.next += 1;
        let id = foreign.next;
        let resources = Arc::downgrade(&self.foreign);
        let disposer = caller.effect(move || async move {
            drop(resource);
            if let Some(resources) = resources.upgrade() {
                resources.lock().unwrap().entries.remove(&id);
            }
            Ok(())
        })?;
        foreign.entries.insert(id, disposer);
        Ok(id)
    }
}
pub(crate) struct SessionHold(Arc<AtomicUsize>);
impl Drop for SessionHold {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stored_config_with_marked_env() -> String {
        let mut envs = BTreeMap::new();
        envs.insert(
            "box".into(),
            SessionEnvEntry {
                cwd: "/home/box".into(),
            },
        );
        let config = SessionConfig {
            cwd: "/home/box".into(),
            on_demand_envs: ["box".into()].into(),
            environments: Some(SessionEnvironmentsConfig {
                envs,
                default_env: "box".into(),
            }),
            ..Default::default()
        };
        serde_json::to_string(&config).expect("config serializes")
    }

    #[test]
    fn stored_on_demand_envs_live_at_the_top_level_only() {
        let stored: serde_json::Value =
            serde_json::from_str(&stored_config_with_marked_env()).expect("stored config is JSON");
        assert_eq!(stored["onDemandEnvs"], serde_json::json!(["box"]));
        assert!(
            stored["environments"]
                .as_object()
                .is_some_and(|environments| !environments.contains_key("onDemandEnvs")),
            "environments must stay readable by the legacy parser"
        );
    }

    #[test]
    fn stored_on_demand_envs_round_trip_through_config() {
        let parsed: SessionConfig =
            serde_json::from_str(&stored_config_with_marked_env()).expect("config parses");
        assert!(parsed.on_demand_envs.contains("box"));
        assert_eq!(
            parsed.environments.expect("environments stored").envs["box"].cwd,
            "/home/box"
        );
    }

    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct LegacySessionConfig {
        cwd: String,
        #[serde(default)]
        environments: Option<LegacySessionEnvironmentsConfig>,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct LegacySessionEnvironmentsConfig {
        envs: BTreeMap<String, LegacySessionEnvEntry>,
        default_env: String,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct LegacySessionEnvEntry {
        cwd: String,
    }

    #[test]
    fn legacy_parser_opens_a_session_stored_with_on_demand_envs() {
        let legacy: LegacySessionConfig =
            serde_json::from_str(&stored_config_with_marked_env()).expect("legacy parser opens it");
        assert_eq!(legacy.cwd, "/home/box");
        let environments = legacy.environments.expect("environments stored");
        assert_eq!(environments.default_env, "box");
        assert_eq!(environments.envs["box"].cwd, "/home/box");
    }

    #[test]
    fn default_config_omits_on_demand_envs() {
        let stored = serde_json::to_value(SessionConfig::default()).expect("config serializes");
        assert!(
            !stored
                .as_object()
                .is_some_and(|config| config.contains_key("onDemandEnvs")),
            "default config must serialize exactly as before"
        );
    }

    #[test]
    fn default_config_omits_environment_context_and_input_guide() {
        let stored = serde_json::to_value(SessionConfig::default()).expect("config serializes");
        let object = stored.as_object().expect("config is an object");
        assert!(
            !object.contains_key("environmentContext"),
            "default environmentContext must be omitted: {stored}"
        );
        assert!(
            !object.contains_key("inputGuide"),
            "default inputGuide must be omitted: {stored}"
        );
    }

    #[test]
    fn environment_context_and_input_guide_round_trip_and_default_to_auto() {
        let legacy_json = serde_json::to_string(&SessionConfig::default()).expect("serializes");
        let legacy_parsed: SessionConfig =
            serde_json::from_str(&legacy_json).expect("legacy config parses");
        assert_eq!(legacy_parsed.environment_context, InstructionMode::Auto);
        assert_eq!(legacy_parsed.input_guide, InstructionMode::Auto);

        let opt_out = SessionConfig {
            environment_context: InstructionMode::Off,
            input_guide: InstructionMode::Off,
            ..Default::default()
        };
        let encoded = serde_json::to_string(&opt_out).expect("opt-out config serializes");
        let value: serde_json::Value = serde_json::from_str(&encoded).expect("valid JSON");
        assert_eq!(value["environmentContext"], "off");
        assert_eq!(value["inputGuide"], "off");

        let decoded: SessionConfig =
            serde_json::from_str(&encoded).expect("opt-out config round-trips");
        assert_eq!(decoded.environment_context, InstructionMode::Off);
        assert_eq!(decoded.input_guide, InstructionMode::Off);

        let legacy_reader: LegacySessionConfig =
            serde_json::from_str(&encoded).expect("legacy parser ignores opt-out fields");
        assert_eq!(legacy_reader.cwd, ".");
    }
}
