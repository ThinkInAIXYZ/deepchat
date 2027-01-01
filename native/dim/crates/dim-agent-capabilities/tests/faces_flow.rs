use dim_agent_capabilities::{
    agent_loop::input_queue::{InputQueue, InputUpdateRequest, PendingRequest},
    agent_loop::wait::{Wait, WaitCallError, WaitCallRequest, WaitResult},
    agent_loop::{AgentLoop, LoopOperationError},
    context::preparation::{ContextPreparation, ContextUsage, ContextUsageError},
    defaults,
    defaults::adapters::{DefaultPrepareModelPlugin, EchoModel, MockTools},
    host::*,
    model_provider::{ModelProgress, ModelProvider},
    permission::approval::{AdmitRequest, Approval},
    permission::{
        AdmitDecisionRequest, AdviceReply, Decision, DecisionReply, DecisionRequest, Permission,
    },
    prompt::state::PromptSnapshot,
    prompt::{Prompt, PromptConfigure, PromptConfigureError, PromptSourceAdoption},
};
use dim_agent_runtime::testing::MinimalHost;
use dim_agent_runtime::*;
use dim_agent_types::*;
use rutis::Ctx;
use rutis::host::diagnostics::RuntimeDiagnostics;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, InstanceId, TypeKey};
use rutis_bridge::session::{HostDispatch, Value as BridgeValue, decode_value, host_key, settle};
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

fn cancelled_fn(token: &CancellationToken) -> dim_agent_capabilities::host::CancelledFn {
    let token = token.clone();
    std::sync::Arc::new(move || {
        let token = token.clone();
        Box::pin(async move {
            token.cancelled().await;
            Ok(())
        })
    })
}

struct HandsItsContext {
    name: &'static str,
    slot: Arc<Mutex<Option<Ctx>>>,
}
impl DynPlugin for HandsItsContext {
    fn name(&self) -> &str {
        self.name
    }
    fn injects(&self) -> Vec<TypeKey> {
        Vec::new()
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            *self.slot.lock().unwrap() = Some(ctx.clone());
            Ok(Effect::Done)
        })
    }
}

struct Fixture {
    host: MinimalHost,
    session: Session,
    session_ctx: Ctx,
    branch_ctx: Ctx,
    session_instance: InstanceId,
    branch_instance: InstanceId,
}

fn group_instance(diagnostics: &RuntimeDiagnostics, scope: &str) -> InstanceId {
    let scope = diagnostics
        .plugins
        .iter()
        .find(|plugin| plugin.name == scope)
        .unwrap_or_else(|| panic!("no {scope} part"));
    let group = scope.parent.expect("a scope part runs in a group");
    diagnostics
        .plugins
        .iter()
        .find(|plugin| plugin.id == group)
        .expect("the scope group")
        .instance
}

async fn fixture(tools: Arc<dyn ToolDriver>) -> Fixture {
    fixture_with_config(
        tools,
        SessionConfig {
            permission_policy: PermissionPolicy {
                preset: PermissionPreset::WorkspaceWrite,
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .await
}

async fn fixture_with_config(tools: Arc<dyn ToolDriver>, config: SessionConfig) -> Fixture {
    let session_ctx = Arc::new(Mutex::new(None));
    let branch_ctx = Arc::new(Mutex::new(None));
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .process_value(Arc::new(ModelHost(Arc::new(EchoModel))))
        .session_value(Arc::new(ToolHost::new(tools)))
        .session_value(Arc::new(
            dim_agent_capabilities::history::HistoryRenderer::default(),
        ))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(None)))
        .session_value(Arc::new(CompactionStrategyHost(None)))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
    let sessions = session_ctx.clone();
    let branches = branch_ctx.clone();
    builder.require_feature(
        Feature::new("FaceProbe")
            .session("FaceProbeSession", move |_| {
                Ok(Box::new(HandsItsContext {
                    name: "FaceProbeSession",
                    slot: sessions.clone(),
                }))
            })
            .branch("FaceProbeBranch", move |_| {
                Ok(Box::new(HandsItsContext {
                    name: "FaceProbeBranch",
                    slot: branches.clone(),
                }))
            }),
    );
    defaults::install(&mut builder);
    builder.require_feature(Feature::new("Wait").branch("WaitBranch", |names| {
        Ok(Box::new(
            dim_agent_capabilities::agent_loop::wait::WaitBranchPlugin::new(names)?,
        ))
    }));
    let host = MinimalHost::start(&builder).await.unwrap();
    let session = host
        .create_session(config, Default::default())
        .await
        .unwrap();
    let session_instance = group_instance(&session.diagnostics().unwrap(), "SessionScope");
    let branch_instance =
        group_instance(&session.branch_diagnostics("main").unwrap(), "BranchScope");
    let session_ctx = session_ctx
        .lock()
        .unwrap()
        .take()
        .expect("the Session probe");
    let branch_ctx = branch_ctx.lock().unwrap().take().expect("the branch probe");
    Fixture {
        host,
        session,
        session_ctx,
        branch_ctx,
        session_instance,
        branch_instance,
    }
}

async fn call(
    ctx: &Ctx,
    instance: InstanceId,
    name: &str,
    method: &str,
    args: Vec<BridgeValue>,
) -> Value {
    let dispatch = ctx
        .get_at::<dyn HostDispatch>(&host_key(name).instance(instance))
        .unwrap_or_else(|| panic!("{name} is not a face in this instance"));
    let reply = dispatch
        .invoke(method, BridgeValue::List(args))
        .unwrap_or_else(|error| panic!("{name}.{method}: {error}"));
    decode_value(settle(reply).await.unwrap()).unwrap()
}

fn never() -> BridgeValue {
    BridgeValue::callback(|_| Ok(BridgeValue::future(std::future::pending())))
}

fn never_cancelled() -> CancelledFn {
    Arc::new(|| Box::pin(std::future::pending()))
}

#[tokio::test]
async fn approval_decide_answers_the_admission_the_typed_service_started() {
    let Fixture {
        host,
        session,
        branch_ctx,
        branch_instance,
        ..
    } = fixture(Arc::new(MockTools)).await;
    let approval = session
        .line("main")
        .and_then(|owner| owner.service::<Approval>())
        .unwrap();
    let admitted = {
        let approval = approval.clone();
        tokio::spawn(async move {
            approval
                .admit(
                    AdmitRequest::new(
                        ApprovalCallData {
                            name: "echo".into(),
                            input: Default::default(),
                        },
                        ApprovalSource::Host {
                            operation_id: "faces".into(),
                        },
                        None,
                    ),
                    cancelled_fn(&CancellationToken::new()),
                )
                .await
        })
    };
    let mut pending = Vec::new();
    for _ in 0..200 {
        pending = approval.pending();
        if !pending.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(pending.len(), 1, "the admission asks for one approval");

    let typed = serde_json::to_value(approval.pending()).unwrap();
    let wire = call(
        &branch_ctx,
        branch_instance,
        "approval",
        "pending",
        Vec::new(),
    )
    .await;
    assert_eq!(typed, wire, "the face lists what the owner holds");

    let summary = approval.pending_summary();
    assert_eq!(summary.count, 1);
    assert_eq!(
        call(
            &branch_ctx,
            branch_instance,
            "approval",
            "pendingSummary",
            Vec::new()
        )
        .await,
        serde_json::to_value(summary).unwrap()
    );

    let approval_id = pending[0].approval_id.clone();
    call(
        &branch_ctx,
        branch_instance,
        "approval",
        "decide",
        vec![json!({"approvalId": approval_id, "decision": "allow"}).into()],
    )
    .await;
    admitted
        .await
        .unwrap()
        .expect("the wire decision admitted the call the typed service started");
    assert!(approval.pending().is_empty());
    assert_eq!(
        call(
            &branch_ctx,
            branch_instance,
            "approval",
            "pending",
            Vec::new()
        )
        .await,
        json!([])
    );
    host.close().await.unwrap();
}

#[tokio::test]
async fn permission_decide_and_update_match_the_typed_service() {
    let Fixture {
        host,
        session,
        branch_ctx,
        branch_instance,
        ..
    } = fixture(Arc::new(MockTools)).await;
    let permission = session
        .line("main")
        .and_then(|owner| owner.service::<Permission>())
        .unwrap();
    let request = DecisionRequest {
        call: ApprovalCallData {
            name: "echo".into(),
            input: Default::default(),
        },
        risk: None,
    };
    let typed = permission
        .decide(request.clone(), cancelled_fn(&CancellationToken::new()))
        .await
        .unwrap();
    let wire = call(
        &branch_ctx,
        branch_instance,
        "permission",
        "decide",
        vec![json!(&request).into(), never()],
    )
    .await;
    assert_eq!(serde_json::to_value(&typed).unwrap(), wire);
    let policy = PermissionPolicy {
        preset: PermissionPreset::FullAccess,
        ..Default::default()
    };
    let wire_version = call(
        &branch_ctx,
        branch_instance,
        "permission",
        "update",
        vec![json!(0).into(), json!(&policy).into()],
    )
    .await;
    let expected = session
        .line("main")
        .unwrap()
        .get::<dim_agent_capabilities::permission::PermissionState>()
        .unwrap();
    assert_eq!(wire_version, json!(expected.version));
    assert_eq!(expected.policy, policy);
    let after = call(
        &branch_ctx,
        branch_instance,
        "permission",
        "decide",
        vec![json!(&request).into(), never()],
    )
    .await;
    assert_eq!(after, json!({"decision": "allow"}));
    host.close().await.unwrap();
}

#[tokio::test]
async fn permission_admit_decision_and_advise_match_the_typed_service() {
    let Fixture {
        host,
        session,
        branch_ctx,
        branch_instance,
        ..
    } = fixture(Arc::new(MockTools)).await;
    let permission = session
        .line("main")
        .and_then(|owner| owner.service::<Permission>())
        .unwrap();
    permission
        .update(
            0,
            PermissionPolicy {
                preset: PermissionPreset::FullAccess,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    permission
        .advise(&branch_ctx, "faces-advisor".into(), |request| {
            let name = request.call.name;
            Box::pin(async move {
                Ok(AdviceReply::Ask {
                    reason: format!("advisor asked for {name}"),
                })
            })
        })
        .unwrap();

    let plain_request = DecisionRequest {
        call: ApprovalCallData {
            name: "echo".into(),
            input: Default::default(),
        },
        risk: None,
    };
    assert_eq!(
        permission
            .decide(
                plain_request.clone(),
                cancelled_fn(&CancellationToken::new())
            )
            .await
            .unwrap(),
        Decision::Allow
    );
    assert_eq!(
        call(
            &branch_ctx,
            branch_instance,
            "permission",
            "decide",
            vec![json!(&plain_request).into(), never()],
        )
        .await,
        json!({"decision": "allow"})
    );

    let admit_request = AdmitDecisionRequest {
        call: plain_request.call,
        risk: None,
        source: ApprovalSource::Host {
            operation_id: "faces".into(),
        },
    };
    let typed = permission
        .admit_decision(
            admit_request.clone(),
            cancelled_fn(&CancellationToken::new()),
        )
        .await
        .unwrap();
    assert_eq!(
        typed,
        DecisionReply {
            decision: Decision::Ask {
                reason: "advisor asked for echo".into(),
            },
            advisor_approval: true,
        }
    );
    let wire = call(
        &branch_ctx,
        branch_instance,
        "permission",
        "admitDecision",
        vec![json!(&admit_request).into(), never()],
    )
    .await;
    assert_eq!(serde_json::to_value(&typed).unwrap(), wire);

    let dispatch = branch_ctx
        .get_at::<dyn HostDispatch>(&host_key("permission").instance(branch_instance))
        .unwrap();
    let methods = dispatch.methods().unwrap();
    for method in ["decide", "admitDecision", "advise", "update"] {
        assert!(methods.get(method).is_some(), "missing {method}: {methods}");
    }
    let advise_error = dispatch
        .invoke(
            "advise",
            BridgeValue::List(vec![
                json!("wire-advisor").into(),
                BridgeValue::callback(|_| Ok(json!({"advice": "none"}).into())),
            ]),
        )
        .unwrap_err();
    assert!(
        advise_error
            .to_string()
            .contains("advise needs the calling row's context"),
        "permission.advise must be wired on HostDispatch with caller-row enforcement: {advise_error}"
    );
    host.close().await.unwrap();
}

#[tokio::test]
async fn approval_admit_matches_the_typed_service() {
    let Fixture {
        host,
        session,
        branch_ctx,
        branch_instance,
        ..
    } = fixture(Arc::new(MockTools)).await;
    let approval = session
        .line("main")
        .and_then(|owner| owner.service::<Approval>())
        .unwrap();
    let dispatch = branch_ctx
        .get_at::<dyn HostDispatch>(&host_key("approval").instance(branch_instance))
        .unwrap();
    let methods = dispatch.methods().unwrap();
    for method in ["admit", "decide", "pending", "pendingSummary"] {
        assert!(methods.get(method).is_some(), "missing {method}: {methods}");
    }
    let request = AdmitRequest::new(
        ApprovalCallData {
            name: "echo".into(),
            input: Default::default(),
        },
        ApprovalSource::Host {
            operation_id: "faces-wire-admit".into(),
        },
        None,
    );
    let wire_admit = {
        let dispatch = dispatch.clone();
        let request = request.clone();
        tokio::spawn(async move {
            let reply = dispatch
                .invoke(
                    "admit",
                    BridgeValue::List(vec![json!(&request).into(), never()]),
                )
                .unwrap();
            settle(reply).await
        })
    };
    let mut pending = Vec::new();
    for _ in 0..200 {
        pending = approval.pending();
        if !pending.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(pending.len(), 1);
    approval
        .decide(
            dim_agent_capabilities::permission::approval::DecideRequest::new(
                pending[0].approval_id.clone(),
                ApprovalDecision::Allow,
            ),
        )
        .await
        .unwrap();
    let settled = wire_admit.await.unwrap().unwrap();
    assert_eq!(decode_value::<Value>(settled).unwrap(), Value::Null);

    let wire_deny = {
        let dispatch = dispatch.clone();
        let request = request.clone();
        tokio::spawn(async move {
            let reply = dispatch
                .invoke(
                    "admit",
                    BridgeValue::List(vec![json!(&request).into(), never()]),
                )
                .unwrap();
            settle(reply).await
        })
    };
    let mut pending = Vec::new();
    for _ in 0..200 {
        pending = approval.pending();
        if !pending.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(pending.len(), 1);
    approval
        .decide(
            dim_agent_capabilities::permission::approval::DecideRequest::new(
                pending[0].approval_id.clone(),
                ApprovalDecision::Deny,
            ),
        )
        .await
        .unwrap();
    let denied = wire_deny.await.unwrap().unwrap_err();
    assert!(
        denied.to_string().contains("denied by user"),
        "expected denied error: {denied}"
    );

    let cancelled =
        BridgeValue::callback(|_| Ok(BridgeValue::future(async { Ok(json!(null).into()) })));
    let cancel_reply = dispatch
        .invoke(
            "admit",
            BridgeValue::List(vec![json!(&request).into(), cancelled]),
        )
        .unwrap();
    let cancelled_error = settle(cancel_reply).await.unwrap_err();
    assert!(
        cancelled_error.to_string().contains("cancelled"),
        "expected cancelled error: {cancelled_error}"
    );
    host.close().await.unwrap();
}

#[tokio::test]
async fn input_queue_withdraws_as_the_typed_service_does() {
    let Fixture {
        host,
        session,
        branch_ctx,
        branch_instance,
        ..
    } = fixture(Arc::new(MockTools)).await;
    let queue = session
        .line("main")
        .and_then(|owner| owner.service::<InputQueue>())
        .unwrap();
    let missing = InputWithdrawData {
        input_id: "not-held".into(),
        reason: None,
        steer: None,
    };
    let typed = queue.withdraw(missing.clone()).await.unwrap();
    let wire = call(
        &branch_ctx,
        branch_instance,
        "inputQueue",
        "withdraw",
        vec![json!(&missing).into()],
    )
    .await;
    assert_eq!(
        serde_json::to_value(typed).unwrap(),
        wire,
        "neither call writes for an input the queue does not hold"
    );
    assert_eq!(
        wire,
        json!({"status": "notHeld"}),
        "a withdrawal the queue does not hold answers its decision at the top level: {wire}"
    );
    for submission_id in ["faces-unknown", "rejected-steer"] {
        let mut replacement = InputMessageData::text("unchecked", Some(InputMode::Steer));
        replacement.submission_id = Some(submission_id.into());
        let command = InputWithdrawData {
            steer: Some(replacement),
            ..missing.clone()
        };
        let accepted = queue.withdraw(command.clone()).await.unwrap();
        assert!(matches!(
            accepted.withdrawal,
            dim_agent_capabilities::agent_loop::input_queue::Withdrawal::NotHeld
        ));
        let dispatch = branch_ctx
            .get_at::<dyn HostDispatch>(&host_key("inputQueue").instance(branch_instance))
            .unwrap();
        let reply = dispatch
            .invoke("withdraw", BridgeValue::List(vec![json!(command).into()]))
            .unwrap();
        let wire: serde_json::Value =
            decode_value(settle(reply).await.expect("the wire face answers"))
                .expect("the reply is data");
        assert_eq!(wire["status"], "notHeld", "{wire}");
    }
    assert!(
        session
            .lookup("main", "rejected-steer")
            .await
            .unwrap()
            .is_none()
    );
    host.close().await.unwrap();
}

#[tokio::test]
async fn input_queue_pending_answers_as_the_typed_service_does() {
    let Fixture {
        host,
        session,
        branch_ctx,
        branch_instance,
        ..
    } = fixture(Arc::new(MockTools)).await;
    let queue = session
        .line("main")
        .and_then(|owner| owner.service::<InputQueue>())
        .unwrap();
    let typed = queue
        .pending(PendingRequest {
            input_id: "not-held".into(),
            published_cutoff: None,
        })
        .await
        .unwrap();
    let wire = call(
        &branch_ctx,
        branch_instance,
        "inputQueue",
        "pending",
        vec![json!({"inputId": "not-held"}).into()],
    )
    .await;
    assert_eq!(serde_json::to_value(typed).unwrap(), wire);
    assert_eq!(wire, json!({"pending": false}));
    host.close().await.unwrap();
}

#[tokio::test]
async fn input_queue_update_answers_as_the_typed_service_does() {
    let Fixture {
        host,
        session,
        branch_ctx,
        branch_instance,
        ..
    } = fixture(Arc::new(MockTools)).await;
    let queue = session
        .line("main")
        .and_then(|owner| owner.service::<InputQueue>())
        .unwrap();
    let missing = InputUpdateRequest {
        input_id: "not-held".into(),
        user: UserInput {
            content: vec![ContentBlock::Text {
                text: "edited".into(),
            }],
        },
        references: Vec::new(),
    };
    let typed = queue.update(missing.clone()).await.unwrap();
    let wire = call(
        &branch_ctx,
        branch_instance,
        "inputQueue",
        "update",
        vec![json!(&missing).into()],
    )
    .await;
    assert_eq!(serde_json::to_value(&typed).unwrap(), wire);
    assert_eq!(wire, json!({"status": "notHeld"}));
    host.close().await.unwrap();
}

#[tokio::test]
async fn wait_returns_the_typed_result() {
    let Fixture {
        host,
        session,
        branch_ctx,
        branch_instance,
        ..
    } = fixture(Arc::new(MockTools)).await;
    let wait = session
        .line("main")
        .and_then(|owner| owner.service::<Wait>())
        .unwrap();
    let typed = wait
        .wait(WaitCallRequest {
            task_id: None,
            timeout_ms: 1,
        })
        .await
        .unwrap();
    let wire = call(
        &branch_ctx,
        branch_instance,
        "wait",
        "wait",
        vec![json!({"timeoutMs": 1}).into()],
    )
    .await;
    let WaitResult::Timeout { .. } = typed else {
        panic!("the typed wait timed out: {typed:?}");
    };
    assert_eq!(
        serde_json::to_value(&typed).unwrap()["reason"],
        wire["reason"],
        "both callers read the same end"
    );
    assert!(wire["waitedMs"].is_number(), "{wire}");
    let dispatch = branch_ctx
        .get_at::<dyn HostDispatch>(&host_key("wait").instance(branch_instance))
        .expect("wait is a face in the branch instance");
    let mut subscribed = dim_agent_capabilities::agent_loop::wait::subscribe(&wait);
    let mut wire_pending = Box::pin(settle(
        dispatch
            .invoke(
                "wait",
                BridgeValue::List(vec![json!({"timeoutMs": 300_000}).into()]),
            )
            .unwrap(),
    ));
    tokio::select! {
        result = &mut wire_pending => panic!("pending wire wait ended early: {result:?}"),
        _ = subscribed.subscribed() => {},
    }
    let duplicate = settle(
        dispatch
            .invoke(
                "wait",
                BridgeValue::List(vec![json!({"timeoutMs": 1}).into()]),
            )
            .unwrap(),
    )
    .await
    .expect_err("the pending wire wait owns the slot");
    assert_eq!(duplicate.code(), Some("AlreadyWaiting"));
    drop(wire_pending);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match wait
            .wait(WaitCallRequest {
                task_id: None,
                timeout_ms: 1,
            })
            .await
        {
            Ok(WaitResult::Timeout { .. }) => break,
            Err(WaitCallError::AlreadyWaiting) if tokio::time::Instant::now() < deadline => {
                tokio::task::yield_now().await;
            }
            other => panic!("dropping the wire call must release the single-wait slot: {other:?}"),
        }
    }
    let mut pending = Box::pin(wait.wait(WaitCallRequest {
        task_id: None,
        timeout_ms: 300_000,
    }));
    std::future::poll_fn(|cx| {
        assert!(std::future::Future::poll(pending.as_mut(), cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    assert_eq!(
        wait.wait(WaitCallRequest {
            task_id: None,
            timeout_ms: 1,
        })
        .await,
        Err(WaitCallError::AlreadyWaiting),
        "the pending native call must own the slot"
    );
    drop(pending);
    assert!(
        matches!(
            wait.wait(WaitCallRequest {
                task_id: None,
                timeout_ms: 1,
            })
            .await
            .unwrap(),
            WaitResult::Timeout { .. }
        ),
        "dropping the native call must release the single-wait slot"
    );
    host.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_line_takes_input_only_while_its_head_stands() {
    fn input(id: &str, text: &str) -> InputMessageData {
        InputMessageData {
            submission_id: Some(id.into()),
            ..InputMessageData::text(text, Some(InputMode::Queue))
        }
    }
    let Fixture { host, session, .. } = fixture(Arc::new(MockTools)).await;
    let head = session.sequence("main").unwrap();

    let written = session
        .line_of("main")
        .unwrap()
        .context()
        .input_if_head(input("test:head", "one"), head)
        .await
        .expect("the line's face takes inputIfHead");
    let written = serde_json::to_value(&*written.expect("a standing head commits")).unwrap();
    assert!(
        written["sequence"].is_u64(),
        "a standing head commits the input: {written}"
    );
    let sequence = written["sequence"].as_u64().unwrap();
    assert!(
        sequence > head,
        "the input commits behind the head the caller named: head {head}, event {written}"
    );
    let native = session
        .line_of("main")
        .unwrap()
        .context()
        .input(input("test:head", "one"))
        .await
        .unwrap()
        .event;
    assert_eq!(
        written,
        serde_json::to_value(&*native).unwrap(),
        "the face answers the event the binding answers"
    );

    let moved = session
        .line_of("main")
        .unwrap()
        .context()
        .input_if_head(input("test:moved", "two"), head)
        .await
        .expect("the face answers");
    assert!(
        moved.is_none(),
        "a fact behind the expected head writes nothing"
    );
    assert!(
        session
            .lookup("main", "test:moved")
            .await
            .unwrap()
            .is_none()
    );
    host.close().await.unwrap();
}

#[tokio::test]
async fn tool_host_executes_as_the_typed_port_does() {
    struct FaceTools;
    impl ToolDriver for FaceTools {
        fn definitions(&self) -> Vec<ToolDefinition> {
            MockTools.definitions()
        }
        fn resolve_write(
            &self,
            mut call: ToolCall,
            cancel: CancellationToken,
        ) -> HostFuture<'_, ToolCall> {
            Box::pin(async move {
                if call.name == "hold" {
                    cancel.cancelled().await;
                    return Err(HostError::Cancelled("resolve cancelled".into()));
                }
                call.input.insert("resolved".into(), json!(true));
                Ok(call)
            })
        }
        fn concurrency(&self, call: &ToolCall) -> ToolConcurrency {
            if call.name == "echo" {
                ToolConcurrency::Concurrent
            } else {
                ToolConcurrency::Exclusive
            }
        }
        fn execute(
            &self,
            call: ToolCall,
            context: ToolExecutionContext,
            cancel: CancellationToken,
        ) -> HostFuture<'_, ToolResult> {
            MockTools.execute(call, context, cancel)
        }
    }

    let tools = Arc::new(FaceTools);
    let Fixture {
        host,
        session_ctx,
        session_instance,
        ..
    } = fixture(tools.clone()).await;
    let typed_host = ToolHost::new(tools);
    let call_data = ToolCall {
        id: "call-1".into(),
        name: "echo".into(),
        input: json!({"text": "faces"}).as_object().unwrap().clone(),
    };
    let context = ToolExecutionContext {
        turn_id: "turn-1".into(),
        request_id: "request-1".into(),
        branch_id: "main".into(),
        env_cwd: None,
    };

    let typed = typed_host
        .execute(call_data.clone(), context.clone(), never_cancelled())
        .await
        .unwrap();
    let wire = call(
        &session_ctx,
        session_instance,
        "toolHost",
        "execute",
        vec![json!(&call_data).into(), json!(&context).into(), never()],
    )
    .await;
    assert_eq!(serde_json::to_value(&typed).unwrap(), wire);

    let typed_declarations = typed_host.declarations();
    let wire_declarations = call(
        &session_ctx,
        session_instance,
        "toolHost",
        "declarations",
        vec![],
    )
    .await;
    assert_eq!(
        serde_json::to_value(&typed_declarations).unwrap(),
        wire_declarations
    );

    let typed_resolved = typed_host
        .resolve_write(call_data.clone(), never_cancelled())
        .await
        .unwrap();
    let wire_resolved = call(
        &session_ctx,
        session_instance,
        "toolHost",
        "resolveWrite",
        vec![json!(&call_data).into(), never()],
    )
    .await;
    assert_eq!(
        serde_json::to_value(&typed_resolved).unwrap(),
        wire_resolved
    );
    assert_eq!(wire_resolved["input"]["resolved"], json!(true));

    let hold_call = ToolCall {
        id: "call-hold".into(),
        name: "hold".into(),
        input: serde_json::Map::new(),
    };
    let cancelled =
        BridgeValue::callback(|_| Ok(BridgeValue::future(async { Ok(json!(null).into()) })));
    let dispatch = session_ctx
        .get_at::<dyn HostDispatch>(&host_key("toolHost").instance(session_instance))
        .expect("toolHost is a face in the Session instance");
    let wire_cancelled = settle(
        dispatch
            .invoke(
                "resolveWrite",
                BridgeValue::List(vec![json!(&hold_call).into(), cancelled]),
            )
            .unwrap(),
    )
    .await
    .expect_err("resolveWrite respects caller cancellation");
    assert_eq!(wire_cancelled.code(), Some("Cancelled"));

    for sample in [call_data, hold_call] {
        let typed_order = typed_host.ordering(sample.clone());
        let wire_order = call(
            &session_ctx,
            session_instance,
            "toolHost",
            "ordering",
            vec![json!(&sample).into()],
        )
        .await;
        assert_eq!(serde_json::to_value(typed_order).unwrap(), wire_order);
    }

    host.close().await.unwrap();
}

struct GatedStreamModel {
    release: Arc<tokio::sync::Notify>,
}

impl ModelDriver for GatedStreamModel {
    fn invoke(
        &self,
        _request: Arc<ModelRequest>,
        _connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let release = self.release.clone();
        Box::pin(async move {
            let stream = futures_util::stream::unfold(
                (0u8, cancel, release),
                |(step, cancel, release)| async move {
                    match step {
                        0 => Some((
                            Ok(ModelChunk::MessageStart {
                                message_id: "msg-gated".into(),
                            }),
                            (1, cancel, release),
                        )),
                        1 => Some((Ok(ModelChunk::Text("hello".into())), (2, cancel, release))),
                        2 => {
                            tokio::select! {
                                () = cancel.cancelled() => return None,
                                () = release.notified() => {}
                            }
                            Some((Ok(ModelChunk::TextEnd), (3, cancel, release)))
                        }
                        3 => Some((
                            Ok(ModelChunk::Content(vec![MessagePart::Text {
                                provider_metadata: None,
                                text: "hello".into(),
                                start_time: None,
                                end_time: None,
                            }])),
                            (4, cancel, release),
                        )),
                        4 => Some((
                            Ok(ModelChunk::MessageStop {
                                message_id: "msg-gated".into(),
                                reason: ModelStopReason::EndTurn,
                            }),
                            (5, cancel, release),
                        )),
                        _ => None,
                    }
                },
            );
            Ok(Box::pin(stream) as ModelStream)
        })
    }
}

struct HoldUnload {
    agent_loop: rutis::host::Key<AgentLoop>,
    armed: Arc<std::sync::atomic::AtomicBool>,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

impl DynPlugin for HoldUnload {
    fn name(&self) -> &str {
        "HoldUnload"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.agent_loop.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let _ = ctx.require_at(&self.agent_loop)?;
            let armed = self.armed.clone();
            let entered = self.entered.clone();
            let release = self.release.clone();
            ctx.effect(move || async move {
                if armed.load(std::sync::atomic::Ordering::SeqCst) {
                    entered.notify_one();
                    release.notified().await;
                }
                Ok(())
            })?;
            Ok(Effect::Done)
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_loop_and_model_provider_faces_match_typed_methods_observe_and_report_wire_errors() {
    let release = Arc::new(tokio::sync::Notify::new());
    let branch_ctx = Arc::new(Mutex::new(None));
    let close_armed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let close_entered = Arc::new(tokio::sync::Notify::new());
    let close_release = Arc::new(tokio::sync::Notify::new());
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .process_value(Arc::new(ModelHost(Arc::new(GatedStreamModel {
            release: release.clone(),
        }))))
        .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))))
        .session_value(Arc::new(
            dim_agent_capabilities::history::HistoryRenderer::default(),
        ))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(None)))
        .session_value(Arc::new(CompactionStrategyHost(None)))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
    let branches = branch_ctx.clone();
    builder.require_feature(
        Feature::new("FaceProbe").branch("FaceProbeBranch", move |_| {
            Ok(Box::new(HandsItsContext {
                name: "FaceProbeBranch",
                slot: branches.clone(),
            }))
        }),
    );
    let armed = close_armed.clone();
    let entered = close_entered.clone();
    let release_close = close_release.clone();
    builder.require_feature(
        Feature::new("HoldUnload").branch("HoldUnload", move |names| {
            Ok(Box::new(HoldUnload {
                agent_loop: names.key()?,
                armed: armed.clone(),
                entered: entered.clone(),
                release: release_close.clone(),
            }))
        }),
    );
    defaults::install(&mut builder);
    let host = MinimalHost::start(&builder).await.unwrap();
    let session = host
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let branch_instance =
        group_instance(&session.branch_diagnostics("main").unwrap(), "BranchScope");
    let branch_ctx = branch_ctx.lock().unwrap().take().expect("the branch probe");

    let typed_loop = session
        .line("main")
        .and_then(|owner| owner.service::<AgentLoop>())
        .expect("agentLoop service");
    let typed_provider = session
        .line("main")
        .and_then(|owner| owner.service::<ModelProvider>())
        .expect("modelProvider service");

    let wire_state = call(&branch_ctx, branch_instance, "agentLoop", "state", vec![]).await;
    assert_eq!(
        wire_state,
        serde_json::to_value(typed_loop.state()).unwrap()
    );
    assert_eq!(wire_state, json!({"phase": "idle"}));

    let wire_progress = call(
        &branch_ctx,
        branch_instance,
        "modelProvider",
        "progress",
        vec![],
    )
    .await;
    assert_eq!(
        wire_progress,
        serde_json::to_value(typed_provider.progress()).unwrap()
    );
    assert_eq!(wire_progress["text"], json!(""));

    let idle_stop = call(
        &branch_ctx,
        branch_instance,
        "agentLoop",
        "stopTurn",
        vec![json!("turn-none").into(), json!("idle check").into()],
    )
    .await;
    assert_eq!(idle_stop, json!(null));
    assert_eq!(
        typed_loop
            .stop_turn("turn-none".into(), "idle check".into())
            .unwrap(),
        None
    );

    let (loop_tx, mut loop_rx) = tokio::sync::mpsc::unbounded_channel::<LoopSnapshot>();
    let loop_stop = CancellationToken::new();
    let typed_loop_observe = {
        let typed_loop = typed_loop.clone();
        let loop_stop = loop_stop.clone();
        tokio::spawn(async move {
            let read = typed_loop.clone();
            typed_loop
                .observe(
                    Arc::new(move |snapshot| {
                        let _ = read.state();
                        let _ = loop_tx.send(snapshot);
                        Box::pin(async { Ok(()) })
                    }),
                    cancelled_fn(&loop_stop),
                )
                .await;
        })
    };

    let (wire_loop_tx, mut wire_loop_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let wire_loop_stop = CancellationToken::new();
    let wire_loop_observe = {
        let dispatch = branch_ctx
            .get_at::<dyn HostDispatch>(&host_key("agentLoop").instance(branch_instance))
            .expect("agentLoop HostDispatch");
        let stop = wire_loop_stop.clone();
        tokio::spawn(async move {
            let listener = BridgeValue::callback(move |args| {
                let BridgeValue::List(mut items) = args else {
                    panic!("expected callback args list");
                };
                let value = decode_value(items.remove(0)).unwrap();
                let _ = wire_loop_tx.send(value);
                Ok(BridgeValue::future(async { Ok(json!(null).into()) }))
            });
            let cancelled = BridgeValue::callback(move |_| {
                let stop = stop.clone();
                Ok(BridgeValue::future(async move {
                    stop.cancelled().await;
                    Ok(json!(null).into())
                }))
            });
            let reply = dispatch
                .invoke("observe", BridgeValue::List(vec![listener, cancelled]))
                .unwrap();
            settle(reply).await.unwrap();
        })
    };

    let (prov_tx, mut prov_rx) = tokio::sync::mpsc::unbounded_channel::<ModelProgress>();
    let prov_stop = CancellationToken::new();
    let typed_prov_observe = {
        let typed_provider = typed_provider.clone();
        let prov_stop = prov_stop.clone();
        tokio::spawn(async move {
            let read = typed_provider.clone();
            typed_provider
                .observe(
                    Arc::new(move |progress| {
                        let _ = read.progress();
                        let _ = prov_tx.send(progress);
                        Box::pin(async { Ok(()) })
                    }),
                    cancelled_fn(&prov_stop),
                )
                .await;
        })
    };

    let (wire_prov_tx, mut wire_prov_rx) = tokio::sync::mpsc::unbounded_channel::<Value>();
    let wire_prov_stop = CancellationToken::new();
    let wire_prov_observe = {
        let dispatch = branch_ctx
            .get_at::<dyn HostDispatch>(&host_key("modelProvider").instance(branch_instance))
            .expect("modelProvider HostDispatch");
        let stop = wire_prov_stop.clone();
        tokio::spawn(async move {
            let listener = BridgeValue::callback(move |args| {
                let BridgeValue::List(mut items) = args else {
                    panic!("expected callback args list");
                };
                let value = decode_value(items.remove(0)).unwrap();
                let _ = wire_prov_tx.send(value);
                Ok(BridgeValue::future(async { Ok(json!(null).into()) }))
            });
            let cancelled = BridgeValue::callback(move |_| {
                let stop = stop.clone();
                Ok(BridgeValue::future(async move {
                    stop.cancelled().await;
                    Ok(json!(null).into())
                }))
            });
            let reply = dispatch
                .invoke("observe", BridgeValue::List(vec![listener, cancelled]))
                .unwrap();
            settle(reply).await.unwrap();
        })
    };

    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), loop_rx.recv())
            .await
            .unwrap()
            .unwrap()
            .phase,
        LoopPhase::Idle
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), wire_loop_rx.recv())
            .await
            .unwrap()
            .unwrap(),
        json!({"phase": "idle"})
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), prov_rx.recv())
            .await
            .unwrap()
            .unwrap()
            .text,
        ""
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), wire_prov_rx.recv())
            .await
            .unwrap()
            .unwrap()["text"],
        json!("")
    );

    session
        .submit("hi".into(), InputMode::Queue, "main")
        .await
        .unwrap();

    let running = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snapshot = loop_rx.recv().await.unwrap();
            if snapshot.phase == LoopPhase::Running && snapshot.turn_id.is_some() {
                return snapshot;
            }
        }
    })
    .await
    .expect("typed agentLoop.observe saw Running");
    let turn_id = running.turn_id.clone().expect("running turn_id");

    let wire_running = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let value = wire_loop_rx.recv().await.unwrap();
            if value["phase"] == json!("running") && value["turnId"] == json!(turn_id) {
                return value;
            }
        }
    })
    .await
    .expect("wire agentLoop.observe saw Running");
    assert_eq!(
        wire_running,
        call(&branch_ctx, branch_instance, "agentLoop", "state", vec![]).await
    );

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if prov_rx.recv().await.unwrap().text == "hello" {
                return;
            }
        }
    })
    .await
    .expect("typed modelProvider.observe saw streamed text");
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if wire_prov_rx.recv().await.unwrap()["text"] == json!("hello") {
                return;
            }
        }
    })
    .await
    .expect("wire modelProvider.observe saw streamed text");
    assert_eq!(
        call(
            &branch_ctx,
            branch_instance,
            "modelProvider",
            "progress",
            vec![],
        )
        .await["text"],
        json!("hello")
    );

    let stopped = call(
        &branch_ctx,
        branch_instance,
        "agentLoop",
        "stopTurn",
        vec![json!(&turn_id).into(), json!("wire stop").into()],
    )
    .await;
    assert!(
        stopped.as_u64().is_some_and(|seq| seq > 0),
        "agentLoop.stopTurn returns committed sequence: {stopped}"
    );
    session.idle("main").await.unwrap();
    assert_eq!(typed_loop.state().phase, LoopPhase::Idle);
    assert_eq!(typed_provider.progress().text, "");

    let compact_seq = call(&branch_ctx, branch_instance, "agentLoop", "compact", vec![])
        .await
        .as_u64()
        .expect("agentLoop.compact returns command sequence");
    assert!(compact_seq > 0);
    session.idle("main").await.unwrap();

    wire_loop_stop.cancel();
    wire_prov_stop.cancel();
    tokio::time::timeout(Duration::from_secs(2), wire_loop_observe)
        .await
        .expect("cancelled wire agentLoop.observe ends")
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), wire_prov_observe)
        .await
        .expect("cancelled wire modelProvider.observe ends")
        .unwrap();

    let old_loop_dispatch = branch_ctx
        .get_at::<dyn HostDispatch>(&host_key("agentLoop").instance(branch_instance))
        .expect("pre-reload agentLoop HostDispatch");
    host.loader().restart("Loop").await.unwrap();
    host.loader().restart("ModelProvider").await.unwrap();

    tokio::time::timeout(Duration::from_secs(2), typed_loop_observe)
        .await
        .expect("reloaded agentLoop.observe ends")
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), typed_prov_observe)
        .await
        .expect("reloaded modelProvider.observe ends")
        .unwrap();

    let reload_typed_compact = typed_loop
        .compact()
        .expect_err("pre-reload typed AgentLoop::compact fails");
    assert!(matches!(
        reload_typed_compact,
        LoopOperationError::Reloading { .. }
    ));
    assert_eq!(
        serde_json::to_value(&reload_typed_compact).unwrap()["code"],
        json!("reloading")
    );
    let reload_typed_stop = typed_loop
        .stop_turn("t1".into(), "why".into())
        .expect_err("pre-reload typed AgentLoop::stop_turn fails");
    assert!(matches!(
        reload_typed_stop,
        LoopOperationError::Reloading { .. }
    ));
    assert_eq!(
        serde_json::to_value(&LoopOperationError::Commit {
            message: "disk".into(),
        })
        .unwrap()["code"],
        json!("commit")
    );

    let unavailable_compact = old_loop_dispatch
        .invoke("compact", BridgeValue::List(vec![]))
        .expect_err("unloaded HostDispatch rejects invoke with unavailable");
    assert_eq!(
        unavailable_compact.code(),
        Some(rutis_bridge::session::code::UNAVAILABLE)
    );

    session.idle("main").await.unwrap();
    let current_loop_dispatch = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(dispatch) = branch_ctx
                .get_at::<dyn HostDispatch>(&host_key("agentLoop").instance(branch_instance))
            {
                return dispatch;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("reloaded agentLoop HostDispatch");
    let current_loop = session
        .line("main")
        .and_then(|owner| owner.service::<AgentLoop>())
        .expect("reloaded agentLoop service");
    let current_provider = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(provider) = session
                .line("main")
                .and_then(|owner| owner.service::<ModelProvider>())
            {
                return provider;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("reloaded modelProvider service");
    let close_loop_observe = {
        let current_loop = current_loop.clone();
        tokio::spawn(async move {
            current_loop
                .observe(Arc::new(|_| Box::pin(async { Ok(()) })), never_cancelled())
                .await;
        })
    };
    let close_prov_observe = tokio::spawn(async move {
        current_provider
            .observe(Arc::new(|_| Box::pin(async { Ok(()) })), never_cancelled())
            .await;
    });

    close_armed.store(true, std::sync::atomic::Ordering::SeqCst);
    let closing = tokio::spawn(async move { host.close().await.unwrap() });
    tokio::time::timeout(Duration::from_secs(2), close_entered.notified())
        .await
        .expect("branch entered closing before Loop unloaded");

    let closed_compact = current_loop_dispatch
        .invoke("compact", BridgeValue::List(vec![]))
        .expect_err("closing agentLoop.compact returns wire closed error");
    assert_eq!(closed_compact.code(), Some("closed"));

    let closed_stop = current_loop_dispatch
        .invoke(
            "stopTurn",
            BridgeValue::List(vec![json!("t1").into(), json!("why").into()]),
        )
        .expect_err("closing agentLoop.stopTurn returns wire closed error");
    assert_eq!(closed_stop.code(), Some("closed"));

    close_release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), closing)
        .await
        .expect("host.close completes")
        .unwrap();

    tokio::time::timeout(Duration::from_secs(2), close_loop_observe)
        .await
        .expect("agentLoop.observe ends on close")
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), close_prov_observe)
        .await
        .expect("modelProvider.observe ends on close")
        .unwrap();

    let closed_typed = current_loop
        .compact()
        .expect_err("closed typed AgentLoop::compact fails");
    assert!(matches!(closed_typed, LoopOperationError::Closed { .. }));
    let unavailable_after_close = current_loop_dispatch
        .invoke("compact", BridgeValue::List(vec![]))
        .expect_err("unloaded HostDispatch after close returns unavailable");
    assert_eq!(
        unavailable_after_close.code(),
        Some(rutis_bridge::session::code::UNAVAILABLE)
    );
}

struct MutablePromptSources {
    entries:
        Mutex<std::collections::BTreeMap<String, std::result::Result<Option<PromptEntry>, String>>>,
}

impl LoadPrompt for MutablePromptSources {
    fn load(
        &self,
        target: PromptSourceTarget,
        _cancel: CancellationToken,
    ) -> HostFuture<'_, Option<PromptEntry>> {
        let reply = self.entries.lock().unwrap().get(&target.source).cloned();
        Box::pin(async move {
            match reply {
                Some(Ok(entry)) => Ok(entry),
                Some(Err(message)) => Err(HostError::failed(message)),
                None => Ok(None),
            }
        })
    }
}

struct SimpleContextModel;

impl ContextCounter for SimpleContextModel {
    fn algorithm(&self) -> &str {
        "faces-simple"
    }
    fn fixed(
        &self,
        system: Option<&SystemPrompt>,
        tools: Option<&[ToolDefinition]>,
    ) -> ContextContribution {
        ContextContribution {
            serialized_bytes: system.map_or(0, |s| serde_json::to_vec(s).unwrap().len() as u64)
                + tools.map_or(0, |t| serde_json::to_vec(t).unwrap().len() as u64),
            images: 0,
        }
    }
    fn message(&self, message: &Message) -> ContextContribution {
        ContextContribution {
            serialized_bytes: serde_json::to_vec(message).unwrap().len() as u64,
            images: 0,
        }
    }
    fn estimate(&self, contribution: ContextContribution) -> f64 {
        (contribution.serialized_bytes as f64 / 4.0).max(1.0)
    }
}

impl ContextModel for SimpleContextModel {
    fn context_window(&self) -> f64 {
        4_096.0
    }
    fn output_tokens(&self) -> f64 {
        512.0
    }
    fn threshold_tokens(&self) -> f64 {
        3_000.0
    }
    fn count_tokens(&self, request: &ModelRequest) -> f64 {
        (serde_json::to_vec(&request.messages).unwrap().len() as f64 / 4.0).max(1.0)
    }
    fn contribution_counter(&self) -> Option<&dyn ContextCounter> {
        Some(self)
    }
}

struct SimpleCompactionStrategy;

impl CompactionStrategy for SimpleCompactionStrategy {
    fn name(&self) -> &str {
        "faces-simple"
    }
    fn replacement_size(&self, _model: &dyn ContextModel, _budget: f64) -> f64 {
        64.0
    }
    fn compact(
        &self,
        _input: CompactionInput,
        _cancel: CancellationToken,
    ) -> HostFuture<'_, StrategyOutcome> {
        Box::pin(async { Err(HostError::failed("unused in faces test")) })
    }
}

#[derive(Default)]
struct ControlledContextResolver {
    fail: std::sync::atomic::AtomicBool,
    hold: std::sync::atomic::AtomicBool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

impl ResolveContextModel for ControlledContextResolver {
    fn resolve(
        &self,
        _request: Arc<ModelRequest>,
        cancel: CancellationToken,
    ) -> HostFuture<'_, Arc<dyn ContextModel>> {
        Box::pin(async move {
            if self.hold.load(std::sync::atomic::Ordering::SeqCst) {
                self.entered.notify_one();
                tokio::select! {
                    _ = cancel.cancelled() => return Err(HostError::Cancelled("held resolve cancelled".into())),
                    _ = self.release.notified() => {}
                }
            }
            if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(HostError::failed("context model unavailable"));
            }
            Ok(Arc::new(SimpleContextModel) as Arc<dyn ContextModel>)
        })
    }
}

struct HoldPromptAndContextUnload {
    prompt: rutis::host::Key<Prompt>,
    context: rutis::host::Key<ContextPreparation>,
    armed: Arc<std::sync::atomic::AtomicBool>,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

impl DynPlugin for HoldPromptAndContextUnload {
    fn name(&self) -> &str {
        "HoldPromptAndContextUnload"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.prompt.erase(), self.context.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let _ = ctx.require_at(&self.prompt)?;
            let _ = ctx.require_at(&self.context)?;
            let armed = self.armed.clone();
            let entered = self.entered.clone();
            let release = self.release.clone();
            ctx.effect(move || async move {
                if armed.load(std::sync::atomic::Ordering::SeqCst) {
                    entered.notify_one();
                    release.notified().await;
                }
                Ok(())
            })?;
            Ok(Effect::Done)
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prompt_and_context_preparation_faces_match_typed_methods_and_report_wire_errors() {
    let branch_ctx = Arc::new(Mutex::new(None));
    let close_armed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let close_entered = Arc::new(tokio::sync::Notify::new());
    let close_release = Arc::new(tokio::sync::Notify::new());
    let scope = PromptScope::Branch {
        timeline: "main".into(),
    };
    let entry = |source: &str, version: &str, body: &str| PromptEntry {
        source: source.into(),
        version: version.into(),
        body: body.into(),
        scope: scope.clone(),
        delivery: PromptDelivery::Context,
        order: 10,
    };
    let target = |source: &str| PromptSourceTarget {
        source: source.into(),
        scope: scope.clone(),
    };
    let prompt_host = Arc::new(MutablePromptSources {
        entries: Mutex::new(std::collections::BTreeMap::from([
            ("loaded".into(), Ok(Some(entry("loaded", "1", "loaded v1")))),
            ("broken".into(), Err("boom".into())),
        ])),
    });
    let resolver = Arc::new(ControlledContextResolver::default());

    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .process_value(Arc::new(ModelHost(Arc::new(EchoModel))))
        .session_value(Arc::new(ToolHost::new(Arc::new(MockTools))))
        .session_value(Arc::new(
            dim_agent_capabilities::history::HistoryRenderer::default(),
        ))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(Some(resolver.clone()))))
        .session_value(Arc::new(CompactionStrategyHost(Some(Arc::new(
            SimpleCompactionStrategy,
        )))))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
    let branches = branch_ctx.clone();
    builder.require_feature(
        Feature::new("FaceProbe").branch("FaceProbeBranch", move |_| {
            Ok(Box::new(HandsItsContext {
                name: "FaceProbeBranch",
                slot: branches.clone(),
            }))
        }),
    );
    let armed = close_armed.clone();
    let entered = close_entered.clone();
    let release_close = close_release.clone();
    builder.require_feature(Feature::new("HoldPromptAndContextUnload").branch(
        "HoldPromptAndContextUnload",
        move |names| {
            Ok(Box::new(HoldPromptAndContextUnload {
                prompt: names.key()?,
                context: names.key()?,
                armed: armed.clone(),
                entered: entered.clone(),
                release: release_close.clone(),
            }))
        },
    ));
    defaults::install_with_prompt(&mut builder, prompt_host.clone(), None);
    let host = MinimalHost::start(&builder).await.unwrap();
    let session = host
        .create_session(SessionConfig::default(), Default::default())
        .await
        .unwrap();
    let branch_instance =
        group_instance(&session.branch_diagnostics("main").unwrap(), "BranchScope");
    let branch_ctx = branch_ctx.lock().unwrap().take().expect("the branch probe");

    let typed_prompt = session
        .line("main")
        .and_then(|owner| owner.service::<Prompt>())
        .expect("prompt service");
    let typed_context = session
        .line("main")
        .and_then(|owner| owner.service::<ContextPreparation>())
        .expect("contextPreparation service");
    let prompt_dispatch = branch_ctx
        .get_at::<dyn HostDispatch>(&host_key("prompt").instance(branch_instance))
        .expect("prompt HostDispatch");
    let context_dispatch = branch_ctx
        .get_at::<dyn HostDispatch>(&host_key("contextPreparation").instance(branch_instance))
        .expect("contextPreparation HostDispatch");
    let routed = host.routed_session(session.id()).expect("routed session");

    let typed_unconfigured = typed_context
        .usage()
        .await
        .expect_err("usage before model config fails");
    assert!(matches!(
        typed_unconfigured,
        ContextUsageError::NotConfigured { .. }
    ));
    let wire_unconfigured = settle(
        context_dispatch
            .invoke("usage", BridgeValue::List(vec![]))
            .unwrap(),
    )
    .await
    .expect_err("wire usage before model config fails");
    assert_eq!(wire_unconfigured.code(), Some("not_configured"));

    let model = ModelSelection {
        provider_id: "test".into(),
        model_id: "faces".into(),
        capability_snapshot: None,
        config: None,
        metadata: None,
    };
    let wire_adopted = call(
        &branch_ctx,
        branch_instance,
        "prompt",
        "configure",
        vec![
            serde_json::to_value(PromptConfigure {
                model: Some(model.clone()),
                sources: vec![PromptSourceAdoption {
                    target: target("given"),
                    entry: Some(entry("given", "1", "given v1")),
                    version: Some(1),
                }],
                reload: vec![target("loaded")],
            })
            .unwrap()
            .into(),
        ],
    )
    .await;
    assert_eq!(wire_adopted, json!("adopted"));
    assert_eq!(typed_prompt.adopted_version(target("given")), Some(1));
    assert_eq!(
        call(
            &branch_ctx,
            branch_instance,
            "prompt",
            "adoptedVersion",
            vec![serde_json::to_value(target("given")).unwrap().into()],
        )
        .await,
        json!(1)
    );
    let snap = session
        .line("main")
        .unwrap()
        .get::<PromptSnapshot>()
        .unwrap();
    assert_eq!(
        snap.entries
            .get(&("given".into(), scope.clone()))
            .map(|e| e.body.as_str()),
        Some("given v1")
    );
    assert_eq!(
        snap.entries
            .get(&("loaded".into(), scope.clone()))
            .map(|e| e.body.as_str()),
        Some("loaded v1")
    );

    prompt_host
        .entries
        .lock()
        .unwrap()
        .insert("loaded".into(), Ok(Some(entry("loaded", "2", "loaded v2"))));
    let routed_reload = routed
        .scope()
        .line_call(LineCall::new(
            "main",
            "prompt",
            "configure",
            vec![
                serde_json::to_value(PromptConfigure {
                    reload: vec![target("loaded")],
                    ..Default::default()
                })
                .unwrap(),
            ],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(routed_reload, json!("adopted"));
    assert_eq!(
        session
            .line("main")
            .unwrap()
            .get::<PromptSnapshot>()
            .unwrap()
            .entries
            .get(&("loaded".into(), scope.clone()))
            .map(|e| e.body.as_str()),
        Some("loaded v2")
    );

    let wire_withdraw = call(
        &branch_ctx,
        branch_instance,
        "prompt",
        "configure",
        vec![
            serde_json::to_value(PromptConfigure {
                sources: vec![PromptSourceAdoption {
                    target: target("given"),
                    entry: None,
                    version: Some(2),
                }],
                ..Default::default()
            })
            .unwrap()
            .into(),
        ],
    )
    .await;
    assert_eq!(wire_withdraw, json!("adopted"));
    assert_eq!(typed_prompt.adopted_version(target("given")), Some(2));
    assert!(
        !session
            .line("main")
            .unwrap()
            .get::<PromptSnapshot>()
            .unwrap()
            .entries
            .contains_key(&("given".into(), scope.clone()))
    );

    let stale = call(
        &branch_ctx,
        branch_instance,
        "prompt",
        "configure",
        vec![
            serde_json::to_value(PromptConfigure {
                sources: vec![PromptSourceAdoption {
                    target: target("given"),
                    entry: Some(entry("given", "1", "stale")),
                    version: Some(1),
                }],
                ..Default::default()
            })
            .unwrap()
            .into(),
        ],
    )
    .await;
    assert_eq!(stale, json!("superseded"));

    let dup_request = PromptConfigure {
        sources: vec![PromptSourceAdoption {
            target: target("loaded"),
            entry: None,
            version: None,
        }],
        reload: vec![target("loaded")],
        model: None,
    };
    let wire_dup = settle(
        prompt_dispatch
            .invoke(
                "configure",
                BridgeValue::List(vec![serde_json::to_value(&dup_request).unwrap().into()]),
            )
            .unwrap(),
    )
    .await
    .expect_err("duplicate target fails with invalid_input");
    assert_eq!(wire_dup.code(), Some("invalid_input"));
    assert!(matches!(
        typed_prompt.configure(dup_request).await,
        Err(PromptConfigureError::InvalidInput { .. })
    ));

    let broken_request = PromptConfigure {
        reload: vec![target("broken")],
        ..Default::default()
    };
    let wire_broken = settle(
        prompt_dispatch
            .invoke(
                "configure",
                BridgeValue::List(vec![serde_json::to_value(&broken_request).unwrap().into()]),
            )
            .unwrap(),
    )
    .await
    .expect_err("failing source fails with source_failed");
    assert_eq!(wire_broken.code(), Some("source_failed"));
    assert!(matches!(
        typed_prompt.configure(broken_request).await,
        Err(PromptConfigureError::SourceFailed { .. })
    ));

    let wire_not_ready = settle(
        context_dispatch
            .invoke("usage", BridgeValue::List(vec![]))
            .unwrap(),
    )
    .await
    .expect_err("usage before first model request returns not_ready");
    assert_eq!(wire_not_ready.code(), Some("not_ready"));
    assert!(matches!(
        typed_context.usage().await,
        Err(ContextUsageError::NotReady { .. })
    ));

    session
        .submit("hello".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();

    let _warm = typed_context.usage().await.unwrap();
    let typed_usage = typed_context.usage().await.unwrap();
    let wire_usage: ContextUsage = serde_json::from_value(
        call(
            &branch_ctx,
            branch_instance,
            "contextPreparation",
            "usage",
            vec![],
        )
        .await,
    )
    .unwrap();
    let routed_usage: ContextUsage = serde_json::from_value(
        routed
            .scope()
            .line_call(LineCall::new("main", "contextPreparation", "usage", vec![]))
            .await
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(wire_usage.through, typed_usage.through);
    assert_eq!(wire_usage.context_window, typed_usage.context_window);
    assert_eq!(
        wire_usage.estimated_input_tokens,
        typed_usage.estimated_input_tokens
    );
    assert_eq!(routed_usage.through, typed_usage.through);

    resolver
        .hold
        .store(true, std::sync::atomic::Ordering::SeqCst);
    resolver
        .fail
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let model_v2 = ModelSelection {
        model_id: "faces-v2".into(),
        ..model
    };
    typed_prompt
        .configure(PromptConfigure {
            model: Some(model_v2),
            ..Default::default()
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), resolver.entered.notified())
        .await
        .expect("context usage entered held resolver");
    {
        let pending_usage = settle(
            context_dispatch
                .invoke("usage", BridgeValue::List(vec![]))
                .unwrap(),
        );
        tokio::pin!(pending_usage);
        assert!(
            tokio::time::timeout(Duration::from_millis(30), &mut pending_usage)
                .await
                .is_err(),
            "usage waits while resolver is held"
        );
    }
    resolver
        .hold
        .store(false, std::sync::atomic::Ordering::SeqCst);
    resolver.release.notify_waiters();
    let wire_model_err = settle(
        context_dispatch
            .invoke("usage", BridgeValue::List(vec![]))
            .unwrap(),
    )
    .await
    .expect_err("failing context model reports wire model error");
    assert_eq!(wire_model_err.code(), Some("model"));
    assert!(matches!(
        typed_context.usage().await,
        Err(ContextUsageError::Model { .. })
    ));

    host.loader().restart("ContextPreparation").await.unwrap();

    let reload_prompt = typed_prompt
        .configure(PromptConfigure::default())
        .await
        .expect_err("pre-reload typed Prompt::configure fails");
    assert!(
        matches!(reload_prompt, PromptConfigureError::Reloading { .. }),
        "{reload_prompt:?}"
    );
    assert_eq!(
        serde_json::to_value(&reload_prompt).unwrap()["code"],
        json!("reloading")
    );
    let reload_context = typed_context
        .usage()
        .await
        .expect_err("pre-reload typed ContextPreparation::usage fails");
    assert!(
        matches!(reload_context, ContextUsageError::Reloading { .. }),
        "{reload_context:?}"
    );
    assert_eq!(
        serde_json::to_value(&reload_context).unwrap()["code"],
        json!("reloading")
    );
    let unavailable_prompt = prompt_dispatch
        .invoke(
            "configure",
            BridgeValue::List(vec![
                serde_json::to_value(PromptConfigure::default())
                    .unwrap()
                    .into(),
            ]),
        )
        .expect_err("unloaded prompt HostDispatch rejects with unavailable");
    assert_eq!(
        unavailable_prompt.code(),
        Some(rutis_bridge::session::code::UNAVAILABLE)
    );
    let unavailable_context = context_dispatch
        .invoke("usage", BridgeValue::List(vec![]))
        .expect_err("unloaded contextPreparation HostDispatch rejects with unavailable");
    assert_eq!(
        unavailable_context.code(),
        Some(rutis_bridge::session::code::UNAVAILABLE)
    );

    let current_prompt_dispatch = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(dispatch) =
                branch_ctx.get_at::<dyn HostDispatch>(&host_key("prompt").instance(branch_instance))
            {
                return dispatch;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("reloaded prompt HostDispatch");
    let current_context_dispatch = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(dispatch) = branch_ctx.get_at::<dyn HostDispatch>(
                &host_key("contextPreparation").instance(branch_instance),
            ) {
                return dispatch;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("reloaded contextPreparation HostDispatch");
    let current_prompt = session
        .line("main")
        .and_then(|owner| owner.service::<Prompt>())
        .expect("reloaded prompt service");
    let current_context = session
        .line("main")
        .and_then(|owner| owner.service::<ContextPreparation>())
        .expect("reloaded contextPreparation service");

    close_armed.store(true, std::sync::atomic::Ordering::SeqCst);
    let closing = tokio::spawn(async move { host.close().await.unwrap() });
    tokio::time::timeout(Duration::from_secs(2), close_entered.notified())
        .await
        .expect("branch entered closing before Prompt/ContextPreparation unloaded");

    let closed_prompt_wire = settle(
        current_prompt_dispatch
            .invoke(
                "configure",
                BridgeValue::List(vec![
                    serde_json::to_value(PromptConfigure::default())
                        .unwrap()
                        .into(),
                ]),
            )
            .unwrap(),
    )
    .await
    .expect_err("closing prompt.configure returns wire closed error");
    assert_eq!(closed_prompt_wire.code(), Some("closed"));
    let closed_context_wire = settle(
        current_context_dispatch
            .invoke("usage", BridgeValue::List(vec![]))
            .unwrap(),
    )
    .await
    .expect_err("closing contextPreparation.usage returns wire closed error");
    assert_eq!(closed_context_wire.code(), Some("closed"));

    close_release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), closing)
        .await
        .expect("host.close completes")
        .unwrap();

    assert!(matches!(
        current_prompt.configure(PromptConfigure::default()).await,
        Err(PromptConfigureError::Closed { .. })
    ));
    assert!(matches!(
        current_context.usage().await,
        Err(ContextUsageError::Closed { .. })
    ));
    assert_eq!(
        current_prompt_dispatch
            .invoke(
                "configure",
                BridgeValue::List(vec![
                    serde_json::to_value(PromptConfigure::default())
                        .unwrap()
                        .into()
                ]),
            )
            .expect_err("unloaded prompt HostDispatch after close returns unavailable")
            .code(),
        Some(rutis_bridge::session::code::UNAVAILABLE)
    );
    assert_eq!(
        current_context_dispatch
            .invoke("usage", BridgeValue::List(vec![]))
            .expect_err("unloaded contextPreparation HostDispatch after close returns unavailable")
            .code(),
        Some(rutis_bridge::session::code::UNAVAILABLE)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn registration_faces_match_binding_and_wire_contracts() {
    use dim_agent_capabilities::{
        agent_loop::input_queue::{
            SubmitCheckError, SubmitCheckReply, SubmitCheckRequest, SubmitChecks, SubmitEntry,
        },
        prompt::guide::{GuideComposeRequest, GuideEntries, GuideEntry, GuideScope},
        tool_registry::{ResolveWrite, RunCall, ToolRegistry, ToolSourcesView},
    };

    let Fixture {
        host,
        session,
        session_ctx,
        session_instance,
        ..
    } = fixture(Arc::new(MockTools)).await;

    let checks = session.session_service::<SubmitChecks>().unwrap();
    let checks_dispatch = session_ctx
        .get_at::<dyn HostDispatch>(&host_key("submitChecks").instance(session_instance))
        .expect("submitChecks HostDispatch");
    let cancel_entered = Arc::new(tokio::sync::Notify::new());
    let cancel_entered_cb = cancel_entered.clone();
    let cancel_seen = Arc::new(tokio::sync::Notify::new());
    let cancel_seen_cb = cancel_seen.clone();
    checks
        .register(&session_ctx, "parity".into(), move |request, cancelled| {
            let cancel_entered = cancel_entered_cb.clone();
            let cancel_seen = cancel_seen_cb.clone();
            Box::pin(async move {
                match request.entry {
                    SubmitEntry::Steer => {
                        cancel_entered.notify_one();
                        cancelled.cancelled().await;
                        cancel_seen.notify_one();
                        Ok(SubmitCheckReply::Proceed {
                            blocks: Vec::new(),
                            warnings: Vec::new(),
                        })
                    }
                    SubmitEntry::Branch => Ok(SubmitCheckReply::Block {
                        message: "blocked in parity".into(),
                    }),
                    SubmitEntry::Submit => Ok(SubmitCheckReply::Proceed {
                        blocks: vec!["<dim-hooks kind=\"prompt-submit\">after</dim-hooks>".into()],
                        warnings: vec!["note".into()],
                    }),
                }
            })
        })
        .unwrap();
    let submit_req = SubmitCheckRequest {
        entry: SubmitEntry::Submit,
        branch_id: "main".into(),
        user: Some(UserInput {
            content: vec![ContentBlock::Text {
                text: "operator".into(),
            }],
        }),
        mode: InputMode::Queue,
        references: Vec::new(),
    };
    let direct_check = checks
        .check(submit_req.clone(), cancelled_on(&CancellationToken::new()))
        .await
        .unwrap();
    let wire_check = settle(
        checks_dispatch
            .invoke(
                "check",
                BridgeValue::List(vec![
                    serde_json::to_value(&submit_req).unwrap().into(),
                    BridgeValue::callback(|_| {
                        Ok(BridgeValue::future(std::future::pending::<
                            std::result::Result<BridgeValue, rutis_bridge::session::Error>,
                        >()))
                    }),
                ]),
            )
            .unwrap(),
    )
    .await
    .unwrap()
    .json()
    .unwrap();
    assert_eq!(wire_check, serde_json::to_value(&direct_check).unwrap());
    assert_eq!(
        direct_check.user.as_ref().unwrap().content,
        vec![
            ContentBlock::Text {
                text: "operator".into()
            },
            ContentBlock::Text {
                text: "<dim-hooks kind=\"prompt-submit\">after</dim-hooks>".into()
            },
        ]
    );
    let block_req = SubmitCheckRequest {
        entry: SubmitEntry::Branch,
        branch_id: "main".into(),
        user: None,
        mode: InputMode::Queue,
        references: Vec::new(),
    };
    assert!(matches!(
        checks
            .check(block_req.clone(), cancelled_on(&CancellationToken::new()))
            .await,
        Err(SubmitCheckError::Blocked { .. })
    ));
    let wire_blocked = settle(
        checks_dispatch
            .invoke(
                "check",
                BridgeValue::List(vec![
                    serde_json::to_value(&block_req).unwrap().into(),
                    BridgeValue::callback(|_| {
                        Ok(BridgeValue::future(std::future::pending::<
                            std::result::Result<BridgeValue, rutis_bridge::session::Error>,
                        >()))
                    }),
                ]),
            )
            .unwrap(),
    )
    .await
    .unwrap_err();
    assert_eq!(wire_blocked.code(), Some("blocked"), "{wire_blocked}");
    let steer_req = SubmitCheckRequest {
        entry: SubmitEntry::Steer,
        branch_id: "main".into(),
        user: None,
        mode: InputMode::Steer,
        references: Vec::new(),
    };
    let cancel_entered_wire = cancel_entered.clone();
    let wire_interrupted = settle(
        checks_dispatch
            .invoke(
                "check",
                BridgeValue::List(vec![
                    serde_json::to_value(&steer_req).unwrap().into(),
                    BridgeValue::callback(move |_| {
                        let cancel_entered = cancel_entered_wire.clone();
                        Ok(BridgeValue::future(async move {
                            cancel_entered.notified().await;
                            Ok(BridgeValue::Undefined)
                        }))
                    }),
                ]),
            )
            .unwrap(),
    )
    .await
    .unwrap_err();
    assert_eq!(
        wire_interrupted.code(),
        Some("interrupted"),
        "{wire_interrupted}"
    );
    tokio::time::timeout(Duration::from_secs(2), cancel_seen.notified())
        .await
        .expect("check callback observed cancellation");

    let guide = session.session_service::<GuideEntries>().unwrap();
    let guide_dispatch = session_ctx
        .get_at::<dyn HostDispatch>(&host_key("guideEntries").instance(session_instance))
        .expect("guideEntries HostDispatch");
    guide
        .register(
            &session_ctx,
            GuideScope::Session,
            GuideEntry {
                markers: vec!["dim-parity".into()],
                order: 55,
                text: "<dim-parity>: parity entry.".into(),
            },
        )
        .unwrap();
    let compose_req = GuideComposeRequest {
        branch: "main".into(),
        base: Some(SystemPrompt::Text("base".into())),
    };
    let direct_guide = guide.compose(compose_req.clone());
    let wire_guide = settle(
        guide_dispatch
            .invoke(
                "compose",
                BridgeValue::List(vec![serde_json::to_value(&compose_req).unwrap().into()]),
            )
            .unwrap(),
    )
    .await
    .unwrap()
    .json()
    .unwrap();
    assert_eq!(wire_guide, serde_json::to_value(&direct_guide).unwrap());

    let view = session.session_service::<ToolSourcesView>().unwrap();
    let view_dispatch = session_ctx
        .get_at::<dyn HostDispatch>(&host_key("toolSourcesView").instance(session_instance))
        .expect("toolSourcesView HostDispatch");
    let wire_view = settle(
        view_dispatch
            .invoke("get", BridgeValue::List(vec![]))
            .unwrap(),
    )
    .await
    .unwrap()
    .json()
    .unwrap();
    assert_eq!(wire_view, serde_json::to_value(view.get()).unwrap());

    let registry = session.session_service::<ToolRegistry>().unwrap();
    let registry_dispatch = session_ctx
        .get_at::<dyn HostDispatch>(&host_key("toolRegistry").instance(session_instance))
        .expect("toolRegistry HostDispatch");
    let direct_decls = registry.declarations();
    let wire_decls = settle(
        registry_dispatch
            .invoke("declarations", BridgeValue::List(vec![]))
            .unwrap(),
    )
    .await
    .unwrap()
    .json()
    .unwrap();
    assert_eq!(wire_decls, serde_json::to_value(&direct_decls).unwrap());
    let wire_sources = settle(
        registry_dispatch
            .invoke("sources", BridgeValue::List(vec![]))
            .unwrap(),
    )
    .await
    .unwrap()
    .json()
    .unwrap();
    assert_eq!(
        wire_sources,
        serde_json::to_value(registry.sources()).unwrap()
    );
    let wire_mode = settle(
        registry_dispatch
            .invoke("mode", BridgeValue::List(vec![]))
            .unwrap(),
    )
    .await
    .unwrap()
    .json()
    .unwrap();
    assert_eq!(wire_mode, serde_json::to_value(registry.mode()).unwrap());
    let adoption = registry
        .adopt(&session_ctx, direct_decls.tools, direct_decls.sources)
        .unwrap()
        .adoption;
    let echo_call = ToolCall {
        id: "c-parity".into(),
        name: "echo".into(),
        input: json!({"text": "hello"}).as_object().unwrap().clone(),
    };
    let wire_order = settle(
        registry_dispatch
            .invoke(
                "ordering",
                BridgeValue::List(vec![
                    json!(adoption).into(),
                    serde_json::to_value(&echo_call).unwrap().into(),
                ]),
            )
            .unwrap(),
    )
    .await
    .unwrap()
    .json()
    .unwrap();
    assert_eq!(
        wire_order,
        serde_json::to_value(ToolConcurrency::Exclusive).unwrap()
    );
    let resolved = registry
        .resolve_write(
            ResolveWrite {
                adoption: adoption.clone(),
                call: echo_call.clone(),
            },
            cancelled_on(&CancellationToken::new()),
        )
        .await
        .unwrap();
    assert_eq!(resolved, echo_call);
    let ran = registry
        .run(
            RunCall {
                adoption: adoption.clone(),
                call: echo_call,
                caller: ToolExecutionContext {
                    turn_id: "t".into(),
                    request_id: "r".into(),
                    branch_id: "main".into(),
                    env_cwd: None,
                },
            },
            cancelled_on(&CancellationToken::new()),
        )
        .await
        .unwrap();
    assert_eq!(ran.content, ToolContent::Text("hello".into()));
    let wire_release = settle(
        registry_dispatch
            .invoke("release", BridgeValue::List(vec![json!(adoption).into()]))
            .unwrap(),
    )
    .await
    .unwrap()
    .json()
    .unwrap();
    assert_eq!(wire_release, json!({"released": true}));

    host.close().await.unwrap();
    assert!(matches!(
        checks
            .check(submit_req, cancelled_on(&CancellationToken::new()))
            .await,
        Err(SubmitCheckError::Closed { .. })
    ));
    assert!(matches!(
        guide.register(
            &session_ctx,
            GuideScope::Session,
            GuideEntry {
                markers: vec!["dim-late".into()],
                order: 60,
                text: "late".into(),
            },
        ),
        Err(dim_agent_capabilities::prompt::guide::GuideEntryError::Closed { .. })
    ));
    assert!(matches!(
        registry.set_mode(ToolMode::Codemode),
        Err(dim_agent_capabilities::tool_registry::ToolError::Closed { .. })
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tool_registry_adoptions_and_claims_are_isolated_per_caller_and_cleaned_on_unload() {
    use dim_agent_capabilities::tool_registry::{
        ClaimCalls, RunCall, ToolClaim, ToolContribution, ToolError, ToolHandler, ToolRegistry,
        definition,
    };

    struct CountingClaim {
        dropped: Arc<std::sync::atomic::AtomicUsize>,
        dispatched: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl Drop for CountingClaim {
        fn drop(&mut self) {
            self.dropped
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
    impl ToolClaim for CountingClaim {
        fn dispatch(
            self: Box<Self>,
            call: ToolCall,
            _: ToolExecutionContext,
            _: CancellationToken,
        ) -> HostFuture<'static, ToolResult> {
            self.dispatched
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Box::pin(async move { Ok(ToolResult::text(format!("claimed:{}", call.id))) })
        }
    }

    struct ClaimingTool {
        dropped: Arc<std::sync::atomic::AtomicUsize>,
        dispatched: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl ToolHandler for ClaimingTool {
        fn claim(&self, _: &ToolCall, _: &ToolExecutionContext) -> Option<Box<dyn ToolClaim>> {
            Some(Box::new(CountingClaim {
                dropped: self.dropped.clone(),
                dispatched: self.dispatched.clone(),
            }))
        }
        fn execute(
            &self,
            call: ToolCall,
            _: ToolExecutionContext,
            _: CancellationToken,
        ) -> HostFuture<'_, ToolResult> {
            Box::pin(async move { Ok(ToolResult::text(format!("unclaimed:{}", call.id))) })
        }
    }

    struct CallerPart {
        name: &'static str,
        registry: Arc<ToolRegistry>,
        branch: &'static str,
        adoption: Arc<std::sync::Mutex<Option<String>>>,
    }
    impl rutis::Plugin for CallerPart {
        type Deps = ();
        fn name(&self) -> &str {
            self.name
        }
        async fn apply(&self, ctx: &Ctx, (): Self::Deps) -> rutis::Result {
            let decls = self.registry.declarations();
            let adopted = self
                .registry
                .adopt(ctx, decls.tools, decls.sources)
                .map_err(|error| rutis::Error::msg(error.to_string()))?;
            let claimed = self
                .registry
                .claim(
                    ctx,
                    ClaimCalls {
                        adoption: adopted.adoption.clone(),
                        calls: vec![ToolCall {
                            id: "shared-call-id".into(),
                            name: "claim_probe".into(),
                            input: JsonObject::new(),
                        }],
                        context: ToolExecutionContext {
                            turn_id: "t".into(),
                            request_id: "shared-req".into(),
                            branch_id: self.branch.into(),
                            env_cwd: None,
                        },
                    },
                )
                .map_err(|error| rutis::Error::msg(error.to_string()))?;
            assert_eq!(claimed.claimed, vec!["shared-call-id".to_owned()]);
            *self.adoption.lock().unwrap() = Some(adopted.adoption);
            Ok(())
        }
    }

    let Fixture {
        host,
        session,
        session_ctx,
        ..
    } = fixture_with_config(
        Arc::new(MockTools),
        SessionConfig {
            tools: None,
            ..Default::default()
        },
    )
    .await;
    let registry = session.session_service::<ToolRegistry>().unwrap();
    let dropped = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let dispatched = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    ToolRegistry::register_contribution(
        &registry,
        &session_ctx,
        ToolContribution {
            definition: definition("claim_probe", "Claim probe", json!({"type": "object"})),
            handler: Arc::new(ClaimingTool {
                dropped: dropped.clone(),
                dispatched: dispatched.clone(),
            }),
        },
    )
    .unwrap();

    let adoption_a = Arc::new(std::sync::Mutex::new(None));
    let adoption_b = Arc::new(std::sync::Mutex::new(None));
    let part_a = session_ctx.plugin(CallerPart {
        name: "CallerA",
        registry: registry.clone(),
        branch: "branch-a",
        adoption: adoption_a.clone(),
    });
    let part_b = session_ctx.plugin(CallerPart {
        name: "CallerB",
        registry: registry.clone(),
        branch: "branch-b",
        adoption: adoption_b.clone(),
    });
    (&part_a).await.unwrap();
    (&part_b).await.unwrap();
    let id_a = adoption_a.lock().unwrap().clone().unwrap();
    let id_b = adoption_b.lock().unwrap().clone().unwrap();

    part_a.shutdown().await.unwrap();
    assert_eq!(
        dropped.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "unloading CallerA drops only CallerA's claim"
    );
    assert!(matches!(
        registry.ordering(
            id_a,
            ToolCall {
                id: "shared-call-id".into(),
                name: "claim_probe".into(),
                input: JsonObject::new(),
            },
        ),
        Err(ToolError::Invalid { .. })
    ));

    let result_b = registry
        .run(
            RunCall {
                adoption: id_b,
                call: ToolCall {
                    id: "shared-call-id".into(),
                    name: "claim_probe".into(),
                    input: JsonObject::new(),
                },
                caller: ToolExecutionContext {
                    turn_id: "t".into(),
                    request_id: "shared-req".into(),
                    branch_id: "branch-b".into(),
                    env_cwd: None,
                },
            },
            cancelled_on(&CancellationToken::new()),
        )
        .await
        .expect("CallerB's adoption and claim survive CallerA's unload");
    assert_eq!(
        result_b.content,
        ToolContent::Text("claimed:shared-call-id".into())
    );
    assert_eq!(dispatched.load(std::sync::atomic::Ordering::SeqCst), 1);

    part_b.shutdown().await.unwrap();
    host.close().await.unwrap();
}
