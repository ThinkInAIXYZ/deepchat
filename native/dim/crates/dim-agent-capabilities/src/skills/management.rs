use super::{
    CatalogEntry, CatalogVersion, CatalogView, InstallOutcome, RefreshTarget, Replace,
    SelectedSkill, SkillIssue, SkillPreview, SkillsCatalog, SkillsError,
};
use crate::skills::settings::{SkillInstallSource, SkillInstallation};
use rutis::host::Key;
use std::{collections::BTreeMap, path::Path, sync::Arc};

pub fn management_key() -> Key<SkillsManagement> {
    Key::named("dim/skills/catalog-management")
}

#[derive(Clone)]
pub struct SkillsManagement(Arc<SkillsCatalog>);
impl SkillsManagement {
    pub fn new(owner: Arc<SkillsCatalog>) -> Self {
        Self(owner)
    }

    pub async fn query(&self, cwd: Option<&Path>) -> Result<CatalogView, SkillsError> {
        self.0.query(cwd).await
    }

    pub async fn first_view(&self, cwd: Option<&Path>) -> Result<CatalogView, SkillsError> {
        self.0.first_view(cwd).await
    }

    pub async fn set_enabled(
        &self,
        id: &str,
        enabled: bool,
        cwd: Option<&Path>,
    ) -> Result<(CatalogEntry, CatalogVersion), SkillsError> {
        self.0.set_enabled(id, enabled, cwd).await
    }

    pub async fn set_enabled_if(
        &self,
        id: &str,
        enabled: bool,
        cwd: Option<&Path>,
        expected_instance_id: Option<&str>,
    ) -> Result<(CatalogEntry, CatalogVersion), SkillsError> {
        self.0
            .set_enabled_if(id, enabled, cwd, expected_instance_id)
            .await
    }

    pub async fn refresh(
        &self,
        target: RefreshTarget,
    ) -> Result<(CatalogVersion, Vec<SkillIssue>), SkillsError> {
        self.0.refresh(target).await
    }

    pub async fn preview(
        &self,
        root: &Path,
        id: &str,
        cwd: Option<&Path>,
    ) -> Result<SkillPreview, SkillsError> {
        self.0.preview(root, id, cwd).await
    }

    pub async fn install(
        &self,
        id: &str,
        source: SkillInstallSource,
        root: &Path,
        operation_dir: &Path,
        selection: &[SelectedSkill],
        replace: Replace,
    ) -> Result<InstallOutcome, SkillsError> {
        self.0
            .install(id, source, root, operation_dir, selection, replace)
            .await
    }

    pub async fn uninstall(
        &self,
        id: &str,
    ) -> Result<(SkillInstallation, CatalogVersion), SkillsError> {
        self.0.uninstall(id).await
    }

    pub async fn uninstall_if(
        &self,
        id: &str,
        expected_instance_id: Option<&str>,
    ) -> Result<(SkillInstallation, CatalogVersion), SkillsError> {
        self.0.uninstall_if(id, expected_instance_id).await
    }

    pub async fn installations(&self) -> Result<BTreeMap<String, SkillInstallation>, SkillsError> {
        self.0.installations().await
    }

    pub async fn installation(&self, id: &str) -> Result<Option<SkillInstallation>, SkillsError> {
        self.0.installation(id).await
    }

    pub async fn matching_installation(
        &self,
        id: &str,
        expected_instance_id: Option<&str>,
    ) -> Result<SkillInstallation, SkillsError> {
        self.0.matching_installation(id, expected_instance_id).await
    }
}
