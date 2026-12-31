use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ToolMode {
    #[default]
    Normal,
    Codemode,
    Shell,
}

impl ToolMode {
    pub fn is_normal(&self) -> bool {
        matches!(self, Self::Normal)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Codemode => "codemode",
            Self::Shell => "shell",
        }
    }

    pub fn entry_tool(self) -> Option<&'static str> {
        match self {
            Self::Normal => None,
            Self::Codemode => Some("run_js"),
            Self::Shell => Some("execute"),
        }
    }
}
