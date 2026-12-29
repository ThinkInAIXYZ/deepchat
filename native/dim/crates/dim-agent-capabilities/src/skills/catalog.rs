use super::{
    CatalogEntry, CatalogVersion, CatalogView, InstallOutcome, PreviewConflict, PreviewShadow,
    PreviewSkill, RefreshTarget, Replace, SelectedSkill, SkillIssue, SkillPreview, SkillSource,
    SkillStatus, SkillsError, SkillsFaceError, SkillsManagement,
    discovery::{RootKind, RootSnapshot, scan_root},
    install, management_key,
};
use crate::{
    host_platform::HostPlatform,
    settings::{SettingsChanged, settings_changes},
    skills::settings::{
        SOURCE, SettingsVersion, SkillInstallSource, SkillInstallation, SkillSettings,
        SkillSettingsError, SkillSettingsSnapshot,
    },
};
use dim_agent_runtime::{Names, PartRegistry};
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, InstanceId, Key, TypeKey};
use rutis::{Ctx, Error, Event};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio::sync::watch;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

const SKILLS_DIR: &str = ".agents/skills";

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CatalogChanged {
    pub version: CatalogVersion,
}
impl Event for CatalogChanged {
    const NAME: &'static str = "skills.catalog_changed";
    type Value = ();
    fn name(&self) -> &str {
        catalog_changes()
    }
}
pub fn catalog_changes() -> &'static str {
    "skills/catalog"
}

struct CatalogState {
    user: Option<Arc<RootSnapshot>>,
    plugins: BTreeMap<String, (PathBuf, Arc<RootSnapshot>)>,
    runtime_plugins: BTreeMap<(String, String), (PathBuf, Arc<RootSnapshot>)>,
    projects: HashMap<PathBuf, Arc<RootSnapshot>>,
    settings: Result<SkillSettingsSnapshot, SkillsError>,
    version: CatalogVersion,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillRoot {
    pub plugin: String,
    pub root: String,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginRoot {
    pub plugin: String,
}

#[derive(Clone, Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetSkillEnabled {
    pub id: String,
    pub enabled: bool,
}

#[derive(Clone, Copy)]
enum ProjectRoot {
    Cached,
    Rescan,
}

pub struct SkillsCatalog {
    user_root: PathBuf,
    settings: Arc<dyn SkillSettings>,
    instructions: Option<Key<crate::prompt::settings::PromptSettings>>,
    state: Arc<tokio::sync::Mutex<CatalogState>>,
    runtime_disposers: Arc<Mutex<HashSet<InstanceId>>>,
    reloading: tokio::sync::Mutex<()>,
    operating: tokio::sync::Mutex<()>,
    events: Ctx,
    closed: CancellationToken,
}

async fn scan(root: PathBuf, kind: RootKind) -> Result<RootSnapshot, SkillIssue> {
    let path = root.clone();
    tokio::task::spawn_blocking(move || scan_root(&path, kind))
        .await
        .unwrap_or_else(|_| {
            Err(SkillIssue::RootUnreadable {
                root,
                reason: "scan task failed".into(),
            })
        })
}

impl SkillsCatalog {
    fn check_open(&self) -> Result<(), SkillsError> {
        if self.closed.is_cancelled() {
            Err(SkillsError::Closed)
        } else {
            Ok(())
        }
    }

    fn project_root(&self, cwd: &Path) -> Option<PathBuf> {
        let root = cwd.join(SKILLS_DIR);
        let same = matches!(
            (root.canonicalize(), self.user_root.canonicalize()),
            (Ok(a), Ok(b)) if a == b
        );
        (!same).then_some(root)
    }

    async fn first_scan(root: PathBuf, kind: RootKind) -> Arc<RootSnapshot> {
        Arc::new(scan(root, kind).await.unwrap_or_else(|issue| RootSnapshot {
            skills: Vec::new(),
            issues: vec![issue],
        }))
    }

    pub(in crate::skills) async fn query(
        &self,
        cwd: Option<&Path>,
    ) -> Result<CatalogView, SkillsError> {
        self.check_open()?;
        let _operating = self.operating.lock().await;
        self.view(cwd, ProjectRoot::Cached).await
    }

    pub(in crate::skills) async fn first_view(
        &self,
        cwd: Option<&Path>,
    ) -> Result<CatalogView, SkillsError> {
        self.check_open()?;
        let _operating = self.operating.lock().await;
        self.view(cwd, ProjectRoot::Rescan).await
    }

    async fn view(
        &self,
        cwd: Option<&Path>,
        project: ProjectRoot,
    ) -> Result<CatalogView, SkillsError> {
        if self.state.lock().await.settings.is_err() {
            self.reload_settings().await?;
        }
        let mut state = self.state.lock().await;
        if state.user.is_none() {
            state.user = Some(Self::first_scan(self.user_root.clone(), RootKind::User).await);
        }
        let registered = state
            .settings
            .as_ref()
            .map(|settings| settings.plugins.clone())
            .map_err(Clone::clone)?;
        state
            .plugins
            .retain(|plugin, (root, _)| registered.get(plugin) == Some(root));
        for (plugin, root) in registered {
            if let std::collections::btree_map::Entry::Vacant(entry) = state.plugins.entry(plugin) {
                let kind = RootKind::Plugin(entry.key().clone());
                let snapshot = Self::first_scan(root.clone(), kind).await;
                entry.insert((root, snapshot));
            }
        }
        let project_root = cwd.and_then(|cwd| self.project_root(cwd));
        if let Some(root) = &project_root {
            match project {
                ProjectRoot::Cached if !state.projects.contains_key(root) => {
                    let snapshot = Self::first_scan(root.clone(), RootKind::Project).await;
                    state.projects.insert(root.clone(), snapshot);
                }
                ProjectRoot::Cached => {}
                ProjectRoot::Rescan => match scan(root.clone(), RootKind::Project).await {
                    Ok(scanned) => {
                        let scanned = Arc::new(scanned);
                        let previous = state.projects.insert(root.clone(), scanned.clone());
                        if previous.is_some_and(|previous| previous != scanned) {
                            self.advance(&mut state);
                        }
                    }
                    Err(_) => {
                        if !state.projects.contains_key(root) {
                            let snapshot = Self::first_scan(root.clone(), RootKind::Project).await;
                            state.projects.insert(root.clone(), snapshot);
                        }
                    }
                },
            }
        }
        let roots =
            std::iter::once((
                SkillSource::User,
                state.user.clone().expect("user root scanned"),
            ))
            .chain(state.plugins.iter().map(|(plugin, (_, snapshot))| {
                (SkillSource::Plugin(plugin.clone()), snapshot.clone())
            }))
            .chain(
                state
                    .runtime_plugins
                    .iter()
                    .map(|((plugin, _), (_, snapshot))| {
                        (SkillSource::Plugin(plugin.clone()), snapshot.clone())
                    }),
            )
            .chain(
                project_root
                    .and_then(|root| state.projects.get(&root).cloned())
                    .map(|snapshot| (SkillSource::Project, snapshot)),
            );
        let mut winners: BTreeMap<String, String> = BTreeMap::new();
        let mut entries = Vec::new();
        let mut issues = Vec::new();
        let settings = state.settings.as_ref().map_err(Clone::clone)?;
        for (source, snapshot) in roots {
            issues.extend(snapshot.issues.iter().cloned());
            for skill in &snapshot.skills {
                let status = match winners.get(&skill.name) {
                    Some(by) => SkillStatus::Shadowed { by: by.clone() },
                    None => {
                        winners.insert(skill.name.clone(), skill.id.clone());
                        SkillStatus::Active
                    }
                };
                let enabled = match &source {
                    SkillSource::Project => settings.enabled_project.contains(&skill.id),
                    SkillSource::User | SkillSource::Plugin(_) => {
                        !settings.disabled.contains(&skill.id)
                    }
                };
                entries.push(CatalogEntry {
                    definition: skill.clone(),
                    source: source.clone(),
                    enabled,
                    status,
                });
            }
        }
        Ok(CatalogView {
            version: state.version,
            entries,
            issues,
        })
    }

    fn advance(&self, state: &mut CatalogState) -> CatalogVersion {
        advance_state(&self.events, state)
    }

    fn ensure_runtime_disposer(&self, caller: &Ctx) -> Result<(), SkillsFaceError> {
        let owner = caller.instance();
        if !self.runtime_disposers.lock().unwrap().insert(owner) {
            return Ok(());
        }
        let owner_key = owner.to_string();
        let state = self.state.clone();
        let events = self.events.clone();
        let disposers = self.runtime_disposers.clone();
        if caller
            .effect(move || async move {
                let mut locked = state.lock().await;
                let before = locked.runtime_plugins.len();
                locked
                    .runtime_plugins
                    .retain(|(_, entry), _| entry != &owner_key);
                if locked.runtime_plugins.len() != before {
                    advance_state(&events, &mut locked);
                }
                disposers.lock().unwrap().remove(&owner);
                Ok(())
            })
            .is_err()
        {
            self.runtime_disposers.lock().unwrap().remove(&owner);
            return Err(SkillsFaceError::Closed);
        }
        Ok(())
    }

    async fn reload_settings(&self) -> Result<(), SkillsError> {
        let _order = self.reloading.lock().await;
        let snapshot = self
            .settings
            .skills(self.closed.child_token())
            .await
            .map_err(|error| SkillsError::SettingsRead(error.to_string()));
        let mut state = self.state.lock().await;
        let changed = state.settings.as_ref().map(|settings| {
            (
                &settings.disabled,
                &settings.enabled_project,
                &settings.plugins,
                &settings.installations,
            )
        }) != snapshot.as_ref().map(|settings| {
            (
                &settings.disabled,
                &settings.enabled_project,
                &settings.plugins,
                &settings.installations,
            )
        });
        let result = snapshot.as_ref().map(|_| ()).map_err(Clone::clone);
        state.settings = snapshot;
        if changed {
            self.advance(&mut state);
        }
        result
    }

    pub(in crate::skills) async fn set_enabled(
        &self,
        id: &str,
        enabled: bool,
        cwd: Option<&Path>,
    ) -> Result<(CatalogEntry, CatalogVersion), SkillsError> {
        self.set_enabled_if(id, enabled, cwd, None).await
    }

    pub(in crate::skills) async fn set_enabled_if(
        &self,
        id: &str,
        enabled: bool,
        cwd: Option<&Path>,
        expected_instance_id: Option<&str>,
    ) -> Result<(CatalogEntry, CatalogVersion), SkillsError> {
        self.check_open()?;
        let operating = self.operating.lock().await;
        let view = self.view(cwd, ProjectRoot::Cached).await?;
        if !view.entries.iter().any(|entry| entry.definition.id == id) {
            return Err(if expected_instance_id.is_some() {
                SkillsError::StaleInstallation(id.into())
            } else {
                SkillsError::UnknownSkill(id.into())
            });
        }
        let operating = expected_instance_id.map(|_| operating);
        let settings_error = |error: SkillSettingsError| match error {
            SkillSettingsError::Conflict => SkillsError::SettingsConflict,
            SkillSettingsError::Closed | SkillSettingsError::Cancelled => SkillsError::Closed,
            other => SkillsError::SettingsWrite(other.to_string()),
        };
        let cancel = self.closed.child_token();
        self.reload_settings().await?;
        let current = {
            let state = self.state.lock().await;
            let settings = state.settings.as_ref().map_err(Clone::clone)?;
            if let Some(expected) = expected_instance_id {
                let (installation, path) = id
                    .strip_prefix("user:")
                    .and_then(|relative| relative.split_once('/'))
                    .ok_or_else(|| SkillsError::StaleInstallation(id.into()))?;
                if !settings
                    .installations
                    .get(installation)
                    .is_some_and(|record| {
                        record.instance_id.to_string() == expected
                            && record.skills.iter().any(|selected| selected == path)
                    })
                {
                    return Err(SkillsError::StaleInstallation(id.into()));
                }
            }
            settings.version.clone()
        };
        self.settings
            .clone()
            .update_skills(current, id.into(), enabled, cancel)
            .await
            .map_err(settings_error)?;
        self.reload_settings()
            .await
            .map_err(|error| SkillsError::SettingsSync(error.to_string()))?;
        let _operating = match operating {
            Some(guard) => guard,
            None => self.operating.lock().await,
        };
        self.check_open()?;
        let view = self.view(cwd, ProjectRoot::Cached).await?;
        let entry = view
            .entries
            .into_iter()
            .find(|entry| entry.definition.id == id)
            .ok_or_else(|| SkillsError::UnknownSkill(id.into()))?;
        Ok((entry, view.version))
    }

    pub(in crate::skills) async fn refresh(
        &self,
        target: RefreshTarget,
    ) -> Result<(CatalogVersion, Vec<SkillIssue>), SkillsError> {
        self.check_open()?;
        let _operating = self.operating.lock().await;
        self.reload_settings().await?;
        let mut state = self.state.lock().await;
        let root_error = |issue| match issue {
            SkillIssue::RootUnreadable { root, reason } => {
                SkillsError::RootUnreadable { root, reason }
            }
            _ => unreachable!("scan_root fails only for an unreadable root"),
        };
        let user = match target.user {
            true => Some(
                scan(self.user_root.clone(), RootKind::User)
                    .await
                    .map_err(root_error)?,
            ),
            false => None,
        };
        let project = match target.project.and_then(|cwd| self.project_root(&cwd)) {
            Some(root) => Some((
                root.clone(),
                scan(root, RootKind::Project).await.map_err(root_error)?,
            )),
            None => None,
        };
        let mut issues = Vec::new();
        if let Some(user) = user {
            issues.extend(user.issues.iter().cloned());
            state.user = Some(Arc::new(user));
        }
        if let Some((root, project)) = project {
            issues.extend(project.issues.iter().cloned());
            state.projects.insert(root, Arc::new(project));
        }
        Ok((self.advance(&mut state), issues))
    }

    pub(in crate::skills) async fn preview(
        &self,
        root: &Path,
        id: &str,
        cwd: Option<&Path>,
    ) -> Result<SkillPreview, SkillsError> {
        self.check_open()?;
        let view = {
            let _operating = self.operating.lock().await;
            self.view(cwd, ProjectRoot::Cached).await?
        };
        let snapshot = scan(root.to_owned(), RootKind::Preview)
            .await
            .map_err(root_error)?;
        let owned = format!("user:{id}/");
        let mut skills = Vec::new();
        let mut conflicts = Vec::new();
        let mut shadows = Vec::new();
        let mut issues = snapshot.issues.clone();
        for skill in &snapshot.skills {
            let Some(dir) = skill.file_path.parent() else {
                continue;
            };
            let path = dir
                .strip_prefix(root)
                .map(|path| path.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| ".".into());
            let revision = match install::revision(dir) {
                Ok(revision) => revision,
                Err(error) => {
                    issues.push(SkillIssue::Unreadable {
                        path: skill.file_path.clone(),
                        reason: error.to_string(),
                    });
                    continue;
                }
            };
            let conflict = view.entries.iter().find(|entry| {
                entry.definition.name == skill.name
                    && entry.definition.id.starts_with("user:")
                    && !entry.definition.id.starts_with(&owned)
            });
            if let Some(entry) = conflict {
                conflicts.push(PreviewConflict {
                    path: path.clone(),
                    name: skill.name.clone(),
                    by: entry.definition.id.clone(),
                });
            }
            let shadow = view.entries.iter().find(|entry| {
                entry.definition.name == skill.name
                    && !entry.definition.id.starts_with("user:")
                    && entry.status == SkillStatus::Active
            });
            if let Some(entry) = shadow {
                shadows.push(PreviewShadow {
                    path: path.clone(),
                    name: skill.name.clone(),
                    by: entry.definition.id.clone(),
                });
            }
            skills.push(PreviewSkill {
                path,
                name: skill.name.clone(),
                description: skill.description.clone(),
                revision,
            });
        }
        Ok(SkillPreview {
            skills,
            conflicts,
            shadows,
            issues,
        })
    }

    pub(in crate::skills) async fn install(
        &self,
        id: &str,
        source: SkillInstallSource,
        root: &Path,
        operation_dir: &Path,
        selection: &[SelectedSkill],
        replace: Replace,
    ) -> Result<InstallOutcome, SkillsError> {
        self.check_open()?;
        if !install::valid_id(id) {
            return Err(SkillsError::SelectionInvalid(format!(
                "{id:?} is not an installation id"
            )));
        }
        let selected = validate_selection(selection)?;
        let _operating = self.operating.lock().await;
        self.reload_settings().await?;
        let recorded = self.installations_locked().await?;
        let previous = recorded.get(id).cloned();
        let (instance_id, extra) = match replace {
            Replace::Create if previous.is_some() => {
                return Err(SkillsError::InstallationExists(id.into()));
            }
            Replace::Recorded | Replace::Create => (uuid::Uuid::new_v4(), BTreeMap::new()),
            Replace::Conditional(expected)
                if previous.as_ref().map(|r| r.instance_id) != Some(expected.instance_id) =>
            {
                return Err(SkillsError::StaleInstallation(id.into()));
            }
            Replace::Expected(expected) | Replace::Conditional(expected) => {
                if previous.as_ref() != Some(&expected) {
                    return Err(SkillsError::UnknownInstallation(id.into()));
                }
                (expected.instance_id, expected.extra)
            }
        };
        let view = self.view(None, ProjectRoot::Cached).await?;
        if previous.is_none() && install::occupied(&self.user_root, id)? {
            return Err(unmanaged(id, &self.user_root, &view));
        }
        let snapshot = scan(root.to_owned(), RootKind::Preview)
            .await
            .map_err(root_error)?;
        let mut found: BTreeMap<String, Arc<super::SkillDefinition>> = BTreeMap::new();
        for skill in &snapshot.skills {
            let Some(dir) = skill.file_path.parent() else {
                continue;
            };
            let path = dir
                .strip_prefix(root)
                .map(|path| path.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| ".".into());
            found.insert(path, skill.clone());
        }
        let owned = format!("user:{id}/");
        let mut names = BTreeSet::new();
        let mut revisions = Vec::new();
        let mut placements = Vec::new();
        for skill in &selected {
            let definition = found.get(&skill.path).ok_or_else(|| {
                SkillsError::SelectionInvalid(format!(
                    "{:?} is not a Skill in the source",
                    skill.path
                ))
            })?;
            if !names.insert(definition.name.clone()) {
                return Err(SkillsError::SelectionInvalid(format!(
                    "{:?} is selected twice",
                    definition.name
                )));
            }
            if let Some(entry) = view.entries.iter().find(|entry| {
                entry.definition.id.starts_with("user:")
                    && !entry.definition.id.starts_with(&owned)
                    && entry.definition.name == definition.name
            }) {
                return Err(SkillsError::InstallConflict(format!(
                    "{} ({})",
                    definition.name, entry.definition.id
                )));
            }
            let dir = definition
                .file_path
                .parent()
                .expect("a Skill has a directory");
            let revision = install::revision(dir)?;
            if let Some(expected) = &skill.revision
                && expected != &revision
            {
                return Err(SkillsError::StalePreview {
                    path: skill.path.clone(),
                    expected: expected.clone(),
                    found: revision,
                });
            }
            revisions.push((skill.path.clone(), revision));
            placements.push((dir.to_owned(), skill.path.clone()));
        }
        let placed = install::place(
            &self.user_root,
            id,
            operation_dir,
            &placements,
            previous.is_some(),
        )?;
        let installation = SkillInstallation {
            instance_id,
            source,
            revision: install::selection_revision(&revisions),
            skills: selected.iter().map(|skill| skill.path.clone()).collect(),
            extra,
        };
        let written = self
            .settings
            .clone()
            .set_installation(
                id.into(),
                Some(installation.clone()),
                self.closed.child_token(),
            )
            .await;
        if let Err(error) = written {
            placed.revert();
            return Err(write_error(error));
        }
        self.reload_settings()
            .await
            .map_err(|error| SkillsError::SettingsSync(error.to_string()))?;
        let (version, issues) = self.rescan_user().await?;
        Ok(InstallOutcome {
            installation,
            previous,
            version,
            issues,
        })
    }

    pub(in crate::skills) async fn uninstall(
        &self,
        id: &str,
    ) -> Result<(SkillInstallation, CatalogVersion), SkillsError> {
        self.uninstall_if(id, None).await
    }

    pub(in crate::skills) async fn uninstall_if(
        &self,
        id: &str,
        expected_instance_id: Option<&str>,
    ) -> Result<(SkillInstallation, CatalogVersion), SkillsError> {
        let _operating = self.operating.lock().await;
        let previous = self.matching_installation(id, expected_instance_id).await?;
        install::remove(&self.user_root, id)?;
        self.settings
            .clone()
            .set_installation(id.into(), None, self.closed.child_token())
            .await
            .map_err(write_error)?;
        self.reload_settings()
            .await
            .map_err(|error| SkillsError::SettingsSync(error.to_string()))?;
        let (version, _) = self.rescan_user().await?;
        Ok((previous, version))
    }

    pub(in crate::skills) async fn installations(
        &self,
    ) -> Result<BTreeMap<String, SkillInstallation>, SkillsError> {
        self.query(None).await?;
        self.installations_locked().await
    }

    pub(in crate::skills) async fn installation(
        &self,
        id: &str,
    ) -> Result<Option<SkillInstallation>, SkillsError> {
        self.query(None).await?;
        Ok(self.installations_locked().await?.get(id).cloned())
    }

    pub(in crate::skills) async fn matching_installation(
        &self,
        id: &str,
        expected_instance_id: Option<&str>,
    ) -> Result<SkillInstallation, SkillsError> {
        self.check_open()?;
        if !install::valid_id(id) {
            return Err(if expected_instance_id.is_some() {
                SkillsError::StaleInstallation(id.into())
            } else {
                SkillsError::UnknownInstallation(id.into())
            });
        }
        self.reload_settings().await?;
        let state = self.state.lock().await;
        let record = state
            .settings
            .as_ref()
            .map_err(Clone::clone)?
            .installations
            .get(id);
        if let Some(expected) = expected_instance_id
            && !record.is_some_and(|r| r.instance_id.to_string() == expected)
        {
            return Err(SkillsError::StaleInstallation(id.into()));
        }
        record
            .cloned()
            .ok_or_else(|| SkillsError::UnknownInstallation(id.into()))
    }

    async fn installations_locked(
        &self,
    ) -> Result<BTreeMap<String, SkillInstallation>, SkillsError> {
        Ok(self
            .state
            .lock()
            .await
            .settings
            .as_ref()
            .map_err(Clone::clone)?
            .installations
            .clone())
    }

    async fn rescan_user(&self) -> Result<(CatalogVersion, Vec<SkillIssue>), SkillsError> {
        let snapshot = scan(self.user_root.clone(), RootKind::User)
            .await
            .map_err(root_error)?;
        let issues = snapshot.issues.clone();
        let mut state = self.state.lock().await;
        state.user = Some(Arc::new(snapshot));
        Ok((self.advance(&mut state), issues))
    }
}

#[rutis::service]
impl SkillsCatalog {
    pub async fn register(&self, request: SkillRoot) -> Result<Vec<SkillIssue>, SkillsFaceError> {
        let SkillRoot { plugin, root } = request;
        let root = PathBuf::from(root);
        self.check_open()?;
        self.settings
            .clone()
            .set_plugin(
                plugin.clone(),
                Some(root.clone()),
                self.closed.child_token(),
            )
            .await
            .map_err(|error| SkillsError::SettingsWrite(error.to_string()))?;
        self.reload_settings().await?;
        let snapshot = Self::first_scan(root.clone(), RootKind::Plugin(plugin.clone())).await;
        let issues = snapshot.issues.clone();
        let mut state = self.state.lock().await;
        state.plugins.insert(plugin, (root, snapshot));
        self.advance(&mut state);
        Ok(issues)
    }

    pub async fn withdraw(&self, request: PluginRoot) -> Result<(), SkillsFaceError> {
        self.check_open()?;
        self.settings
            .clone()
            .set_plugin(request.plugin, None, self.closed.child_token())
            .await
            .map_err(|error| SkillsError::SettingsWrite(error.to_string()))?;
        Ok(self.reload_settings().await?)
    }

    pub async fn register_runtime(
        &self,
        caller: &Ctx,
        request: SkillRoot,
    ) -> Result<Vec<SkillIssue>, SkillsFaceError> {
        let SkillRoot { plugin, root } = request;
        if plugin.trim().is_empty() {
            return Err(SkillsFaceError::SkillsUnavailable {
                message: "empty plugin skill root name".into(),
            });
        }
        let root = PathBuf::from(root);
        if !root.is_absolute() {
            return Err(SkillsFaceError::SkillsUnavailable {
                message: "plugin skill root must be absolute".into(),
            });
        }
        self.check_open()?;
        self.ensure_runtime_disposer(caller)?;
        let snapshot = Self::first_scan(root.clone(), RootKind::Plugin(plugin.clone())).await;
        let issues = snapshot.issues.clone();
        let mut state = self.state.lock().await;
        state
            .runtime_plugins
            .insert((plugin, caller.instance().to_string()), (root, snapshot));
        self.advance(&mut state);
        Ok(issues)
    }

    pub async fn withdraw_runtime(
        &self,
        caller: &Ctx,
        request: PluginRoot,
    ) -> Result<(), SkillsFaceError> {
        self.check_open()?;
        let mut state = self.state.lock().await;
        if state
            .runtime_plugins
            .remove(&(request.plugin, caller.instance().to_string()))
            .is_some()
        {
            self.advance(&mut state);
        }
        Ok(())
    }

    pub async fn plugin_skills(
        &self,
        request: PluginRoot,
    ) -> Result<Vec<super::SkillSummary>, SkillsFaceError> {
        let view = self.query(None).await?;
        let target = SkillSource::Plugin(request.plugin);
        Ok(view
            .entries
            .into_iter()
            .filter(|entry| entry.source == target)
            .map(|entry| super::SkillSummary {
                id: entry.definition.id.clone(),
                name: entry.definition.name.clone(),
                description: entry.definition.description.clone(),
                user_invocable: entry.definition.user_invocable,
            })
            .collect())
    }

    pub async fn set_skill_enabled(&self, request: SetSkillEnabled) -> Result<(), SkillsFaceError> {
        for attempt in 0..3 {
            match self.set_enabled(&request.id, request.enabled, None).await {
                Ok(_) => return Ok(()),
                Err(SkillsError::SettingsConflict) if attempt < 2 => continue,
                Err(error) => return Err(error.into()),
            }
        }
        Err(SkillsFaceError::SkillsConflict {
            message: "Skill settings conflict".into(),
        })
    }

    pub async fn plugins(&self) -> Result<Vec<String>, SkillsFaceError> {
        self.query(None).await?;
        Ok(self.state.lock().await.plugins.keys().cloned().collect())
    }

    pub async fn issues(&self, request: PluginRoot) -> Result<Vec<SkillIssue>, SkillsFaceError> {
        self.query(None).await?;
        let state = self.state.lock().await;
        if let Some((_, snapshot)) = state.plugins.get(&request.plugin) {
            return Ok(snapshot.issues.clone());
        }
        Ok(state
            .runtime_plugins
            .iter()
            .find(|((plugin, _), _)| plugin == &request.plugin)
            .map(|(_, (_, snapshot))| snapshot.issues.clone())
            .unwrap_or_default())
    }

    pub async fn instructions(&self) -> Option<String> {
        let settings = self.events.get_at(self.instructions.as_ref()?)?;
        let cancel = self.closed.child_token();
        let _dropped = cancel.clone().drop_guard();
        match settings.skills(crate::host::cancelled_on(&cancel)).await {
            Ok(reply) => reply.text,
            Err(error) => {
                tracing::warn!(%error, "skills instructions setting was not read");
                None
            }
        }
    }
}

fn advance_state(events: &Ctx, state: &mut CatalogState) -> CatalogVersion {
    state.version += 1;
    let changed = CatalogChanged {
        version: state.version,
    };
    if let Err(error) = events.emit(changed) {
        tracing::warn!(%error, "Skill catalog change was not announced");
    }
    state.version
}

fn unmanaged(id: &str, user_root: &Path, view: &CatalogView) -> SkillsError {
    let owned = format!("user:{id}/");
    let found: Vec<&str> = view
        .entries
        .iter()
        .filter(|entry| entry.definition.id.starts_with(&owned))
        .map(|entry| entry.definition.name.as_str())
        .collect();
    let holds = match found.as_slice() {
        [] => "no Skill".to_owned(),
        names => names.join(", "),
    };
    SkillsError::UnmanagedDirectory(format!(
        "{id:?} is not a recorded installation; {} holds {holds}, and only a recorded installation is replaced: choose another id or move that directory",
        user_root.join(id).display()
    ))
}

fn root_error(issue: SkillIssue) -> SkillsError {
    match issue {
        SkillIssue::RootUnreadable { root, reason } => SkillsError::RootUnreadable { root, reason },
        _ => unreachable!("scan_root fails only for an unreadable root"),
    }
}

fn write_error(error: SkillSettingsError) -> SkillsError {
    match error {
        SkillSettingsError::Conflict => SkillsError::SettingsConflict,
        SkillSettingsError::Closed | SkillSettingsError::Cancelled => SkillsError::Closed,
        other => SkillsError::SettingsWrite(other.to_string()),
    }
}

fn validate_selection(selection: &[SelectedSkill]) -> Result<Vec<SelectedSkill>, SkillsError> {
    if selection.is_empty() {
        return Err(SkillsError::SelectionInvalid("no Skills selected".into()));
    }
    let mut seen = BTreeSet::new();
    for skill in selection {
        if install::selection_path(&skill.path).is_none() {
            return Err(SkillsError::SelectionInvalid(format!(
                "{:?} is not a relative path",
                skill.path
            )));
        }
        if !seen.insert(skill.path.clone()) {
            return Err(SkillsError::SelectionInvalid(format!(
                "{:?} is selected twice",
                skill.path
            )));
        }
    }
    Ok(selection.to_vec())
}

pub struct SkillsCatalogPlugin {
    platform: Key<HostPlatform>,
    parts: Key<PartRegistry>,
    settings: Option<Arc<dyn SkillSettings>>,
    instructions: Option<Key<crate::prompt::settings::PromptSettings>>,
}
impl SkillsCatalogPlugin {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            platform: names.key()?,
            parts: names.key()?,
            settings: None,
            instructions: names
                .registered::<crate::prompt::settings::PromptSettings>()
                .then(|| names.key::<crate::prompt::settings::PromptSettings>())
                .transpose()?,
        })
    }

    pub fn with_settings(
        names: &Names<'_>,
        settings: Arc<dyn SkillSettings>,
    ) -> rutis::Result<Self> {
        Ok(Self {
            settings: Some(settings),
            ..Self::new(names)?
        })
    }
}
impl DynPlugin for SkillsCatalogPlugin {
    fn name(&self) -> &str {
        "SkillsCatalog"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.platform.erase(), self.parts.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let platform = ctx.require_at(&self.platform)?;
            let parts = ctx.require_at(&self.parts)?;
            let settings = self
                .settings
                .clone()
                .unwrap_or_else(|| Arc::new(MemorySkillSettings::default()));
            let catalog = Self::mount(ctx, platform, settings, self.instructions.clone()).await?;
            ctx.provide_at(
                management_key(),
                Arc::new(SkillsManagement::new(catalog.clone())),
            )?;
            ctx.provide_as::<SkillsCatalog>(catalog)?;
            super::register_parts(ctx, &parts)?;
            Ok(Effect::Done)
        })
    }
}
impl SkillsCatalogPlugin {
    pub async fn mount(
        ctx: &Ctx,
        platform: Arc<HostPlatform>,
        settings: Arc<dyn SkillSettings>,
        instructions: Option<Key<crate::prompt::settings::PromptSettings>>,
    ) -> Result<Arc<SkillsCatalog>, Error> {
        let lifecycle = ctx.cancellation_token();
        let (wake, mut changes) = watch::channel(());
        ctx.listen::<SettingsChanged>()
            .name(settings_changes(SOURCE))
            .on(move |_, _| {
                wake.send_replace(());
                async { Ok(None) }
            })?;
        let initial = settings
            .skills(lifecycle.child_token())
            .await
            .map_err(|error| SkillsError::SettingsRead(error.to_string()));
        let home = platform
            .info()
            .await
            .map_err(|error| Error::msg(error.to_string()))?
            .home;
        let catalog = Arc::new(SkillsCatalog {
            user_root: PathBuf::from(home).join(SKILLS_DIR),
            settings: settings.clone(),
            instructions,
            state: Arc::new(tokio::sync::Mutex::new(CatalogState {
                user: None,
                plugins: BTreeMap::new(),
                runtime_plugins: BTreeMap::new(),
                projects: HashMap::new(),
                settings: initial,
                version: 0,
            })),
            runtime_disposers: Arc::default(),
            reloading: tokio::sync::Mutex::default(),
            operating: tokio::sync::Mutex::default(),
            events: ctx.clone(),
            closed: lifecycle.clone(),
        });
        let tasks = TaskTracker::new();
        let draining = tasks.clone();
        ctx.effect(move || async move {
            draining.close();
            draining.wait().await;
            Ok(())
        })?;
        let owner = catalog.clone();
        tasks.spawn(async move {
            loop {
                tokio::select! {
                    _ = owner.closed.cancelled() => return,
                    changed = changes.changed() => if changed.is_err() { return },
                }
                if let Err(error) = owner.reload_settings().await {
                    tracing::warn!(%error, "Skill settings read failed");
                }
            }
        });
        Ok(catalog)
    }
}

pub struct MemorySkillSettings {
    state: Mutex<SkillSettingsSnapshot>,
}
impl Default for MemorySkillSettings {
    fn default() -> Self {
        Self {
            state: Mutex::new(SkillSettingsSnapshot {
                version: "0".into(),
                disabled: BTreeSet::new(),
                enabled_project: BTreeSet::new(),
                plugins: BTreeMap::new(),
                installations: BTreeMap::new(),
            }),
        }
    }
}
impl SkillSettings for MemorySkillSettings {
    fn skills(
        &self,
        _: CancellationToken,
    ) -> BoxFuture<'_, Result<SkillSettingsSnapshot, SkillSettingsError>> {
        let snapshot = self.state.lock().unwrap().clone();
        Box::pin(async move { Ok(snapshot) })
    }
    fn update_skills(
        self: Arc<Self>,
        expected: SettingsVersion,
        id: String,
        enabled: bool,
        _: CancellationToken,
    ) -> BoxFuture<'static, Result<SettingsVersion, SkillSettingsError>> {
        Box::pin(async move {
            let mut state = self.state.lock().unwrap();
            if state.version != expected {
                return Err(SkillSettingsError::Conflict);
            }
            if id.starts_with("workspace:") {
                state.disabled.remove(&id);
                if enabled {
                    state.enabled_project.insert(id);
                } else {
                    state.enabled_project.remove(&id);
                }
            } else if enabled {
                state.disabled.remove(&id);
            } else {
                state.disabled.insert(id);
            }
            let next = state.version.parse::<u64>().unwrap_or_default() + 1;
            state.version = next.to_string();
            Ok(state.version.clone())
        })
    }
    fn set_plugin(
        self: Arc<Self>,
        plugin: String,
        root: Option<PathBuf>,
        _: CancellationToken,
    ) -> BoxFuture<'static, Result<SettingsVersion, SkillSettingsError>> {
        Box::pin(async move {
            let mut state = self.state.lock().unwrap();
            match root {
                Some(root) => state.plugins.insert(plugin, root),
                None => state.plugins.remove(&plugin),
            };
            let next = state.version.parse::<u64>().unwrap_or_default() + 1;
            state.version = next.to_string();
            Ok(state.version.clone())
        })
    }
    fn set_installation(
        self: Arc<Self>,
        id: String,
        installation: Option<SkillInstallation>,
        _: CancellationToken,
    ) -> BoxFuture<'static, Result<SettingsVersion, SkillSettingsError>> {
        Box::pin(async move {
            let mut state = self.state.lock().unwrap();
            match installation {
                Some(installation) => state.installations.insert(id, installation),
                None => state.installations.remove(&id),
            };
            let next = state.version.parse::<u64>().unwrap_or_default() + 1;
            state.version = next.to_string();
            Ok(state.version.clone())
        })
    }
}
