use super::{CatalogView, SkillDefinition, SkillStatus, SkillView, SkillsError};
use dim_agent_runtime::{
    Names, SESSION_GROUP, SessionInstance, SessionInstanceDefinition, SessionInstanceError,
    SessionLoader,
};
use rutis::host::{CtxHost, InstanceId, Key};
use rutis::{Ctx, Plugin};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

pub(super) const GROUP: &str = "SkillContentInstances";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MissingReason {
    Create,
    NotReady,
    Cleanup,
    NoContent,
}

pub(super) struct Missing {
    pub(super) name: String,
    pub(super) reason: MissingReason,
    pub(super) error: String,
}

pub(super) struct Update {
    pub(super) view: Arc<SkillView>,
    pub(super) missing: Vec<Missing>,
}

struct Contribution(Arc<SkillDefinition>);

pub(super) struct ContentPlugin {
    definition: Arc<SkillDefinition>,
    key: Key<Contribution>,
}
impl ContentPlugin {
    pub(super) fn new(names: &Names<'_>, value: &SessionInstanceDefinition) -> rutis::Result<Self> {
        Ok(Self {
            definition: Arc::new(serde_json::from_value(value.instance_data.clone())?),
            key: Key::dynamic(value.definition_id.clone()).instance(names.instance(SESSION_GROUP)?),
        })
    }
}
impl Plugin for ContentPlugin {
    type Deps = ();
    fn name(&self) -> &str {
        "SkillContent"
    }
    async fn apply(&self, ctx: &Ctx, (): ()) -> rutis::Result {
        #[cfg(feature = "testing")]
        match super::testing::content_start(&self.definition.name) {
            Some(super::testing::ContentStart::Fail | super::testing::ContentStart::FailOnce) => {
                return Err(rutis::Error::msg("the test made this Skill content fail"));
            }
            Some(super::testing::ContentStart::Withhold) => return Ok(()),
            None => {}
        }
        ctx.provide_at(
            self.key.clone(),
            Arc::new(Contribution(self.definition.clone())),
        )?;
        Ok(())
    }
}

pub(super) struct Contents {
    ctx: Ctx,
    session: InstanceId,
    loader: Arc<SessionLoader>,
    instances: BTreeMap<String, (SessionInstance, Key<Contribution>)>,
}
impl Contents {
    pub(super) fn new(ctx: Ctx, session: InstanceId, loader: Arc<SessionLoader>) -> Self {
        Self {
            ctx,
            session,
            loader,
            instances: BTreeMap::new(),
        }
    }
    pub(super) async fn close(&mut self) -> Result<(), SessionInstanceError> {
        let mut error = None;
        for (_, (instance, _)) in std::mem::take(&mut self.instances) {
            if let Err(failure) = self.loader.remove(instance).await {
                error = Some(failure);
            }
        }
        error.map_or(Ok(()), Err)
    }
    pub(super) async fn update(
        &mut self,
        view: Result<CatalogView, SkillsError>,
        cancel: &CancellationToken,
    ) -> Result<Update, SkillsError> {
        let result = self.reconcile(view, cancel).await;
        if result.is_err()
            && let Err(error) = self.close().await
        {
            tracing::error!(%error, "Skill content instances were not closed after a failed update");
        }
        result
    }
    async fn reconcile(
        &mut self,
        view: Result<CatalogView, SkillsError>,
        cancel: &CancellationToken,
    ) -> Result<Update, SkillsError> {
        let view = view?;
        let selected: BTreeMap<_, _> = view
            .entries
            .iter()
            .filter(|entry| entry.status == SkillStatus::Active && entry.enabled)
            .map(|entry| (entry.definition.id.clone(), entry.definition.clone()))
            .collect();
        let disabled: BTreeSet<_> = view
            .entries
            .iter()
            .filter(|entry| entry.status == SkillStatus::Active && !entry.enabled)
            .map(|entry| entry.definition.name.clone())
            .collect();
        let obsolete: Vec<_> = {
            self.instances
                .iter()
                .filter(|(id, (_, key))| {
                    selected.get(*id).is_none_or(|definition| {
                        self.ctx
                            .get_at(key)
                            .is_none_or(|service| **definition != *service.0)
                    })
                })
                .map(|(id, _)| id.clone())
                .collect()
        };
        for id in obsolete {
            let (instance, key) = self.instances.remove(&id).unwrap();
            let name = self
                .ctx
                .get_at(&key)
                .map_or_else(|| id.clone(), |service| service.0.name.clone());
            if let Err(error) = self.loader.remove(instance).await {
                tracing::error!(skill = ?name, %error, "Skill content instance was not removed");
            }
        }
        let mut missing = Vec::new();
        for (id, definition) in selected {
            if cancel.is_cancelled() {
                return Err(SkillsError::Closed);
            }
            if self.instances.contains_key(&id) {
                continue;
            }
            let provided = Key::<Contribution>::dynamic(id.clone()).instance(self.session);
            let instance = match self
                .loader
                .create(SessionInstanceDefinition {
                    group: GROUP.to_owned(),
                    definition_id: id.clone(),
                    instance_data: serde_json::json!(definition),
                })
                .await
            {
                Ok(instance) => instance,
                Err(error) => {
                    if cancel.is_cancelled() {
                        return Err(SkillsError::Closed);
                    }
                    let reason = match &error {
                        SessionInstanceError::Create(_) => MissingReason::Create,
                        SessionInstanceError::NotReady(_) => MissingReason::NotReady,
                        SessionInstanceError::Cleanup(_) => MissingReason::Cleanup,
                    };
                    missing.push(Missing {
                        name: definition.name.clone(),
                        reason,
                        error: error.to_string(),
                    });
                    continue;
                }
            };
            if cancel.is_cancelled() {
                self.instances.insert(id, (instance, provided));
                return Err(SkillsError::Closed);
            }
            if self.ctx.get_at(&provided).is_none() {
                if let Err(error) = self.loader.remove(instance).await {
                    tracing::warn!(skill = ?definition.name, %error, "Skill content instance was not removed");
                }
                missing.push(Missing {
                    name: definition.name.clone(),
                    reason: MissingReason::NoContent,
                    error: "the Skill content started without providing its contribution".into(),
                });
                continue;
            }
            self.instances.insert(id, (instance, provided));
        }
        Ok(Update {
            view: Arc::new(SkillView::from_contributions(
                self.instances
                    .values()
                    .filter_map(|(_, key)| self.ctx.get_at(key))
                    .map(|service| (service.0.name.clone(), service.0.clone()))
                    .collect(),
                disabled,
            )),
            missing,
        })
    }
}
