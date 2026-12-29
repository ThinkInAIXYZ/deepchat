use crate::JsonObject;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderToolOutput {
    pub call_id: String,
    pub name: String,
    pub input: JsonObject,
    pub output: JsonObject,
    pub is_error: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceReference {
    pub id: String,
    pub url: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub title: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub provider_metadata: Option<JsonObject>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderResponseOutput {
    pub model_id: String,
    pub endpoint: String,
    pub items: Vec<JsonObject>,
}

impl ProviderResponseOutput {
    pub fn replays_on(&self, official_route: bool, model_id: &str) -> bool {
        official_route
            && self.endpoint == crate::DEEPSEEK_RESPONSES_ENDPOINT
            && self.model_id == model_id
    }
}
