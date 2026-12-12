mod held_queue_reorder_tests {
    use super::*;
    use dim_agent_capabilities::{agent_loop::AgentLoop, input_queue::InputQueue};
    use dim_agent_runtime::{Feature, LoopSnapshot, LoopState};
    use dim_agent_types::{
        InputAppliedData, InputHandover, InterruptScope, StopInterruptData, TurnStartData,
    };
    use rutis::host::{CtxHost, Key};
    use rutis::{Ctx, Plugin};

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn reorder_survives_exit_between_storage_and_publication() {
        tokio::time::timeout(Duration::from_secs(15), exercise_recovery())
            .await
            .unwrap();
    }

    async fn exercise_recovery() {
        let store = Arc::new(GatedStore::default());
        let Fixture { host, session } = start(store.clone()).await;
        let mut events = Events::follow(host.root(), &session, "main", 0).await;
        session
            .submit(
                r#"tool:wait {"millis":60000}"#.into(),
                InputMode::Queue,
                "main",
            )
            .await
            .unwrap();
        while !matches!(events.next().await.unwrap().kind, EventKind::ToolCall(_)) {}
        let turn = session
            .get::<LoopSnapshot>("main")
            .unwrap()
            .unwrap()
            .turn_id
            .unwrap();
        let old = session
            .inputs(
                vec![
                    input("one", "first"),
                    input("two", "second"),
                    input("three", "third"),
                ],
                "main",
            )
            .await
            .unwrap();
        let head = old[2].sequence;
        let agent_loop = session.service::<AgentLoop>("main").unwrap();
        agent_loop.wait_dispatched(head).await.unwrap();
        let queue = session.service::<InputQueue>("main").unwrap();
        let suffix = [old[1].id.clone(), old[2].id.clone()];
        let first = (old[0].id.clone(), "d1".into(), input("m1", "first"));
        let second = (old[1].id.clone(), "d2".into(), input("m2", "second"));
        let third = (old[2].id.clone(), "d3".into(), input("m3", "third"));
        let swap = [third.clone(), second.clone()];
        assert!(queue.can_reorder_held_queue_suffix(head, &turn, &suffix));
        assert!(
            queue
                .reorder_held_queue_suffix(head, &turn, &suffix, &swap[..1])
                .is_err()
        );
        assert!(
            queue
                .reorder_held_queue_suffix(head, &turn, &suffix, &[third.clone(), third.clone()])
                .is_err()
        );
        assert!(
            queue
                .reorder_held_queue_suffix(head, &turn, &suffix, &[second.clone(), third])
                .is_err()
        );
        let not_tail = [old[0].id.clone(), old[1].id.clone()];
        assert!(!queue.can_reorder_held_queue_suffix(head, &turn, &not_tail));
        assert!(
            queue
                .reorder_held_queue_suffix(head, &turn, &not_tail, &[second, first])
                .unwrap()
                .is_none()
        );
        assert!(
            queue
                .reorder_held_queue_suffix(head - 1, &turn, &suffix, &swap)
                .unwrap()
                .is_none()
        );
        assert!(
            queue
                .reorder_held_queue_suffix(head, "other", &suffix, &swap)
                .unwrap()
                .is_none()
        );
        let oversized = vec!["source".into(); 11];
        assert!(!queue.can_reorder_held_queue_suffix(head, &turn, &oversized));
        assert!(
            queue
                .reorder_held_queue_suffix(head, &turn, &oversized, &vec![swap[0].clone(); 11])
                .is_err()
        );

        let (stored, release) = store.hold_second_input();
        let added = queue
            .reorder_held_queue_suffix(head, &turn, &suffix, &swap)
            .unwrap()
            .unwrap();
        stored.await.unwrap();
        let end = added[1].sequence;
        assert_eq!(end, head + 4);
        assert_eq!(session.publication("main").unwrap().sequence(), head);
        assert!(!queue.can_reorder_held_queue_suffix(head, &turn, &suffix));
        assert!(
            queue
                .reorder_held_queue_suffix(head, &turn, &suffix, &swap)
                .unwrap()
                .is_none()
        );
        let records = store
            .read_segments(session.id(), vec![("main".into(), 1..=end)])
            .await
            .unwrap()
            .pop()
            .unwrap();
        let batch = &records[head as usize..];
        assert_eq!(batch.len(), 4);
        assert!(batch.iter().all(|row| row.batch_end == end));
        for (row, source) in batch[..2].iter().zip(&suffix) {
            assert!(
                matches!(&row.event.kind, EventKind::InputDeleted(data) if &data.input_id == source)
            );
        }
        assert_eq!(text_of(&batch[2].event), "third");
        assert_eq!(text_of(&batch[3].event), "second");
        // Capture the durable timeline while the old host has yet to see the
        // batch. Subsequent dispatch and close of that host cannot affect it.
        let recovered_store = Arc::new(MemoryTimelineStore::default());
        let key = TimelineKey {
            session_id: session.id().into(),
            branch_id: "main".into(),
        };
        recovered_store
            .create_session(session.id(), &SessionConfig::default())
            .await
            .unwrap();
        let mut offset = 0;
        while offset < records.len() {
            let next = records[offset].batch_end as usize;
            recovered_store
                .append(
                    key.clone(),
                    records[offset..next].to_vec(),
                    Box::new(|r| r.unwrap()),
                )
                .unwrap();
            offset = next;
        }
        release.send(()).unwrap();
        agent_loop.wait_dispatched(end).await.unwrap();
        assert!(
            queue
                .reorder_held_queue_suffix(end, &turn, &suffix, &swap)
                .unwrap()
                .is_none()
        );
        host.close().await.unwrap();

        let mut builder = AgentBuilder::new(AgentConfig::default());
        builder.timeline_store(recovered_store);
        defaults::mock_hosts(&mut builder);
        defaults::install(&mut builder);
        let host = MinimalHost::start(&builder).await.unwrap();
        let session = host.restore_session(key.session_id).await.unwrap();
        session
            .stop("main", "finish restored turn".into())
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let all = branch_events(&session, "main", ..).await.unwrap();
        let candidates = [
            &old[0].id,
            &old[1].id,
            &old[2].id,
            &added[0].id,
            &added[1].id,
        ];
        let consumed: Vec<_> = all
            .iter()
            .filter_map(|event| match &event.kind {
                EventKind::InputConsumed(data) if candidates.contains(&&data.input_id) => {
                    Some(&data.input_id)
                }
                _ => None,
            })
            .collect();
        assert_eq!(consumed, [&old[0].id, &added[0].id, &added[1].id]);
        host.close().await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn restored_queue_requires_an_open_turn_and_a_contiguous_held_suffix() {
        tokio::time::timeout(Duration::from_secs(15), exercise_restored_boundaries())
            .await
            .unwrap();
    }

    struct IdleLoop(tokio::sync::watch::Sender<LoopSnapshot>);
    impl LoopState for IdleLoop {
        fn state(&self) -> LoopSnapshot {
            LoopSnapshot::default()
        }
        fn watch(&self) -> tokio::sync::watch::Receiver<LoopSnapshot> {
            self.0.subscribe()
        }
    }
    struct IdleLoopPart(Key<dyn LoopState>);
    impl Plugin for IdleLoopPart {
        type Deps = ();
        fn name(&self) -> &str {
            "test.idle-loop"
        }
        async fn apply(&self, ctx: &Ctx, (): ()) -> rutis::Result {
            ctx.provide_at(
                self.0.clone(),
                Arc::new(IdleLoop(
                    tokio::sync::watch::channel(LoopSnapshot::default()).0,
                )) as Arc<dyn LoopState>,
            )?;
            Ok(())
        }
    }

    async fn exercise_restored_boundaries() {
        // Load just the queue to observe its recovery before Loop can settle an
        // interrupted turn or consume an input that was already released.
        let store = Arc::new(MemoryTimelineStore::default());
        let mut builder = AgentBuilder::new(AgentConfig::default());
        builder.timeline_store(store.clone());
        dim_agent_capabilities::register_names(&mut builder);
        builder.require_feature(
            Feature::new("TimelineTree")
                .session("TimelineTree", |names| {
                    Ok(Box::new(
                        dim_agent_capabilities::timeline_tree::TimelineTreePlugin::new(names)?,
                    ))
                })
                .branch("TreeTimeline", |names| {
                    Ok(Box::new(
                        dim_agent_capabilities::timeline_tree::TreeTimelinePlugin::new(names)?,
                    ))
                }),
        );
        builder.require_feature(Feature::new("Prompt").session("PromptGuide", |names| {
            Ok(Box::new(
                dim_agent_capabilities::prompt_guide::PromptGuidePlugin::new(names)?,
            ))
        }));
        builder.require_feature(
            Feature::new("test.idle-loop").branch("test.idle-loop", |names| {
                Ok(Box::new(IdleLoopPart(names.key()?)))
            }),
        );
        builder.require_feature(Feature::new("InputQueue").branch("InputQueue", |names| {
            Ok(Box::new(
                dim_agent_capabilities::input_queue::InputQueuePlugin::new(names)?,
            ))
        }));
        let host = MinimalHost::start(&builder).await.unwrap();
        let stop = || {
            EventKind::StopInterrupt(StopInterruptData {
                reason: "stop".into(),
                scope: InterruptScope::Turn,
            })
        };
        let handover = || {
            EventKind::InputMessage(InputMessageData {
                handover: Some(InputHandover {
                    turn_id: "t".into(),
                    request_id: "r".into(),
                }),
                ..input("handover", "handover")
            })
        };
        for (case, allowed) in [
            ("open", true),
            ("previous-stop", true),
            ("stopped", false),
            ("handover", false),
            ("released", false),
        ] {
            let key = TimelineKey {
                session_id: case.into(),
                branch_id: "main".into(),
            };
            store
                .create_session(case, &SessionConfig::default())
                .await
                .unwrap();
            let mut events = Vec::new();
            if case == "previous-stop" {
                events.push(("prior", stop()));
            }
            events.extend([
                (
                    "turn",
                    EventKind::TurnStart(TurnStartData {
                        turn_id: "t".into(),
                    }),
                ),
                ("a", EventKind::InputMessage(input("a", "a"))),
            ]);
            if case == "handover" {
                events.push(("hidden", handover()));
            }
            events.push(("b", EventKind::InputMessage(input("b", "b"))));
            if case == "stopped" {
                events.push(("stop", stop()));
            }
            if case == "released" {
                events.push((
                    "apply",
                    EventKind::InputApplied(InputAppliedData {
                        input_id: "b".into(),
                        mode: Some(InputMode::Queue),
                    }),
                ));
            }
            for (index, (id, kind)) in events.into_iter().enumerate() {
                let sequence = index as u64 + 1;
                let event = AgentEvent {
                    id: id.into(),
                    sequence,
                    create_at: sequence,
                    tags: None,
                    parent_call_id: None,
                    kind,
                };
                store
                    .append(
                        key.clone(),
                        vec![StoredEvent {
                            event: Arc::new(event),
                            trace: None,
                            batch_end: sequence,
                        }],
                        Box::new(|r| r.unwrap()),
                    )
                    .unwrap();
            }
            let session = host.restore_session(case.into()).await.unwrap();
            let queue = session.service::<InputQueue>("main").unwrap();
            let branch = session
                .session_service::<TreeCommands>()
                .unwrap()
                .get("main")
                .unwrap();
            let head = store.head(&key).await.unwrap();
            branch
                .dispatch_watch()
                .wait_for(|state| state.sequence >= head)
                .await
                .unwrap();
            let suffix = ["a".into(), "b".into()];
            let swap = [
                ("b".into(), "db".into(), input("mb", "b")),
                ("a".into(), "da".into(), input("ma", "a")),
            ];
            assert_eq!(
                queue.can_reorder_held_queue_suffix(head, "t", &suffix),
                allowed,
                "{case}"
            );
            assert_eq!(
                queue
                    .reorder_held_queue_suffix(head, "t", &suffix, &swap)
                    .unwrap()
                    .is_some(),
                allowed,
                "{case}"
            );
            assert_eq!(
                store.head(&key).await.unwrap(),
                head + if allowed { 4 } else { 0 },
                "{case}"
            );
        }
        host.close().await.unwrap();
    }
}
