use dim_agent_runtime::{
    Modules, SessionInstance, SessionInstanceDefinition, SessionInstanceError, SessionLoader,
    wait_active,
};
use futures_util::FutureExt;
use rutis::host::{CtxHost, FiberState, Key};
use rutis::{Ctx, Plugin};
use rutis_loader::{Layer, Loader, LoaderPlugin, Patch};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

const SETTLED: Duration = Duration::from_secs(10);
const LONG: Duration = Duration::from_secs(3600);
const SCENARIOS: usize = 10;

type Created = std::result::Result<SessionInstance, SessionInstanceError>;

struct Gate;
struct Unprovided;
struct HeldService;

struct Support {
    runs: AtomicUsize,
    started: mpsc::UnboundedSender<usize>,
    first: Arc<Notify>,
    second: Arc<Notify>,
}
impl Plugin for Support {
    type Deps = ();
    fn name(&self) -> &str {
        "Support"
    }
    async fn apply(&self, ctx: &Ctx, (): Self::Deps) -> rutis::Result {
        ctx.provide_at(Key::<Gate>::of(), Arc::new(Gate))?;
        let run = self.runs.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.started.send(run);
        let gate = if run == 1 { &self.first } else { &self.second };
        tokio::select! {
            _ = gate.notified() => {}
            _ = ctx.cancelled() => {}
        }
        Ok(())
    }
}

struct HeldRow {
    runs: Arc<AtomicUsize>,
    started: mpsc::UnboundedSender<usize>,
    gate: Arc<Notify>,
    fail: bool,
}
impl Plugin for HeldRow {
    type Deps = Arc<Gate>;
    fn name(&self) -> &str {
        "HeldRow"
    }
    async fn apply(&self, ctx: &Ctx, _: Self::Deps) -> rutis::Result {
        ctx.provide_at(Key::<HeldService>::of(), Arc::new(HeldService))?;
        let run = self.runs.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.started.send(run);
        tokio::select! {
            _ = self.gate.notified() => {
                if self.fail && run > 1 {
                    Err(rutis::Error::msg("the row failed on purpose"))
                } else {
                    Ok(())
                }
            }
            _ = ctx.cancelled() => Ok(()),
        }
    }
}

struct Peer {
    name: &'static str,
    started: mpsc::UnboundedSender<()>,
    gate: Arc<Notify>,
}
impl Plugin for Peer {
    type Deps = ();
    fn name(&self) -> &str {
        self.name
    }
    async fn apply(&self, ctx: &Ctx, (): Self::Deps) -> rutis::Result {
        let _ = self.started.send(());
        tokio::select! {
            _ = self.gate.notified() => {}
            _ = ctx.cancelled() => {}
        }
        Ok(())
    }
}

struct Simply {
    name: &'static str,
    started: mpsc::UnboundedSender<()>,
    gate: Arc<Notify>,
    provide: bool,
    fail: bool,
}
impl Plugin for Simply {
    type Deps = ();
    fn name(&self) -> &str {
        self.name
    }
    async fn apply(&self, ctx: &Ctx, (): Self::Deps) -> rutis::Result {
        if self.provide {
            ctx.provide_at(Key::<HeldService>::of(), Arc::new(HeldService))?;
        }
        let _ = self.started.send(());
        tokio::select! {
            _ = self.gate.notified() => {
                if self.fail {
                    Err(rutis::Error::msg("the peer failed on purpose"))
                } else {
                    Ok(())
                }
            }
            _ = ctx.cancelled() => Ok(()),
        }
    }
}

struct Waits;
impl Plugin for Waits {
    type Deps = Arc<Gate>;
    fn name(&self) -> &str {
        "Waits"
    }
    async fn apply(&self, _: &Ctx, _: Self::Deps) -> rutis::Result {
        unreachable!("a row whose provider is still starting never applies")
    }
}

struct WaitsTwo;
impl Plugin for WaitsTwo {
    type Deps = (Arc<Unprovided>, Arc<Gate>);
    fn name(&self) -> &str {
        "WaitsTwo"
    }
    async fn apply(&self, _: &Ctx, _: Self::Deps) -> rutis::Result {
        unreachable!("a row with an unmet dependency never applies")
    }
}

struct Failed;
impl Plugin for Failed {
    type Deps = ();
    fn name(&self) -> &str {
        "Failed"
    }
    async fn apply(&self, _: &Ctx, (): Self::Deps) -> rutis::Result {
        Err(rutis::Error::msg("the row failed on purpose"))
    }
}

fn group(id: &str, rows: &[&str]) -> Value {
    json!({
        "id": id,
        "group": true,
        "instanced": true,
        "config": rows
            .iter()
            .map(|row| json!({"id": row, "name": row}))
            .collect::<Vec<_>>(),
    })
}

async fn install(root: &Ctx, builtins: Modules, groups: Vec<Value>) -> Loader {
    let plugin = LoaderPlugin::new(builtins, Default::default());
    let loader = plugin.handle();
    let view = root.plugin(plugin);
    wait_active(root, &[view], SETTLED, &CancellationToken::new())
        .await
        .unwrap();
    let layer = Layer::new(
        "test",
        vec![Patch {
            insert: Some(groups),
            ..Default::default()
        }],
    );
    loader.reconcile(vec![layer], None).await.unwrap();
    loader
}

fn session_loader(
    loader: Loader,
    root: &Ctx,
    groups: &[&str],
    startup_timeout: Duration,
) -> Arc<SessionLoader> {
    Arc::new(SessionLoader::new(
        loader,
        root.clone(),
        None,
        groups
            .iter()
            .map(|group| (*group).to_owned())
            .collect::<Vec<_>>()
            .into(),
        startup_timeout,
        CancellationToken::new(),
    ))
}

fn definition(group: &str) -> SessionInstanceDefinition {
    SessionInstanceDefinition {
        group: group.to_owned(),
        definition_id: "instance".to_owned(),
        instance_data: Value::Null,
    }
}

fn state(root: &Ctx, name: &str) -> Option<FiberState> {
    root.diagnostics()
        .plugins
        .iter()
        .find(|plugin| plugin.name == name)
        .map(|plugin| plugin.state)
}

async fn wait_state(root: &Ctx, name: &str, wanted: FiberState) {
    tokio::time::timeout(SETTLED, async {
        while state(root, name) != Some(wanted) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{name} never reached {wanted:?}"));
}

async fn wait_service_gone<T: Send + Sync + 'static>(root: &Ctx, key: &Key<T>) {
    tokio::time::timeout(SETTLED, async {
        while root.get_at(key).is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the row's service is withdrawn");
}

async fn wait_plugin_gone(root: &Ctx, name: &str) {
    tokio::time::timeout(SETTLED, async {
        while root
            .diagnostics()
            .plugins
            .iter()
            .any(|plugin| plugin.name == name && plugin.state != FiberState::Disposed)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the row's fiber is gone");
}

fn spawn_create(session: &Arc<SessionLoader>, group: &str) -> tokio::task::JoinHandle<Created> {
    tokio::spawn({
        let session = session.clone();
        let definition = definition(group);
        async move { session.create(definition).await }
    })
}

async fn abort_on_next_round(session: &Arc<SessionLoader>, row: &mut mpsc::UnboundedReceiver<()>) {
    let mut abandoned = Box::pin(session.create(definition("AbandonRows")));
    let _ = abandoned.as_mut().now_or_never();
    assert_eq!(
        tokio::time::timeout(SETTLED, row.recv()).await,
        Ok(Some(()))
    );
    let _ = abandoned.as_mut().now_or_never();
    drop(abandoned);
}

struct Stage {
    root: Ctx,
    session: Arc<SessionLoader>,
    support: rutis::host::FiberView,
    support_rx: mpsc::UnboundedReceiver<usize>,
    a_rx: mpsc::UnboundedReceiver<usize>,
    b_rx: mpsc::UnboundedReceiver<()>,
    h_rx: mpsc::UnboundedReceiver<()>,
    first: Arc<Notify>,
    second: Arc<Notify>,
    a_gate: Arc<Notify>,
    b_gate: Arc<Notify>,
    group: &'static str,
}

impl Stage {
    async fn new(target: &'static str, fail: bool) -> Self {
        let root = Ctx::root().unwrap();
        let (support_tx, support_rx) = mpsc::unbounded_channel::<usize>();
        let first = Arc::new(Notify::new());
        let second = Arc::new(Notify::new());
        let support = root.plugin(Support {
            runs: AtomicUsize::new(0),
            started: support_tx,
            first: first.clone(),
            second: second.clone(),
        });
        let (a_tx, a_rx) = mpsc::unbounded_channel::<usize>();
        let a_gate = Arc::new(Notify::new());
        let (b_tx, b_rx) = mpsc::unbounded_channel::<()>();
        let b_gate = Arc::new(Notify::new());
        let (h_tx, h_rx) = mpsc::unbounded_channel::<()>();
        let h_gate = Arc::new(Notify::new());
        let runs = Arc::new(AtomicUsize::new(0));
        let mut builtins = Modules::new();
        let a_started = a_tx.clone();
        let a_row_gate = a_gate.clone();
        let runs = runs.clone();
        builtins
            .builtins
            .register_with::<Value, _, _>("HeldRow", move |_, _| {
                Ok(HeldRow {
                    runs: runs.clone(),
                    started: a_started.clone(),
                    gate: a_row_gate.clone(),
                    fail,
                })
            });
        for (module, name) in [("RowB", "RowB"), ("RowH", "RowH")] {
            let started = if module == "RowB" {
                b_tx.clone()
            } else {
                h_tx.clone()
            };
            let gate = if module == "RowB" {
                b_gate.clone()
            } else {
                h_gate.clone()
            };
            builtins
                .builtins
                .register_with::<Value, _, _>(module, move |_, _| {
                    Ok(Peer {
                        name,
                        started: started.clone(),
                        gate: gate.clone(),
                    })
                });
        }
        let loader = install(
            &root,
            builtins,
            vec![
                group(target, &["HeldRow", "RowB"]),
                group("AbandonRows", &["RowH"]),
            ],
        )
        .await;
        let session = session_loader(loader, &root, &[target, "AbandonRows"], LONG);
        Self {
            root,
            session,
            support,
            support_rx,
            a_rx,
            b_rx,
            h_rx,
            first,
            second,
            a_gate,
            b_gate,
            group: target,
        }
    }

    async fn reach_wait(&mut self) -> tokio::task::JoinHandle<Created> {
        let creating = spawn_create(&self.session, self.group);
        assert_eq!(
            tokio::time::timeout(SETTLED, self.support_rx.recv()).await,
            Ok(Some(1))
        );
        self.first.notify_one();
        assert_eq!(
            tokio::time::timeout(SETTLED, self.a_rx.recv()).await,
            Ok(Some(1))
        );
        self.a_gate.notify_one();
        assert_eq!(
            tokio::time::timeout(SETTLED, self.b_rx.recv()).await,
            Ok(Some(()))
        );
        wait_state(&self.root, "HeldRow", FiberState::Active).await;

        let restarting = tokio::spawn({
            let support = self.support.clone();
            async move { support.restart().await }
        });
        assert_eq!(
            tokio::time::timeout(SETTLED, self.support_rx.recv()).await,
            Ok(Some(2))
        );
        self.second.notify_one();
        tokio::time::timeout(SETTLED, restarting)
            .await
            .expect("the provider restarts")
            .expect("the restart did not panic")
            .expect("the provider is running");
        assert_eq!(
            tokio::time::timeout(SETTLED, self.a_rx.recv()).await,
            Ok(Some(2))
        );

        abort_on_next_round(&self.session, &mut self.h_rx).await;
        self.b_gate.notify_one();
        // The loader walks its rows in HashMap order, so the create may be
        // waiting on either row when HeldRow is released; a few turns let it
        // observe RowB before HeldRow is released.
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
        creating
    }
}

#[tokio::test]
async fn a_starting_row_is_waited_for_when_nothing_is_missing() {
    // Each turn gets a new loader; ten turns make the hash order practically
    // certain to hit the order that exposes a snapshot-based refusal.
    for _ in 0..SCENARIOS {
        let mut stage = Stage::new("WaitRows", false).await;
        let creating = stage.reach_wait().await;
        stage.a_gate.notify_one();
        let instance = tokio::time::timeout(SETTLED, creating)
            .await
            .expect("create returns once HeldRow starts")
            .expect("create did not panic")
            .expect("the instance is kept");
        assert_eq!(state(&stage.root, "HeldRow"), Some(FiberState::Active));
        assert_eq!(state(&stage.root, "RowB"), Some(FiberState::Active));
        stage
            .session
            .remove(instance)
            .await
            .expect("the instance is removed");
        wait_plugin_gone(&stage.root, "HeldRow").await;
        wait_plugin_gone(&stage.root, "RowB").await;
        stage.root.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_row_that_fails_while_the_group_is_starting_is_refused() {
    for _ in 0..SCENARIOS {
        let mut stage = Stage::new("FailingRow", true).await;
        let creating = stage.reach_wait().await;
        stage.a_gate.notify_one();
        let error = match tokio::time::timeout(SETTLED, creating)
            .await
            .expect("the failed row ends the wait")
            .expect("create did not panic")
        {
            Ok(instance) => panic!("the row did not fail: {}", instance.instance_id),
            Err(error) => error,
        };
        assert!(
            matches!(&error, SessionInstanceError::NotReady(reason) if reason.contains("Failed"))
                || matches!(&error, SessionInstanceError::Cleanup(reason) if reason.contains("failed on purpose")),
            "{error:?}"
        );
        wait_service_gone(&stage.root, &Key::<HeldService>::of()).await;
        wait_plugin_gone(&stage.root, "HeldRow").await;
        wait_plugin_gone(&stage.root, "RowB").await;
        stage.root.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn a_failed_row_ends_the_wait_and_cleans_up_without_releasing_a() {
    let root = Ctx::root().unwrap();
    let mut builtins = Modules::new();
    let a_gate = Arc::new(Notify::new());
    let b_gate = Arc::new(Notify::new());
    let h_gate = Arc::new(Notify::new());
    let (a_tx, mut a_rx) = mpsc::unbounded_channel::<()>();
    let (b_tx, mut b_rx) = mpsc::unbounded_channel::<()>();
    let (h_tx, mut h_rx) = mpsc::unbounded_channel::<()>();
    for (module, name, started, gate, provide, fail) in [
        ("HeldA", "HeldA", a_tx, a_gate.clone(), true, false),
        ("HeldB", "HeldB", b_tx, b_gate.clone(), false, true),
        ("HeldH", "HeldH", h_tx, h_gate.clone(), false, false),
    ] {
        builtins
            .builtins
            .register_with::<Value, _, _>(module, move |_, _| {
                Ok(Simply {
                    name,
                    started: started.clone(),
                    gate: gate.clone(),
                    provide,
                    fail,
                })
            });
    }
    let loader = install(
        &root,
        builtins,
        vec![
            group("HeldRows", &["HeldA", "HeldB"]),
            group("AbandonRows", &["HeldH"]),
        ],
    )
    .await;
    let session = session_loader(loader, &root, &["HeldRows", "AbandonRows"], LONG);
    let mut creating = Box::pin(session.create(definition("HeldRows")));
    assert!(
        creating.as_mut().now_or_never().is_none(),
        "the create waits"
    );
    assert_eq!(
        tokio::time::timeout(SETTLED, a_rx.recv()).await,
        Ok(Some(()))
    );
    assert_eq!(
        tokio::time::timeout(SETTLED, b_rx.recv()).await,
        Ok(Some(()))
    );
    let id = root
        .diagnostics()
        .plugins
        .iter()
        .find(|plugin| plugin.name == "HeldRows")
        .map(|plugin| plugin.id)
        .expect("the group is mounted");
    let group = root.view(id).expect("the group view");
    tokio::time::timeout(SETTLED, &group)
        .await
        .expect("the group settles")
        .expect("the group is active");
    assert_eq!(state(&root, "HeldA"), Some(FiberState::Loading));
    assert_eq!(state(&root, "HeldB"), Some(FiberState::Loading));
    let key = Key::<HeldService>::of();
    assert!(
        root.diagnostics()
            .bindings
            .iter()
            .any(|binding| binding.key == rutis::host::TypeKey::from(&key)),
        "the held service is registered"
    );
    abort_on_next_round(&session, &mut h_rx).await;
    let _ = creating.as_mut().now_or_never();
    tokio::time::timeout(SETTLED, &group)
        .await
        .expect("the group settles again")
        .expect("the group is still active");
    let _ = creating.as_mut().now_or_never();
    b_gate.notify_one();
    let error = match tokio::time::timeout(SETTLED, creating)
        .await
        .expect("the failed row ends the wait")
    {
        Ok(instance) => panic!("the row did not fail: {}", instance.instance_id),
        Err(error) => error,
    };
    assert!(
        matches!(&error, SessionInstanceError::NotReady(reason) if reason.contains("HeldB"))
            || matches!(&error, SessionInstanceError::Cleanup(reason) if reason.contains("peer failed")),
        "{error:?}"
    );
    assert!(
        !matches!(&error, SessionInstanceError::NotReady(reason) if reason.contains("startup timeout")),
        "{error:?}"
    );
    wait_plugin_gone(&root, "HeldA").await;
    wait_plugin_gone(&root, "HeldB").await;
    wait_service_gone(&root, &key).await;
    root.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_row_whose_provider_is_starting_is_refused_at_once() {
    let root = Ctx::root().unwrap();
    let (support_tx, mut support_rx) = mpsc::unbounded_channel();
    let _support = root.plugin(Support {
        runs: AtomicUsize::new(0),
        started: support_tx,
        first: Arc::new(Notify::new()),
        second: Arc::new(Notify::new()),
    });
    assert_eq!(
        tokio::time::timeout(SETTLED, support_rx.recv()).await,
        Ok(Some(1))
    );
    let mut builtins = Modules::new();
    builtins
        .builtins
        .register_with::<Value, _, _>("Waits", |_, _| Ok(Waits));
    let loader = install(&root, builtins, vec![group("ProviderStarting", &["Waits"])]).await;
    let session = session_loader(loader, &root, &["ProviderStarting"], LONG);
    let error = match tokio::time::timeout(SETTLED, session.create(definition("ProviderStarting")))
        .await
        .expect("a starting provider is refused without waiting")
    {
        Ok(instance) => panic!("the row is not ready: {}", instance.instance_id),
        Err(error) => error,
    };
    assert!(
        matches!(&error, SessionInstanceError::NotReady(_)),
        "{error:?}"
    );
    root.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_row_with_a_missing_and_a_starting_dependency_is_refused_at_once() {
    let root = Ctx::root().unwrap();
    let (support_tx, mut support_rx) = mpsc::unbounded_channel();
    let _support = root.plugin(Support {
        runs: AtomicUsize::new(0),
        started: support_tx,
        first: Arc::new(Notify::new()),
        second: Arc::new(Notify::new()),
    });
    assert_eq!(
        tokio::time::timeout(SETTLED, support_rx.recv()).await,
        Ok(Some(1))
    );
    let mut builtins = Modules::new();
    builtins
        .builtins
        .register_with::<Value, _, _>("WaitsTwo", |_, _| Ok(WaitsTwo));
    let loader = install(&root, builtins, vec![group("TwoDeps", &["WaitsTwo"])]).await;
    let session = session_loader(loader, &root, &["TwoDeps"], LONG);
    let error = match tokio::time::timeout(SETTLED, session.create(definition("TwoDeps")))
        .await
        .expect("an unmet dependency is refused without waiting")
    {
        Ok(instance) => panic!("the row is not ready: {}", instance.instance_id),
        Err(error) => error,
    };
    assert!(
        matches!(&error, SessionInstanceError::NotReady(_)),
        "{error:?}"
    );
    root.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_failed_row_is_refused_at_once() {
    let root = Ctx::root().unwrap();
    let mut builtins = Modules::new();
    builtins
        .builtins
        .register_with::<Value, _, _>("Failed", |_, _| Ok(Failed));
    let loader = install(&root, builtins, vec![group("FailedRow", &["Failed"])]).await;
    let session = session_loader(loader, &root, &["FailedRow"], LONG);
    let error = match tokio::time::timeout(SETTLED, session.create(definition("FailedRow")))
        .await
        .expect("a failed row is refused without waiting")
    {
        Ok(instance) => panic!("the row is not ready: {}", instance.instance_id),
        Err(error) => error,
    };
    assert!(
        matches!(&error, SessionInstanceError::NotReady(reason) if reason.contains("Failed"))
            || matches!(&error, SessionInstanceError::Cleanup(reason) if reason.contains("failed on purpose")),
        "{error:?}"
    );
    root.shutdown().await.unwrap();
}
