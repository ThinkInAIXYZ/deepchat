mod catalog;
pub(crate) mod content;
mod discovery;
mod install;
mod management;
mod session;
pub mod settings;
#[cfg(feature = "testing")]
pub mod testing;

pub use catalog::{
    CatalogChanged, MemorySkillSettings, PluginRoot, SetSkillEnabled, SkillRoot, SkillsCatalog,
    SkillsCatalogPlugin, catalog_changes,
};
pub use install::selection_path;
pub use management::{SkillsManagement, management_key};
pub(crate) use session::{
    INSTRUCTIONS_SOURCE, LIST, SUBMIT_CHECK, SessionSkills, carries_promoted_skill,
    expands_promoted_skills, reject_promoted_skills,
};
pub use session::{SkillsBranch, SkillsBranchPlugin, SkillsPlugin};

use crate::skills::settings::SkillInstallation;
use dim_agent_runtime::{AgentBuilder, PartRegistry, PartScope};
use rutis::{Ctx, Error};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
};

const PARTS: [&str; 2] = ["Skills", "SkillsBranch"];
const CONFIG_KEY: &str = "dim/skills/config";

pub(crate) fn config_key(session: rutis::host::InstanceId) -> rutis::host::Key<SkillsConfig> {
    rutis::host::Key::named(CONFIG_KEY).instance(session)
}

#[derive(Debug, Clone, Default)]
pub struct SkillsConfig {
    instructions: Option<Arc<str>>,
}
impl SkillsConfig {
    pub fn new(instructions: Option<Arc<str>>) -> Self {
        Self { instructions }
    }
}

pub fn install(builder: &mut AgentBuilder) {
    install_with_config(builder, SkillsConfig::default());
}

pub fn install_with_config(builder: &mut AgentBuilder, config: SkillsConfig) {
    crate::register_names(builder);
    builder.session_private_value(CONFIG_KEY, Arc::new(config));
    builder.session_extension_part::<dim_agent_runtime::SessionInstanceDefinition>(
        content::GROUP,
        "SkillContent",
        |names, value| Ok(Box::new(content::ContentPlugin::new(names, value)?)),
    );
    for part in PARTS {
        builder.require_part(part);
    }
}

pub fn register_parts(ctx: &Ctx, parts: &std::sync::Arc<PartRegistry>) -> Result<(), Error> {
    parts.register(ctx, PartScope::Session, PARTS[0], |mount| {
        Ok(Some(Box::new(SkillsPlugin::new(mount.names)?)))
    })?;
    parts.register(ctx, PartScope::Branch, PARTS[1], |mount| {
        Ok(Some(Box::new(SkillsBranchPlugin::new(mount.names)?)))
    })
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillDefinition {
    pub id: String,
    pub name: String,
    pub description: String,
    pub allowed_tools: Vec<String>,
    pub model_invocable: bool,
    pub user_invocable: bool,
    #[serde(with = "crate::host_platform::os_string")]
    pub file_path: PathBuf,
    pub body: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillStatus {
    Active,
    Shadowed { by: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillSource {
    User,
    Project,
    Plugin(String),
}
impl std::fmt::Display for SkillSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::User => f.write_str("user"),
            Self::Project => f.write_str("project"),
            Self::Plugin(plugin) => write!(f, "plugin:{plugin}"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct CatalogEntry {
    pub definition: Arc<SkillDefinition>,
    pub source: SkillSource,
    pub enabled: bool,
    pub status: SkillStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum SkillIssue {
    InvalidManifest {
        #[serde(serialize_with = "issue_path")]
        path: PathBuf,
        reason: String,
    },
    Unreadable {
        #[serde(serialize_with = "issue_path")]
        path: PathBuf,
        reason: String,
    },
    RootUnreadable {
        #[serde(serialize_with = "issue_path")]
        root: PathBuf,
        reason: String,
    },
    ScanLimitReached {
        #[serde(serialize_with = "issue_path")]
        root: PathBuf,
    },
}

fn issue_path<S: serde::Serializer>(
    path: &std::path::Path,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_str(&path.display())
}

pub type CatalogVersion = u64;

#[derive(Debug, Clone)]
pub struct CatalogView {
    pub version: CatalogVersion,
    pub entries: Vec<CatalogEntry>,
    pub issues: Vec<SkillIssue>,
}

pub fn valid_installation_id(id: &str) -> bool {
    install::valid_id(id)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewSkill {
    pub path: String,
    pub name: String,
    pub description: String,
    pub revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewConflict {
    pub path: String,
    pub name: String,
    pub by: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreviewShadow {
    pub path: String,
    pub name: String,
    pub by: String,
}

#[derive(Debug, Clone)]
pub struct SkillPreview {
    pub skills: Vec<PreviewSkill>,
    pub conflicts: Vec<PreviewConflict>,
    pub shadows: Vec<PreviewShadow>,
    pub issues: Vec<SkillIssue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedSkill {
    pub path: String,
    pub revision: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Replace {
    Create,
    Recorded,
    Expected(SkillInstallation),
    Conditional(SkillInstallation),
}

#[derive(Debug, Clone)]
pub struct InstallOutcome {
    pub installation: SkillInstallation,
    pub previous: Option<SkillInstallation>,
    pub version: CatalogVersion,
    pub issues: Vec<SkillIssue>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SkillsError {
    #[error("Skills catalog is closed")]
    Closed,
    #[error("unknown skill: {0}")]
    UnknownSkill(String),
    #[error("Skill installation {0:?} already exists; confirm overwrite or choose another id")]
    InstallationExists(String),
    #[error("unknown Skill installation: {0}")]
    UnknownInstallation(String),
    #[error("Skill installation {0:?} no longer matches the expected instance")]
    StaleInstallation(String),
    #[error("{0}")]
    UnmanagedDirectory(String),
    #[error("Skill {path:?} changed since the preview: reviewed {expected}, found {found}")]
    StalePreview {
        path: String,
        expected: String,
        found: String,
    },
    #[error("invalid Skill selection: {0}")]
    SelectionInvalid(String),
    #[error("Skill {0:?} is already provided by another Skill")]
    InstallConflict(String),
    #[error("Skill installation failed: {0}")]
    InstallIo(String),
    #[error("Skill removal failed: {0}")]
    RemoveFailed(String),
    #[error("Skill settings changed; retry")]
    SettingsConflict,
    #[error("Skill settings read failed: {0}")]
    SettingsRead(String),
    #[error("Skill settings write failed: {0}")]
    SettingsWrite(String),
    #[error("Skill settings were saved but the catalog could not read them back: {0}")]
    SettingsSync(String),
    #[error("Skill root is unreadable: {reason}")]
    RootUnreadable { root: PathBuf, reason: String },
}

impl SkillsError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::UnknownSkill(_) => "skill_unknown",
            Self::SettingsConflict => "skills_conflict",
            Self::SettingsWrite(_) => "skills_write_failed",
            Self::SettingsSync(_) => "skills_sync_failed",
            Self::SettingsRead(_) | Self::RootUnreadable { .. } => "skills_unavailable",
            Self::InstallationExists(_) => "skills_install_exists",
            Self::UnknownInstallation(_) => "skills_install_unknown",
            Self::StaleInstallation(_) => "skills_install_stale",
            Self::UnmanagedDirectory(_) => "skills_install_unmanaged",
            Self::StalePreview { .. } => "skills_preview_stale",
            Self::SelectionInvalid(_) => "skills_selection_invalid",
            Self::InstallConflict(_) => "skills_install_conflict",
            Self::InstallIo(_) => "skills_install_failed",
            Self::RemoveFailed(_) => "skills_remove_failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum SkillsFaceError {
    #[error("Skills catalog is closed")]
    Closed,
    #[error("{message}")]
    SkillsUnavailable { message: String },
    #[error("{message}")]
    SkillsWriteFailed { message: String },
    #[error("{message}")]
    SkillsConflict { message: String },
    #[error("{message}")]
    SkillsSyncFailed { message: String },
}

impl SkillsFaceError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::SkillsUnavailable { .. } => "skills_unavailable",
            Self::SkillsWriteFailed { .. } => "skills_write_failed",
            Self::SkillsConflict { .. } => "skills_conflict",
            Self::SkillsSyncFailed { .. } => "skills_sync_failed",
        }
    }
}

impl From<SkillsError> for SkillsFaceError {
    fn from(error: SkillsError) -> Self {
        let message = error.to_string();
        match error {
            SkillsError::Closed => Self::Closed,
            SkillsError::SettingsConflict => Self::SkillsConflict { message },
            SkillsError::SettingsWrite(_) => Self::SkillsWriteFailed { message },
            SkillsError::SettingsSync(_) => Self::SkillsSyncFailed { message },
            SkillsError::SettingsRead(_) | SkillsError::RootUnreadable { .. } => {
                Self::SkillsUnavailable { message }
            }
            _ => Self::SkillsUnavailable { message },
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct RefreshTarget {
    pub user: bool,
    pub project: Option<PathBuf>,
}

#[derive(Debug)]
pub struct SkillView {
    pub version: String,
    pub skills: BTreeMap<String, Arc<SkillDefinition>>,
    pub disabled: BTreeSet<String>,
    pub list: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillSummary {
    pub id: String,
    pub name: String,
    pub description: String,
    pub user_invocable: bool,
}

const METADATA_BUDGET_CHARS: usize = 4000;

impl SkillView {
    pub(crate) fn from_contributions(
        skills: BTreeMap<String, Arc<SkillDefinition>>,
        disabled: BTreeSet<String>,
    ) -> Self {
        let listed: BTreeMap<_, _> = skills
            .iter()
            .filter(|(_, skill)| skill.model_invocable)
            .map(|(name, skill)| (name.clone(), skill.clone()))
            .collect();
        let list = (!listed.is_empty()).then(|| render_skill_metadata(&listed));
        let identity = serde_json::json!({
            "skills": skills.values().map(|skill| serde_json::json!([
                skill.id,
                skill.name,
                skill.description,
                skill.allowed_tools,
                skill.model_invocable,
                skill.user_invocable,
                skill.file_path.to_string_lossy(),
                skill.body,
            ])).collect::<Vec<_>>(),
            "disabled": disabled,
        });
        Self {
            version: crate::prompt::sources::sha256_version(&identity.to_string()),
            skills,
            disabled,
            list,
        }
    }
}

fn render_skill_metadata(skills: &BTreeMap<String, Arc<SkillDefinition>>) -> String {
    let cost = |skill: &SkillDefinition| format!(": {}", skill.description).encode_utf16().count();
    let mut by_cost: Vec<_> = skills.values().collect();
    by_cost.sort_by_key(|skill| cost(skill));
    let mut used = 0;
    let mut described = BTreeSet::new();
    for skill in by_cost {
        if used + cost(skill) <= METADATA_BUDGET_CHARS {
            used += cost(skill);
            described.insert(skill.name.as_str());
        }
    }
    let list = skills
        .values()
        .map(|skill| {
            let name = crate::context::block::text(&skill.name);
            if described.contains(skill.name.as_str()) {
                format!(
                    "- {name}: {}",
                    crate::context::block::text(&skill.description)
                )
            } else {
                format!("- {name}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!("\n{list}\n")
}

pub(crate) const INSTRUCTIONS: &str = "<skills_instructions>
## Skills
A skill is a local instruction bundle stored in a SKILL.md file. Use the `skill` tool to load the full instructions before applying a skill.

### How to use skills
- Discovery: The latest <dim-state source=\"dim/skills/list\"> lists the skills available in this session, each with a name and, when space allows, a description.
- Trigger rules: When the user's request matches an available skill, calling the `skill` tool is a BLOCKING REQUIREMENT. A request matches a skill when the user names the skill or the request clearly aligns with the skill name or description. Invoke the relevant `skill` tool BEFORE generating any response about the task. A `/skill:name` token names the exact skill to load.
- Loading: Use `skill({ \"skill_name\": \"<name>\" })` to load the full SKILL.md instructions. After the tool returns, follow the loaded instructions. A `/skill:name` token followed in the same message by a `<dim-skill name=\"name\">` block means that skill is already loaded: follow the block and do not call `skill` for it. A token without such a block is loaded with the tool.
- Multiple matches: When multiple skills apply, load the smallest set that covers the request and apply them in a practical order.
- Missing or blocked: If a named skill is unavailable or cannot be loaded, say so briefly and continue with the best fallback.
- Context hygiene: Load full skill instructions only for skills you will use for the current request.
- Safety and fallback: If a loaded skill cannot be applied cleanly, state the issue briefly and continue with the next-best approach.
</skills_instructions>";
