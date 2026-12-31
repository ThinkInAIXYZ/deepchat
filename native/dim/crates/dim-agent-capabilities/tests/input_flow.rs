use crate::support;

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use dim_agent_capabilities::{defaults, timeline_tree::TimelineTree};
use dim_agent_runtime::SessionLines;
use dim_agent_runtime::testing::{MinimalHost, branch_events};
use dim_agent_runtime::{
    AgentBuilder, AgentConfig, AgentError, BoxFuture, Feature, MemoryTimelineStore,
    PublishCallback, QueryPage, QueryResult, QuerySpec, Result, Session, SessionConfig,
    StoredBranch, StoredEvent, TimelineKey, TimelineReadScope, TimelineStore, TimelineTrace,
};
use dim_agent_types::{AgentEvent, ContentBlock, EventKind, InputMessageData, InputMode};
use support::Events;
use tokio::sync::oneshot;

fn input(id: &str, text: &str) -> InputMessageData {
    InputMessageData {
        submission_id: Some(id.into()),
        ..InputMessageData::text(text, Some(InputMode::Queue))
    }
}

fn attached(id: &str, name: &str) -> InputMessageData {
    let mut message = input(id, name);
    message
        .user
        .as_mut()
        .unwrap()
        .content
        .push(ContentBlock::Attachment {
            text: format!("display {name}"),
            file_id: name.into(),
            name: name.into(),
            media_type: None,
            bytes: 17,
        });
    message
}

fn text_of(event: &AgentEvent) -> String {
    let EventKind::InputMessage(data) = &event.kind else {
        panic!("not an input: {event:?}");
    };
    match data.user.as_ref().map(|user| user.content.as_slice()) {
        Some([ContentBlock::Text { text }]) => text.clone(),
        other => panic!("unexpected input content: {other:?}"),
    }
}

async fn published_inputs(session: &Session) -> Vec<Arc<AgentEvent>> {
    branch_events(session, "main", ..)
        .await
        .unwrap()
        .into_iter()
        .filter(|event| matches!(event.kind, EventKind::InputMessage(_)))
        .collect()
}

struct Fixture {
    host: MinimalHost,
    session: Session,
}

async fn start(store: Arc<dyn TimelineStore>) -> Fixture {
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store));
    defaults::mock_hosts(&mut builder);
    defaults::install(&mut builder);
    let host = MinimalHost::start(&builder).await.unwrap();
    let session = host
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    Fixture { host, session }
}

fn memory() -> Arc<dyn TimelineStore> {
    Arc::new(MemoryTimelineStore::default())
}

async fn quiet() -> Fixture {
    use dim_agent_capabilities::{
        prompt::guide::PromptGuidePlugin,
        timeline_tree::{TimelineTreePlugin, TreeTimelinePlugin},
    };
    use rutis::host::{DynPlugin, Effect, TypeKey};
    struct QuietLoop(rutis::host::InstanceId);
    impl DynPlugin for QuietLoop {
        fn name(&self) -> &str {
            "QuietLoop"
        }
        fn injects(&self) -> Vec<TypeKey> {
            Vec::new()
        }
        fn apply<'a>(
            &'a self,
            ctx: &'a rutis::Ctx,
        ) -> rutis::host::BoxFuture<'a, rutis::Result<Effect>> {
            Box::pin(async move {
                crate::support::provide_idle_loop_face(ctx, self.0)?;
                Ok(Effect::Done)
            })
        }
    }
    let mut builder = AgentBuilder::new(AgentConfig::default());
    dim_agent_capabilities::register_names(&mut builder);
    builder.require_feature(
        Feature::new("TimelineTree")
            .session("TimelineTree", |names| {
                Ok(Box::new(TimelineTreePlugin::new(names)?))
            })
            .branch("TreeTimeline", |names| {
                Ok(Box::new(TreeTimelinePlugin::new(names)?))
            }),
    );
    builder.require_feature(Feature::new("Prompt").session("PromptGuide", |names| {
        Ok(Box::new(PromptGuidePlugin::new(names)?))
    }));
    builder.require_feature(Feature::new("QuietLoop").branch("QuietLoop", |names| {
        Ok(Box::new(QuietLoop(
            names.instance(dim_agent_runtime::BRANCH_GROUP)?,
        )))
    }));
    builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(memory()));
    let host = MinimalHost::start(&builder).await.unwrap();
    let session = host
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    Fixture { host, session }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_batch_commits_in_order_at_contiguous_sequences() {
    let Fixture { host, session } = start(memory()).await;
    let ids = ["test:one", "test:two", "test:three"];
    let events = session
        .inputs(
            vec![
                input(ids[0], "one"),
                input(ids[1], "two"),
                input(ids[2], "three"),
            ],
            "main",
        )
        .await
        .unwrap();
    assert_eq!(events.len(), 3, "the batch returns one event per input");
    let first = events[0].sequence;
    for (index, event) in events.iter().enumerate() {
        assert_eq!(
            event.sequence,
            first + index as u64,
            "the batch's sequences are contiguous: {events:?}"
        );
        let EventKind::InputMessage(data) = &event.kind else {
            panic!("not an input: {event:?}");
        };
        assert_eq!(
            data.submission_id.as_deref(),
            Some(ids[index]),
            "the batch keeps the given order: {events:?}"
        );
        assert_eq!(text_of(event), ["one", "two", "three"][index]);
    }
    session.batch_end("main", first + 2).await.unwrap();
    for interior in [first, first + 1] {
        assert!(
            matches!(
                session.batch_end("main", interior).await,
                Err(AgentError::InvalidInput(_))
            ),
            "sequence {interior} is inside the batch"
        );
    }
    let history = branch_events(&session, "main", first..=first + 2)
        .await
        .unwrap();
    assert_eq!(
        history
            .iter()
            .map(|event| text_of(event))
            .collect::<Vec<_>>(),
        ["one", "two", "three"],
        "the published history holds the batch in order"
    );
    host.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_subscriber_receives_the_batch_in_order_and_nothing_before_it_commits() {
    let store = Arc::new(GatedStore::default());
    let Fixture { host, session } = start(store.clone()).await;
    let (entered, release) = store.hold_second_input();
    let mut events = Events::follow(
        host.root(),
        &session,
        "main",
        session.sequence("main").unwrap(),
    )
    .await;
    let caller = session.clone();
    let submitting = tokio::spawn(async move {
        caller
            .inputs(
                vec![input("test:one", "one"), input("test:two", "two")],
                "main",
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(10), entered)
        .await
        .expect("the batch reaches the store")
        .expect("the store reports the held publication");
    assert!(
        published_inputs(&session).await.is_empty(),
        "no input is published before the batch's single publication"
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(200), events.next())
            .await
            .is_err(),
        "the subscriber receives nothing before the batch commits"
    );
    release.send(()).unwrap();
    let returned = submitting.await.unwrap().unwrap();
    assert_eq!(returned.len(), 2);
    let mut received = Vec::new();
    while received.len() < 2 {
        let event = tokio::time::timeout(Duration::from_secs(10), events.next())
            .await
            .expect("the subscriber receives the batch")
            .expect("the Session channel stays open");
        if matches!(event.kind, EventKind::InputMessage(_)) {
            received.push(event);
        }
    }
    assert_eq!(
        received
            .iter()
            .map(|event| text_of(event))
            .collect::<Vec<_>>(),
        ["one", "two"],
        "one subscriber receives the inputs in order"
    );
    assert_eq!(
        received
            .iter()
            .map(|event| event.sequence)
            .collect::<Vec<_>>(),
        vec![returned[0].sequence, returned[1].sequence]
    );
    host.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_invalid_second_input_writes_nothing() {
    let Fixture { host, session } = start(memory()).await;
    let _tree = session.session_service::<TimelineTree>().unwrap();
    let before = session.sequence("main").unwrap();
    let invalid = InputMessageData {
        submission_id: Some("test:invalid".into()),
        ..InputMessageData::text("", Some(InputMode::Queue))
    };
    let error = session
        .inputs(vec![input("test:valid", "valid"), invalid], "main")
        .await;
    assert!(
        matches!(error, Err(AgentError::InvalidInput(_))),
        "an invalid input refuses the batch: {error:?}"
    );
    assert_eq!(
        session.sequence("main").unwrap(),
        before,
        "the valid input is not written either"
    );
    assert_eq!(session.lookup("main", "test:valid").await.unwrap(), None);
    assert!(published_inputs(&session).await.is_empty());
    host.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_empty_batch_is_refused() {
    let Fixture { host, session } = start(memory()).await;
    let _tree = session.session_service::<TimelineTree>().unwrap();
    let before = session.sequence("main").unwrap();
    let error = session.inputs(Vec::new(), "main").await;
    assert!(
        matches!(error, Err(AgentError::InvalidInput(_))),
        "an empty batch is invalid: {error:?}"
    );
    assert_eq!(session.sequence("main").unwrap(), before);
    host.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_conditional_input_replay_at_its_head_returns_the_committed_event() {
    let Fixture { host, session } = quiet().await;
    let _tree = session.session_service::<TimelineTree>().unwrap();
    let head = session.sequence("main").unwrap();
    let written = session
        .line_of("main")
        .unwrap()
        .context()
        .input_if_head(attached("test:replay", "one"), head)
        .await
        .unwrap()
        .expect("a standing head commits the input");
    assert_eq!(written.sequence, head + 2);
    session.batch_end("main", written.sequence).await.unwrap();
    let replay = session
        .line_of("main")
        .unwrap()
        .context()
        .input_if_head(attached("test:replay", "changed"), written.sequence)
        .await
        .unwrap()
        .expect("the committed input is returned");
    assert_eq!(replay.id, written.id, "the replay writes nothing");
    assert_eq!(session.sequence("main").unwrap(), written.sequence);
    host.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_duplicate_submission_id_inside_the_batch_is_refused() {
    let Fixture { host, session } = start(memory()).await;
    let before = session.sequence("main").unwrap();
    let error = session
        .inputs(
            vec![input("test:same", "one"), input("test:same", "two")],
            "main",
        )
        .await;
    assert!(
        matches!(error, Err(AgentError::InvalidInput(_))),
        "one id twice is an invalid batch: {error:?}"
    );
    assert_eq!(session.sequence("main").unwrap(), before);
    assert_eq!(session.lookup("main", "test:same").await.unwrap(), None);
    host.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_replay_returns_the_committed_events() {
    let Fixture { host, session } = start(memory()).await;
    let batch = || vec![attached("test:one", "one"), attached("test:two", "two")];
    let first = session.inputs(batch(), "main").await.unwrap();
    session.idle("main").await.unwrap();
    let _tree = session.session_service::<TimelineTree>().unwrap();
    let replay = session.inputs(batch(), "main").await.unwrap();
    assert_eq!(
        replay
            .iter()
            .map(|event| (event.id.clone(), event.sequence))
            .collect::<Vec<_>>(),
        first
            .iter()
            .map(|event| (event.id.clone(), event.sequence))
            .collect::<Vec<_>>(),
        "a replayed batch returns the existing events in order"
    );
    let history = branch_events(&session, "main", ..).await.unwrap();
    let facts: Vec<_> = history
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::Extension(fact) if fact.key() == "attachments/referenced" => {
                Some((event.sequence, fact.data()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(facts.len(), 2);
    for ((sequence, fact), (input, file)) in facts.into_iter().zip(first.iter().zip(["one", "two"]))
    {
        assert_eq!(sequence + 1, input.sequence);
        assert_eq!(
            fact,
            &serde_json::json!({"inputId":input.id, "attachments":[{"blockIndex":1, "fileId":file, "name":file, "bytes":17}]})
        );
    }
    let inputs = published_inputs(&session).await;
    for id in ["test:one", "test:two"] {
        assert_eq!(
            inputs
                .iter()
                .filter(|event| {
                    matches!(&event.kind, EventKind::InputMessage(data)
                        if data.submission_id.as_deref() == Some(id))
                })
                .count(),
            1,
            "the replay writes nothing"
        );
    }
    host.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_partial_replay_fails_and_writes_nothing() {
    let Fixture { host, session } = start(memory()).await;
    let first = session
        .inputs(vec![input("test:one", "one")], "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let before = session.sequence("main").unwrap();
    let error = session
        .inputs(
            vec![input("test:one", "one"), input("test:two", "two")],
            "main",
        )
        .await;
    assert!(
        matches!(error, Err(AgentError::PartialSubmission(ref uncommitted)) if uncommitted.contains("test:two")),
        "a partly committed batch fails with the uncommitted id: {error:?}"
    );
    assert_eq!(
        session.sequence("main").unwrap(),
        before,
        "the partial replay writes nothing"
    );
    assert_eq!(session.lookup("main", "test:two").await.unwrap(), None);
    assert_eq!(
        session
            .lookup("main", "test:one")
            .await
            .unwrap()
            .unwrap()
            .id,
        first[0].id,
        "the committed input is unchanged"
    );
    host.close().await.unwrap();
}

type DeletedGate = (oneshot::Sender<()>, oneshot::Receiver<Result<()>>);

#[derive(Default)]
pub(super) struct GatedStore {
    memory: MemoryTimelineStore,
    armed: AtomicBool,
    inputs: AtomicUsize,
    entered: Mutex<Option<oneshot::Sender<()>>>,
    release: Mutex<Option<oneshot::Receiver<()>>>,
    deleted_gate: Mutex<Option<DeletedGate>>,
    query_gate: Mutex<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
    submission_queries: AtomicUsize,
}

impl GatedStore {
    pub(super) fn hold_submission_query(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered, waiting) = oneshot::channel();
        let (release, held) = oneshot::channel();
        *self.query_gate.lock().unwrap() = Some((entered, held));
        (waiting, release)
    }

    fn hold_second_input(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered, waiting) = oneshot::channel();
        let (release, held) = oneshot::channel();
        *self.entered.lock().unwrap() = Some(entered);
        *self.release.lock().unwrap() = Some(held);
        self.inputs.store(0, Ordering::SeqCst);
        self.armed.store(true, Ordering::SeqCst);
        (waiting, release)
    }

    fn hold_next_deleted(&self) -> (oneshot::Receiver<()>, oneshot::Sender<Result<()>>) {
        let (entered, waiting) = oneshot::channel();
        let (release, held) = oneshot::channel();
        *self.deleted_gate.lock().unwrap() = Some((entered, held));
        (waiting, release)
    }
}

impl TimelineStore for GatedStore {
    fn create_session<'a>(
        &'a self,
        session_id: &'a str,
        config: &'a SessionConfig,
    ) -> BoxFuture<'a, Result<()>> {
        self.memory.create_session(session_id, config)
    }
    fn rollback_session<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, Result<()>> {
        self.memory.rollback_session(session_id)
    }
    fn release_session<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, Result<()>> {
        self.memory.release_session(session_id)
    }
    fn session_config<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<SessionConfig>>> {
        self.memory.session_config(session_id)
    }
    fn branches<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, Result<Vec<StoredBranch>>> {
        self.memory.branches(session_id)
    }
    fn head<'a>(&'a self, key: &'a TimelineKey) -> BoxFuture<'a, Result<u64>> {
        self.memory.head(key)
    }
    fn append(
        &self,
        key: TimelineKey,
        events: Vec<StoredEvent>,
        publish: PublishCallback,
    ) -> Result<()> {
        if self.armed.load(Ordering::SeqCst) {
            let count = events
                .iter()
                .filter(|stored| matches!(stored.event.kind, EventKind::InputMessage(_)))
                .count();
            let total = self.inputs.fetch_add(count, Ordering::SeqCst) + count;
            if total >= 2 {
                let gate = self
                    .entered
                    .lock()
                    .unwrap()
                    .take()
                    .zip(self.release.lock().unwrap().take());
                if let Some((entered, release)) = gate {
                    self.armed.store(false, Ordering::SeqCst);
                    return self.memory.append(
                        key,
                        events,
                        Box::new(move |result| {
                            tokio::spawn(async move {
                                let _ = entered.send(());
                                let _ = release.await;
                                publish(result);
                            });
                        }),
                    );
                }
            }
        }
        if events
            .iter()
            .any(|stored| matches!(stored.event.kind, EventKind::InputDeleted(_)))
            && let Some((entered, release)) = self.deleted_gate.lock().unwrap().take()
        {
            return self.memory.append(
                key,
                events,
                Box::new(move |result| {
                    tokio::spawn(async move {
                        let _ = entered.send(());
                        let outcome = release.await.unwrap_or(result);
                        publish(outcome);
                    });
                }),
            );
        }
        self.memory.append(key, events, publish)
    }
    fn batch_end<'a>(&'a self, key: &'a TimelineKey, sequence: u64) -> BoxFuture<'a, Result<()>> {
        self.memory.batch_end(key, sequence)
    }
    fn query<'a>(
        &'a self,
        scope: &'a TimelineReadScope,
        query: &'a QuerySpec,
        page: Option<&'a QueryPage>,
    ) -> BoxFuture<'a, Result<QueryResult>> {
        let submission = matches!(
            &query.filter,
            Some(dim_agent_runtime::QueryFilter::And { conditions })
                if conditions.iter().any(|condition| matches!(condition,
                    dim_agent_runtime::QueryFilter::Compare {
                        left: dim_agent_runtime::QueryOperand::Field { path }, ..
                    } | dim_agent_runtime::QueryFilter::In {
                        value: dim_agent_runtime::QueryOperand::Field { path }, ..
                    } if path == "data.submission_id"))
        );
        if submission {
            self.submission_queries.fetch_add(1, Ordering::SeqCst);
        }
        let gate = submission
            .then(|| self.query_gate.lock().unwrap().take())
            .flatten();
        Box::pin(async move {
            let result = self.memory.query(scope, query, page).await;
            if let Some((entered, release)) = gate {
                let _ = entered.send(());
                let _ = release.await;
            }
            result
        })
    }
    fn trace<'a>(
        &'a self,
        key: &'a TimelineKey,
        sequence: u64,
    ) -> BoxFuture<'a, Result<Option<TimelineTrace>>> {
        self.memory.trace(key, sequence)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_batches_recheck_submissions_before_the_atomic_commit() {
    for partial in [false, true] {
        let store = Arc::new(GatedStore::default());
        let Fixture { host, session } = start(store.clone()).await;
        let (waiting, release) = store.hold_submission_query();
        let reader = session.clone();
        let delayed = tokio::spawn(async move {
            reader
                .inputs(
                    vec![input("test:one", "one"), input("test:two", "two")],
                    "main",
                )
                .await
        });
        tokio::time::timeout(Duration::from_secs(10), waiting)
            .await
            .unwrap()
            .unwrap();
        let mut batch = vec![input("test:one", "one")];
        if !partial {
            batch.push(input("test:two", "two"));
        }
        let winner = session.inputs(batch, "main").await.unwrap();
        release.send(()).unwrap();
        let result = tokio::time::timeout(Duration::from_secs(10), delayed)
            .await
            .unwrap()
            .unwrap();
        if partial {
            assert!(matches!(result, Err(AgentError::PartialSubmission(_))));
            assert!(
                session.lookup("main", "test:two").await.unwrap().is_none(),
                "a stale read cannot partially append a batch"
            );
        } else {
            assert_eq!(
                result
                    .unwrap()
                    .iter()
                    .map(|event| &event.id)
                    .collect::<Vec<_>>(),
                winner.iter().map(|event| &event.id).collect::<Vec<_>>(),
                "a concurrent replay returns the committed batch"
            );
        }
        assert_eq!(
            published_inputs(&session).await.len(),
            winner.len(),
            "a stale submission read never duplicates an input"
        );
        host.close().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn batch_replay_preserves_caller_order_and_detects_historical_ambiguity() {
    let store = Arc::new(GatedStore::default());
    let Fixture { host, session } = start(store.clone()).await;
    store.submission_queries.store(0, Ordering::SeqCst);
    let committed = session
        .inputs(
            vec![
                input("test:first", "first"),
                input("test:second", "second"),
                input("test:third", "third"),
            ],
            "main",
        )
        .await
        .unwrap();
    assert_eq!(
        store.submission_queries.load(Ordering::SeqCst),
        1,
        "a multi-input batch checks all submission ids in one query"
    );
    let reversed = session
        .inputs(
            vec![
                input("test:third", "third"),
                input("test:first", "first"),
                input("test:second", "second"),
            ],
            "main",
        )
        .await
        .unwrap();
    assert_eq!(
        reversed
            .iter()
            .map(|event| event.sequence)
            .collect::<Vec<_>>(),
        [
            committed[2].sequence,
            committed[0].sequence,
            committed[1].sequence,
        ],
        "a replayed batch returns committed inputs in the caller's order"
    );
    let timeline = session.line_of("main").unwrap().timeline().clone();
    timeline
        .append(EventKind::InputMessage(input("test:dup", "one")).into())
        .unwrap();
    timeline
        .append(EventKind::InputMessage(input("test:dup", "two")).into())
        .unwrap();
    let error = session
        .inputs(
            vec![
                input("test:first", "first"),
                input("test:dup", "one"),
                input("test:new", "new"),
            ],
            "main",
        )
        .await;
    assert!(
        matches!(error, Err(AgentError::AmbiguousSubmission(ref id)) if id == "test:dup"),
        "a duplicate historical submission id fails the batch with ambiguity: {error:?}"
    );
    assert!(
        session.lookup("main", "test:new").await.unwrap().is_none(),
        "an ambiguous batch commits nothing"
    );
    host.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_non_input_writes_do_not_retry_submission_checks_while_input_if_head_moves() {
    let store = Arc::new(GatedStore::default());
    let Fixture { host, session } = start(store.clone()).await;
    let timeline = session.line_of("main").unwrap().timeline().clone();
    let text_delta = |n: u32| {
        EventKind::Text(dim_agent_types::TextData {
            turn_id: "turn-stream".into(),
            request_id: "req-stream".into(),
            delta: format!("chunk-{n}"),
        })
        .into()
    };

    store.submission_queries.store(0, Ordering::SeqCst);
    let (entered, waiting) = oneshot::channel();
    let (release, held) = oneshot::channel();
    *store.query_gate.lock().unwrap() = Some((entered, held));
    let writer = session.clone();
    let single = tokio::spawn(async move {
        writer
            .input(input("test:stream-single", "hello"), "main")
            .await
    });
    tokio::time::timeout(Duration::from_secs(10), waiting)
        .await
        .unwrap()
        .unwrap();
    for n in 0..5 {
        timeline.append(text_delta(n)).unwrap();
    }
    release.send(()).unwrap();
    let event = tokio::time::timeout(Duration::from_secs(10), single)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(text_of(&event), "hello");
    assert_eq!(
        store.submission_queries.load(Ordering::SeqCst),
        1,
        "non-input streaming events must not trigger a submission re-query"
    );

    store.submission_queries.store(0, Ordering::SeqCst);
    let (entered, waiting) = oneshot::channel();
    let (release, held) = oneshot::channel();
    *store.query_gate.lock().unwrap() = Some((entered, held));
    let writer = session.clone();
    let batch = tokio::spawn(async move {
        writer
            .inputs(
                vec![
                    input("test:stream-batch-1", "b1"),
                    input("test:stream-batch-2", "b2"),
                ],
                "main",
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(10), waiting)
        .await
        .unwrap()
        .unwrap();
    for n in 5..10 {
        timeline.append(text_delta(n)).unwrap();
    }
    release.send(()).unwrap();
    let committed = tokio::time::timeout(Duration::from_secs(10), batch)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(committed.len(), 2);
    assert_eq!(
        store.submission_queries.load(Ordering::SeqCst),
        1,
        "non-input streaming events must not retry batch submission checks"
    );

    let head = timeline.committed();
    let (entered, waiting) = oneshot::channel();
    let (release, held) = oneshot::channel();
    *store.query_gate.lock().unwrap() = Some((entered, held));
    let writer = session.clone();
    let conditional = tokio::spawn(async move {
        writer
            .line_of("main")
            .unwrap()
            .context()
            .input_if_head(input("test:stream-moved", "moved"), head)
            .await
    });
    tokio::time::timeout(Duration::from_secs(10), waiting)
        .await
        .unwrap()
        .unwrap();
    timeline.append(text_delta(10)).unwrap();
    release.send(()).unwrap();
    let moved = tokio::time::timeout(Duration::from_secs(10), conditional)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(
        moved.is_none(),
        "input_if_head must still return None when any event moves the head"
    );
    assert!(
        session
            .lookup("main", "test:stream-moved")
            .await
            .unwrap()
            .is_none()
    );
    host.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plain_withdrawal_waits_for_publication_without_missing_its_wakeup() {
    use dim_agent_capabilities::{
        agent_loop::input_queue::{
            InputQueue, InputQueuePlugin, PendingRequest, SubmitChecks, Withdrawal,
        },
        prompt::guide::PromptGuidePlugin,
        timeline_tree::{TimelineTreePlugin, TreeTimelinePlugin},
    };
    use dim_agent_types::InputWithdrawData;
    use rutis::host::{DynPlugin, Effect, TypeKey};

    struct QuietLoop(rutis::host::InstanceId);
    impl DynPlugin for QuietLoop {
        fn name(&self) -> &str {
            "QuietLoop"
        }
        fn injects(&self) -> Vec<TypeKey> {
            Vec::new()
        }
        fn apply<'a>(
            &'a self,
            ctx: &'a rutis::Ctx,
        ) -> rutis::host::BoxFuture<'a, rutis::Result<Effect>> {
            Box::pin(async move {
                crate::support::provide_idle_loop_face(ctx, self.0)?;
                Ok(Effect::Done)
            })
        }
    }

    let store = Arc::new(GatedStore::default());
    let mut builder = AgentBuilder::new(AgentConfig::default());
    dim_agent_capabilities::register_names(&mut builder);
    builder.require_feature(
        Feature::new("TimelineTree")
            .session("TimelineTree", |names| {
                Ok(Box::new(TimelineTreePlugin::new(names)?))
            })
            .branch("TreeTimeline", |names| {
                Ok(Box::new(TreeTimelinePlugin::new(names)?))
            }),
    );
    builder.require_feature(Feature::new("Prompt").session("PromptGuide", |names| {
        Ok(Box::new(PromptGuidePlugin::new(names)?))
    }));
    builder.session_value(Arc::new(SubmitChecks::default()));
    builder.require_feature(Feature::new("InputQueue").branch("InputQueue", |names| {
        Ok(Box::new(InputQueuePlugin::new(names)?))
    }));
    builder.require_feature(Feature::new("QuietLoop").branch("QuietLoop", |names| {
        Ok(Box::new(QuietLoop(
            names.instance(dim_agent_runtime::BRANCH_GROUP)?,
        )))
    }));
    builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()));
    let host = MinimalHost::start(&builder).await.unwrap();
    let session = host
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let queue = session
        .line("main")
        .and_then(|owner| owner.service::<InputQueue>())
        .unwrap();
    let timeline = session.line_of("main").unwrap().timeline().clone();

    session
        .input(input("test:withdraw-start", "hold the queue"), "main")
        .await
        .unwrap();
    let delayed = session
        .input(input("test:withdraw-delayed", "delayed"), "main")
        .await
        .unwrap();
    assert!(
        queue
            .pending(PendingRequest {
                input_id: delayed.id.clone(),
                published_cutoff: Some(delayed.sequence),
            })
            .await
            .unwrap()
            .pending
    );

    let (entered, release) = store.hold_next_deleted();
    let withdrawing = tokio::spawn({
        let queue = queue.clone();
        let input_id = delayed.id.clone();
        async move {
            queue
                .withdraw(InputWithdrawData {
                    input_id,
                    reason: None,
                    steer: None,
                })
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(5), entered)
        .await
        .unwrap()
        .unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert!(
        !withdrawing.is_finished(),
        "plain withdrawal must wait until input/deleted is published"
    );
    release.send(Ok(())).unwrap();
    let outcome = tokio::time::timeout(Duration::from_secs(5), withdrawing)
        .await
        .expect("withdrawal wakes when publication finishes with no later events")
        .unwrap()
        .unwrap();
    let Withdrawal::Deleted { sequence } = outcome.withdrawal else {
        panic!("expected Deleted, got {:?}", outcome.withdrawal);
    };
    assert!(timeline.sequence() >= sequence);

    let mut raced = Vec::new();
    for i in 0..25 {
        raced.push(
            session
                .input(input(&format!("test:withdraw-race-{i}"), "race"), "main")
                .await
                .unwrap(),
        );
    }
    for item in raced {
        let (entered, release) = store.hold_next_deleted();
        tokio::spawn(async move {
            let _ = entered.await;
            let _ = release.send(Ok(()));
        });
        let outcome = tokio::time::timeout(
            Duration::from_secs(5),
            queue.withdraw(InputWithdrawData {
                input_id: item.id.clone(),
                reason: None,
                steer: None,
            }),
        )
        .await
        .expect("racing publication must never lose a withdrawal wakeup")
        .unwrap();
        assert!(matches!(outcome.withdrawal, Withdrawal::Deleted { .. }));
    }

    let failing = session
        .input(input("test:withdraw-fail", "fail"), "main")
        .await
        .unwrap();
    let (entered, release) = store.hold_next_deleted();
    let failed = tokio::spawn({
        let queue = queue.clone();
        let input_id = failing.id.clone();
        async move {
            queue
                .withdraw(InputWithdrawData {
                    input_id,
                    reason: None,
                    steer: None,
                })
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(5), entered)
        .await
        .unwrap()
        .unwrap();
    release
        .send(Err(AgentError::Storage("disk full".into())))
        .unwrap();
    let error = tokio::time::timeout(Duration::from_secs(5), failed)
        .await
        .expect("storage failure wakes a waiting withdrawal")
        .unwrap()
        .unwrap_err();
    assert!(
        matches!(error, AgentError::PublicationUnknown(_)),
        "storage failure reports unknown publication: {error:?}"
    );
    assert!(
        session.close().await.is_err(),
        "closing the Session after a storage fault surfaces that fault"
    );
    assert!(
        host.close().await.is_ok(),
        "a host whose faulted Session already closed shuts down cleanly"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn held_input_update_preserves_order_recovers_after_restart_and_honors_submit_checks() {
    use dim_agent_capabilities::{
        agent_loop::input_queue::{
            CheckCancelled, InputMethodsPlugin, InputQueue, InputQueuePlugin, InputUpdate,
            InputUpdateRequest, PendingRequest, SubmitCheckReply, SubmitCheckRequest, SubmitChecks,
        },
        methods::SessionMethodsPlugin,
        prompt::guide::PromptGuidePlugin,
        timeline_tree::{TimelineTreePlugin, TreeTimelinePlugin},
    };
    use dim_agent_types::{InputBlock, TurnEndData, TurnOutcome, TurnStartData, UserInput};
    use rutis::host::{CtxHost, DynPlugin, Effect, Key, TypeKey};

    struct QuietLoop(rutis::host::InstanceId);
    impl DynPlugin for QuietLoop {
        fn name(&self) -> &str {
            "QuietLoop"
        }
        fn injects(&self) -> Vec<TypeKey> {
            Vec::new()
        }
        fn apply<'a>(
            &'a self,
            ctx: &'a rutis::Ctx,
        ) -> rutis::host::BoxFuture<'a, rutis::Result<Effect>> {
            Box::pin(async move {
                crate::support::provide_idle_loop_face(ctx, self.0)?;
                Ok(Effect::Done)
            })
        }
    }

    struct ToggleCheck {
        block: Arc<AtomicBool>,
        calls: Arc<AtomicUsize>,
    }
    impl ToggleCheck {
        async fn check(
            &self,
            _request: SubmitCheckRequest,
            _cancel: CheckCancelled,
        ) -> std::result::Result<SubmitCheckReply, dim_agent_capabilities::host::HostError>
        {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.block.load(Ordering::SeqCst) {
                Ok(SubmitCheckReply::Block {
                    message: "blocked by policy".into(),
                })
            } else {
                Ok(SubmitCheckReply::Proceed {
                    blocks: vec!["<dim-hooks kind=\"prompt-submit\">checked</dim-hooks>".into()],
                    warnings: vec!["policy warning".into()],
                })
            }
        }
    }

    struct RegisterCheck {
        checks: Key<SubmitChecks>,
        block: Arc<AtomicBool>,
        calls: Arc<AtomicUsize>,
    }
    impl DynPlugin for RegisterCheck {
        fn name(&self) -> &str {
            "RegisterCheck"
        }
        fn injects(&self) -> Vec<TypeKey> {
            vec![self.checks.erase()]
        }
        fn apply<'a>(
            &'a self,
            ctx: &'a rutis::Ctx,
        ) -> rutis::host::BoxFuture<'a, rutis::Result<Effect>> {
            let block = self.block.clone();
            let calls = self.calls.clone();
            Box::pin(async move {
                let checks = ctx.require_at(&self.checks)?;
                let check = Arc::new(ToggleCheck { block, calls });
                checks.register(ctx, "policy".to_owned(), move |request, cancelled| {
                    let check = check.clone();
                    Box::pin(async move { check.check(request, cancelled).await })
                })?;
                Ok(Effect::Done)
            })
        }
    }

    let make_builder = |store: Arc<GatedStore>, block: Arc<AtomicBool>, calls: Arc<AtomicUsize>| {
        let mut builder = AgentBuilder::new(AgentConfig::default());
        dim_agent_capabilities::register_names(&mut builder);
        builder.require_feature(
            Feature::new("TimelineTree")
                .session("TimelineTree", |names| {
                    Ok(Box::new(TimelineTreePlugin::new(names)?))
                })
                .branch("TreeTimeline", |names| {
                    Ok(Box::new(TreeTimelinePlugin::new(names)?))
                }),
        );
        builder.require_feature(Feature::new("Prompt").session("PromptGuide", |names| {
            Ok(Box::new(PromptGuidePlugin::new(names)?))
        }));
        builder.require_feature(
            Feature::new("SessionMethods").session("SessionMethods", SessionMethodsPlugin::part),
        );
        builder.require_feature(
            Feature::new("InputQueue")
                .session("InputMethods", |names| {
                    Ok(Box::new(InputMethodsPlugin::new(names)?))
                })
                .branch("InputQueue", |names| {
                    Ok(Box::new(InputQueuePlugin::new(names)?))
                }),
        );
        builder.require_feature(Feature::new("RegisterCheck").session(
            "RegisterCheck",
            move |names| {
                Ok(Box::new(RegisterCheck {
                    checks: names.key()?,
                    block: block.clone(),
                    calls: calls.clone(),
                }))
            },
        ));
        builder.require_feature(Feature::new("QuietLoop").branch("QuietLoop", |names| {
            Ok(Box::new(QuietLoop(
                names.instance(dim_agent_runtime::BRANCH_GROUP)?,
            )))
        }));
        builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store));
        builder
    };

    let store = Arc::new(GatedStore::default());
    let block = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(AtomicUsize::new(0));
    let host = MinimalHost::start(&make_builder(store.clone(), block.clone(), calls.clone()))
        .await
        .unwrap();
    let session = host
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let session_id = session.id().to_owned();
    let queue = session
        .line("main")
        .and_then(|owner| owner.service::<InputQueue>())
        .unwrap();
    let timeline = session.line_of("main").unwrap().timeline().clone();

    let driving = session
        .input(input("test:upd-driving", "driving"), "main")
        .await
        .unwrap();
    timeline
        .append(
            EventKind::TurnStart(TurnStartData {
                turn_id: "turn-1".into(),
            })
            .into(),
        )
        .unwrap();
    let keep_first = session
        .input(input("test:upd-keep", "keep first"), "main")
        .await
        .unwrap();
    let mut edit_target = input("test:upd-target", "original target");
    edit_target.web_search = Some(true);
    let target = session.input(edit_target, "main").await.unwrap();
    let hidden = session
        .input(
            InputMessageData {
                submission_id: Some("test:upd-hidden".into()),
                user: None,
                blocks: vec![InputBlock::Raw {
                    text: "<dim-automation kind=\"cron\">hidden</dim-automation>".into(),
                    key: None,
                    retire: false,
                }],
                mode: Some(InputMode::Queue),
                ..Default::default()
            },
            "main",
        )
        .await
        .unwrap();
    let mut trailing = attached("test:upd-tail", "tail.txt");
    trailing.web_search = Some(true);
    let tail = session.input(trailing, "main").await.unwrap();
    assert!(
        queue
            .pending(PendingRequest {
                input_id: tail.id.clone(),
                published_cutoff: Some(tail.sequence),
            })
            .await
            .unwrap()
            .pending
    );

    let err = queue
        .update(InputUpdateRequest {
            input_id: hidden.id.clone(),
            user: UserInput {
                content: vec![ContentBlock::Text {
                    text: "mutate hidden".into(),
                }],
            },
            references: Vec::new(),
        })
        .await
        .unwrap_err();
    assert!(matches!(err, AgentError::InvalidInput(_)), "{err:?}");

    block.store(true, Ordering::SeqCst);
    let blocked = queue
        .update(InputUpdateRequest {
            input_id: target.id.clone(),
            user: UserInput {
                content: vec![ContentBlock::Text {
                    text: "blocked edit".into(),
                }],
            },
            references: Vec::new(),
        })
        .await
        .unwrap_err();
    assert!(
        matches!(blocked, AgentError::InputBlocked(_)),
        "{blocked:?}"
    );
    block.store(false, Ordering::SeqCst);

    let outcome = queue
        .update(InputUpdateRequest {
            input_id: target.id.clone(),
            user: UserInput {
                content: vec![ContentBlock::Text {
                    text: "edited target".into(),
                }],
            },
            references: Vec::new(),
        })
        .await
        .unwrap();
    let InputUpdate::Updated {
        input_id: edited_id,
        sequence: edited_seq,
    } = outcome.update
    else {
        panic!("expected Updated, got {:?}", outcome.update);
    };
    assert_ne!(edited_id, target.id);
    assert_eq!(outcome.warnings.len(), 1);
    assert_eq!(outcome.warnings[0].message, "policy warning");
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    let events = branch_events(&session, "main", ..).await.unwrap();
    assert!(
        !events
            .iter()
            .any(|event| matches!(event.kind, EventKind::InputDeleted(ref d) if d.input_id == keep_first.id)),
        "items ahead of the edited input must not be deleted"
    );
    assert!(
        !events.iter().any(
            |event| matches!(event.kind, EventKind::InputDeleted(ref d) if d.input_id == hidden.id)
        ),
        "hidden automation inputs must never be deleted or duplicated by operator edits"
    );
    let hidden_count = events
        .iter()
        .filter(|event| matches!(&event.kind, EventKind::InputMessage(d) if d.user.is_none()))
        .count();
    assert_eq!(hidden_count, 1);

    let edited_event = events
        .iter()
        .find(|event| event.id == edited_id && event.sequence == edited_seq)
        .expect("replacement input exists");
    let EventKind::InputMessage(edited_data) = &edited_event.kind else {
        panic!("expected InputMessage");
    };
    assert_eq!(edited_data.web_search, Some(true));
    assert_eq!(edited_data.submission_id, None);
    let edited_user = edited_data.user.as_ref().unwrap();
    assert_eq!(edited_user.content.len(), 2);
    assert_eq!(
        edited_user.content[0],
        ContentBlock::Text {
            text: "edited target".into()
        }
    );

    let deleted_target_seq = events
        .iter()
        .find(|event| matches!(&event.kind, EventKind::InputDeleted(d) if d.input_id == target.id))
        .expect("old target deleted")
        .sequence;
    assert!(
        edited_seq < deleted_target_seq,
        "replacement InputMessage must commit before InputDeleted in the atomic batch"
    );
    let deleted_tail_seq = events
        .iter()
        .find(|event| matches!(&event.kind, EventKind::InputDeleted(d) if d.input_id == tail.id))
        .expect("old tail deleted")
        .sequence;
    let new_tail = events
        .iter()
        .find(|event| {
            event.sequence > edited_seq
                && event.sequence < deleted_tail_seq
                && matches!(&event.kind, EventKind::InputMessage(_))
        })
        .expect("trailing operator input re-inserted atomically");
    let EventKind::InputMessage(new_tail_data) = &new_tail.kind else {
        unreachable!()
    };
    assert_eq!(new_tail_data.web_search, Some(true));
    assert_eq!(new_tail_data.submission_id, None);
    let preceding = events
        .iter()
        .find(|event| event.sequence + 1 == new_tail.sequence);
    let refs =
        dim_agent_types::ReferencedAttachments::preceding(new_tail, preceding.map(|e| e.as_ref()))
            .unwrap()
            .expect("trailing input must retain attachments/referenced companion");
    assert_eq!(refs.attachments[0].file_id, "tail.txt");

    let driving_outcome = queue
        .update(InputUpdateRequest {
            input_id: driving.id.clone(),
            user: UserInput {
                content: vec![ContentBlock::Text {
                    text: "already active".into(),
                }],
            },
            references: Vec::new(),
        })
        .await
        .unwrap();
    assert_eq!(driving_outcome.update, InputUpdate::NotHeld);
    assert!(driving_outcome.warnings.is_empty());

    timeline
        .append(
            EventKind::TurnEnd(TurnEndData {
                turn_id: "turn-1".into(),
                outcome: TurnOutcome::Completed {
                    reason: "end_turn".into(),
                },
            })
            .into(),
        )
        .unwrap();
    host.close().await.unwrap();

    let restarted = MinimalHost::start(&make_builder(store.clone(), block.clone(), calls.clone()))
        .await
        .unwrap();
    let restored = restarted
        .restore_session(session_id, Default::default())
        .await
        .unwrap();
    let restored_events = branch_events(&restored, "main", ..).await.unwrap();
    assert!(
        restored_events.iter().any(|event| {
            matches!(&event.kind, EventKind::InputApplied(d) if d.input_id == keep_first.id)
        }),
        "first surviving held input releases after TurnEnd / restart"
    );
    assert!(
        !restored_events.iter().any(|event| {
            matches!(&event.kind, EventKind::InputApplied(d) if d.input_id == target.id || d.input_id == tail.id)
        }),
        "deleted originals must never release after restart"
    );

    let restored_queue = restored
        .line("main")
        .and_then(|owner| owner.service::<InputQueue>())
        .unwrap();
    let (entered, release) = store.hold_next_deleted();
    let failing = tokio::spawn({
        let queue = restored_queue.clone();
        let id = edited_id.clone();
        async move {
            queue
                .update(InputUpdateRequest {
                    input_id: id,
                    user: UserInput {
                        content: vec![ContentBlock::Text {
                            text: "storage fail".into(),
                        }],
                    },
                    references: Vec::new(),
                })
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(5), entered)
        .await
        .unwrap()
        .unwrap();
    release
        .send(Err(AgentError::Storage("disk full".into())))
        .unwrap();
    let error = tokio::time::timeout(Duration::from_secs(5), failing)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(
        matches!(error, AgentError::PublicationUnknown(_)),
        "storage failure during update reports unknown publication: {error:?}"
    );
    assert!(restored.close().await.is_err());
    assert!(restarted.close().await.is_ok());
}
