use crate::*;
use SessionInstanceError::NotReady;
use rutis::Ctx;
use rutis::host::diagnostics::DependencyStatus;
use rutis::host::{CtxHost, FiberState, FiberView, InstanceId, Key, Snapshot};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;
use tokio_util::sync::CancellationToken;

/// ```compile_fail
/// use dim_agent_runtime::{Session, Timeline};
/// fn invalid(session: &Session) {
///     let _ = session.line("main").and_then(|owner| owner.service::<Timeline>());
/// }
/// ```
/// ```compile_fail
/// use dim_agent_runtime::{Session, StateCell};
/// fn invalid(session: &Session) {
///     let _ = session.line("main").and_then(|owner| owner.service::<StateCell<String>>());
/// }
/// ```
/// ```compile_fail
/// use dim_agent_runtime::{Session, TimelineLifecycle};
/// fn invalid(session: &Session) {
///     let _ = session.session_service::<dyn TimelineLifecycle>();
/// }
/// ```
/// ```compile_fail
/// use dim_agent_runtime::{Dispatcher, Session};
/// fn invalid(session: &Session) {
///     let _ = session.line("main").and_then(|owner| owner.service::<Dispatcher>());
/// }
/// ```
/// ```compile_fail
/// use dim_agent_runtime::Branch;
/// ```
pub trait PublicService: Send + Sync + 'static {}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionInstanceDefinition {
    pub group: String,
    pub definition_id: String,
    pub instance_data: serde_json::Value,
}

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionInstance {
    pub instance_id: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum SessionInstanceError {
    #[error("{0}")]
    Create(String),
    #[error("{0}")]
    NotReady(String),
    #[error("{0}")]
    Cleanup(String),
}

pub struct SessionLoader {
    loader: rutis_loader::Loader,
    anchor: Ctx,
    parent_group: Option<&'static str>,
    extension_groups: std::sync::Arc<[String]>,
    instances: std::sync::Mutex<std::collections::HashMap<u64, rutis::host::FiberView>>,
    startup_timeout: Duration,
    closing: CancellationToken,
}
#[rutis::service]
impl SessionLoader {
    pub fn new(
        loader: rutis_loader::Loader,
        anchor: Ctx,
        parent_group: Option<&'static str>,
        extension_groups: std::sync::Arc<[String]>,
        startup_timeout: Duration,
        closing: CancellationToken,
    ) -> Self {
        Self {
            loader,
            anchor,
            parent_group,
            extension_groups,
            instances: Default::default(),
            startup_timeout,
            closing,
        }
    }

    pub async fn create(
        &self,
        definition: SessionInstanceDefinition,
    ) -> std::result::Result<SessionInstance, SessionInstanceError> {
        let group = definition.group.clone();
        if self
            .loader
            .get(&group)
            .is_some_and(|row| row.parent.as_deref() != self.parent_group)
        {
            return Err(SessionInstanceError::Create(format!(
                "instance group {group} is outside the loader scope"
            )));
        }
        let created = self
            .loader
            .create_instance(&self.anchor, &group)
            .with(self.anchor.instance())
            .with(definition)
            .await
            .map_err(|error| SessionInstanceError::Create(error.to_string()))?;
        let instance = SessionInstance {
            instance_id: created.plugin.0,
        };
        let mut undelivered = Undelivered {
            instances: &self.instances,
            instance: Some(instance.instance_id),
        };
        self.instances
            .lock()
            .unwrap()
            .insert(instance.instance_id, created.view.clone());
        if self.extension_groups.contains(&group)
            && let Err(error) =
                deliver(self.startup_timeout, &self.closing, &self.anchor, &created).await
        {
            self.remove(instance).await?;
            return Err(error);
        }
        undelivered.instance = None;
        Ok(instance)
    }

    pub async fn remove(
        &self,
        instance: SessionInstance,
    ) -> std::result::Result<(), SessionInstanceError> {
        let view = self
            .instances
            .lock()
            .unwrap()
            .get(&instance.instance_id)
            .cloned();
        if let Some(view) = view {
            let result = view.shutdown().await;
            self.instances.lock().unwrap().remove(&instance.instance_id);
            result.map_err(|error| SessionInstanceError::Cleanup(error.to_string()))?;
            if let Some(error) = view.state().error {
                return Err(SessionInstanceError::Cleanup(error.to_string()));
            }
        }
        Ok(())
    }
}

async fn deliver(
    startup_timeout: Duration,
    closing: &CancellationToken,
    anchor: &Ctx,
    created: &rutis_loader::edit::Instance,
) -> std::result::Result<(), SessionInstanceError> {
    for (row, state) in &created.report {
        let handled = created.rows.iter().any(|(id, _)| id == row);
        if !matches!(state, rutis_loader::edit::InstanceResult::Active)
            && !(handled && matches!(state, rutis_loader::edit::InstanceResult::Waiting))
        {
            return Err(NotReady(format!("{row}: {state:?}")));
        }
    }
    let session = anchor.cancellation_token();
    tokio::select! {
        biased;
        outcome = settle(created, anchor) => outcome,
        _ = closing.cancelled() => Err(NotReady("session closing".into())),
        _ = session.cancelled() => Err(NotReady("session closing".into())),
        _ = tokio::time::sleep(startup_timeout) => Err(NotReady("startup timeout".into())),
    }
}

async fn settle(
    created: &rutis_loader::edit::Instance,
    anchor: &Ctx,
) -> std::result::Result<(), SessionInstanceError> {
    let mut waiting: Vec<(&str, &FiberView, tokio::sync::watch::Receiver<Snapshot>)> = created
        .rows
        .iter()
        .map(|(row, view)| (row.as_str(), view, view.watch()))
        .collect();
    loop {
        let mut diagnostics = None;
        let mut starting = false;
        for (row, view, states) in &mut waiting {
            let state = states.borrow_and_update().state;
            match state {
                FiberState::Active => continue,
                FiberState::Pending | FiberState::Loading | FiberState::Unloading => {}
                _ => return Err(NotReady(format!("{row}: {state:?}"))),
            }
            starting = true;
            let diagnostics = diagnostics.get_or_insert_with(|| anchor.diagnostics());
            let unmet = diagnostics
                .plugins
                .iter()
                .find(|plugin| plugin.id == view.id)
                .is_some_and(|plugin| {
                    plugin
                        .injects
                        .iter()
                        .any(|dependency| dependency.status != DependencyStatus::Ready)
                });
            if unmet {
                return Err(NotReady(format!("{row}: {state:?}")));
            }
        }
        if !starting {
            return Ok(());
        }
        let changed = futures_util::future::select_all(
            waiting
                .iter_mut()
                .map(|(_, _, states)| Box::pin(states.changed())),
        );
        let (changed, index, _) = changed.await;
        if changed.is_err() {
            return Err(NotReady(format!("{}: disposed", waiting[index].0)));
        }
    }
}

struct Undelivered<'a> {
    instances: &'a Mutex<std::collections::HashMap<u64, FiberView>>,
    instance: Option<u64>,
}
impl Drop for Undelivered<'_> {
    fn drop(&mut self) {
        let id = self.instance.take();
        let view = id.and_then(|id| self.instances.lock().unwrap().remove(&id));
        if let Some(view) = view {
            drop(view.shutdown());
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct SessionScopeId {
    pub instance: InstanceId,
}
impl SessionScopeId {
    pub fn key<T: ?Sized + 'static>(&self) -> Key<T> {
        Key::of().instance(self.instance)
    }
}

pub(crate) static SCOPES: OnceLock<
    Mutex<std::collections::HashMap<rutis::host::InstanceId, Weak<SessionScope>>>,
> = OnceLock::new();

impl SessionScope {
    pub(crate) fn register(scope: &Arc<Self>, instance: rutis::host::InstanceId) {
        SCOPES
            .get_or_init(|| Mutex::new(std::collections::HashMap::new()))
            .lock()
            .expect("session scopes")
            .insert(instance, Arc::downgrade(scope));
    }

    pub fn from_ctx(ctx: &Ctx) -> Option<Arc<Self>> {
        use rutis::host::CtxHost;
        let instance = ctx.instance();
        let mut scopes = SCOPES
            .get_or_init(|| Mutex::new(std::collections::HashMap::new()))
            .lock()
            .expect("session scopes");
        let scope = scopes.get(&instance)?.upgrade();
        if scope.is_none() {
            scopes.remove(&instance);
        }
        scope
    }
}

pub(crate) fn unregister_session_scope(instance: InstanceId) {
    if let Some(scopes) = SCOPES.get() {
        scopes.lock().expect("session scopes").remove(&instance);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct BranchScope {
    pub session: SessionScopeId,
    pub instance: InstanceId,
}
impl BranchScope {
    pub fn key<T: ?Sized + 'static>(&self) -> Key<T> {
        Key::of().instance(self.instance)
    }
}
impl PublicService for SessionConfig {}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;
    use rutis::Plugin;
    use rutis_loader::edit::{Instance, InstanceResult};
    use tokio::sync::Notify;

    const SETTLED: Duration = Duration::from_secs(10);
    const LONG: Duration = Duration::from_secs(3600);

    struct HeldService;

    struct Ready;
    impl Plugin for Ready {
        type Deps = ();
        fn name(&self) -> &str {
            "test.group"
        }
        async fn apply(&self, _: &Ctx, (): Self::Deps) -> rutis::Result {
            Ok(())
        }
    }

    struct Held {
        gate: Arc<Notify>,
        started: Arc<Notify>,
        fail: bool,
        provide: bool,
    }
    impl Plugin for Held {
        type Deps = ();
        fn name(&self) -> &str {
            "test.held"
        }
        async fn apply(&self, ctx: &Ctx, (): Self::Deps) -> rutis::Result {
            if self.provide {
                ctx.provide_at(Key::<HeldService>::of(), Arc::new(HeldService))?;
            }
            self.started.notify_one();
            tokio::select! {
                _ = self.gate.notified() => {
                    if self.fail {
                        Err(rutis::Error::msg("the row failed on purpose"))
                    } else {
                        Ok(())
                    }
                }
                _ = ctx.cancelled() => Ok(()),
            }
        }
    }

    struct Restartable {
        gate: Arc<Notify>,
        started: Arc<Notify>,
        cleanup: Arc<Notify>,
    }
    impl Plugin for Restartable {
        type Deps = ();
        fn name(&self) -> &str {
            "test.restart"
        }
        async fn apply(&self, ctx: &Ctx, (): Self::Deps) -> rutis::Result {
            let cleanup = self.cleanup.clone();
            let _ = ctx.effect(move || async move {
                cleanup.notified().await;
                Ok(())
            })?;
            self.started.notify_one();
            tokio::select! {
                _ = self.gate.notified() => Ok(()),
                _ = ctx.cancelled() => Ok(()),
            }
        }
    }

    struct WithChild {
        gate: Arc<Notify>,
        started: Arc<Notify>,
    }
    impl Plugin for WithChild {
        type Deps = ();
        fn name(&self) -> &str {
            "test.child-group"
        }
        async fn apply(&self, ctx: &Ctx, (): Self::Deps) -> rutis::Result {
            ctx.plugin(Held {
                gate: self.gate.clone(),
                started: self.started.clone(),
                fail: false,
                provide: true,
            });
            Ok(())
        }
    }

    fn instance(group: &FiberView, row: &FiberView) -> Instance {
        Instance {
            plugin: group.id,
            view: group.clone(),
            report: vec![("row".to_owned(), InstanceResult::Waiting)],
            rows: vec![("row".to_owned(), row.clone())],
        }
    }

    async fn held(root: &Ctx) -> (FiberView, Arc<Notify>) {
        let gate = Arc::new(Notify::new());
        let started = Arc::new(Notify::new());
        let row = root.plugin(Held {
            gate: gate.clone(),
            started: started.clone(),
            fail: false,
            provide: true,
        });
        tokio::time::timeout(SETTLED, started.notified())
            .await
            .expect("the held row starts");
        (row, gate)
    }

    fn two_rows(group: &FiberView, a: &FiberView, b: &FiberView) -> Instance {
        Instance {
            plugin: group.id,
            view: group.clone(),
            report: vec![
                ("a".to_owned(), InstanceResult::Waiting),
                ("b".to_owned(), InstanceResult::Waiting),
            ],
            rows: vec![("a".to_owned(), a.clone()), ("b".to_owned(), b.clone())],
        }
    }

    #[tokio::test]
    async fn deliver_stops_when_the_session_closes_or_any_row_fails() {
        let root = Ctx::root().unwrap();
        let group = root.plugin(Ready);
        let (row, gate) = held(&root).await;
        let created = instance(&group, &row);
        let closing = CancellationToken::new();
        let mut delivery = Box::pin(deliver(LONG, &closing, &root, &created));
        assert!(delivery.as_mut().now_or_never().is_none(), "deliver waits");
        closing.cancel();
        let error = tokio::time::timeout(SETTLED, delivery)
            .await
            .expect("the closing session ends the wait")
            .expect_err("the session is closing");
        assert!(
            matches!(&error, SessionInstanceError::NotReady(reason) if reason.contains("session closing")),
            "{error:?}"
        );
        gate.notify_one();
        row.shutdown().await.unwrap();
        let active = root.plugin(Ready);
        wait_active(
            &root,
            std::slice::from_ref(&active),
            SETTLED,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        deliver(LONG, &closing, &root, &instance(&group, &active))
            .await
            .expect("an active group is delivered even while closing");
        let (a, a_gate) = held(&root).await;
        let b_gate = Arc::new(Notify::new());
        let b_started = Arc::new(Notify::new());
        let b = root.plugin(Held {
            gate: b_gate.clone(),
            started: b_started.clone(),
            fail: true,
            provide: false,
        });
        tokio::time::timeout(SETTLED, b_started.notified())
            .await
            .expect("the failing row starts");
        let two = two_rows(&group, &a, &b);
        let closing = CancellationToken::new();
        let mut delivery = Box::pin(deliver(LONG, &closing, &root, &two));
        assert!(delivery.as_mut().now_or_never().is_none(), "deliver waits");
        b_gate.notify_one();
        let error = tokio::time::timeout(SETTLED, delivery)
            .await
            .expect("a failing row ends the wait at once")
            .expect_err("the row fails");
        assert!(
            matches!(&error, SessionInstanceError::NotReady(reason) if reason.contains("b:") && reason.contains("Failed")),
            "{error:?}"
        );
        a_gate.notify_one();
        a.shutdown().await.unwrap();
        let (a, a_gate) = held(&root).await;
        let b = root.plugin(Ready);
        wait_active(
            &root,
            std::slice::from_ref(&b),
            SETTLED,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        let two = two_rows(&group, &a, &b);
        let closing = CancellationToken::new();
        let mut delivery = Box::pin(deliver(LONG, &closing, &root, &two));
        assert!(delivery.as_mut().now_or_never().is_none(), "deliver waits");
        b.shutdown().await.unwrap();
        let error = tokio::time::timeout(SETTLED, delivery)
            .await
            .expect("a stopped row ends the wait at once")
            .expect_err("the row stopped");
        assert!(
            matches!(&error, SessionInstanceError::NotReady(reason) if reason.contains("b:") && (reason.contains("Disposed") || reason.contains("disposed"))),
            "{error:?}"
        );
        a_gate.notify_one();
        a.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn deliver_waits_while_a_row_restarts() {
        let root = Ctx::root().unwrap();
        let group = root.plugin(Ready);
        let (a, a_gate) = held(&root).await;
        let b_gate = Arc::new(Notify::new());
        let b_started = Arc::new(Notify::new());
        let b_cleanup = Arc::new(Notify::new());
        let b = root.plugin(Restartable {
            gate: b_gate.clone(),
            started: b_started.clone(),
            cleanup: b_cleanup.clone(),
        });
        tokio::time::timeout(SETTLED, b_started.notified())
            .await
            .expect("the row starts");
        let two = two_rows(&group, &a, &b);
        let closing = CancellationToken::new();
        let mut delivery = Box::pin(deliver(LONG, &closing, &root, &two));
        assert!(delivery.as_mut().now_or_never().is_none(), "deliver waits");
        let restarting = tokio::spawn({
            let b = b.clone();
            async move { b.restart().await }
        });
        tokio::time::timeout(SETTLED, async {
            while b.state().state != FiberState::Unloading {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the row is unloading");
        if let Some(outcome) = delivery.as_mut().now_or_never() {
            panic!("the delivery ended during a restart: {outcome:?}");
        }
        b_cleanup.notify_one();
        b_gate.notify_one();
        tokio::time::timeout(SETTLED, restarting)
            .await
            .expect("the restart returns")
            .expect("the restart did not panic")
            .expect("the row runs");
        a_gate.notify_one();
        tokio::time::timeout(SETTLED, delivery)
            .await
            .expect("the delivery returns")
            .expect("the group is delivered");
        b_cleanup.notify_one();
    }

    #[tokio::test]
    async fn dropping_an_undelivered_instance_shuts_it_down() {
        let root = Ctx::root().unwrap();
        let gate = Arc::new(Notify::new());
        let started = Arc::new(Notify::new());
        let group = root.plugin(WithChild {
            gate: gate.clone(),
            started: started.clone(),
        });
        tokio::time::timeout(SETTLED, started.notified())
            .await
            .expect("the child starts");
        let key = rutis::host::TypeKey::from(Key::<HeldService>::of());
        let bound = |root: &Ctx| {
            root.diagnostics()
                .bindings
                .iter()
                .any(|binding| binding.key == key)
        };
        assert!(bound(&root), "the child's service is registered");
        let instances = Mutex::new(std::collections::HashMap::from([(1, group.clone())]));
        let guard = Undelivered {
            instances: &instances,
            instance: Some(1),
        };
        drop(guard);
        assert!(
            instances.lock().unwrap().is_empty(),
            "the instance is forgotten"
        );
        tokio::time::timeout(SETTLED, async {
            while group.state().state != FiberState::Disposed || bound(&root) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the dropped instance is shut down");
    }
}
