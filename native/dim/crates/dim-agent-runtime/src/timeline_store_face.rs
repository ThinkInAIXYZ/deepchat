use crate::{AgentError, QueryPage, QuerySpec, TimelineKey, TimelineReadScope, TimelineStore};
use crate::{BoxFuture, PublishCallback, SessionConfig, StoredBranch, StoredEvent, TimelineTrace};
use dim_agent_types::RecoverySnapshot;
use rutis::Disposer;
use rutis::{Ctx, Event};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Clone)]
pub struct TimelineStoreBinding(Arc<Binding>);
struct Subscription {
    listener: Disposer,
    cleanup: Disposer,
}
struct Binding {
    backend: Arc<dyn TimelineStore>,
    ctx: OnceLock<Ctx>,
    channel: String,
    subscriptions: Arc<Mutex<HashMap<String, Subscription>>>,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Completion {
    channel: String,
    key: TimelineKey,
    batch_id: String,
    through: u64,
    result: Result<(), CommitFailure>,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct CommitFailure {
    code: String,
    message: String,
}
impl From<AgentError> for CommitFailure {
    fn from(error: AgentError) -> Self {
        Self {
            code: error_code(&error).into(),
            message: error.to_string(),
        }
    }
}
impl Event for Completion {
    const NAME: &'static str = "";
    type Value = ();
    fn name(&self) -> &str {
        &self.channel
    }
}
impl TimelineStoreBinding {
    pub fn new(backend: Arc<dyn TimelineStore>) -> Arc<Self> {
        Arc::new(Self(Arc::new(Binding {
            backend,
            ctx: OnceLock::new(),
            channel: format!("timelineStore/commits/{}", uuid::Uuid::new_v4()),
            subscriptions: Arc::default(),
        })))
    }
    pub fn install(&self, ctx: &Ctx) {
        self.0.ctx.get_or_init(|| ctx.clone());
    }
    fn append_with_id(
        &self,
        key: TimelineKey,
        batch_id: String,
        events: Vec<StoredEvent>,
        publish: PublishCallback,
    ) -> crate::Result<()> {
        let Some(through) = events.last().map(|record| record.event.sequence) else {
            return self.0.backend.append(key, events, publish);
        };
        let owner = self.clone();
        self.0.backend.append(
            key.clone(),
            events,
            Box::new(move |result| {
                struct Emit<'a>(&'a Ctx, Option<Completion>);
                impl Drop for Emit<'_> {
                    fn drop(&mut self) {
                        if let Some(completion) = self.1.take()
                            && let Err(error) = self.0.emit(completion)
                        {
                            tracing::warn!(%error, "failed to emit Timeline storage completion");
                        }
                    }
                }
                let _emit = Emit(
                    owner
                        .0
                        .ctx
                        .get()
                        .expect("Timeline binding is installed before subscription"),
                    Some(Completion {
                        channel: owner.0.channel.clone(),
                        key,
                        batch_id,
                        through,
                        result: result.clone().map_err(CommitFailure::from),
                    }),
                );
                publish(result);
            }),
        )
    }
}

impl TimelineStore for TimelineStoreBinding {
    fn query<'a>(
        &'a self,
        scope: &'a TimelineReadScope,
        query: &'a QuerySpec,
        page: Option<&'a QueryPage>,
    ) -> BoxFuture<'a, crate::Result<crate::QueryResult>> {
        self.0.backend.query(scope, query, page)
    }
    fn create_session<'a>(
        &'a self,
        session_id: &'a str,
        config: &'a SessionConfig,
    ) -> BoxFuture<'a, crate::Result<()>> {
        self.0.backend.create_session(session_id, config)
    }
    fn rollback_session<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, crate::Result<()>> {
        self.0.backend.rollback_session(session_id)
    }
    fn release_session<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, crate::Result<()>> {
        self.0.backend.release_session(session_id)
    }
    fn session_config<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, crate::Result<Option<SessionConfig>>> {
        self.0.backend.session_config(session_id)
    }
    fn branches<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, crate::Result<Vec<StoredBranch>>> {
        self.0.backend.branches(session_id)
    }
    fn head<'a>(&'a self, key: &'a TimelineKey) -> BoxFuture<'a, crate::Result<u64>> {
        self.0.backend.head(key)
    }
    fn append(
        &self,
        key: TimelineKey,
        events: Vec<StoredEvent>,
        publish: PublishCallback,
    ) -> crate::Result<()> {
        if self.0.subscriptions.lock().unwrap().is_empty() {
            return self.0.backend.append(key, events, publish);
        }
        let Some(through) = events.last().map(|record| record.event.sequence) else {
            return self.0.backend.append(key, events, publish);
        };
        let batch_id = json!([key.branch_id, through]).to_string();
        self.append_with_id(key, batch_id, events, publish)
    }
    fn batch_end<'a>(
        &'a self,
        key: &'a TimelineKey,
        sequence: u64,
    ) -> BoxFuture<'a, crate::Result<()>> {
        self.0.backend.batch_end(key, sequence)
    }
    fn batch_end_at<'a>(
        &'a self,
        key: &'a TimelineKey,
        sequence: u64,
    ) -> BoxFuture<'a, crate::Result<u64>> {
        self.0.backend.batch_end_at(key, sequence)
    }
    fn trace<'a>(
        &'a self,
        key: &'a TimelineKey,
        sequence: u64,
    ) -> BoxFuture<'a, crate::Result<Option<TimelineTrace>>> {
        self.0.backend.trace(key, sequence)
    }
    fn save_snapshot<'a>(
        &'a self,
        key: &'a TimelineKey,
        snapshot: RecoverySnapshot,
    ) -> BoxFuture<'a, crate::Result<()>> {
        self.0.backend.save_snapshot(key, snapshot)
    }
    fn latest_snapshot<'a>(
        &'a self,
        key: &'a TimelineKey,
        through: u64,
        interpreter: &'a str,
    ) -> BoxFuture<'a, crate::Result<Option<RecoverySnapshot>>> {
        self.0.backend.latest_snapshot(key, through, interpreter)
    }
    fn set_branch_title<'a>(
        &'a self,
        key: &'a TimelineKey,
        title: &'a str,
    ) -> BoxFuture<'a, crate::Result<()>> {
        self.0.backend.set_branch_title(key, title)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TimelineSessionRequest {
    pub session_id: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TimelineCreateRequest {
    pub session_id: String,
    pub config: SessionConfig,
}
#[derive(serde::Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SaveSnapshot {
    session_id: String,
    branch_id: String,
    snapshot: RecoverySnapshot,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TimelineAppend {
    pub session_id: String,
    pub branch_id: String,
    pub batch_id: String,
    pub events: Vec<StoredEvent>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CloseCommits {
    subscription_id: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Query {
    scope: TimelineReadScope,
    query: QuerySpec,
    page: Option<QueryPage>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TimelinePositionRequest {
    pub session_id: String,
    pub branch_id: String,
    pub sequence: u64,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Snapshot {
    session_id: String,
    branch_id: String,
    through: u64,
    interpreter: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetBranchTitle {
    pub session_id: String,
    pub branch_id: String,
    pub title: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitNotice {
    pub subscription_id: String,
    pub batch_id: String,
    pub branch_id: String,
    pub through: u64,
    pub failure: Option<StoreFault>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StoreFault {
    Invalid(String),
    Closed(String),
    Cancelled(String),
    Storage(String),
}

impl StoreFault {
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(message)
            | Self::Closed(message)
            | Self::Cancelled(message)
            | Self::Storage(message) => message,
        }
    }
}

impl std::fmt::Display for StoreFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}

impl From<CommitFailure> for StoreFault {
    fn from(failure: CommitFailure) -> Self {
        match failure.code.as_str() {
            "invalid" => Self::Invalid(failure.message),
            "closed" => Self::Closed(failure.message),
            "cancelled" => Self::Cancelled(failure.message),
            _ => Self::Storage(failure.message),
        }
    }
}

impl From<rutis_bridge::session::Error> for StoreFault {
    fn from(error: rutis_bridge::session::Error) -> Self {
        Self::Storage(error.to_string())
    }
}

impl From<rutis::Error> for StoreFault {
    fn from(error: rutis::Error) -> Self {
        Self::Storage(error.to_string())
    }
}

impl From<Arc<rutis::host::ErrorKind>> for StoreFault {
    fn from(error: Arc<rutis::host::ErrorKind>) -> Self {
        Self::Storage(error.to_string())
    }
}

impl From<AgentError> for StoreFault {
    fn from(error: AgentError) -> Self {
        let message = error.to_string();
        match error {
            AgentError::InvalidInput(_) => Self::Invalid(message),
            AgentError::Closed(_) => Self::Closed(message),
            AgentError::Cancelled(_) => Self::Cancelled(message),
            _ => Self::Storage(message),
        }
    }
}

pub type CommitListener = Arc<
    dyn Fn(CommitNotice) -> rutis::host::BoxFuture<'static, std::result::Result<(), rutis::Error>>
        + Send
        + Sync,
>;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitSubscription {
    pub subscription_id: String,
}

#[derive(Clone)]
pub struct TimelineStoreFace {
    binding: TimelineStoreBinding,
}

impl TimelineStoreFace {
    pub fn new(binding: TimelineStoreBinding) -> Self {
        Self { binding }
    }

    async fn register_commits(
        &self,
        ctx: &Ctx,
        request: TimelineSessionRequest,
        listener: CommitListener,
        register_cleanup: impl FnOnce(
            rutis::host::BoxFuture<'static, rutis::Result<()>>,
        ) -> rutis::Result<Disposer>,
    ) -> std::result::Result<CommitSubscription, StoreFault> {
        let id = uuid::Uuid::new_v4().to_string();
        let subscription_id = id.clone();
        let channel = self.binding.0.channel.clone();
        let disposer = ctx
            .listen::<Completion>()
            .name(channel)
            .on(move |completion, _| {
                let listener = listener.clone();
                let subscription_id = subscription_id.clone();
                let matches = completion.key.session_id == request.session_id;
                async move {
                    if matches {
                        let notice = CommitNotice {
                            subscription_id,
                            batch_id: completion.batch_id.clone(),
                            branch_id: completion.key.branch_id.clone(),
                            through: completion.through,
                            failure: completion.result.clone().err().map(StoreFault::from),
                        };
                        let _ = listener(notice).await;
                    }
                    Ok(None)
                }
            })
            .map_err(StoreFault::from)?;
        let subscriptions = Arc::downgrade(&self.binding.0.subscriptions);
        let registered = id.clone();
        let registered_effect = {
            let mut map = self.binding.0.subscriptions.lock().unwrap();
            match register_cleanup(Box::pin(async move {
                if let Some(subscriptions) = subscriptions.upgrade() {
                    subscriptions.lock().unwrap().remove(&registered);
                }
                Ok(())
            })) {
                Ok(cleanup) => {
                    map.insert(
                        id.clone(),
                        Subscription {
                            listener: disposer,
                            cleanup,
                        },
                    );
                    Ok(())
                }
                Err(error) => Err((error, disposer)),
            }
        };
        if let Err((error, disposer)) = registered_effect {
            let _ = disposer.dispose().await;
            return Err(StoreFault::from(error));
        }
        Ok(CommitSubscription {
            subscription_id: id,
        })
    }
}

#[rutis::service(name = "timelineStore")]
impl TimelineStoreFace {
    pub fn append(&self, request: TimelineAppend) -> std::result::Result<(), StoreFault> {
        if rutis_bridge::session::caller().is_some() {
            return Err(StoreFault::from(AgentError::InvalidInput(
                "Timeline append must run beside its state owner".into(),
            )));
        }
        if request.events.is_empty() {
            return Err(StoreFault::from(AgentError::InvalidInput(
                "timeline batch must not be empty".into(),
            )));
        }
        self.binding
            .append_with_id(
                TimelineKey {
                    session_id: request.session_id,
                    branch_id: request.branch_id,
                },
                request.batch_id,
                request.events,
                Box::new(|_| {}),
            )
            .map_err(StoreFault::from)
    }

    pub async fn commits(
        &self,
        ctx: &Ctx,
        request: TimelineSessionRequest,
        listener: CommitListener,
    ) -> std::result::Result<CommitSubscription, StoreFault> {
        self.register_commits(ctx, request, listener, |cleanup| ctx.effect(|| cleanup))
            .await
    }

    pub async fn close_commits(
        &self,
        request: CloseCommits,
    ) -> std::result::Result<(), StoreFault> {
        let subscription = self
            .binding
            .0
            .subscriptions
            .lock()
            .unwrap()
            .remove(&request.subscription_id);
        if let Some(subscription) = subscription {
            let listener = subscription.listener.dispose().await;
            let cleanup = subscription.cleanup.dispose().await;
            listener.map_err(StoreFault::from)?;
            cleanup.map_err(StoreFault::from)?;
        }
        Ok(())
    }

    pub async fn create_session(
        &self,
        request: TimelineCreateRequest,
    ) -> std::result::Result<(), StoreFault> {
        self.binding
            .create_session(&request.session_id, &request.config)
            .await
            .map_err(StoreFault::from)
    }

    pub async fn release_session(
        &self,
        request: TimelineSessionRequest,
    ) -> std::result::Result<(), StoreFault> {
        self.binding
            .release_session(&request.session_id)
            .await
            .map_err(StoreFault::from)
    }

    pub async fn rollback_session(
        &self,
        request: TimelineSessionRequest,
    ) -> std::result::Result<(), StoreFault> {
        self.binding
            .rollback_session(&request.session_id)
            .await
            .map_err(StoreFault::from)
    }

    pub async fn save_snapshot(
        &self,
        request: SaveSnapshot,
    ) -> std::result::Result<(), StoreFault> {
        self.binding
            .save_snapshot(
                &TimelineKey {
                    session_id: request.session_id,
                    branch_id: request.branch_id,
                },
                request.snapshot,
            )
            .await
            .map_err(StoreFault::from)
    }

    pub async fn session_config(
        &self,
        request: TimelineSessionRequest,
    ) -> std::result::Result<Option<SessionConfig>, StoreFault> {
        self.binding
            .session_config(&request.session_id)
            .await
            .map_err(StoreFault::from)
    }

    pub async fn branches(
        &self,
        request: TimelineSessionRequest,
    ) -> std::result::Result<Vec<StoredBranch>, StoreFault> {
        self.binding
            .branches(&request.session_id)
            .await
            .map_err(StoreFault::from)
    }

    pub async fn head(&self, request: TimelineKey) -> std::result::Result<u64, StoreFault> {
        self.binding.head(&request).await.map_err(StoreFault::from)
    }

    pub async fn query(
        &self,
        request: Query,
    ) -> std::result::Result<crate::QueryResult, StoreFault> {
        self.binding
            .query(&request.scope, &request.query, request.page.as_ref())
            .await
            .map_err(StoreFault::from)
    }

    pub async fn trace(
        &self,
        request: TimelinePositionRequest,
    ) -> std::result::Result<Option<TimelineTrace>, StoreFault> {
        self.binding
            .trace(
                &TimelineKey {
                    session_id: request.session_id,
                    branch_id: request.branch_id,
                },
                request.sequence,
            )
            .await
            .map_err(StoreFault::from)
    }

    pub async fn batch_end(
        &self,
        request: TimelinePositionRequest,
    ) -> std::result::Result<(), StoreFault> {
        self.binding
            .batch_end(
                &TimelineKey {
                    session_id: request.session_id,
                    branch_id: request.branch_id,
                },
                request.sequence,
            )
            .await
            .map_err(StoreFault::from)
    }

    pub async fn batch_end_at(
        &self,
        request: TimelinePositionRequest,
    ) -> std::result::Result<u64, StoreFault> {
        self.binding
            .batch_end_at(
                &TimelineKey {
                    session_id: request.session_id,
                    branch_id: request.branch_id,
                },
                request.sequence,
            )
            .await
            .map_err(StoreFault::from)
    }

    pub async fn latest_snapshot(
        &self,
        request: Snapshot,
    ) -> std::result::Result<Option<RecoverySnapshot>, StoreFault> {
        self.binding
            .latest_snapshot(
                &TimelineKey {
                    session_id: request.session_id,
                    branch_id: request.branch_id,
                },
                request.through,
                &request.interpreter,
            )
            .await
            .map_err(StoreFault::from)
    }

    pub async fn set_branch_title(
        &self,
        request: SetBranchTitle,
    ) -> std::result::Result<(), StoreFault> {
        self.binding
            .set_branch_title(
                &TimelineKey {
                    session_id: request.session_id,
                    branch_id: request.branch_id,
                },
                &request.title,
            )
            .await
            .map_err(StoreFault::from)
    }
}
fn error_code(error: &AgentError) -> &'static str {
    match error {
        AgentError::InvalidInput(_) => "invalid",
        AgentError::Closed(_) => "closed",
        AgentError::Cancelled(_) => "cancelled",
        _ => "storage",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MemoryTimelineStore;
    use dim_agent_types::{AgentEvent, EventKind, InputMessageData, InputMode};
    use rutis::host::{CtxHost, DynPlugin, Effect, ErrorKind, TypeKey};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::oneshot;

    struct CaptureCtx(Mutex<Option<oneshot::Sender<Ctx>>>);
    impl DynPlugin for CaptureCtx {
        fn name(&self) -> &str {
            "CaptureCtx"
        }
        fn injects(&self) -> Vec<TypeKey> {
            Vec::new()
        }
        fn apply<'a>(&'a self, ctx: &'a Ctx) -> rutis::host::BoxFuture<'a, rutis::Result<Effect>> {
            let tx = self.0.lock().unwrap().take();
            let ctx = ctx.clone();
            Box::pin(async move {
                if let Some(tx) = tx {
                    let _ = tx.send(ctx);
                }
                Ok(Effect::Done)
            })
        }
    }

    fn stored_event(sequence: u64, text: &str) -> StoredEvent {
        StoredEvent {
            event: Arc::new(AgentEvent {
                id: format!("ev-{sequence}"),
                sequence,
                create_at: 1,
                tags: None,
                parent_call_id: None,
                kind: EventKind::InputMessage(InputMessageData::text(text, Some(InputMode::Queue))),
            }),
            trace: None,
            batch_end: sequence,
        }
    }

    #[tokio::test]
    async fn commits_rolls_back_listener_when_cleanup_effect_fails_and_cleans_on_close_or_unload() {
        let root = Ctx::root().unwrap();
        let binding = TimelineStoreBinding::new(Arc::new(MemoryTimelineStore::default()));
        binding.install(&root);
        let face = TimelineStoreFace::new((*binding).clone());
        let session_id = "session-commits-rollback".to_string();
        face.create_session(TimelineCreateRequest {
            session_id: session_id.clone(),
            config: SessionConfig::default(),
        })
        .await
        .unwrap();

        let (tx, rx) = oneshot::channel();
        let row = root.plugin(CaptureCtx(Mutex::new(Some(tx))));
        let row_ctx = rx.await.unwrap();

        let failed_calls = Arc::new(AtomicUsize::new(0));
        let counter = failed_calls.clone();
        let listener: CommitListener = Arc::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(()) })
        });
        let error = face
            .register_commits(
                &row_ctx,
                TimelineSessionRequest {
                    session_id: session_id.clone(),
                },
                listener,
                |_| Err(rutis::Error::from(ErrorKind::InactiveEffect)),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(error, StoreFault::Storage(_)),
            "failed effect registration surfaces as StoreFault: {error:?}"
        );
        assert!(
            binding.0.subscriptions.lock().unwrap().is_empty(),
            "a failed effect registration leaves no subscription entry behind"
        );

        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_first = seen.clone();
        let sub = face
            .commits(
                &row_ctx,
                TimelineSessionRequest {
                    session_id: session_id.clone(),
                },
                Arc::new(move |notice| {
                    seen_first.lock().unwrap().push(notice.batch_id);
                    Box::pin(async { Ok(()) })
                }),
            )
            .await
            .unwrap();
        assert_eq!(binding.0.subscriptions.lock().unwrap().len(), 1);

        face.append(TimelineAppend {
            session_id: session_id.clone(),
            branch_id: "main".into(),
            batch_id: "batch-1".into(),
            events: vec![stored_event(1, "one")],
        })
        .unwrap();
        tokio::task::yield_now().await;
        assert_eq!(
            failed_calls.load(Ordering::SeqCst),
            0,
            "the rolled-back listener must be disposed and receive no completions"
        );
        assert_eq!(*seen.lock().unwrap(), vec!["batch-1".to_string()]);

        face.close_commits(CloseCommits {
            subscription_id: sub.subscription_id,
        })
        .await
        .unwrap();
        assert!(binding.0.subscriptions.lock().unwrap().is_empty());

        let (tx2, rx2) = oneshot::channel();
        let row2 = root.plugin(CaptureCtx(Mutex::new(Some(tx2))));
        let row2_ctx = rx2.await.unwrap();
        let seen_unloaded = Arc::new(AtomicUsize::new(0));
        let counter2 = seen_unloaded.clone();
        face.commits(
            &row2_ctx,
            TimelineSessionRequest {
                session_id: session_id.clone(),
            },
            Arc::new(move |_| {
                counter2.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok(()) })
            }),
        )
        .await
        .unwrap();
        assert_eq!(binding.0.subscriptions.lock().unwrap().len(), 1);

        row2.dispose().await.unwrap();
        assert!(
            binding.0.subscriptions.lock().unwrap().is_empty(),
            "row unload removes the subscription entry"
        );

        face.append(TimelineAppend {
            session_id: session_id.clone(),
            branch_id: "main".into(),
            batch_id: "batch-2".into(),
            events: vec![stored_event(2, "two")],
        })
        .unwrap();
        tokio::task::yield_now().await;
        assert_eq!(seen.lock().unwrap().len(), 1);
        assert_eq!(seen_unloaded.load(Ordering::SeqCst), 0);

        row.dispose().await.unwrap();
        root.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn set_branch_title_face_updates_branch_and_surfaces_faults() {
        let root = Ctx::root().unwrap();
        let binding = TimelineStoreBinding::new(Arc::new(MemoryTimelineStore::default()));
        binding.install(&root);
        let face = TimelineStoreFace::new((*binding).clone());
        let session_id = "session-rename-face".to_string();
        face.create_session(TimelineCreateRequest {
            session_id: session_id.clone(),
            config: SessionConfig::default(),
        })
        .await
        .unwrap();
        face.append(TimelineAppend {
            session_id: session_id.clone(),
            branch_id: "main".into(),
            batch_id: "b1".into(),
            events: vec![StoredEvent {
                event: Arc::new(AgentEvent {
                    id: "ev-1".into(),
                    sequence: 1,
                    create_at: 1,
                    tags: None,
                    parent_call_id: None,
                    kind: EventKind::BranchCreate(dim_agent_types::BranchCreateData {
                        replace: false,
                        at: dim_agent_types::BranchCreateAt::Create {},
                        source: dim_agent_types::BranchSource::User {
                            operation_id: "op-1".into(),
                        },
                        branch: "child".into(),
                        prompt: "work".into(),
                        title: Some("before".into()),
                        creation_key: None,
                    }),
                }),
                trace: None,
                batch_end: 1,
            }],
        })
        .unwrap();

        face.set_branch_title(SetBranchTitle {
            session_id: session_id.clone(),
            branch_id: "child".into(),
            title: "after".into(),
        })
        .await
        .unwrap();
        let branches = face
            .branches(TimelineSessionRequest {
                session_id: session_id.clone(),
            })
            .await
            .unwrap();
        let child = branches.iter().find(|b| b.info.id == "child").unwrap();
        assert_eq!(child.info.title.as_deref(), Some("after"));

        assert!(matches!(
            face.set_branch_title(SetBranchTitle {
                session_id: session_id.clone(),
                branch_id: "main".into(),
                title: "root".into(),
            })
            .await,
            Err(StoreFault::Invalid(_))
        ));
        assert!(matches!(
            face.set_branch_title(SetBranchTitle {
                session_id,
                branch_id: "missing".into(),
                title: "valid".into(),
            })
            .await,
            Err(StoreFault::Storage(_))
        ));
        root.shutdown().await.unwrap();
    }
}
