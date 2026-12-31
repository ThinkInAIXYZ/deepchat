use crate::support;
use dim_agent_capabilities::timeline_tree::SessionTreeExt;
use dim_agent_capabilities::{defaults, history::project_messages};
use dim_agent_runtime::testing::MinimalHost;
use dim_agent_runtime::testing::{branch_events, chain_events};
use dim_agent_runtime::*;
use dim_agent_types::*;
use std::time::Duration;
use support::Events;

async fn agent() -> MinimalHost {
    let mut builder = AgentBuilder::new(AgentConfig::default());
    defaults::mock_hosts(&mut builder);
    defaults::install(&mut builder);
    MinimalHost::start(&builder).await.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn echo_tools_and_observable_state_follow_the_public_flow() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let agent = agent().await;
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        session.submit("hello".into(), InputMode::Queue, "main").await.unwrap();
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        assert!(events.iter().any(|e| matches!(&e.kind, EventKind::Text(data) if data.delta == "Echo: hello")));
        assert!(matches!(
            events
                .iter()
                .rev()
                .find(|event| matches!(event.kind, EventKind::TurnEnd(_)))
                .unwrap()
                .kind,
            EventKind::TurnEnd(TurnEndData {
                outcome: TurnOutcome::Completed { .. },
                ..
            })
        ));
        assert_eq!(
            session
                .line("main")
                .and_then(|owner| owner.service::<dim_agent_capabilities::agent_loop::AgentLoop>())
                .unwrap()
                .state()
                .phase,
            LoopPhase::Idle
        );
        session.submit("tool:echo {\"text\":\"tool-result\"}".into(), InputMode::Queue, "main").await.unwrap();
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();
        assert!(events.iter().any(|e| matches!(&e.kind, EventKind::ToolResult(data) if data.results[0].result.content == ToolContent::Text("tool-result".into()))));
        let messages = project_messages(&events, "main").unwrap();
        assert!(messages.iter().any(|m| m.role == Role::ToolResult));
        session.close().await.unwrap();
        session.close().await.unwrap();
        assert!(agent.sessions().is_empty());
        agent.close().await.unwrap();
    }).await.expect("public flow completed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_ends_the_turn_and_a_waiting_queue_input_runs_next() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let agent = agent().await;
        let root = agent.root().clone();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        let mut events = Events::follow(&root, &session, "main", 0).await;
        session
            .submit(
                "tool:wait {\"millis\":60000}".into(),
                InputMode::Queue,
                "main",
            )
            .await
            .unwrap();
        while !matches!(events.next().await.unwrap().kind, EventKind::ToolCall(_)) {}
        let queued = session
            .submit("queued".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.stop("main", "test stop".into()).await.unwrap();
        session.idle("main").await.unwrap();
        let after = chain_events(&session, "main", ..).await.unwrap();
        let position = |predicate: &dyn Fn(&EventKind) -> bool| {
            after
                .iter()
                .position(|event| predicate(&event.kind))
                .unwrap()
        };
        let cancelled = position(&|kind| {
            matches!(
                kind,
                EventKind::TurnEnd(TurnEndData {
                    outcome: TurnOutcome::Cancelled { .. },
                    ..
                })
            )
        });
        let applied =
            position(&|kind| matches!(kind, EventKind::InputApplied(d) if d.input_id == queued.id));
        let consumed = position(
            &|kind| matches!(kind, EventKind::InputConsumed(d) if d.input_id == queued.id),
        );
        assert!(cancelled < applied && applied < consumed);
        assert_eq!(
            after
                .iter()
                .filter(|e| matches!(e.kind, EventKind::TurnEnd(_)))
                .count(),
            2
        );
        agent.close().await.unwrap();
    })
    .await
    .expect("stop and the waiting queue input completed");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn branch_tool_reuses_capabilities_without_replaying_ancestor_inputs() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let agent = agent().await;
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        session
            .submit("ancestor".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let prefix = chain_events(&session, "main", ..).await.unwrap();
        session
            .submit(
                "tool:branch {\"action\":\"create\",\"prompt\":\"child\"}".into(),
                InputMode::Queue,
                "main",
            )
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let branches = session.branches();
        let child = branches.iter().find(|branch| branch.id != "main").unwrap();
        session.idle(&child.id).await.unwrap();
        let child_events = branch_events(&session, &child.id, ..).await.unwrap();
        assert!(matches!(
            child_events.first().unwrap().kind,
            EventKind::BranchStart(_)
        ));
        assert_eq!(
            child_events
                .iter()
                .filter(|e| matches!(e.kind, EventKind::InputConsumed(_)))
                .count(),
            1
        );
        assert!(
            child_events
                .iter()
                .any(|e| matches!(&e.kind, EventKind::Text(d)
                    if d.delta.starts_with("Echo: <dim-branch-line branch=\"")
                        && d.delta.contains("parent=\"main\" source=\"tool\">")
                        && d.delta.contains("Your purpose, as main wrote it:\nchild")))
        );
        let history = chain_events(&session, &child.id, ..).await.unwrap();
        assert!(history.starts_with(&prefix));
        assert_eq!(
            session
                .line(&child.id)
                .and_then(|owner| owner.service::<dim_agent_capabilities::agent_loop::AgentLoop>())
                .unwrap()
                .state()
                .phase,
            LoopPhase::Idle
        );
        agent.close().await.unwrap();
    })
    .await
    .expect("branch flow completed");
}

#[tokio::test]
async fn closed_default_memory_sessions_release_history_but_shared_stores_retain_it() {
    for shared in [false, true] {
        let mut builder = AgentBuilder::new(AgentConfig::default());
        defaults::mock_hosts(&mut builder);
        defaults::install(&mut builder);
        if shared {
            builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(
                std::sync::Arc::new(MemoryTimelineStore::default()),
            ));
        }
        let agent = MinimalHost::start(&builder).await.unwrap();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        session
            .submit("retention policy".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let id = session.id().to_owned();
        session.close().await.unwrap();
        drop(session);
        let restored = agent.restore_session(id, Default::default()).await;
        if shared {
            let session = restored.unwrap();
            assert!(chain_events(&session, "main", ..).await.unwrap().iter().any(|event|
                matches!(&event.kind, EventKind::Text(data) if data.delta.contains("retention policy"))));
        } else {
            assert!(matches!(restored, Err(AgentError::Storage(_))));
        }
        agent.close().await.unwrap();
    }
}

#[tokio::test]
async fn the_prompt_projection_covers_the_facts_a_restored_branch_published() {
    let mut builder = AgentBuilder::new(AgentConfig::default());
    defaults::mock_hosts(&mut builder);
    defaults::install(&mut builder);
    builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(
        std::sync::Arc::new(MemoryTimelineStore::default()),
    ));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = agent
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let model = |model_id: &str| dim_agent_capabilities::prompt::PromptConfigure {
        model: Some(ModelSelection {
            provider_id: "test".into(),
            model_id: model_id.into(),
            capability_snapshot: None,
            config: None,
            metadata: None,
        }),
        ..Default::default()
    };
    session
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::prompt::Prompt>())
        .unwrap()
        .configure(model("first"))
        .await
        .unwrap();
    let projection = |session: &Session| {
        session
            .line("main")
            .map(|owner| owner.get::<dim_agent_capabilities::prompt::state::PromptSnapshot>())
            .unwrap()
            .unwrap()
    };
    let loaded = projection(&session);
    assert_eq!(
        loaded
            .configuration
            .as_ref()
            .map(|configuration| configuration.model_id.as_str()),
        Some("first")
    );
    let id = session.id().to_owned();
    session.close().await.unwrap();
    let restored = agent.restore_session(id, Default::default()).await.unwrap();
    assert_eq!(
        projection(&restored),
        loaded,
        "the projection at load reads every fact the branch published"
    );
    restored
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::prompt::Prompt>())
        .unwrap()
        .configure(model("second"))
        .await
        .unwrap();
    assert_eq!(
        projection(&restored)
            .configuration
            .as_ref()
            .map(|configuration| configuration.model_id.as_str()),
        Some("second"),
        "a fact published after the load reaches the projection once"
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repeated_idle_release_checks_never_reject_a_running_turn() {
    const TURNS: usize = 60;
    tokio::time::timeout(Duration::from_secs(20), async {
        let mut builder = AgentBuilder::new(AgentConfig::default());
        builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(
            std::sync::Arc::new(MemoryTimelineStore::default()),
        ));
        defaults::mock_hosts(&mut builder);
        defaults::install(&mut builder);
        let agent = MinimalHost::start(&builder).await.unwrap();
        let root = agent.root().clone();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        let mut events = Events::follow(&root, &session, "main", 0).await;
        for index in 0..=TURNS {
            let millis = if index == TURNS { 500 } else { 1 };
            session
                .submit(
                    format!("tool:wait {{\"millis\":{millis},\"text\":\"w{index}\"}}"),
                    InputMode::Queue,
                    "main",
                )
                .await
                .unwrap();
        }
        let done = tokio_util::sync::CancellationToken::new();
        let mut observed = Events::follow(&root, &session, "main", 0).await;
        let checks = tokio::spawn({
            let session = session.clone();
            let done = done.clone();
            async move {
                let mut refused = 0;
                while !done.is_cancelled() {
                    tokio::select! {
                        _ = done.cancelled() => break,
                        event = observed.next() => if event.is_none() { break },
                    }
                    assert!(!session.unload_if_idle().await.unwrap());
                    refused += 1;
                }
                refused
            }
        });
        let mut calls = 0;
        while calls <= TURNS {
            if matches!(events.next().await.unwrap().kind, EventKind::ToolCall(_)) {
                calls += 1;
            }
        }
        done.cancel();
        assert!(checks.await.unwrap() > 0);
        session.idle("main").await.unwrap();
        assert!(session.failure().is_none());
        let outcomes: Vec<_> = chain_events(&session, "main", ..)
            .await
            .unwrap()
            .into_iter()
            .filter_map(|event| match &event.kind {
                EventKind::TurnEnd(end) => Some(end.outcome.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(outcomes.len(), TURNS + 1);
        assert!(
            outcomes
                .iter()
                .all(|outcome| matches!(outcome, TurnOutcome::Completed { .. })),
            "{outcomes:?}"
        );
        assert!(session.unload_if_idle().await.unwrap());
        agent.close().await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_idle_release_reopens_the_branch_for_the_running_turn() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut builder = AgentBuilder::new(AgentConfig::default());
        builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(
            std::sync::Arc::new(MemoryTimelineStore::default()),
        ));
        defaults::mock_hosts(&mut builder);
        defaults::install(&mut builder);
        let agent = MinimalHost::start(&builder).await.unwrap();
        let root = agent.root().clone();
        let session = agent
            .create_session(SessionConfig::default(), Default::default())
            .await
            .unwrap();
        let mut events = Events::follow(&root, &session, "main", 0).await;
        session
            .submit(
                "tool:wait {\"millis\":200,\"text\":\"waited\"}".into(),
                InputMode::Queue,
                "main",
            )
            .await
            .unwrap();
        while !matches!(events.next().await.unwrap().kind, EventKind::ToolCall(_)) {}
        assert!(!session.unload_if_idle().await.unwrap());
        session.idle("main").await.unwrap();
        assert!(matches!(
            chain_events(&session, "main", ..)
                .await
                .unwrap()
                .iter()
                .rev()
                .find(|event| matches!(event.kind, EventKind::TurnEnd(_)))
                .unwrap()
                .kind,
            EventKind::TurnEnd(TurnEndData {
                outcome: TurnOutcome::Completed { .. },
                ..
            })
        ));
        assert!(session.unload_if_idle().await.unwrap());
        agent.close().await.unwrap();
    })
    .await
    .unwrap();
}
