use dim_agent_capabilities::host::{EmptyPrompt, cancelled_on};
use dim_agent_capabilities::permission::file_access::{
    WorktreeAssociation, WorktreeAssociationError, WorktreeAssociations, WorktreeDirectory,
};
use dim_agent_capabilities::prompt::sources::{
    PromptLoadError, PromptRegistrationError, PromptSources, SessionLanguage,
    SessionLanguageChange, SessionLanguageReply,
};
use dim_agent_runtime::{
    AgentConfig, ConfigureUpdate, PromptSourceTarget, ReplyLanguage, SessionConfig, SessionScope,
};
use dim_agent_types::{PromptDelivery, PromptEntry, PromptScope, ROOT_BRANCH_ID};
use rutis::Ctx;
use rutis::host::CtxHost;
use rutis_bridge::session::{HostDispatch, Value as BridgeValue, call_service, host_key, settle};
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

async fn wire<T: serde::de::DeserializeOwned + serde::Serialize>(
    root: &Ctx,
    name: &str,
    method: &str,
    args: impl serde::Serialize,
) -> T {
    call_service(root, name, method, args)
        .await
        .unwrap_or_else(|error| panic!("{name}.{method}: {error}"))
}

#[tokio::test]
async fn the_sessions_reply_language_answers_the_same_through_the_binding_and_the_face() {
    let root = Ctx::root().unwrap();
    root.provide(SessionLanguage::new(Some(ReplyLanguage::SimplifiedChinese)))
        .unwrap();
    let binding = root.get::<SessionLanguage>().unwrap();
    let face: SessionLanguageReply = wire(&root, "sessionLanguage", "get", ()).await;
    assert_eq!(binding.get(), face);
    assert_eq!(
        face,
        SessionLanguageReply {
            language: Some(ReplyLanguage::SimplifiedChinese),
            version: 0,
        },
        "the wire carries the operator's code and version atomically"
    );

    let updated: SessionLanguageChange = wire(
        &root,
        "sessionLanguage",
        "set",
        (Some(ReplyLanguage::French),),
    )
    .await;
    assert_eq!(
        updated,
        SessionLanguageChange {
            previous: Some(ReplyLanguage::SimplifiedChinese),
            version: 1,
        }
    );
    assert_eq!(
        binding.get(),
        SessionLanguageReply {
            language: Some(ReplyLanguage::French),
            version: 1,
        }
    );
    let after_wire_set: SessionLanguageReply = wire(&root, "sessionLanguage", "get", ()).await;
    assert_eq!(after_wire_set, binding.get());

    let cleared = binding.set(None);
    assert_eq!(
        cleared,
        SessionLanguageChange {
            previous: Some(ReplyLanguage::French),
            version: 2,
        }
    );
    let wire_cleared: SessionLanguageReply = wire(&root, "sessionLanguage", "get", ()).await;
    assert_eq!(
        wire_cleared,
        SessionLanguageReply {
            language: None,
            version: 2,
        }
    );
}

#[tokio::test]
async fn prompt_sources_shares_binding_and_wire_errors_cancellation_withdrawal_and_close() {
    let root = Ctx::root().unwrap();
    let config = Arc::new(SessionConfig::default());
    root.provide(PromptSources::registry(
        config.clone(),
        CancellationToken::new(),
    ))
    .unwrap();
    let binding = root.get::<PromptSources>().unwrap();
    let dispatch = root
        .get_at::<dyn HostDispatch>(&host_key("promptSources"))
        .expect("promptSources is served by HostDispatch");

    let wire_initial: Option<ConfigureUpdate> = wire(&root, "promptSources", "initial", ()).await;
    assert_eq!(wire_initial, binding.initial());
    assert!(wire_initial.unwrap().sources.is_empty());

    let target = PromptSourceTarget {
        source: "fixture".into(),
        scope: PromptScope::Branch {
            timeline: ROOT_BRANCH_ID.into(),
        },
    };
    let never = || {
        BridgeValue::callback(|_| {
            Ok(BridgeValue::future(async {
                std::future::pending::<()>().await;
                Ok(BridgeValue::Undefined)
            }))
        })
    };

    let native_missing = binding
        .load(target.clone(), cancelled_on(&CancellationToken::new()))
        .await
        .expect_err("unknown source fails with unknown");
    assert_eq!(
        native_missing,
        PromptLoadError::Unknown {
            name: "fixture".into()
        }
    );
    let wire_missing = settle(
        dispatch
            .invoke(
                "load",
                BridgeValue::List(vec![json!(&target).into(), never()]),
            )
            .unwrap(),
    )
    .await
    .expect_err("wire unknown source reports unknown");
    assert_eq!(wire_missing.code(), Some("unknown"));

    let entry = PromptEntry {
        source: "fixture".into(),
        version: "v1".into(),
        body: "hello".into(),
        scope: target.scope.clone(),
        delivery: PromptDelivery::Context,
        order: 10,
    };
    struct Contributor(Arc<std::sync::Mutex<Option<tokio::sync::oneshot::Sender<Ctx>>>>);
    impl rutis::host::DynPlugin for Contributor {
        fn name(&self) -> &str {
            "Contributor"
        }
        fn apply<'a>(
            &'a self,
            ctx: &'a Ctx,
        ) -> rutis::host::BoxFuture<'a, rutis::Result<rutis::host::Effect>> {
            Box::pin(async move {
                if let Some(tx) = self.0.lock().unwrap().take() {
                    let _ = tx.send(ctx.clone());
                }
                Ok(rutis::host::Effect::Done)
            })
        }
    }
    let (ctx_tx, ctx_rx) = tokio::sync::oneshot::channel();
    let contributor_view = root.plugin(Contributor(Arc::new(std::sync::Mutex::new(Some(ctx_tx)))));
    let contributor = ctx_rx.await.unwrap();
    let expected = entry.clone();
    let normal_cancelled = Arc::new(std::sync::Mutex::new(None::<tokio::task::JoinHandle<bool>>));
    let normal_cancelled_handle = normal_cancelled.clone();
    let binding_for_normal = binding.clone();
    binding
        .register(&contributor, "fixture".into(), move |_, load_id| {
            let expected = expected.clone();
            let normal_cancelled_handle = normal_cancelled_handle.clone();
            let binding_for_normal = binding_for_normal.clone();
            Box::pin(async move {
                let watch =
                    tokio::spawn(async move { binding_for_normal.cancelled(load_id).await });
                *normal_cancelled_handle.lock().unwrap() = Some(watch);
                tokio::task::yield_now().await;
                Ok(Some(expected))
            })
        })
        .unwrap();

    let dup_native = binding
        .register(&contributor, "fixture".into(), |_, _| {
            Box::pin(async { Ok(None) })
        })
        .expect_err("duplicate name is refused");
    assert_eq!(
        dup_native,
        PromptRegistrationError::Duplicate {
            name: "fixture".into()
        }
    );

    let wire_initial_after: Option<ConfigureUpdate> =
        wire(&root, "promptSources", "initial", ()).await;
    assert_eq!(wire_initial_after, binding.initial());
    assert_eq!(wire_initial_after.unwrap().sources, vec![target.clone()]);

    let loaded_native = binding
        .load(target.clone(), cancelled_on(&CancellationToken::new()))
        .await
        .unwrap();
    let watch = normal_cancelled.lock().unwrap().take().unwrap();
    assert!(
        !tokio::time::timeout(std::time::Duration::from_secs(2), watch)
            .await
            .expect("normal completion resolves cancelled watcher")
            .unwrap()
    );
    let loaded_wire: Option<PromptEntry> = rutis_bridge::session::decode_value(
        settle(
            dispatch
                .invoke(
                    "load",
                    BridgeValue::List(vec![json!(&target).into(), never()]),
                )
                .unwrap(),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    let watch = normal_cancelled.lock().unwrap().take().unwrap();
    assert!(
        !tokio::time::timeout(std::time::Duration::from_secs(2), watch)
            .await
            .expect("normal wire completion resolves cancelled watcher")
            .unwrap()
    );
    assert_eq!(loaded_native, Some(entry.clone()));
    assert_eq!(loaded_wire, loaded_native);

    let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();
    let started_tx = Arc::new(std::sync::Mutex::new(Some(started_tx)));
    let (notified_tx, notified_rx) = tokio::sync::oneshot::channel::<bool>();
    let notified_tx = Arc::new(std::sync::Mutex::new(Some(notified_tx)));
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let release_rx = Arc::new(tokio::sync::Mutex::new(Some(release_rx)));
    let held_target = PromptSourceTarget {
        source: "held".into(),
        scope: target.scope.clone(),
    };
    let held_entry = PromptEntry {
        source: "held".into(),
        ..entry.clone()
    };
    let binding_for_held = binding.clone();
    binding
        .register(&contributor, "held".into(), move |_, load_id| {
            let started_tx = started_tx.clone();
            let notified_tx = notified_tx.clone();
            let release_rx = release_rx.clone();
            let held_entry = held_entry.clone();
            let binding_for_held = binding_for_held.clone();
            Box::pin(async move {
                if let Some(tx) = started_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                let was_cancelled = binding_for_held.cancelled(load_id).await;
                if let Some(tx) = notified_tx.lock().unwrap().take() {
                    let _ = tx.send(was_cancelled);
                }
                if let Some(rx) = release_rx.lock().await.take() {
                    let _ = rx.await;
                }
                Ok(Some(held_entry))
            })
        })
        .unwrap();

    let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
    let cancel_rx = Arc::new(tokio::sync::Mutex::new(Some(cancel_rx)));
    let cancel_cb = BridgeValue::callback(move |_| {
        let cancel_rx = cancel_rx.clone();
        Ok(BridgeValue::future(async move {
            if let Some(rx) = cancel_rx.lock().await.take() {
                let _ = rx.await;
            }
            Ok(BridgeValue::Undefined)
        }))
    });
    let reply = dispatch
        .invoke(
            "load",
            BridgeValue::List(vec![json!(&held_target).into(), cancel_cb]),
        )
        .unwrap();
    let in_flight = tokio::spawn(settle(reply));
    started_rx.await.unwrap();
    cancel_tx.send(()).unwrap();
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(2), notified_rx)
            .await
            .expect("registered source receives cancellation signal")
            .unwrap()
    );
    assert!(
        !in_flight.is_finished(),
        "load waits for the cancelled source to settle its result"
    );
    release_tx.send(()).unwrap();
    let settled_wire: Option<PromptEntry> = rutis_bridge::session::decode_value(
        tokio::time::timeout(std::time::Duration::from_secs(2), in_flight)
            .await
            .expect("cancelled wire load settles after source returns")
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        settled_wire.as_ref().map(|e| e.source.as_str()),
        Some("held")
    );

    let (err_started_tx, err_started_rx) = tokio::sync::oneshot::channel::<()>();
    let err_started_tx = Arc::new(std::sync::Mutex::new(Some(err_started_tx)));
    let binding_for_src_cancel = binding.clone();
    binding
        .register(
            &contributor,
            "source-cancelled".into(),
            move |_, load_id| {
                let err_started_tx = err_started_tx.clone();
                let binding_for_src_cancel = binding_for_src_cancel.clone();
                Box::pin(async move {
                    if let Some(tx) = err_started_tx.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    assert!(binding_for_src_cancel.cancelled(load_id).await);
                    Err(PromptLoadError::Cancelled {
                        message: "cancelled by source".into(),
                    })
                })
            },
        )
        .unwrap();
    let src_cancelled_target = PromptSourceTarget {
        source: "source-cancelled".into(),
        scope: target.scope.clone(),
    };
    let (err_cancel_tx, err_cancel_rx) = tokio::sync::oneshot::channel::<()>();
    let err_cancel_rx = Arc::new(tokio::sync::Mutex::new(Some(err_cancel_rx)));
    let err_cancel_cb = BridgeValue::callback(move |_| {
        let err_cancel_rx = err_cancel_rx.clone();
        Ok(BridgeValue::future(async move {
            if let Some(rx) = err_cancel_rx.lock().await.take() {
                let _ = rx.await;
            }
            Ok(BridgeValue::Undefined)
        }))
    });
    let err_reply = dispatch
        .invoke(
            "load",
            BridgeValue::List(vec![json!(&src_cancelled_target).into(), err_cancel_cb]),
        )
        .unwrap();
    let err_in_flight = tokio::spawn(settle(err_reply));
    err_started_rx.await.unwrap();
    err_cancel_tx.send(()).unwrap();
    let src_cancelled_err = tokio::time::timeout(std::time::Duration::from_secs(2), err_in_flight)
        .await
        .expect("cancelled source error settles")
        .unwrap()
        .expect_err("source-returned cancellation propagates code");
    assert_eq!(src_cancelled_err.code(), Some("cancelled"));

    let call_err = rutis::host::CallError::with_raw(
        "rate limited",
        Box::new(rutis_bridge::exports::failure(
            "SourceError",
            "rate_limit",
            "rate limited".into(),
            Some(json!({"retryAfter": 5})),
        )),
    );
    assert_eq!(
        PromptLoadError::from(call_err),
        PromptLoadError::Failed {
            message: "rate limited".into(),
            cause_code: Some("rate_limit".into()),
            cause_data: Some(json!({"retryAfter": 5})),
        }
    );

    assert!(!binding.cancelled("unknown-load".into()).await);
    let wire_unknown_cancelled: bool =
        wire(&root, "promptSources", "cancelled", ("unknown-load",)).await;
    assert!(!wire_unknown_cancelled);

    contributor_view.dispose().await.unwrap();
    let after_withdraw: Option<ConfigureUpdate> = wire(&root, "promptSources", "initial", ()).await;
    assert!(after_withdraw.unwrap().sources.is_empty());
    let missing_after_withdraw = settle(
        dispatch
            .invoke(
                "load",
                BridgeValue::List(vec![json!(&target).into(), never()]),
            )
            .unwrap(),
    )
    .await
    .expect_err("withdrawn source is no longer reachable");
    assert_eq!(missing_after_withdraw.code(), Some("unknown"));

    let over_root = Ctx::root().unwrap();
    over_root
        .provide(PromptSources::over(
            Arc::new(EmptyPrompt),
            None,
            CancellationToken::new(),
        ))
        .unwrap();
    let over_binding = over_root.get::<PromptSources>().unwrap();
    let over_reg = over_binding
        .register(&over_root, "fixture".into(), |_, _| {
            Box::pin(async { Ok(None) })
        })
        .expect_err("fixed PromptSources::over refuses registration");
    assert!(matches!(over_reg, PromptRegistrationError::Fixed { .. }));
    let over_initial: Option<ConfigureUpdate> =
        wire(&over_root, "promptSources", "initial", ()).await;
    assert_eq!(over_initial, None);
    let over_dispatch = over_root
        .get_at::<dyn HostDispatch>(&host_key("promptSources"))
        .unwrap();
    let over_missing = settle(
        over_dispatch
            .invoke(
                "load",
                BridgeValue::List(vec![json!(&target).into(), never()]),
            )
            .unwrap(),
    )
    .await
    .expect_err("EmptyPrompt reports unknown source");
    assert_eq!(over_missing.code(), Some("unknown"));
}

#[tokio::test]
async fn prompt_sources_close_cancels_in_flight_load_and_refuses_new_work() {
    use dim_agent_runtime::{AgentBuilder, Feature, testing::MinimalHost};
    use rutis::host::{DynPlugin, Effect, Key, TypeKey};

    struct CaptureSources {
        sources: Key<PromptSources>,
        sent: tokio::sync::mpsc::UnboundedSender<(rutis::Ctx, Arc<PromptSources>)>,
    }
    impl DynPlugin for CaptureSources {
        fn name(&self) -> &str {
            "CaptureSources"
        }
        fn injects(&self) -> Vec<TypeKey> {
            vec![self.sources.erase()]
        }
        fn apply<'a>(&'a self, ctx: &'a Ctx) -> rutis::host::BoxFuture<'a, rutis::Result<Effect>> {
            Box::pin(async move {
                self.sent
                    .send((ctx.clone(), ctx.require_at(&self.sources)?))
                    .unwrap();
                Ok(Effect::Done)
            })
        }
    }

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut builder = AgentBuilder::new(AgentConfig::default());
    dim_agent_capabilities::defaults::mock_hosts(&mut builder);
    dim_agent_capabilities::defaults::install_with_prompt_capability(
        &mut builder,
        dim_agent_capabilities::model_provider::ModelProviderPlugin::new,
    );
    builder.session_value(Arc::new(
        dim_agent_capabilities::permission::PermissionRules::empty(),
    ));
    dim_agent_capabilities::prompt::sources::install_empty(&mut builder);
    builder.require_feature(Feature::new("CaptureSources").session(
        "CaptureSources",
        move |names| {
            Ok(Box::new(CaptureSources {
                sources: names.key()?,
                sent: tx.clone(),
            }))
        },
    ));
    let host = MinimalHost::start(&builder).await.unwrap();
    let session = host
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let (ctx, sources) = rx.recv().await.unwrap();
    let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();
    let started_tx = Arc::new(std::sync::Mutex::new(Some(started_tx)));
    let sources_for_slow = sources.clone();
    sources
        .register(&ctx, "slow".into(), move |_, load_id| {
            let started_tx = started_tx.clone();
            let sources_for_slow = sources_for_slow.clone();
            Box::pin(async move {
                if let Some(tx) = started_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                assert!(sources_for_slow.cancelled(load_id).await);
                Err(PromptLoadError::Cancelled {
                    message: "owner closed".into(),
                })
            })
        })
        .unwrap();
    let target = PromptSourceTarget {
        source: "slow".into(),
        scope: PromptScope::Branch {
            timeline: ROOT_BRANCH_ID.into(),
        },
    };
    let in_flight = {
        let sources = sources.clone();
        let target = target.clone();
        tokio::spawn(async move {
            sources
                .load(target, cancelled_on(&CancellationToken::new()))
                .await
        })
    };
    started_rx.await.unwrap();
    session.close().await.unwrap();
    let settled = tokio::time::timeout(std::time::Duration::from_secs(2), in_flight)
        .await
        .expect("in-flight load settles when session closes")
        .unwrap()
        .expect_err("closed owner cancels in-flight load");
    assert!(matches!(settled, PromptLoadError::Cancelled { .. }));

    let after_close_load = sources
        .load(target, cancelled_on(&CancellationToken::new()))
        .await
        .expect_err("load after close reports closed");
    assert!(matches!(after_close_load, PromptLoadError::Closed { .. }));
    let after_close_reg = sources
        .register(&ctx, "late".into(), |_, _| Box::pin(async { Ok(None) }))
        .expect_err("register after close reports closed");
    assert!(matches!(
        after_close_reg,
        PromptRegistrationError::Closed { .. }
    ));
    host.close().await.unwrap();
}

#[tokio::test]
async fn the_worktree_association_answers_the_same_through_the_binding_and_the_face() {
    let root = Ctx::root().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    root.provide(WorktreeAssociations::new(Arc::new(move |request| {
        let counted = counted.clone();
        Box::pin(async move {
            assert_eq!(request.session_id, "session");
            assert_eq!(
                request.directory(),
                WorktreeDirectory {
                    repository: "/repo".into(),
                    root: "/repo/tree".into(),
                }
            );
            assert_eq!(request.subtree, "/repo/tree/sub");
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    })))
    .unwrap();
    let binding = root.get::<WorktreeAssociations>().unwrap();
    let request = WorktreeAssociation {
        session_id: "session".into(),
        repository: "/repo".into(),
        root: "/repo/tree".into(),
        subtree: "/repo/tree/sub".into(),
    };
    binding.associate(request.clone()).await.unwrap();
    let face: () = wire(&root, "worktreeAssociations", "associate", (request,)).await;
    assert_eq!(face, ());
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "the binding and the face each ran the owner's write"
    );
}

#[tokio::test]
async fn a_worktree_association_failure_crosses_as_a_code_and_a_message() {
    let root = Ctx::root().unwrap();
    root.provide(WorktreeAssociations::new(Arc::new(|_| {
        Box::pin(async {
            Err(WorktreeAssociationError::Failed {
                message: "session is closed".into(),
            })
        })
    })))
    .unwrap();
    let request = WorktreeAssociation {
        session_id: "session".into(),
        repository: "/repo".into(),
        root: "/repo/tree".into(),
        subtree: "/repo/tree/sub".into(),
    };
    let error = call_service::<()>(&root, "worktreeAssociations", "associate", (request,))
        .await
        .expect_err("the owner refused the write");
    assert_eq!(error.code(), Some("failed"));
    assert!(error.to_string().contains("session is closed"));
}

#[tokio::test]
async fn the_session_scope_describes_what_three_faces_used_to() {
    use dim_agent_runtime::{AgentBuilder, Feature, SessionConfig, testing::MinimalHost};

    let mut builder = AgentBuilder::new(AgentConfig::default());
    dim_agent_capabilities::defaults::mock_hosts(&mut builder);
    dim_agent_capabilities::defaults::install(&mut builder);
    let reads = Arc::new(AtomicUsize::new(0));
    let observed = reads.clone();
    builder.require_feature(Feature::new("test.session-description").session(
        "test.session-description",
        move |names| {
            Ok(Box::new(SessionDescriber {
                binding: names.key()?,
                reads: observed.clone(),
            }))
        },
    ));
    let host = MinimalHost::start(&builder).await.unwrap();
    host.create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    host.create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    host.close().await.unwrap();
}

struct SessionDescriber {
    binding: rutis::host::Key<SessionScope>,
    reads: Arc<AtomicUsize>,
}

impl rutis::host::DynPlugin for SessionDescriber {
    fn name(&self) -> &str {
        "test.session-description"
    }

    fn injects(&self) -> Vec<rutis::host::TypeKey> {
        vec![self.binding.erase()]
    }

    fn apply<'a>(
        &'a self,
        ctx: &'a Ctx,
    ) -> rutis::host::BoxFuture<'a, rutis::Result<rutis::host::Effect>> {
        Box::pin(async move {
            let scope = ctx.require_at(&self.binding)?;
            let description = scope.describe().map_err(|error| {
                rutis::Error::msg(format!("Session description unavailable: {error}"))
            })?;
            assert_eq!(description.session_id, scope.session_id());
            self.reads.fetch_add(1, Ordering::SeqCst);
            Ok(rutis::host::Effect::Done)
        })
    }
}
