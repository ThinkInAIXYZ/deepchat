use serde::Deserialize;
use std::path::PathBuf;

pub const PLUGIN_PROVIDER: &str = "local";
pub const PLUGIN_MODEL: &str = "pp-ocr";
pub const HELPER_CONTRACT: u32 = 1;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HelperDescription {
    pub contract: u32,
    pub target: DescriptionTarget,
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub read: Vec<PathBuf>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DescriptionTarget {
    pub provider_id: String,
    pub model_id: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HelperVersion {
    pub contract: u32,
    pub target: DescriptionTarget,
}

impl DescriptionTarget {
    pub fn names_plugin_target(&self) -> bool {
        self.provider_id == PLUGIN_PROVIDER && self.model_id == PLUGIN_MODEL
    }
}

impl HelperDescription {
    pub fn names_plugin_target(&self) -> bool {
        self.target.names_plugin_target()
    }
}
