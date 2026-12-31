use rutis::host::BoxFuture;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

pub const SOURCE: &str = "skills";

pub type SettingsVersion = String;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillSettingsSnapshot {
    pub version: SettingsVersion,
    pub disabled: BTreeSet<String>,
    pub enabled_project: BTreeSet<String>,
    pub plugins: BTreeMap<String, PathBuf>,
    pub installations: BTreeMap<String, SkillInstallation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillInstallation {
    #[serde(default, skip_serializing_if = "uuid::Uuid::is_nil")]
    pub instance_id: uuid::Uuid,
    pub source: SkillInstallSource,
    pub revision: String,
    pub skills: Vec<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SkillInstallSource {
    Path {
        path: PathBuf,
    },
    Git {
        git: String,
        #[serde(rename = "ref", default, skip_serializing_if = "Option::is_none")]
        reference: Option<String>,
        commit: String,
    },
}

impl SkillInstallSource {
    pub fn default_id(&self) -> String {
        let (value, git) = match self {
            Self::Path { path } => (path.to_string_lossy().into_owned(), false),
            Self::Git { git, .. } => (git.clone(), true),
        };
        let mut name = value
            .trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .to_owned();
        if git && name.to_ascii_lowercase().ends_with(".git") {
            name.truncate(name.len() - 4);
        }
        let mut id: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else if c == '_' || c == '-' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        id.truncate(64);
        let id = id.trim_matches('-');
        if id.is_empty() {
            "skills".into()
        } else {
            id.to_owned()
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SkillSettingsError {
    #[error("Skill settings changed; read the current version before updating")]
    Conflict,
    #[error("invalid Skill settings: {0}")]
    Invalid(String),
    #[error("Skill settings operation cancelled")]
    Cancelled,
    #[error("Skill settings service is closed")]
    Closed,
    #[error("Skill settings: {0}")]
    Failed(String),
}

pub trait SkillSettings: Send + Sync + 'static {
    fn skills(
        &self,
        cancel: CancellationToken,
    ) -> BoxFuture<'_, Result<SkillSettingsSnapshot, SkillSettingsError>>;

    fn update_skills(
        self: Arc<Self>,
        expected: SettingsVersion,
        id: String,
        enabled: bool,
        cancel: CancellationToken,
    ) -> BoxFuture<'static, Result<SettingsVersion, SkillSettingsError>>;

    fn set_plugin(
        self: Arc<Self>,
        plugin: String,
        root: Option<PathBuf>,
        cancel: CancellationToken,
    ) -> BoxFuture<'static, Result<SettingsVersion, SkillSettingsError>>;

    fn set_installation(
        self: Arc<Self>,
        id: String,
        installation: Option<SkillInstallation>,
        cancel: CancellationToken,
    ) -> BoxFuture<'static, Result<SettingsVersion, SkillSettingsError>>;
}
