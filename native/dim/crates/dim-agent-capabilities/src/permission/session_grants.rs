use crate::{
    host::{
        CancelledFn, HostError, HostFuture, SessionFiles, port_faces::Empty, read_until_cancelled,
    },
    host_platform::SandboxGrant,
};
use dim_agent_types::grant::{GrantKind, GrantMode, GrantScope, SessionGrant};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundGrantTarget {
    pub workspace_root: PathBuf,
    pub path: PathBuf,
    pub kind: GrantKind,
    pub mode: GrantMode,
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionGrantsSnapshot {
    pub grants: Vec<SessionGrant>,
    pub revision: u64,
}

#[derive(Debug, serde::Serialize, thiserror::Error)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum SessionGrantsError {
    #[error("{message}")]
    Failed { message: String },
    #[error("{message}")]
    Cancelled { message: String },
}

impl From<HostError> for SessionGrantsError {
    fn from(error: HostError) -> Self {
        match error {
            HostError::Cancelled(message) => Self::Cancelled { message },
            HostError::Failed { message, .. } => Self::Failed { message },
        }
    }
}

pub trait ReadSessionGrants: Send + Sync + 'static {
    fn grants(&self, cancel: CancellationToken) -> HostFuture<'_, Vec<SessionGrant>>;
    fn revision(&self) -> u64 {
        0
    }
}

pub trait PersistSessionGrant: Send + Sync + 'static {
    fn persist_grant(&self, scope: GrantScope, target: BoundGrantTarget) -> HostFuture<'_, ()>;
}

pub struct SessionGrantStore(Arc<dyn PersistSessionGrant>);

impl SessionGrantStore {
    pub fn new(store: Arc<dyn PersistSessionGrant>) -> Self {
        Self(store)
    }

    pub(crate) async fn persist_grant(
        &self,
        scope: GrantScope,
        target: BoundGrantTarget,
    ) -> Result<(), HostError> {
        self.0.persist_grant(scope, target).await
    }
}

pub struct SessionGrants(Arc<dyn ReadSessionGrants>);

impl SessionGrants {
    pub fn new(reader: Arc<dyn ReadSessionGrants>) -> Self {
        Self(reader)
    }

    pub fn empty() -> Self {
        struct EmptyGrants;
        impl ReadSessionGrants for EmptyGrants {
            fn grants(&self, _: CancellationToken) -> HostFuture<'_, Vec<SessionGrant>> {
                Box::pin(async { Ok(Vec::new()) })
            }
        }
        Self(Arc::new(EmptyGrants))
    }
}

pub(crate) async fn read_grants(
    grants: &SessionGrants,
    cancel: CancellationToken,
) -> Result<Vec<SessionGrant>, HostError> {
    grants.0.grants(cancel).await
}

pub(crate) fn grants_revision(grants: &SessionGrants) -> u64 {
    grants.0.revision()
}

impl dim_agent_runtime::PublicService for SessionGrants {}

#[rutis::service(name = "sessionGrants")]
impl SessionGrants {
    pub async fn read(
        &self,
        _request: Empty,
        cancelled: CancelledFn,
    ) -> Result<SessionGrantsSnapshot, SessionGrantsError> {
        let grants = read_until_cancelled(
            cancelled,
            || HostError::Cancelled("session grants read cancelled".into()),
            |cancel| self.0.grants(cancel),
        )
        .await
        .map_err(SessionGrantsError::from)?;
        Ok(SessionGrantsSnapshot {
            grants,
            revision: self.0.revision(),
        })
    }
}

pub(crate) async fn session_file_grants(
    files: Option<&SessionFiles>,
    session_id: &str,
    output_dir: &Path,
) -> Result<Vec<SandboxGrant>, HostError> {
    let Some(files) = files else {
        return Ok(Vec::new());
    };
    let owned = AsRef::<dyn crate::host::SessionFilesService>::as_ref(files)
        .owned_paths(session_id.to_owned())
        .await
        .map_err(|error| HostError::failed(error.to_string()))?;
    let own_directory = |path: &Path| {
        path.ancestors()
            .find(|ancestor| ancestor.file_name().is_some_and(|name| name == session_id))
            .map(Path::to_path_buf)
    };
    let mut paths: Vec<PathBuf> = owned
        .into_iter()
        .map(|path| own_directory(&path).unwrap_or(path))
        .chain([output_dir.to_path_buf()])
        .collect();
    paths.sort();
    paths.dedup();
    let mut entries = Vec::new();
    for path in paths {
        let Ok(metadata) = tokio::fs::symlink_metadata(&path).await else {
            continue;
        };
        let kind = if metadata.is_dir() {
            GrantKind::Dir
        } else if metadata.is_file() {
            GrantKind::File
        } else {
            continue;
        };
        if let Some(path) = path.to_str() {
            entries.push(SandboxGrant {
                path: path.to_owned(),
                kind,
                mode: GrantMode::Read,
            });
        }
    }
    Ok(entries)
}

pub fn sandbox_grants(grants: &[SessionGrant]) -> Vec<SandboxGrant> {
    let mut entries: Vec<SandboxGrant> = grants
        .iter()
        .filter_map(|grant| {
            let path = grant.path.to_str()?.to_owned();
            Some(SandboxGrant {
                path,
                kind: grant.kind,
                mode: grant.mode,
            })
        })
        .collect();
    entries.sort();
    entries.dedup();
    entries
}

pub fn resolve_grant_path_with_home(
    cwd: &Path,
    home: Option<&Path>,
    path: &str,
) -> Result<PathBuf, String> {
    let resolved_home = if path.starts_with('~') {
        home.filter(|home| !home.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .or_else(|| {
                std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                    .filter(|home| !home.is_empty())
                    .map(PathBuf::from)
            })
            .ok_or_else(|| format!("Cannot expand {}: no home directory", path))?
    } else {
        PathBuf::new()
    };
    crate::host_platform::path::resolve_path(
        cwd,
        &resolved_home,
        None,
        crate::host_platform::path::Access::Write,
        path,
    )
    .map_err(String::from)
}

pub enum GrantRemovalTargets {
    Direct(PathBuf),
    Tilde {
        primary: Result<PathBuf, String>,
        legacy_process: Result<PathBuf, String>,
        suffix: Option<PathBuf>,
    },
}

fn tilde_rest(path: &str) -> Option<&str> {
    if path == "~" {
        Some("")
    } else {
        path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\"))
    }
}

fn tilde_suffix(rest: &str) -> Option<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in Path::new(rest).components() {
        match component {
            std::path::Component::Normal(segment) => normalized.push(segment),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir
            | std::path::Component::RootDir
            | std::path::Component::Prefix(_) => return None,
        }
    }
    (!normalized.as_os_str().is_empty()).then_some(normalized)
}

pub fn resolve_grant_removal_targets(
    cwd: &Path,
    home: Option<&Path>,
    path: &str,
) -> Result<GrantRemovalTargets, String> {
    let Some(rest) = tilde_rest(path) else {
        return Ok(GrantRemovalTargets::Direct(resolve_grant_path_with_home(
            cwd, home, path,
        )?));
    };
    let primary = resolve_grant_path_with_home(cwd, home, path);
    let legacy_process = resolve_grant_path_with_home(cwd, None, path);
    match (primary, legacy_process) {
        (Ok(primary_path), Ok(legacy_path)) if primary_path == legacy_path => {
            Ok(GrantRemovalTargets::Direct(primary_path))
        }
        (Err(error), Err(_)) => Err(error),
        (primary, legacy_process) => Ok(GrantRemovalTargets::Tilde {
            primary,
            legacy_process,
            suffix: tilde_suffix(rest),
        }),
    }
}

pub fn select_grant_removal_target<'a, I>(
    targets: GrantRemovalTargets,
    existing_paths: I,
) -> Result<Option<PathBuf>, String>
where
    I: Iterator<Item = &'a Path>,
{
    let (primary, legacy_process, suffix) = match targets {
        GrantRemovalTargets::Direct(path) => return Ok(Some(path)),
        GrantRemovalTargets::Tilde {
            primary,
            legacy_process,
            suffix,
        } => (primary, legacy_process, suffix),
    };
    let primary_ok = primary.as_ref().ok();
    let legacy_ok = legacy_process.as_ref().ok();
    let unresolved_side = primary.is_err() || legacy_process.is_err();
    let mut has_primary = false;
    let mut has_legacy = false;
    let mut has_unresolved_match = false;
    for path in existing_paths {
        if primary_ok.is_some_and(|candidate| candidate.as_path() == path) {
            has_primary = true;
        } else if legacy_ok.is_some_and(|candidate| candidate.as_path() == path) {
            has_legacy = true;
        } else if unresolved_side
            && suffix
                .as_ref()
                .is_none_or(|tail| path.ends_with(tail.as_path()))
        {
            has_unresolved_match = true;
        }
    }
    if has_primary && has_legacy {
        return Err(
            "Tilde grant path matches both the configured home and process home; pass an exact absolute path to remove"
                .into(),
        );
    }
    if has_unresolved_match {
        return Err(
            "Cannot verify whether a stored grant matches this tilde path; pass an exact absolute path to remove"
                .into(),
        );
    }
    match (has_primary, has_legacy) {
        (true, false) => Ok(primary.ok()),
        (false, true) => Ok(legacy_process.ok()),
        (false, false) => match primary {
            Ok(_) => Ok(None),
            Err(error) => Err(error),
        },
        (true, true) => unreachable!(),
    }
}
