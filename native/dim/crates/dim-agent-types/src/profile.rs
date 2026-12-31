use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelId {
    pub provider_id: String,
    pub model_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentProfile {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub system_prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub skills: Option<Vec<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::optional_non_null"
    )]
    pub model: Option<ModelId>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_skill_selection_is_omitted_or_a_list_but_never_null() {
        let omitted: AgentProfile =
            serde_json::from_value(json!({"name":"agent","description":""})).unwrap();
        assert_eq!(omitted.skills, None);
        let empty: AgentProfile =
            serde_json::from_value(json!({"name":"agent","description":"","skills":[]})).unwrap();
        assert_eq!(empty.skills, Some(Vec::new()));
        let selected: AgentProfile = serde_json::from_value(
            json!({"name":"agent","description":"","skills":["docs-style"]}),
        )
        .unwrap();
        assert_eq!(selected.skills, Some(vec!["docs-style".into()]));
        assert!(
            serde_json::from_value::<AgentProfile>(
                json!({"name":"agent","description":"","skills":null})
            )
            .is_err(),
            "an explicit null Skill selection is not an omitted one"
        );
    }
}
