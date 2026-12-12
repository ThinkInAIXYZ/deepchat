#![cfg(any(target_os = "macos", target_os = "linux"))]

use dim_agent_runtime::{SessionConfig, StoredEvent, TimelineKey, TimelineStore};
use dim_agent_types::{AgentEvent, AgentProfile, DeltaData, EventKind};
use dim_app_server::{
    AgentRecords,
    protocol::SessionOrigin,
    storage::{
        DesktopHistoryBinding, DesktopHistoryReplacement, DesktopHistoryState, SessionStore,
        SqliteStorage, SqliteStoragePlugin, export_timeline, vacuum_store,
    },
};
use rutis::{
    Ctx,
    host::{CtxHost, FiberState},
};
use std::{path::PathBuf, sync::Arc, time::Duration};
use uuid::Uuid;

struct TestDirectory(PathBuf);

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn open_desktop(path: PathBuf) -> (Ctx, Arc<SqliteStorage>) {
    let ctx = Ctx::root().unwrap();
    let plugin = ctx.plugin(SqliteStoragePlugin::new(path));
    let mut status = plugin.watch();
    tokio::time::timeout(Duration::from_secs(10), async {
        while status.borrow().state != FiberState::Active {
            assert_ne!(
                status.borrow().state,
                FiberState::Failed,
                "{:?}",
                *status.borrow()
            );
            status.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    let db = ctx.get::<SqliteStorage>().unwrap();
    (ctx, db)
}

async fn append(store: &dyn TimelineStore, session_id: Uuid, sequence: u64) {
    let key = TimelineKey {
        session_id: session_id.to_string(),
        branch_id: "main".into(),
    };
    let record = StoredEvent {
        event: Arc::new(AgentEvent {
            id: Uuid::new_v4().to_string(),
            sequence,
            create_at: sequence,
            tags: None,
            parent_call_id: None,
            kind: EventKind::Text(DeltaData {
                turn_id: "fixture-turn".into(),
                request_id: "fixture-request".into(),
                delta: "Fixture text".into(),
            }),
        }),
        batch_end: sequence,
        trace: None,
    };
    let (done, result) = tokio::sync::oneshot::channel();
    store
        .append(
            key,
            vec![record],
            Box::new(move |value| {
                let _ = done.send(value);
            }),
        )
        .unwrap();
    result.await.unwrap().unwrap();
}

#[tokio::test]
async fn publishes_only_the_reserved_history_at_unchanged_durable_heads() {
    dim_app_server::require_in_process_unix_clients().unwrap();
    let directory =
        TestDirectory(std::env::temp_dir().join(format!("dc-history-{}", Uuid::new_v4())));
    std::fs::create_dir(&directory.0).unwrap();
    let path = directory.0.join("dimcode.sqlite");
    let (ctx, db) = open_desktop(path.clone()).await;
    let store = SessionStore::new(db.clone(), ctx.clone(), 0);
    let product = Uuid::new_v4();
    let agent = Uuid::new_v4().to_string();
    AgentRecords(db.clone())
        .save(
            &agent,
            &AgentProfile {
                name: "Fixture Agent".into(),
                description: String::new(),
                system_prompt: String::new(),
                tools: None,
                model: None,
            },
            true,
            None,
        )
        .await
        .unwrap();
    store
        .create_owned_session(
            &product.to_string(),
            &SessionConfig::default(),
            &agent,
            4,
            None,
            SessionOrigin::Client,
        )
        .await
        .unwrap();
    let initial = DesktopHistoryBinding {
        physical_id: product,
        generation: 0,
    };
    assert_eq!(
        store.desktop_history_binding(product).await.unwrap(),
        Some(initial.clone())
    );

    let operation = Uuid::new_v4();
    let contender = Uuid::new_v4();
    let replacement = DesktopHistoryReplacement {
        message_id: Uuid::new_v4(),
        text_digest: [9; 32],
        retry: false,
    };
    assert_eq!(
        store
            .reserve_desktop_history(product, operation, initial.clone(), 1, 0, [1; 32], None)
            .await
            .unwrap(),
        None
    );
    // Neither opening in Desktop mode nor a stale request restricts legacy reads.
    let (readable, _) = SqliteStorage::open_read_only(path.clone()).unwrap();
    readable.close().await.unwrap();
    let first = store
        .reserve_desktop_history(product, operation, initial.clone(), 0, 0, [1; 32], None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        store.desktop_history_binding(first.target).await.unwrap(),
        None
    );
    assert_eq!(
        store
            .publish_desktop_history(product, operation, 0)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .reserve_desktop_history(product, operation, initial.clone(), 0, 0, [2; 32], None)
            .await
            .unwrap(),
        None
    );
    let conflict = store
        .reserve_desktop_history(product, contender, initial.clone(), 0, 0, [2; 32], None)
        .await
        .unwrap()
        .unwrap();

    let config = store
        .session_config_text(&product.to_string())
        .await
        .unwrap()
        .unwrap();
    for operation in [operation, contender] {
        assert_eq!(
            store
                .copy_desktop_staging(product, operation, &config)
                .await
                .unwrap(),
            0
        );
    }
    assert_eq!(
        store
            .creation_record(&first.target.to_string())
            .await
            .unwrap()
            .0,
        SessionOrigin::Internal
    );
    assert_eq!(
        store.desktop_history_product(first.target).await.unwrap(),
        None
    );
    append(&*store.timeline_store(), product, 1).await;
    assert_eq!(
        store
            .publish_desktop_history(product, operation, 0)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .abandon_desktop_history(product, operation)
            .await
            .unwrap()
            .unwrap()
            .state,
        DesktopHistoryState::Abandoned
    );
    assert_eq!(
        store.desktop_history_binding(product).await.unwrap(),
        Some(initial.clone())
    );

    let new_operation = Uuid::new_v4();
    let new = store
        .reserve_desktop_history(
            product,
            new_operation,
            initial.clone(),
            1,
            1,
            [3; 32],
            Some(replacement.clone()),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        store
            .copy_desktop_staging(product, new_operation, &config)
            .await
            .unwrap(),
        2
    );
    assert_eq!(
        store
            .publish_desktop_history(product, new_operation, 1)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        store.desktop_history_binding(product).await.unwrap(),
        Some(initial.clone())
    );
    drop(store);
    ctx.shutdown().await.unwrap();

    // A completed reservation already fences the database, even before there
    // is a published replacement. Generic/offline paths cannot open it.
    assert!(SqliteStorage::open(path.clone()).is_err());
    assert!(SqliteStorage::open_read_only(path.clone()).is_err());
    assert!(vacuum_store(path.clone()).is_err());
    let mut output = Vec::new();
    assert!(
        export_timeline(path.clone(), &new.target.to_string(), &mut output)
            .await
            .is_err()
    );
    assert!(output.is_empty());

    // A restart between preparation and publication still sees the old conversation.
    let (ctx, db) = open_desktop(path.clone()).await;
    let store = SessionStore::new(db.clone(), ctx.clone(), 0);
    assert_eq!(
        store.desktop_history_binding(product).await.unwrap(),
        Some(initial.clone())
    );
    assert_eq!(
        store
            .reserve_desktop_history(
                product,
                new_operation,
                initial,
                1,
                1,
                [3; 32],
                Some(replacement.clone())
            )
            .await
            .unwrap(),
        Some(new.clone())
    );
    let mut published = store
        .publish_desktop_history(product, new_operation, 2)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(published.state, DesktopHistoryState::Published);
    assert_eq!(
        store
            .publish_desktop_history(product, contender, 0)
            .await
            .unwrap(),
        None
    );
    assert!(
        !store
            .claim_desktop_history_submission(product, contender, 1, 2)
            .await
            .unwrap()
    );
    assert!(
        !store
            .claim_desktop_history_submission(product, new_operation, 0, 2)
            .await
            .unwrap()
    );
    assert!(
        !store
            .claim_desktop_history_submission(product, new_operation, 1, 1)
            .await
            .unwrap()
    );
    let (first_claim, duplicate_claim) = tokio::join!(
        store.claim_desktop_history_submission(product, new_operation, 1, 2),
        store.claim_desktop_history_submission(product, new_operation, 1, 2),
    );
    assert_ne!(first_claim.unwrap(), duplicate_claim.unwrap());
    published.submission_started = true;
    drop(store);
    ctx.shutdown().await.unwrap();

    // After a lost acknowledgement, only lookup is allowed; the durable claim
    // blocks duplicate dispatch even when the new generation still has no input.
    let (ctx, db) = open_desktop(path).await;
    let store = SessionStore::new(db, ctx.clone(), 0);
    assert!(
        !store
            .claim_desktop_history_submission(product, new_operation, 1, 2)
            .await
            .unwrap()
    );
    assert_eq!(
        store
            .desktop_history_intent(product, new_operation)
            .await
            .unwrap(),
        Some(published)
    );
    assert_eq!(
        store.desktop_history_binding(product).await.unwrap(),
        Some(DesktopHistoryBinding {
            physical_id: new.target,
            generation: 1
        })
    );
    assert_eq!(
        store
            .creation_record(&new.target.to_string())
            .await
            .unwrap()
            .0,
        SessionOrigin::Client
    );
    assert_eq!(store.desktop_history_product(product).await.unwrap(), None);
    assert_eq!(
        store.desktop_history_product(first.target).await.unwrap(),
        None
    );
    assert_eq!(
        store.desktop_history_product(new.target).await.unwrap(),
        Some((product, 1))
    );
    for target in [first.target, conflict.target, new.target] {
        assert_eq!(store.desktop_history_binding(target).await.unwrap(), None);
    }
    drop(store);
    ctx.shutdown().await.unwrap();
}
