use crate::{Names, SessionConfig};
use rutis::host::{
    BoxFuture, CtxHost, DynPlugin, Effect, ErrorKind, FiberState, FiberView, Key, TypeKey,
};
use rutis::{Ctx, Definition, Error, Plugin, service};
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PartScope {
    Session,
    Branch,
}

pub struct Mount<'a> {
    pub names: &'a Names<'a>,
    pub session: &'a SessionConfig,
    pub session_id: &'a str,
    pub restored: bool,
    pub branch_id: Option<&'a str>,
}

pub type Generator =
    Arc<dyn Fn(&Mount<'_>) -> Result<Option<Box<dyn DynPlugin>>, Error> + Send + Sync>;

enum Source {
    Generator(Generator),
    Definition(Definition),
}

struct Entry {
    id: u64,
    scope: PartScope,
    name: String,
    source: Source,
}

impl Entry {
    fn build(&self, ctx: &Ctx, site: &MountSite) -> Result<Option<Box<dyn DynPlugin>>, Error> {
        match &self.source {
            Source::Generator(generator) => site.with_mount(|mount| generator(mount)),
            Source::Definition(definition) => {
                Ok(Some(Box::new(definition.at(ctx, serde_json::json!({}))?)))
            }
        }
    }
}

#[derive(Default)]
struct State {
    next_entry: u64,
    next_mounter: u64,
    entries: Vec<Arc<Entry>>,
    copies: HashMap<u64, Vec<(u64, FiberView)>>,
}

pub struct PartRegistry {
    shared: Arc<Shared>,
}

pub fn has_part(registry: &PartRegistry, scope: PartScope, name: &str) -> bool {
    let state = registry.shared.state.lock().unwrap();
    state
        .entries
        .iter()
        .any(|entry| entry.scope == scope && entry.name == name)
}

struct Shared {
    state: Mutex<State>,
    version: watch::Sender<u64>,
}

impl Default for PartRegistry {
    fn default() -> Self {
        Self {
            shared: Arc::new(Shared {
                state: Mutex::default(),
                version: watch::channel(0).0,
            }),
        }
    }
}

impl std::fmt::Debug for PartRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.shared.state.lock().unwrap();
        let entries: Vec<_> = state
            .entries
            .iter()
            .map(|entry| (&entry.name, entry.scope))
            .collect();
        f.debug_struct("PartRegistry")
            .field("entries", &entries)
            .finish()
    }
}

impl PartRegistry {
    pub fn register(
        self: &Arc<Self>,
        ctx: &Ctx,
        scope: PartScope,
        name: impl Into<String>,
        generator: impl Fn(&Mount<'_>) -> Result<Option<Box<dyn DynPlugin>>, Error>
        + Send
        + Sync
        + 'static,
    ) -> Result<(), Error> {
        let id = self
            .shared
            .add(scope, name.into(), Source::Generator(Arc::new(generator)));
        let shared = self.shared.clone();
        let registered = ctx.effect(move || async move {
            shared.withdraw(id).await;
            Ok(())
        });
        if registered.is_err() {
            let shared = self.shared.clone();
            tokio::spawn(async move { shared.withdraw(id).await });
        }
        registered.map(|_| ())
    }
}

#[service]
impl PartRegistry {
    pub fn register_definition(&self, scope: PartScope, name: String, definition: Definition) {
        let ended = definition.ended();
        let id = self.shared.add(scope, name, Source::Definition(definition));
        let shared = self.shared.clone();
        tokio::spawn(async move {
            ended.await;
            shared.withdraw(id).await;
        });
    }
}

impl Shared {
    fn add(&self, scope: PartScope, name: String, source: Source) -> u64 {
        let id = {
            let mut state = self.state.lock().unwrap();
            state.next_entry += 1;
            let id = state.next_entry;
            state.entries.push(Arc::new(Entry {
                id,
                scope,
                name,
                source,
            }));
            id
        };
        self.version.send_modify(|version| *version += 1);
        id
    }

    async fn withdraw(&self, id: u64) {
        let copies = {
            let mut state = self.state.lock().unwrap();
            state.entries.retain(|entry| entry.id != id);
            state.copies.remove(&id).unwrap_or_default()
        };
        self.version.send_modify(|version| *version += 1);
        futures_util::future::join_all(copies.into_iter().map(|(_, view)| async move {
            let _ = view.dispose().await;
        }))
        .await;
    }

    fn snapshot(&self) -> Vec<Arc<Entry>> {
        let mut entries = self.state.lock().unwrap().entries.clone();
        entries.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        entries
    }

    fn attach(&self, entry: u64, mounter: u64, view: FiberView) -> bool {
        let mut state = self.state.lock().unwrap();
        if !state.entries.iter().any(|e| e.id == entry) {
            return false;
        }
        state.copies.entry(entry).or_default().push((mounter, view));
        true
    }

    fn detach(&self, mounter: u64) {
        let mut state = self.state.lock().unwrap();
        for copies in state.copies.values_mut() {
            copies.retain(|(owner, _)| *owner != mounter);
        }
        state.copies.retain(|_, copies| !copies.is_empty());
    }

    fn mounter(&self) -> u64 {
        let mut state = self.state.lock().unwrap();
        state.next_mounter += 1;
        state.next_mounter
    }
}

pub(crate) type Copies = Arc<Mutex<Vec<FiberView>>>;

#[derive(Clone, Default)]
pub(crate) struct Opened {
    pub required: Vec<FiberView>,
    pub optional: Vec<FiberView>,
}

pub(crate) struct MountSite {
    pub scope: PartScope,
    pub registry: Arc<PartRegistry>,
    pub required: Arc<HashSet<String>>,
    pub excluded: Arc<HashSet<String>>,
    pub catalog: Arc<rutis_loader::ServiceCatalog>,
    pub build: rutis_loader::resolve::Build,
    pub session: SessionConfig,
    pub session_id: String,
    pub restored: bool,
    pub branch_id: Option<String>,
    pub mounted: Arc<Mutex<Opened>>,
    pub copies: Copies,
}

impl MountSite {
    fn with_mount<R>(&self, f: impl FnOnce(&Mount<'_>) -> R) -> R {
        let names = Names::copy(&self.catalog, &self.build);
        f(&Mount {
            names: &names,
            session: &self.session,
            session_id: &self.session_id,
            restored: self.restored,
            branch_id: self.branch_id.as_deref(),
        })
    }
}

pub(crate) struct PartMounter {
    pub site: Arc<MountSite>,
    pub required: bool,
}

impl PartMounter {
    pub(crate) fn module(scope: PartScope, required: bool) -> &'static str {
        match (scope, required) {
            (PartScope::Session, true) => "SessionParts",
            (PartScope::Session, false) => "SessionOptionalParts",
            (PartScope::Branch, true) => "BranchParts",
            (PartScope::Branch, false) => "BranchOptionalParts",
        }
    }

    pub(crate) fn is_module(name: &str) -> bool {
        [PartScope::Session, PartScope::Branch]
            .into_iter()
            .flat_map(|scope| [Self::module(scope, true), Self::module(scope, false)])
            .any(|module| module == name)
    }

    fn owns(&self, entry: &Entry) -> bool {
        self.site.required.contains(&entry.name) == self.required
    }

    fn missing(&self, snapshot: &[Arc<Entry>]) -> Vec<String> {
        let mut missing: Vec<String> = self
            .site
            .required
            .iter()
            .filter(|name| !snapshot.iter().any(|entry| &entry.name == *name))
            .cloned()
            .collect();
        missing.sort();
        missing
    }

    fn reconcile(
        &self,
        ctx: &Ctx,
        id: u64,
        seen: &mut HashMap<u64, Option<FiberView>>,
        snapshot: &[Arc<Entry>],
    ) -> Result<Vec<FiberView>, Error> {
        let site = &self.site;
        let entries: Vec<_> = snapshot
            .iter()
            .filter(|entry| entry.scope == site.scope)
            .cloned()
            .collect();
        let live: HashSet<_> = entries.iter().map(|entry| entry.id).collect();
        let withdrawn: HashSet<_> = seen
            .extract_if(|entry, _| !live.contains(entry))
            .filter_map(|(_, view)| view.map(|view| view.id))
            .collect();
        site.copies
            .lock()
            .unwrap()
            .retain(|copy| !withdrawn.contains(&copy.id));
        let mut new = vec![];
        for entry in entries {
            if site.excluded.contains(&entry.name)
                || !self.owns(&entry)
                || seen.contains_key(&entry.id)
            {
                continue;
            }
            let part = match entry.build(ctx, site) {
                Ok(part) => part,
                Err(error) if self.required => return Err(error),
                Err(error) => {
                    tracing::warn!(part = %entry.name, %error, "a registered part failed to build");
                    seen.insert(entry.id, None);
                    continue;
                }
            };
            let Some(part) = part else {
                seen.insert(entry.id, None);
                continue;
            };
            let view = mount(ctx, part, &site.copies);
            if !site.registry.shared.attach(entry.id, id, view.clone()) {
                tokio::spawn(async move {
                    let _ = view.dispose().await;
                });
                continue;
            }
            seen.insert(entry.id, Some(view.clone()));
            new.push(view);
        }
        Ok(new)
    }
}

fn mount(ctx: &Ctx, part: Box<dyn DynPlugin>, copies: &Copies) -> FiberView {
    let view = ctx.plugin(part);
    let mut copies = copies.lock().unwrap();
    copies.retain(|copy| copy.state().state != FiberState::Disposed);
    copies.push(view.clone());
    view
}

async fn unmount(copies: impl Iterator<Item = FiberView>) -> Result<(), Error> {
    let errors: Vec<_> = futures_util::future::join_all(copies.map(|copy| async move {
        match copy.state().state {
            FiberState::Disposed => None,
            FiberState::Failed => {
                let _ = copy.dispose().await;
                None
            }
            _ => copy.dispose().await.err(),
        }
    }))
    .await
    .into_iter()
    .flatten()
    .collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(ErrorKind::Aggregate { errors }.into())
    }
}

impl DynPlugin for PartMounter {
    fn name(&self) -> &str {
        Self::module(self.site.scope, self.required)
    }

    fn injects(&self) -> Vec<TypeKey> {
        Vec::new()
    }

    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Result<Effect, Error>> {
        Box::pin(async move {
            let site = self.site.clone();
            let id = site.registry.shared.mounter();
            let mut waiting = vec![];
            let mut changes = site.registry.shared.version.subscribe();
            changes.mark_unchanged();
            let mut seen = HashMap::new();
            let cancel = ctx.cancellation_token();
            let snapshot = loop {
                let snapshot = site.registry.shared.snapshot();
                let missing = if self.required {
                    self.missing(&snapshot)
                } else {
                    vec![]
                };
                if missing.is_empty() {
                    break snapshot;
                }
                tokio::select! {
                    changed = changes.changed() => if changed.is_err() { break snapshot },
                    () = cancel.cancelled() => {
                        return Err(Error::from(ErrorKind::PluginFailed(
                            format!("required parts not registered: {}", missing.join(", "))
                                .into(),
                        )));
                    }
                }
            };
            waiting.extend(self.reconcile(ctx, id, &mut seen, &snapshot)?);
            let follow = {
                let this = PartMounter {
                    site: site.clone(),
                    required: self.required,
                };
                let (ctx, cancel) = (ctx.clone(), cancel.clone());
                tokio::spawn(async move {
                    loop {
                        tokio::select! {
                            changed = changes.changed() => if changed.is_err() { break },
                            _ = cancel.cancelled() => break,
                        }
                        let snapshot = this.site.registry.shared.snapshot();
                        if let Err(error) = this.reconcile(&ctx, id, &mut seen, &snapshot) {
                            tracing::warn!(%error, "a registered part failed to build");
                        }
                    }
                    seen
                })
            };
            let registry = site.registry.clone();
            ctx.effect(move || async move {
                cancel.cancel();
                let seen = match follow.await {
                    Ok(seen) => seen,
                    Err(error) => {
                        tracing::warn!(%error, "a part mounter's follow task ended abnormally");
                        HashMap::new()
                    }
                };
                registry.shared.detach(id);
                unmount(seen.into_values().flatten()).await
            })?;
            let mut opened = site.mounted.lock().unwrap();
            if self.required {
                opened.required.extend(waiting);
            } else {
                opened.optional.extend(waiting);
            }
            Ok(Effect::Done)
        })
    }
}

#[derive(Clone)]
struct FeaturePart {
    scope: PartScope,
    name: String,
    generator: Generator,
}

#[derive(Clone)]
pub struct Feature {
    name: String,
    parts: Vec<FeaturePart>,
}

impl Feature {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            parts: vec![],
        }
    }

    pub fn session(
        self,
        name: impl Into<String>,
        make: impl Fn(&Names<'_>) -> Result<Box<dyn DynPlugin>, Error> + Send + Sync + 'static,
    ) -> Self {
        self.when(PartScope::Session, name, move |mount| {
            make(mount.names).map(Some)
        })
    }

    pub fn branch(
        self,
        name: impl Into<String>,
        make: impl Fn(&Names<'_>) -> Result<Box<dyn DynPlugin>, Error> + Send + Sync + 'static,
    ) -> Self {
        self.when(PartScope::Branch, name, move |mount| {
            make(mount.names).map(Some)
        })
    }

    pub fn when(
        mut self,
        scope: PartScope,
        name: impl Into<String>,
        generator: impl Fn(&Mount<'_>) -> Result<Option<Box<dyn DynPlugin>>, Error>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.parts.push(FeaturePart {
            scope,
            name: name.into(),
            generator: Arc::new(generator),
        });
        self
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn part_names(&self) -> impl Iterator<Item = &str> {
        self.parts.iter().map(|part| part.name.as_str())
    }

    pub fn plugin(&self, names: &Names<'_>) -> Result<Box<dyn DynPlugin>, Error> {
        Ok(Box::new(FeaturePlugin {
            feature: self.clone(),
            registry: names.key()?,
        }))
    }
}

struct FeaturePlugin {
    feature: Feature,
    registry: Key<PartRegistry>,
}

impl DynPlugin for FeaturePlugin {
    fn name(&self) -> &str {
        &self.feature.name
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.registry.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, Result<Effect, Error>> {
        Box::pin(async move {
            let registry = ctx.require_at(&self.registry)?;
            for part in &self.feature.parts {
                let generator = part.generator.clone();
                registry.register(ctx, part.scope, part.name.clone(), move |mount| {
                    generator(mount)
                })?;
            }
            Ok(Effect::Done)
        })
    }
}

pub(crate) struct PartRegistryPlugin {
    pub registry: Arc<PartRegistry>,
    pub key: Key<PartRegistry>,
}

impl Plugin for PartRegistryPlugin {
    type Deps = ();
    fn name(&self) -> &str {
        "PartRegistry"
    }
    async fn apply(&self, ctx: &Ctx, (): ()) -> rutis::Result {
        ctx.provide_at(self.key.clone(), self.registry.clone())?;
        Ok(())
    }
}
