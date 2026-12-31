use dim_agent_runtime::testing::timeline_events;
use dim_agent_runtime::{
    AgentError, BoxFuture, MemoryTimelineStore, PublishCallback, Result, SessionConfig,
    StoredBranch, StoredEvent, Timeline, TimelineKey, TimelineQueryScope, TimelineStore,
    TimelineTrace,
};
use dim_agent_types::*;
use rutis::Ctx;
use rutis::host::CtxHost;
use std::sync::{Arc, Mutex};

#[path = "timeline/property_queries.rs"]
mod property_queries;
fn input(text: &str) -> EventDraft {
    EventKind::InputMessage(InputMessageData::text(text, None)).into()
}

#[derive(Default)]
struct Reads {
    memory: MemoryTimelineStore,
    queries: Mutex<Vec<(String, u64, u64)>>,
}
impl TimelineStore for Reads {
    fn query<'a>(
        &'a self,
        scope: &'a dim_agent_runtime::TimelineReadScope,
        query: &'a dim_agent_runtime::QuerySpec,
        page: Option<&'a dim_agent_runtime::QueryPage>,
    ) -> dim_agent_runtime::BoxFuture<'a, dim_agent_runtime::Result<dim_agent_runtime::QueryResult>>
    {
        self.queries.lock().unwrap().extend(
            scope
                .segments
                .iter()
                .map(|segment| (segment.branch_id.clone(), segment.from, segment.through)),
        );
        self.memory.query(scope, query, page)
    }

    fn create_session<'a>(
        &'a self,
        id: &'a str,
        config: &'a SessionConfig,
    ) -> BoxFuture<'a, Result<()>> {
        self.memory.create_session(id, config)
    }
    fn rollback_session<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<()>> {
        self.memory.rollback_session(id)
    }
    fn release_session<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<()>> {
        self.memory.release_session(id)
    }
    fn session_config<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<SessionConfig>>> {
        self.memory.session_config(id)
    }
    fn branches<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Vec<StoredBranch>>> {
        self.memory.branches(id)
    }
    fn head<'a>(&'a self, key: &'a TimelineKey) -> BoxFuture<'a, Result<u64>> {
        self.memory.head(key)
    }
    fn batch_end<'a>(&'a self, key: &'a TimelineKey, sequence: u64) -> BoxFuture<'a, Result<()>> {
        self.memory.batch_end(key, sequence)
    }
    fn append(
        &self,
        key: TimelineKey,
        events: Vec<StoredEvent>,
        publish: PublishCallback,
    ) -> Result<()> {
        self.memory.append(key, events, publish)
    }
    fn trace<'a>(
        &'a self,
        key: &'a TimelineKey,
        sequence: u64,
    ) -> BoxFuture<'a, Result<Option<TimelineTrace>>> {
        self.memory.trace(key, sequence)
    }
    fn save_snapshot<'a>(
        &'a self,
        key: &'a TimelineKey,
        snapshot: RecoverySnapshot,
    ) -> BoxFuture<'a, Result<()>> {
        self.memory.save_snapshot(key, snapshot)
    }
    fn latest_snapshot<'a>(
        &'a self,
        key: &'a TimelineKey,
        through: u64,
        interpreter: &'a str,
    ) -> BoxFuture<'a, Result<Option<RecoverySnapshot>>> {
        self.memory.latest_snapshot(key, through, interpreter)
    }
}

#[tokio::test]
async fn store_pages_read_only_the_requested_complete_batches() {
    let store = Arc::new(Reads::default());
    store
        .create_session("session", &SessionConfig::default())
        .await
        .unwrap();
    let key = TimelineKey {
        session_id: "session".into(),
        branch_id: "main".into(),
    };
    let writer = Timeline::new(Ctx::root().unwrap(), key.clone(), vec![], store.clone());
    writer
        .append_batch(vec![input("one"), input("two"), input("three")])
        .unwrap();
    for n in 4..=1024 {
        writer.append(input(&format!("message {n}"))).unwrap();
    }
    assert_eq!(store.batch_end_at(&key, 1).await.unwrap(), 3);
    assert_eq!(store.batch_end_at(&key, 0).await.unwrap(), 0);
    assert!(store.batch_end(&key, 1).await.is_err());
    store.batch_end(&key, 3).await.unwrap();
    let first_end = store.batch_end_at(&key, 2).await.unwrap();
    assert_eq!(first_end, 3);
    assert_eq!(
        dim_agent_runtime::testing::store_events(store.as_ref(), &key, 1..=first_end)
            .await
            .unwrap()
            .len(),
        3
    );
    let second_end = store.batch_end_at(&key, 5).await.unwrap();
    assert_eq!(second_end, 5);
    assert_eq!(
        dim_agent_runtime::testing::store_events(store.as_ref(), &key, 4..=second_end)
            .await
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        *store.queries.lock().unwrap(),
        [("main".into(), 1, 3), ("main".into(), 4, 5)],
        "reading five events must not copy the thousand-event suffix"
    );
}

#[tokio::test]
async fn producer_preassigned_event_id_is_the_first_delta_part_id() {
    let store = Arc::new(MemoryTimelineStore::default());
    store
        .create_session("session", &SessionConfig::default())
        .await
        .unwrap();
    let ctx = Ctx::root().unwrap();
    let timeline = Timeline::new(
        ctx.clone(),
        TimelineKey {
            session_id: "session".into(),
            branch_id: "main".into(),
        },
        vec![],
        store,
    );
    let _rewrite = dim_agent_runtime::testing::timeline_before(
        &timeline,
        &ctx,
        "rewrite",
        &["input/message"],
        |draft| Ok(EventDraft::new(draft.kind)),
    )
    .unwrap();
    let event = timeline
        .append(input("first part").with_id("part-1"))
        .unwrap();
    assert_eq!(event.id, "part-1");
    let next = timeline.append(input("next part")).unwrap();
    assert_eq!(
        uuid::Uuid::parse_str(&next.id).unwrap().get_version_num(),
        7
    );
    assert_eq!(next.sequence, event.sequence + 1);
}

#[tokio::test]
async fn before_pipeline_is_atomic_and_branch_snapshots_share_only_fixed_prefix() {
    let store = Arc::new(MemoryTimelineStore::default());
    store
        .create_session("session", &SessionConfig::default())
        .await
        .unwrap();
    let ctx = Ctx::root().unwrap();
    let timeline = Timeline::new(
        ctx.clone(),
        TimelineKey {
            session_id: "session".into(),
            branch_id: "main".into(),
        },
        vec![],
        store.clone(),
    );
    let _first = dim_agent_runtime::testing::timeline_before(
        &timeline,
        &ctx,
        "first",
        &["input/message"],
        |mut draft| {
            if let EventKind::InputMessage(data) = &mut draft.kind {
                let ContentBlock::Text { text } =
                    &mut data.user.as_mut().expect("text input").content[0]
                else {
                    panic!("expected text input");
                };
                text.push_str(" changed");
            }
            Ok(draft)
        },
    )
    .unwrap();
    let failing = dim_agent_runtime::testing::timeline_before(
        &timeline,
        &ctx,
        "second",
        &["input/message"],
        |_| Err(AgentError::fault("extension", "failed")),
    )
    .unwrap();
    let main = TimelineKey {
        session_id: "session".into(),
        branch_id: "main".into(),
    };
    let original = timeline.append(input("one")).unwrap();
    assert_eq!(original.kind, input("one").kind);
    assert!(store.trace(&main, 1).await.unwrap().is_none());
    let boundary = timeline_events(&timeline, TimelineQueryScope::Chain, ..=original.sequence)
        .await
        .unwrap();
    assert_eq!(boundary.len(), 1);
    assert_eq!(boundary[0].kind, input("one").kind);
    failing.dispose().await.unwrap();
    let changed = timeline.append(input("two")).unwrap();
    assert_eq!(changed.kind, input("two changed").kind);
    assert_eq!(store.trace(&main, 2).await.unwrap().unwrap().steps.len(), 1);
    let unchanged = dim_agent_runtime::testing::timeline_before(
        &timeline,
        &ctx,
        "identity",
        &["input/message"],
        Ok,
    )
    .unwrap();
    let traced = timeline.append(input("trace")).unwrap();
    let trace = store.trace(&main, traced.sequence).await.unwrap().unwrap();
    let handlers: Vec<_> = trace
        .steps
        .iter()
        .map(|step| step.handler.as_str())
        .collect();
    assert_eq!(handlers, ["identity", "first"]);
    assert!(trace.steps[0].result.is_none());
    unchanged.dispose().await.unwrap();
    timeline
        .append(
            EventKind::BranchCreate(BranchCreateData {
                replace: false,
                creation_key: None,
                at: BranchCreateAt::Sequence { sequence: 1 },
                source: BranchSource::Host {
                    operation_id: "fork".into(),
                },
                branch: "branch".into(),
                prompt: "branch prompt".into(),
                title: None,
            })
            .into(),
        )
        .unwrap();
    let branch = Timeline::new(
        rutis::Ctx::root().unwrap(),
        TimelineKey {
            session_id: "session".into(),
            branch_id: "branch".into(),
        },
        vec![("main".into(), 1)],
        store,
    );
    timeline.append(input("later")).unwrap();
    let local = branch.append(input("branch")).unwrap();
    let snapshot = timeline_events(&branch, TimelineQueryScope::Chain, ..)
        .await
        .unwrap();
    assert_eq!(snapshot.len(), 2);
    assert!(Arc::ptr_eq(&snapshot[0], &original));
    assert_eq!(local.sequence, 1);
}
#[tokio::test]
async fn history_has_no_byte_quota_and_atomic_cuts_stay_fixed() {
    let store = Arc::new(MemoryTimelineStore::default());
    store
        .create_session("session", &SessionConfig::default())
        .await
        .unwrap();
    let ctx = Ctx::root().unwrap();
    let timeline = Timeline::new(
        ctx.clone(),
        TimelineKey {
            session_id: "session".into(),
            branch_id: "main".into(),
        },
        vec![],
        store,
    );
    let large = "x".repeat(2 * 1024 * 1024);
    timeline.append(input(&large)).unwrap();
    let batch = timeline
        .append_batch(vec![input("first"), input("second")])
        .unwrap();
    assert_eq!(timeline.sequence(), 3);
    assert!(matches!(
        timeline.batch_end(batch[0].sequence).await,
        Err(AgentError::InvalidInput(_))
    ));
    assert_eq!(
        timeline_events(&timeline, TimelineQueryScope::Branch, ..)
            .await
            .unwrap()
            .len(),
        3
    );
    assert!(timeline.batch_end(batch[1].sequence).await.is_ok());
    assert_eq!(
        timeline_events(&timeline, TimelineQueryScope::Branch, 2..=3)
            .await
            .unwrap()
            .len(),
        2
    );
    assert!(matches!(
        timeline.bound(4),
        Err(AgentError::InvalidInput(_))
    ));
    dim_agent_runtime::core::close_timeline(&timeline)
        .await
        .unwrap();
    assert!(matches!(
        timeline.append(input("closed")),
        Err(AgentError::Closed(_))
    ));
}
#[tokio::test]
async fn before_can_read_history_and_rejects_nested_append() {
    let store = Arc::new(MemoryTimelineStore::default());
    store
        .create_session("session", &SessionConfig::default())
        .await
        .unwrap();
    let ctx = Ctx::root().unwrap();
    let timeline = Timeline::new(
        ctx.clone(),
        TimelineKey {
            session_id: "session".into(),
            branch_id: "main".into(),
        },
        vec![],
        store.clone(),
    );
    timeline.append(input("existing")).unwrap();
    let reader = timeline.clone();
    let _hook = dim_agent_runtime::testing::timeline_before(
        &timeline,
        &ctx,
        "history-reader",
        &["input/message"],
        move |draft| {
            assert_eq!(reader.sequence(), 1);
            assert!(reader.append(input("recursive")).is_err());
            Ok(draft)
        },
    )
    .unwrap();
    let event = timeline.append(input("second")).unwrap();
    assert_eq!(event.sequence, 2);
    assert_eq!(timeline.sequence(), 2);
}

#[tokio::test]
async fn a_write_at_a_moved_head_commits_nothing() {
    let store = Arc::new(MemoryTimelineStore::default());
    store
        .create_session("session", &SessionConfig::default())
        .await
        .unwrap();
    let timeline = Timeline::new(
        Ctx::root().unwrap(),
        TimelineKey {
            session_id: "session".into(),
            branch_id: "main".into(),
        },
        vec![],
        store.clone(),
    );
    timeline.append(input("existing")).unwrap();
    let moved = timeline.append_at(0, vec![input("rejected")]).unwrap();
    assert!(moved.is_none(), "the head moved past 0");
    assert_eq!((timeline.committed(), timeline.sequence()), (1, 1));
    let written = timeline
        .append_at(1, vec![input("accepted"), input("second")])
        .unwrap()
        .expect("the head is still 1");
    assert_eq!(
        written
            .iter()
            .map(|event| event.sequence)
            .collect::<Vec<_>>(),
        [2, 3]
    );
    assert_eq!(timeline.sequence(), 3);
}

#[tokio::test]
async fn an_allocated_but_unpublished_batch_moves_the_head() {
    let store = Arc::new(ControlledFailureStore::default());
    store
        .create_session("session", &SessionConfig::default())
        .await
        .unwrap();
    let timeline = Timeline::new(
        Ctx::root().unwrap(),
        TimelineKey {
            session_id: "session".into(),
            branch_id: "main".into(),
        },
        vec![],
        store.clone(),
    );
    timeline.append(input("published")).unwrap();
    *store.mode.lock().unwrap() = AppendBehavior::Hold(None);
    timeline.append(input("publishing")).unwrap();
    assert_eq!((timeline.sequence(), timeline.committed()), (1, 2));
    assert!(
        timeline
            .append_at(1, vec![input("judged at 1")])
            .unwrap()
            .is_none(),
        "a write judged at the published head is refused while another batch is publishing"
    );
    let callback = match &mut *store.mode.lock().unwrap() {
        AppendBehavior::Hold(slot) => slot.take().expect("held publish callback"),
        _ => unreachable!(),
    };
    *store.mode.lock().unwrap() = AppendBehavior::Pass;
    callback(Ok(()));
    assert_eq!(timeline.sequence(), 2);
}

#[tokio::test]
async fn panicking_before_keeps_the_original_fact_and_the_branch_usable() {
    let store = Arc::new(MemoryTimelineStore::default());
    store
        .create_session("session", &SessionConfig::default())
        .await
        .unwrap();
    let ctx = Ctx::root().unwrap();
    let timeline = Timeline::new(
        ctx.clone(),
        TimelineKey {
            session_id: "session".into(),
            branch_id: "main".into(),
        },
        vec![],
        store,
    );
    let _hook = dim_agent_runtime::testing::timeline_before(
        &timeline,
        &ctx,
        "panicking-before",
        &["input/message"],
        |_| panic!("injected before panic"),
    )
    .unwrap();
    let original = input("original");
    let first = timeline.append(original.clone()).unwrap();
    assert_eq!(
        serde_json::to_value(&first.kind).unwrap(),
        serde_json::to_value(original.kind).unwrap()
    );
    assert_eq!(first.sequence, 1);
    let next = input("after panic");
    let second = timeline.append(next.clone()).unwrap();
    assert_eq!(second.sequence, 2);
    assert_eq!(
        serde_json::to_value(second.kind.clone()).unwrap(),
        serde_json::to_value(next.kind).unwrap()
    );
    assert_eq!(
        timeline_events(&timeline, TimelineQueryScope::Branch, ..)
            .await
            .unwrap()
            .len(),
        2
    );
    dim_agent_runtime::core::close_timeline(&timeline)
        .await
        .unwrap();
}

#[tokio::test]
async fn unknown_storage_keys_cannot_create_sessions_or_branches() {
    let store = Arc::new(MemoryTimelineStore::default());
    store
        .create_session("session", &SessionConfig::default())
        .await
        .unwrap();
    let main = TimelineKey {
        session_id: "session".into(),
        branch_id: "main".into(),
    };
    let empty_head = store.head(&main).await.unwrap();
    assert_eq!(empty_head, 0);
    let empty_range = 1..=empty_head;
    assert!(
        dim_agent_runtime::testing::store_events(store.as_ref(), &main, empty_range.clone())
            .await
            .unwrap()
            .is_empty()
    );

    let ctx = Ctx::root().unwrap();
    let timeline = Timeline::new(ctx.clone(), main.clone(), vec![], store.clone());
    timeline.append(input("known")).unwrap();
    let record = dim_agent_runtime::testing::store_records(store.as_ref(), &main, 1..=1)
        .await
        .unwrap();
    for key in [
        TimelineKey {
            session_id: "missing".into(),
            branch_id: "main".into(),
        },
        TimelineKey {
            session_id: "session".into(),
            branch_id: "missing".into(),
        },
    ] {
        assert!(matches!(
            store.head(&key).await,
            Err(AgentError::Storage(_))
        ));
        assert!(matches!(
            dim_agent_runtime::testing::store_events(store.as_ref(), &key, 1..=1).await,
            Err(AgentError::Storage(_))
        ));
        assert!(matches!(
            dim_agent_runtime::testing::store_events(store.as_ref(), &key, empty_range.clone())
                .await,
            Err(AgentError::Storage(_))
        ));
        assert!(matches!(
            store.append(key.clone(), record.clone(), Box::new(|_| {})),
            Err(AgentError::Storage(_))
        ));
        assert!(matches!(
            store.head(&key).await,
            Err(AgentError::Storage(_))
        ));
    }
    assert!(store.session_config("missing").await.unwrap().is_none());
    assert_eq!(store.branches("session").await.unwrap().len(), 1);
    assert_eq!(store.head(&main).await.unwrap(), 1);
}

#[tokio::test]
async fn closing_scope_commits_the_original_event_without_before() {
    let store = Arc::new(MemoryTimelineStore::default());
    store
        .create_session("session", &SessionConfig::default())
        .await
        .unwrap();
    let ctx = Ctx::root().unwrap();
    let timeline = Timeline::new(
        ctx.clone(),
        TimelineKey {
            session_id: "session".into(),
            branch_id: "main".into(),
        },
        vec![],
        store.clone(),
    );
    let _hook = dim_agent_runtime::testing::timeline_before(
        &timeline,
        &ctx,
        "change",
        &["input/message"],
        |mut draft| {
            if let EventKind::InputMessage(data) = &mut draft.kind {
                let ContentBlock::Text { text } =
                    &mut data.user.as_mut().expect("text input").content[0]
                else {
                    panic!("expected text input");
                };
                text.push_str(" changed");
            }
            Ok(draft)
        },
    )
    .unwrap();
    let closing = ctx.shutdown();
    let event = timeline.append(input("late")).unwrap();
    assert_eq!(event.kind, input("late").kind);
    assert!(
        store
            .trace(
                &TimelineKey {
                    session_id: "session".into(),
                    branch_id: "main".into(),
                },
                event.sequence,
            )
            .await
            .unwrap()
            .is_none()
    );
    closing.await.unwrap();
}

#[tokio::test]
async fn before_keys_accept_a_domain_wildcard() {
    let store = Arc::new(MemoryTimelineStore::default());
    store
        .create_session("session", &SessionConfig::default())
        .await
        .unwrap();
    let ctx = Ctx::root().unwrap();
    let timeline = Timeline::new(
        ctx.clone(),
        TimelineKey {
            session_id: "session".into(),
            branch_id: "main".into(),
        },
        vec![],
        store,
    );
    assert!(matches!(
        dim_agent_runtime::testing::timeline_before(&timeline, &ctx, "bad", &["input/*/x"], Ok),
        Err(AgentError::InvalidInput(_))
    ));
    let _hook = dim_agent_runtime::testing::timeline_before(
        &timeline,
        &ctx,
        "domain",
        &["input/*"],
        |mut draft| {
            draft.tags = Some(vec!["seen".into()]);
            Ok(draft)
        },
    )
    .unwrap();
    let input = timeline.append(input("tagged")).unwrap();
    assert_eq!(input.tags, Some(vec!["seen".into()]));
    let other = timeline
        .append(
            EventKind::StopInterrupt(StopInterruptData {
                reason: "other domain".into(),
                scope: InterruptScope::Turn,
            })
            .into(),
        )
        .unwrap();
    assert_eq!(other.tags, None);
}

#[tokio::test]
async fn a_snapshot_read_reads_its_anchor_event_alone() {
    let store = Arc::new(Reads::default());
    store
        .memory
        .create_session("session", &SessionConfig::default())
        .await
        .unwrap();
    let key = TimelineKey {
        session_id: "session".into(),
        branch_id: "main".into(),
    };
    let writer = Timeline::new(Ctx::root().unwrap(), key.clone(), vec![], store.clone());
    writer
        .append_batch(
            (1..=50)
                .map(|index| input(&format!("prefix {index}")))
                .collect(),
        )
        .unwrap();
    let anchor = writer.append(input("anchor")).unwrap();
    writer
        .save_snapshot(RecoverySnapshot {
            sequence: anchor.sequence,
            event_id: anchor.id.clone(),
            interpreter: "test/anchor".into(),
            state: "40".into(),
        })
        .await
        .unwrap();
    writer
        .append_batch(
            (1..=1000)
                .map(|index| input(&format!("tail {index}")))
                .collect(),
        )
        .unwrap();
    let reader = Timeline::restore(Ctx::root().unwrap(), key, vec![], store.clone())
        .await
        .unwrap();
    let through = reader.committed();
    assert_eq!(through, 1051);
    store.queries.lock().unwrap().clear();
    let anchored = reader
        .snapshot("main".into(), through, "test/anchor".into())
        .await
        .unwrap();
    assert!(anchored.is_some());
    assert_eq!(
        store.queries.lock().unwrap().first().cloned(),
        Some(("main".into(), 51, 51)),
        "the anchor check reads the anchor event"
    );
}

#[tokio::test]
async fn a_snapshot_anchored_in_the_hot_window_is_used() {
    let store = Arc::new(Reads::default());
    store
        .memory
        .create_session("session", &SessionConfig::default())
        .await
        .unwrap();
    let key = TimelineKey {
        session_id: "session".into(),
        branch_id: "main".into(),
    };
    let writer = Timeline::new(Ctx::root().unwrap(), key.clone(), vec![], store.clone());
    writer
        .append_batch(
            (1..=50)
                .map(|index| input(&format!("prefix {index}")))
                .collect(),
        )
        .unwrap();
    let branch = Timeline::restore(Ctx::root().unwrap(), key, vec![], store.clone())
        .await
        .unwrap();
    let anchor = branch.append(input("anchor")).unwrap();
    branch
        .save_snapshot(RecoverySnapshot {
            sequence: anchor.sequence,
            event_id: anchor.id.clone(),
            interpreter: "test/anchor".into(),
            state: "40".into(),
        })
        .await
        .unwrap();
    branch
        .append_batch(
            (1..=1000)
                .map(|index| input(&format!("tail {index}")))
                .collect(),
        )
        .unwrap();
    let through = branch.committed();
    assert_eq!(through, 1051);
    store.queries.lock().unwrap().clear();
    let anchored = branch
        .snapshot("main".into(), through, "test/anchor".into())
        .await
        .unwrap();
    assert!(anchored.is_some(), "the snapshot is used");
    assert!(
        store
            .queries
            .lock()
            .unwrap()
            .iter()
            .all(|(_, from, _)| *from != anchor.sequence),
        "the anchor comes from the hot window: no query reads it"
    );
}

#[tokio::test]
async fn a_snapshot_anchored_inside_an_atomic_batch_is_still_used() {
    let store = Arc::new(Reads::default());
    store
        .memory
        .create_session("session", &SessionConfig::default())
        .await
        .unwrap();
    let key = TimelineKey {
        session_id: "session".into(),
        branch_id: "main".into(),
    };
    let writer = Timeline::new(Ctx::root().unwrap(), key.clone(), vec![], store.clone());
    writer
        .append_batch(
            (1..=50)
                .map(|index| input(&format!("prefix {index}")))
                .collect(),
        )
        .unwrap();
    let batch = writer
        .append_batch(vec![input("anchor"), input("after")])
        .unwrap();
    writer
        .save_snapshot(RecoverySnapshot {
            sequence: batch[0].sequence,
            event_id: batch[0].id.clone(),
            interpreter: "test/anchor".into(),
            state: "40".into(),
        })
        .await
        .unwrap();
    let reader = Timeline::restore(Ctx::root().unwrap(), key, vec![], store.clone())
        .await
        .unwrap();
    store.queries.lock().unwrap().clear();
    let anchored = reader
        .snapshot("main".into(), 52, "test/anchor".into())
        .await
        .unwrap()
        .expect("a mid-batch anchor still selects its snapshot");
    assert_eq!(anchored.anchor.id, batch[0].id);
    assert_eq!(
        store.queries.lock().unwrap().first().cloned(),
        Some(("main".into(), 51, 51)),
        "the anchor check reads the anchor event alone"
    );
}

#[tokio::test]
async fn a_first_event_anchor_inside_an_atomic_batch_is_read_alone() {
    let store = Arc::new(Reads::default());
    store
        .memory
        .create_session("session", &SessionConfig::default())
        .await
        .unwrap();
    let main = Timeline::new(
        Ctx::root().unwrap(),
        TimelineKey {
            session_id: "session".into(),
            branch_id: "main".into(),
        },
        vec![],
        store.clone(),
    );
    main.append_batch(
        (1..=50)
            .map(|index| input(&format!("prefix {index}")))
            .collect(),
    )
    .unwrap();
    main.append(branch_create("child", 50)).unwrap();
    let child_key = TimelineKey {
        session_id: "session".into(),
        branch_id: "child".into(),
    };
    let child = Timeline::new(
        Ctx::root().unwrap(),
        child_key.clone(),
        vec![("main".into(), 50)],
        store.clone(),
    );
    let batch = child
        .append_batch(vec![input("anchor"), input("after")])
        .unwrap();
    child
        .save_snapshot(RecoverySnapshot {
            sequence: batch[0].sequence,
            event_id: batch[0].id.clone(),
            interpreter: "test/anchor".into(),
            state: "1".into(),
        })
        .await
        .unwrap();
    child
        .append_batch(
            (1..=1000)
                .map(|index| input(&format!("tail {index}")))
                .collect(),
        )
        .unwrap();
    let reader = Timeline::restore(
        Ctx::root().unwrap(),
        child_key,
        vec![("main".into(), 50)],
        store.clone(),
    )
    .await
    .unwrap();
    let through = reader.committed();
    assert_eq!((batch[0].sequence, through), (1, 1002));
    store.queries.lock().unwrap().clear();
    let anchored = reader
        .snapshot("child".into(), through, "test/anchor".into())
        .await
        .unwrap()
        .expect("a first-event anchor still selects its snapshot");
    assert_eq!(anchored.anchor.id, batch[0].id);
    assert_eq!(
        store.queries.lock().unwrap().first().cloned(),
        Some(("child".into(), 1, 1)),
        "the anchor check reads the anchor event alone"
    );
}

fn branch_create(branch: &str, at: u64) -> EventDraft {
    EventKind::BranchCreate(BranchCreateData {
        replace: false,
        creation_key: None,
        at: BranchCreateAt::Sequence { sequence: at },
        source: BranchSource::Host {
            operation_id: "test".into(),
        },
        branch: branch.into(),
        prompt: "continue".into(),
        title: None,
    })
    .into()
}

async fn chain_created_at(main_head: u64, cut: u64, child_facts: u64) -> (Timeline, Timeline) {
    let store = Arc::new(MemoryTimelineStore::default());
    store
        .create_session("session", &SessionConfig::default())
        .await
        .unwrap();
    let ctx = Ctx::root().unwrap();
    let main = Timeline::new(
        ctx.clone(),
        TimelineKey {
            session_id: "session".into(),
            branch_id: "main".into(),
        },
        vec![],
        store.clone(),
    );
    for sequence in 1..=main_head {
        let id = format!("main-{sequence}");
        if sequence == cut {
            main.append(branch_create("child", sequence).with_id(id))
                .unwrap();
        } else {
            main.append(input(&id).with_id(id)).unwrap();
        }
    }
    let child = Timeline::new(
        ctx,
        TimelineKey {
            session_id: "session".into(),
            branch_id: "child".into(),
        },
        vec![("main".into(), cut)],
        store,
    );
    for sequence in 1..=child_facts {
        let id = format!("child-{sequence}");
        child.append(input(&id).with_id(id)).unwrap();
    }
    (main, child)
}

async fn chain_with_a_tall_ancestor(main_head: u64, child_facts: u64) -> (Timeline, Timeline) {
    chain_created_at(main_head, main_head, child_facts).await
}

async fn batched_timeline() -> Timeline {
    let store = Arc::new(MemoryTimelineStore::default());
    store
        .create_session("session", &SessionConfig::default())
        .await
        .unwrap();
    let timeline = Timeline::new(
        Ctx::root().unwrap(),
        TimelineKey {
            session_id: "session".into(),
            branch_id: "main".into(),
        },
        vec![],
        store,
    );
    for id in ["main-1", "main-2"] {
        timeline.append(input(id).with_id(id)).unwrap();
    }
    timeline
        .append_batch(vec![
            input("a").with_id("main-3"),
            input("b").with_id("main-4"),
            input("c").with_id("main-5"),
        ])
        .unwrap();
    for id in ["main-6", "main-7"] {
        timeline.append(input(id).with_id(id)).unwrap();
    }
    timeline
}

#[derive(Default)]
struct FailedAppend {
    memory: MemoryTimelineStore,
    held: Mutex<Option<PublishCallback>>,
}
impl TimelineStore for FailedAppend {
    fn query<'a>(
        &'a self,
        scope: &'a dim_agent_runtime::TimelineReadScope,
        query: &'a dim_agent_runtime::QuerySpec,
        page: Option<&'a dim_agent_runtime::QueryPage>,
    ) -> dim_agent_runtime::BoxFuture<'a, dim_agent_runtime::Result<dim_agent_runtime::QueryResult>>
    {
        self.memory.query(scope, query, page)
    }
    fn create_session<'a>(
        &'a self,
        id: &'a str,
        config: &'a SessionConfig,
    ) -> BoxFuture<'a, Result<()>> {
        self.memory.create_session(id, config)
    }
    fn rollback_session<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<()>> {
        self.memory.rollback_session(id)
    }
    fn release_session<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<()>> {
        self.memory.release_session(id)
    }
    fn session_config<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<SessionConfig>>> {
        self.memory.session_config(id)
    }
    fn branches<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Vec<StoredBranch>>> {
        self.memory.branches(id)
    }
    fn head<'a>(&'a self, key: &'a TimelineKey) -> BoxFuture<'a, Result<u64>> {
        self.memory.head(key)
    }
    fn batch_end<'a>(&'a self, key: &'a TimelineKey, sequence: u64) -> BoxFuture<'a, Result<()>> {
        self.memory.batch_end(key, sequence)
    }
    fn append(
        &self,
        key: TimelineKey,
        events: Vec<StoredEvent>,
        publish: PublishCallback,
    ) -> Result<()> {
        let mut held = self.held.lock().unwrap();
        if held.is_none() {
            *held = Some(publish);
            return Ok(());
        }
        drop(held);
        self.memory.append(key, events, publish)
    }
    fn trace<'a>(
        &'a self,
        key: &'a TimelineKey,
        sequence: u64,
    ) -> BoxFuture<'a, Result<Option<TimelineTrace>>> {
        self.memory.trace(key, sequence)
    }
    fn save_snapshot<'a>(
        &'a self,
        key: &'a TimelineKey,
        snapshot: RecoverySnapshot,
    ) -> BoxFuture<'a, Result<()>> {
        self.memory.save_snapshot(key, snapshot)
    }
    fn latest_snapshot<'a>(
        &'a self,
        key: &'a TimelineKey,
        through: u64,
        interpreter: &'a str,
    ) -> BoxFuture<'a, Result<Option<RecoverySnapshot>>> {
        self.memory.latest_snapshot(key, through, interpreter)
    }
}

#[tokio::test]
async fn a_failed_append_cannot_shift_the_stored_sequence_of_the_next_batch() {
    let store = Arc::new(FailedAppend::default());
    store
        .create_session("session", &SessionConfig::default())
        .await
        .unwrap();
    let key = TimelineKey {
        session_id: "session".into(),
        branch_id: "main".into(),
    };
    let timeline = Timeline::new(Ctx::root().unwrap(), key.clone(), vec![], store.clone());
    timeline
        .append(input("failed"))
        .expect("the store accepted the batch");
    let later = timeline.append(input("later"));
    let head = store.head(&key).await.unwrap();
    if head > 0 {
        let error = dim_agent_runtime::testing::store_events(store.as_ref(), &key, 1..=head)
            .await
            .unwrap_err();
        panic!(
            "the rejected sequence moved to a lower position: reading 1..={head} failed with {error}"
        );
    }
    assert!(
        matches!(&later, Err(AgentError::Storage(message)) if message == "Timeline sequence is not contiguous"),
        "{later:?}"
    );
    let held = store.held.lock().unwrap().take().expect("the held batch");
    held(Err(AgentError::Storage("injected append failure".into())));
    assert!(
        timeline.failure().is_some(),
        "the failed batch faults the timeline"
    );
    assert_eq!(timeline.sequence(), 0);
    assert_eq!(timeline.committed(), 0);
}

#[derive(Default)]
struct ControlledFailureStore {
    memory: MemoryTimelineStore,
    mode: Mutex<AppendBehavior>,
}

#[derive(Default)]
enum AppendBehavior {
    #[default]
    Pass,
    Hold(Option<PublishCallback>),
    Reject(&'static str),
}

impl TimelineStore for ControlledFailureStore {
    fn query<'a>(
        &'a self,
        scope: &'a dim_agent_runtime::TimelineReadScope,
        query: &'a dim_agent_runtime::QuerySpec,
        page: Option<&'a dim_agent_runtime::QueryPage>,
    ) -> BoxFuture<'a, Result<dim_agent_runtime::QueryResult>> {
        self.memory.query(scope, query, page)
    }
    fn create_session<'a>(
        &'a self,
        id: &'a str,
        config: &'a SessionConfig,
    ) -> BoxFuture<'a, Result<()>> {
        self.memory.create_session(id, config)
    }
    fn rollback_session<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<()>> {
        self.memory.rollback_session(id)
    }
    fn release_session<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<()>> {
        self.memory.release_session(id)
    }
    fn session_config<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<SessionConfig>>> {
        self.memory.session_config(id)
    }
    fn branches<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Vec<StoredBranch>>> {
        self.memory.branches(id)
    }
    fn head<'a>(&'a self, key: &'a TimelineKey) -> BoxFuture<'a, Result<u64>> {
        self.memory.head(key)
    }
    fn batch_end<'a>(&'a self, key: &'a TimelineKey, sequence: u64) -> BoxFuture<'a, Result<()>> {
        self.memory.batch_end(key, sequence)
    }
    fn append(
        &self,
        key: TimelineKey,
        events: Vec<StoredEvent>,
        publish: PublishCallback,
    ) -> Result<()> {
        let mut mode = self.mode.lock().unwrap();
        match &mut *mode {
            AppendBehavior::Pass => {
                drop(mode);
                self.memory.append(key, events, publish)
            }
            AppendBehavior::Hold(slot) => {
                *slot = Some(publish);
                Ok(())
            }
            AppendBehavior::Reject(message) => Err(AgentError::Storage((*message).into())),
        }
    }
    fn trace<'a>(
        &'a self,
        key: &'a TimelineKey,
        sequence: u64,
    ) -> BoxFuture<'a, Result<Option<TimelineTrace>>> {
        self.memory.trace(key, sequence)
    }
    fn save_snapshot<'a>(
        &'a self,
        key: &'a TimelineKey,
        snapshot: RecoverySnapshot,
    ) -> BoxFuture<'a, Result<()>> {
        self.memory.save_snapshot(key, snapshot)
    }
    fn latest_snapshot<'a>(
        &'a self,
        key: &'a TimelineKey,
        through: u64,
        interpreter: &'a str,
    ) -> BoxFuture<'a, Result<Option<RecoverySnapshot>>> {
        self.memory.latest_snapshot(key, through, interpreter)
    }
}

#[tokio::test]
async fn failed_publish_rolls_back_tail_and_fails_publishing_queries_while_published_reads_succeed()
{
    let all_events =
        |include_publishing: bool, through: Option<u64>| dim_agent_runtime::TimelineQuery {
            scope: TimelineQueryScope::Branch,
            from: None,
            through,
            include_publishing,
            query: dim_agent_runtime::QuerySpec {
                filter: None,
                select: dim_agent_runtime::QuerySelect::Events,
                group_by: vec![],
                pick: None,
                order_by: vec![],
            },
            page: Some(dim_agent_runtime::QueryPage {
                limit: std::num::NonZeroU64::new(10).unwrap(),
                after: None,
            }),
        };

    let store = Arc::new(ControlledFailureStore::default());
    store
        .create_session("async-fail", &SessionConfig::default())
        .await
        .unwrap();
    let key = TimelineKey {
        session_id: "async-fail".into(),
        branch_id: "main".into(),
    };
    let timeline = Timeline::new(Ctx::root().unwrap(), key.clone(), vec![], store.clone());
    timeline.append(input("durable")).unwrap();
    assert_eq!(timeline.sequence(), 1);
    *store.mode.lock().unwrap() = AppendBehavior::Hold(None);
    let pending = timeline.append(input("pending")).unwrap();
    assert_eq!(pending.sequence, 2);
    assert_eq!(timeline.committed(), 2);
    assert_eq!(timeline.sequence(), 1);

    let callback = match &mut *store.mode.lock().unwrap() {
        AppendBehavior::Hold(slot) => slot.take().expect("held publish callback"),
        _ => unreachable!(),
    };
    callback(Err(AgentError::Storage("disk full".into())));

    assert_eq!(timeline.sequence(), 1);
    assert_eq!(timeline.committed(), 1);
    assert!(matches!(
        timeline.bound(2),
        Err(AgentError::Storage(message)) if message == "disk full"
    ));
    assert!(matches!(
        timeline.query(all_events(true, None)).await,
        Err(AgentError::Storage(message)) if message == "disk full"
    ));
    assert!(matches!(
        timeline.query(all_events(false, Some(2))).await,
        Err(AgentError::Storage(message)) if message == "disk full"
    ));
    let published = timeline.query(all_events(false, None)).await.unwrap();
    assert_eq!(published.through, 1);
    let dim_agent_runtime::QueryOutput::Events { events } = published.result else {
        panic!("expected events");
    };
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event.sequence, 1);

    let sync_store = Arc::new(ControlledFailureStore::default());
    sync_store
        .create_session("sync-fail", &SessionConfig::default())
        .await
        .unwrap();
    let sync_key = TimelineKey {
        session_id: "sync-fail".into(),
        branch_id: "main".into(),
    };
    let sync_timeline = Timeline::new(
        Ctx::root().unwrap(),
        sync_key.clone(),
        vec![],
        sync_store.clone(),
    );
    sync_timeline.append(input("durable")).unwrap();
    *sync_store.mode.lock().unwrap() = AppendBehavior::Reject("sync reject");
    assert!(matches!(
        sync_timeline.append(input("rejected")),
        Err(AgentError::Storage(message)) if message == "sync reject"
    ));
    assert_eq!(sync_timeline.sequence(), 1);
    assert_eq!(sync_timeline.committed(), 1);
    assert!(matches!(
        sync_timeline.query(all_events(true, None)).await,
        Err(AgentError::Storage(message)) if message == "sync reject"
    ));
    let published = sync_timeline
        .query(all_events(false, Some(1)))
        .await
        .unwrap();
    assert_eq!(published.through, 1);

    let incomplete_scope = dim_agent_runtime::TimelineReadScope {
        key: sync_key.clone(),
        through: 2,
        segments: vec![dim_agent_runtime::TimelineReadSegment {
            branch_id: "main".into(),
            from: 1,
            through: 2,
            stored_through: 1,
            tail: vec![],
        }],
    };
    let spec = dim_agent_runtime::QuerySpec {
        filter: None,
        select: dim_agent_runtime::QuerySelect::Events,
        group_by: vec![],
        pick: None,
        order_by: vec![],
    };
    assert!(matches!(
        sync_store
            .query(
                &incomplete_scope,
                &spec,
                Some(&dim_agent_runtime::QueryPage {
                    limit: std::num::NonZeroU64::new(10).unwrap(),
                    after: None,
                }),
            )
            .await,
        Err(AgentError::Storage(message)) if message == "incomplete Timeline query tail"
    ));
}

#[path = "timeline/position_queries.rs"]
mod position_queries;
