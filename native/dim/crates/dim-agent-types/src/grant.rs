use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GrantKind {
    File,
    Dir,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GrantMode {
    Read,
    Write,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GrantScope {
    Session,
    Workspace,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionGrant {
    pub path: PathBuf,
    pub kind: GrantKind,
    pub mode: GrantMode,
}

impl SessionGrant {
    pub fn matches(&self, target: &Path, mode: GrantMode) -> bool {
        if mode == GrantMode::Write && self.mode != GrantMode::Write {
            return false;
        }
        match self.kind {
            GrantKind::File => target == self.path,
            GrantKind::Dir => target.starts_with(&self.path),
        }
    }

    pub fn covers(&self, target: &Path, kind: GrantKind, mode: GrantMode) -> bool {
        if mode == GrantMode::Write && self.mode != GrantMode::Write {
            return false;
        }
        match self.kind {
            GrantKind::Dir => target.starts_with(&self.path),
            GrantKind::File => kind == GrantKind::File && target == self.path,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceGrant {
    pub workspace_root: PathBuf,
    pub path: PathBuf,
    pub kind: GrantKind,
    pub mode: GrantMode,
}

impl WorkspaceGrant {
    pub fn as_session_grant(&self) -> SessionGrant {
        SessionGrant {
            path: self.path.clone(),
            kind: self.kind,
            mode: self.mode,
        }
    }
}
