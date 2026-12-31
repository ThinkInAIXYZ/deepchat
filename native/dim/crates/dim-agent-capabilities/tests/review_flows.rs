use dim_agent_capabilities::timeline_tree::SessionTreeExt;
use dim_agent_capabilities::{
    defaults, defaults::adapters::DefaultPrepareModelPlugin, host::*,
    permission::approval::DecideRequest, tool_registry::definition,
};
use dim_agent_runtime::testing::MinimalHost;
use dim_agent_runtime::testing::chain_events;
use dim_agent_runtime::*;
use dim_agent_types::*;
use rutis::Ctx;
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

async fn soon<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(3), future)
        .await
        .expect("public lifecycle stalled")
}
fn builder(model: Arc<dyn ModelDriver>, tools: Arc<dyn ToolDriver>) -> AgentBuilder {
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(Arc::new(
        dim_agent_runtime::MemoryTimelineStore::default(),
    )));
    builder
        .process_value(Arc::new(ModelHost(model)))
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
    defaults::install(&mut builder);
    builder
}
struct TwoToolsModel;
impl ModelDriver for TwoToolsModel {
    fn invoke(
        &self,
        _: Arc<ModelRequest>,
        _: dim_agent_capabilities::host::ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        Box::pin(async {
            Ok(Box::pin(futures_util::stream::iter(vec![
                Ok(ModelChunk::MessageStart {
                    message_id: "batch".into(),
                }),
                Ok(ModelChunk::ToolStart {
                    id: "first".into(),
                    name: "panic".into(),
                }),
                Ok(ModelChunk::ToolStart {
                    id: "second".into(),
                    name: "slow".into(),
                }),
                Ok(ModelChunk::ToolUse(ToolCall {
                    id: "first".into(),
                    name: "panic".into(),
                    input: JsonObject::new(),
                })),
                Ok(ModelChunk::ToolUse(ToolCall {
                    id: "second".into(),
                    name: "slow".into(),
                    input: JsonObject::new(),
                })),
                Ok(ModelChunk::MessageStop {
                    message_id: "batch".into(),
                    reason: ModelStopReason::ToolUse,
                }),
            ])) as ModelStream)
        })
    }
}
struct PanicAndSlowTools {
    entered: Arc<Notify>,
    release: Arc<Notify>,
    finished: Arc<AtomicUsize>,
}
impl ToolDriver for PanicAndSlowTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        ["panic", "slow"]
            .map(|name| definition(name, name, serde_json::json!({"type":"object"})))
            .to_vec()
    }
    fn execute(
        &self,
        call: ToolCall,
        _: ToolExecutionContext,
        _: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        if call.name == "panic" {
            panic!("native tool constructor failed");
        }
        Box::pin(async move {
            self.entered.notify_one();
            self.release.notified().await;
            self.finished.fetch_add(1, Ordering::SeqCst);
            Ok(ToolResult::text("native side effect completed"))
        })
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_tool_panic_does_not_abandon_other_native_cleanup_or_reorder_actual_results() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let finished = Arc::new(AtomicUsize::new(0));
    let agent = MinimalHost::start(&builder(
        Arc::new(TwoToolsModel),
        Arc::new(PanicAndSlowTools {
            entered: entered.clone(),
            release: release.clone(),
            finished: finished.clone(),
        }),
    ))
    .await
    .unwrap();
    let session = soon(agent.create_session(
        SessionConfig {
            tools: Some(vec!["panic".into(), "slow".into()]),
            permission_policy: PermissionPolicy {
                preset: PermissionPreset::FullAccess,
                ..Default::default()
            },
            ..SessionConfig::default()
        },
        Default::default(),
    ))
    .await
    .unwrap();
    session
        .submit("run tools".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    soon(entered.notified()).await;
    assert!(!session.state("main").unwrap().closed);
    let waiter = session.clone();
    let mut idle = tokio::spawn(async move { waiter.idle("main").await });
    assert!(
        tokio::time::timeout(Duration::from_millis(10), &mut idle)
            .await
            .is_err()
    );
    assert_eq!(finished.load(Ordering::SeqCst), 0);
    release.notify_one();
    let _ = soon(idle).await.unwrap();
    let _ = soon(session.close()).await;
    assert_eq!(finished.load(Ordering::SeqCst), 1);
    let events = chain_events(&session, "main", ..).await.unwrap();
    let results = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ToolResult(data) => Some(&data.results),
            _ => None,
        })
        .expect("the complete batch result is committed before framework close");
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].call_id, "first");
    assert_eq!(results[1].call_id, "second");
    assert_eq!(results[0].result.is_error, Some(true));
    assert_eq!(
        results[1].result.content,
        ToolContent::Text("native side effect completed".into())
    );
    let _ = agent.close().await;
}

struct ExtensionControls {
    live: Arc<AtomicUsize>,
    branch: rutis::host::InstanceId,
}
impl rutis::host::DynPlugin for ExtensionControls {
    fn name(&self) -> &str {
        "review.extension-controls"
    }
    fn injects(&self) -> Vec<rutis::host::TypeKey> {
        Vec::new()
    }
    fn apply<'a>(
        &'a self,
        ctx: &'a Ctx,
    ) -> rutis::host::BoxFuture<'a, rutis::Result<rutis::host::Effect>> {
        Box::pin(async move {
            self.live.fetch_add(1, Ordering::SeqCst);
            let live = self.live.clone();
            ctx.effect(|| async move {
                live.fetch_sub(1, Ordering::SeqCst);
                Ok(())
            })?;
            crate::support::provide_idle_loop_face(ctx, self.branch)?;
            Ok(rutis::host::Effect::Done)
        })
    }
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_branch_failing_after_its_root_is_built_rolls_it_back_before_releasing_its_registry_slot()
{
    let live = Arc::new(AtomicUsize::new(0));
    let resources = live.clone();
    let mut builder = AgentBuilder::new(AgentConfig::default());
    dim_agent_capabilities::register_names(&mut builder);
    builder
        .require_feature(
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
        )
        .require_feature(Feature::new("Prompt").session("PromptGuide", |names| {
            Ok(Box::new(
                dim_agent_capabilities::prompt::guide::PromptGuidePlugin::new(names)?,
            ))
        }))
        .require_feature(Feature::new("review.extension-controls").branch(
            "review.extension-controls",
            move |names| {
                Ok(Box::new(ExtensionControls {
                    live: resources.clone(),
                    branch: names.instance(BRANCH_GROUP)?,
                }))
            },
        ));
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = soon(agent.create_session(SessionConfig::default(), Default::default()))
        .await
        .unwrap();
    assert_eq!(live.load(Ordering::SeqCst), 1);
    for _ in 0..2 {
        let result = soon(session.branch(
            "main".into(),
            0,
            BranchOptions {
                prompt: String::new(),
                source: BranchSource::Host {
                    operation_id: "review".into(),
                },
                title: None,
            },
        ))
        .await;
        assert!(
            matches!(result, Err(AgentError::InvalidInput(_))),
            "{result:?}"
        );
        assert_eq!(session.branches().len(), 1);
        assert_eq!(
            live.load(Ordering::SeqCst),
            1,
            "failed branch cleanup must finish before returning its error"
        );
    }
    let _ = agent.close().await;
    assert_eq!(live.load(Ordering::SeqCst), 0);
}

#[derive(Default)]
struct Segmented {
    started: std::sync::Mutex<Vec<String>>,
    returned: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    preceded_by: Vec<(&'static str, &'static str)>,
    early: Arc<std::sync::Mutex<Vec<String>>>,
}
impl Segmented {
    fn started(&self) -> Vec<String> {
        self.started.lock().unwrap().clone()
    }
    fn early(&self) -> Vec<String> {
        self.early.lock().unwrap().clone()
    }
    fn returned(&self, name: &str) -> bool {
        self.returned.lock().unwrap().contains(name)
    }
}
impl ToolDriver for Segmented {
    fn definitions(&self) -> Vec<ToolDefinition> {
        ["x0", "x1", "c0", "c1", "c2", "ask0", "ask1"]
            .map(|name| definition(name, name, serde_json::json!({"type":"object"})))
            .to_vec()
    }
    fn concurrency(&self, call: &ToolCall) -> ToolConcurrency {
        if call.name.starts_with('c') || call.name.starts_with("ask") {
            ToolConcurrency::Concurrent
        } else {
            ToolConcurrency::Exclusive
        }
    }
    fn execute(
        &self,
        call: ToolCall,
        _: ToolExecutionContext,
        _: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        self.started.lock().unwrap().push(call.name.clone());
        if let Some((_, before)) = self.preceded_by.iter().find(|(name, _)| *name == call.name)
            && !self.returned(before)
        {
            self.early.lock().unwrap().push(call.name.clone());
        }
        let name = call.name.clone();
        let returned = self.returned.clone();
        Box::pin(async move {
            for _ in 0..8 {
                tokio::task::yield_now().await;
            }
            returned.lock().unwrap().insert(name.clone());
            Ok(ToolResult::text(format!("{name} done")))
        })
    }
}

struct BatchModel(&'static [&'static str]);
impl ModelDriver for BatchModel {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: dim_agent_capabilities::host::ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let batch = dim_agent_capabilities::defaults::adapters::EchoModel::last_message(&request)
            .is_some_and(|message| message.role == Role::User);
        let names = if batch { self.0.to_vec() } else { Vec::new() };
        Box::pin(async move {
            let mut chunks = vec![Ok(ModelChunk::MessageStart {
                message_id: "batch".into(),
            })];
            if names.is_empty() {
                chunks.push(Ok(ModelChunk::Text("done".into())));
                chunks.push(Ok(ModelChunk::TextEnd));
                chunks.push(Ok(ModelChunk::MessageStop {
                    message_id: "batch".into(),
                    reason: ModelStopReason::EndTurn,
                }));
                return Ok(Box::pin(futures_util::stream::iter(chunks)) as ModelStream);
            }
            for name in names {
                let id = format!("call-{name}");
                chunks.push(Ok(ModelChunk::ToolStart {
                    id: id.clone(),
                    name: name.into(),
                }));
                chunks.push(Ok(ModelChunk::ToolUse(ToolCall {
                    id,
                    name: name.into(),
                    input: JsonObject::new(),
                })));
            }
            chunks.push(Ok(ModelChunk::MessageStop {
                message_id: "batch".into(),
                reason: ModelStopReason::ToolUse,
            }));
            Ok(Box::pin(futures_util::stream::iter(chunks)) as ModelStream)
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_of_a_batch_does_not_start_before_the_exclusive_call_before_it_returns() {
    let tools = Arc::new(Segmented {
        preceded_by: vec![("c1", "x0")],
        ..Default::default()
    });
    let agent = MinimalHost::start(&builder(Arc::new(BatchModel(&["x0", "c1"])), tools.clone()))
        .await
        .unwrap();
    let session = soon(agent.create_session(
        SessionConfig {
            tools: Some(vec!["x0".into(), "c1".into()]),
            permission_policy: PermissionPolicy {
                preset: PermissionPreset::FullAccess,
                ..Default::default()
            },
            ..SessionConfig::default()
        },
        Default::default(),
    ))
    .await
    .unwrap();
    session
        .submit("go".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    soon(session.idle("main")).await.unwrap();
    assert_eq!(tools.started(), ["x0", "c1"], "call order is kept");
    assert!(
        tools.early().is_empty(),
        "these calls entered before the call they follow returned: {:?}",
        tools.early()
    );
    let _ = agent.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_starts_after_the_step_before_it_and_before_the_step_after() {
    let tools = Arc::new(Segmented {
        preceded_by: vec![("x1", "c0"), ("c2", "x1")],
        ..Default::default()
    });
    let agent = MinimalHost::start(&builder(
        Arc::new(BatchModel(&["c0", "x1", "c2"])),
        tools.clone(),
    ))
    .await
    .unwrap();
    let session = soon(agent.create_session(
        SessionConfig {
            tools: Some(vec!["c0".into(), "x1".into(), "c2".into()]),
            permission_policy: PermissionPolicy {
                preset: PermissionPreset::FullAccess,
                ..Default::default()
            },
            ..SessionConfig::default()
        },
        Default::default(),
    ))
    .await
    .unwrap();
    session
        .submit("go".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    soon(session.idle("main")).await.unwrap();
    assert_eq!(tools.started(), ["c0", "x1", "c2"], "call order is kept");
    assert!(
        tools.early().is_empty(),
        "these calls entered before the call they follow returned: {:?}",
        tools.early()
    );
    let _ = agent.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn both_calls_of_one_batch_ask_before_either_is_answered() {
    let tools = Arc::new(Segmented::default());
    let agent = MinimalHost::start(&builder(
        Arc::new(BatchModel(&["ask0", "ask1"])),
        tools.clone(),
    ))
    .await
    .unwrap();
    let session = soon(agent.create_session(
        SessionConfig {
            tools: Some(vec!["ask0".into(), "ask1".into()]),
            permission_policy: PermissionPolicy {
                preset: PermissionPreset::WorkspaceWrite,
                ..Default::default()
            },
            ..SessionConfig::default()
        },
        Default::default(),
    ))
    .await
    .unwrap();
    session
        .submit("go".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let approval = session
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::permission::approval::Approval>())
        .unwrap();
    soon(async {
        loop {
            let mut pending = Vec::new();
            for request in approval.pending() {
                pending.push(request.call.name.clone())
            }
            if pending.len() == 2 {
                return pending;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    assert!(tools.started().is_empty(), "nothing runs before an answer");
    for _ in 0..2 {
        let mut pending = Vec::new();
        for request in approval.pending() {
            pending.push(request.approval_id.clone())
        }
        for id in pending {
            approval
                .decide(DecideRequest::new(id.to_owned(), ApprovalDecision::Deny))
                .await
                .unwrap();
        }
    }
    soon(session.idle("main")).await.unwrap();
    let _ = agent.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approved_concurrent_call_runs_while_its_sibling_still_waits() {
    let tools = Arc::new(Segmented::default());
    let agent = MinimalHost::start(&builder(
        Arc::new(BatchModel(&["ask0", "ask1"])),
        tools.clone(),
    ))
    .await
    .unwrap();
    let session = soon(agent.create_session(
        SessionConfig {
            tools: Some(vec!["ask0".into(), "ask1".into()]),
            permission_policy: PermissionPolicy {
                preset: PermissionPreset::WorkspaceWrite,
                ..Default::default()
            },
            ..SessionConfig::default()
        },
        Default::default(),
    ))
    .await
    .unwrap();
    session
        .submit("go".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let approval = session
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::permission::approval::Approval>())
        .unwrap();
    let second = soon(async {
        loop {
            let mut pending = Vec::new();
            for request in approval.pending() {
                pending.push(request.clone())
            }
            pending.sort_by(|left, right| left.call.name.cmp(&right.call.name));
            if pending.len() == 2 {
                return pending[1].approval_id.clone();
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
    approval
        .decide(DecideRequest::new(
            second.to_owned(),
            ApprovalDecision::Allow,
        ))
        .await
        .unwrap();
    soon(async {
        loop {
            if !tools.started().is_empty() {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    let mut pending = Vec::new();
    for request in approval.pending() {
        pending.push(request.call.name.clone())
    }
    assert_eq!(
        pending,
        ["ask0"],
        "the sibling is still waiting while the later call ran"
    );
    let first = soon(async {
        let mut pending = Vec::new();
        for request in approval.pending() {
            pending.push(request.approval_id.clone())
        }
        pending.remove(0)
    })
    .await;
    approval
        .decide(DecideRequest::new(first.to_owned(), ApprovalDecision::Deny))
        .await
        .unwrap();
    soon(session.idle("main")).await.unwrap();
    let _ = agent.close().await;
}

struct DeniedStep {
    entered: Arc<Notify>,
    returned: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    early: Arc<std::sync::Mutex<Vec<String>>>,
    started: Arc<std::sync::Mutex<Vec<String>>>,
}
impl DeniedStep {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            entered: Arc::default(),
            returned: Arc::default(),
            early: Arc::default(),
            started: Arc::default(),
        })
    }
    fn returned(&self, name: &str) -> bool {
        self.returned.lock().unwrap().contains(name)
    }
    fn early(&self) -> Vec<String> {
        self.early.lock().unwrap().clone()
    }
    fn started(&self) -> Vec<String> {
        self.started.lock().unwrap().clone()
    }
}
impl ToolDriver for DeniedStep {
    fn definitions(&self) -> Vec<ToolDefinition> {
        ["x0", "x1", "x2", "x3"]
            .map(|name| definition(name, name, serde_json::json!({"type":"object"})))
            .to_vec()
    }
    fn execute(
        &self,
        call: ToolCall,
        _: ToolExecutionContext,
        _: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        self.started.lock().unwrap().push(call.name.clone());
        for before in ["x0", "x1"] {
            let follows =
                (call.name == "x1" && before == "x0") || (call.name == "x3" && before == "x1");
            if follows && !self.returned(before) {
                self.early.lock().unwrap().push(call.name.clone());
            }
        }
        if call.name == "x0" {
            let entered = self.entered.clone();
            let returned = self.returned.clone();
            return Box::pin(async move {
                entered.notify_one();
                for _ in 0..32 {
                    tokio::task::yield_now().await;
                }
                returned.lock().unwrap().insert("x0".into());
                Ok(ToolResult::text("x0 done"))
            });
        }
        let name = call.name.clone();
        let returned = self.returned.clone();
        Box::pin(async move {
            for _ in 0..8 {
                tokio::task::yield_now().await;
            }
            returned.lock().unwrap().insert(name.clone());
            Ok(ToolResult::text(format!("{name} done")))
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_denied_step_settles_first_without_starting_the_steps_after_it() {
    let tools = DeniedStep::new();
    let builder = builder(
        Arc::new(BatchModel(&["x0", "x1", "x2", "x3"])),
        tools.clone(),
    );
    let agent = MinimalHost::start(&builder).await.unwrap();
    let session = soon(agent.create_session(
        SessionConfig {
            tools: Some(vec!["x0".into(), "x1".into(), "x2".into(), "x3".into()]),
            permission_policy: PermissionPolicy {
                preset: PermissionPreset::WorkspaceWrite,
                allowed_tools: vec!["x0".into(), "x1".into(), "x3".into()],
                ..Default::default()
            },
            ..SessionConfig::default()
        },
        Default::default(),
    ))
    .await
    .unwrap();
    session
        .submit("go".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    soon(tools.entered.notified()).await;
    let approval = session
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::permission::approval::Approval>())
        .unwrap();
    let denied = soon(async {
        loop {
            let mut asked = None;
            for request in approval.pending() {
                if request.call.name == "x2" {
                    asked = Some(request.approval_id.clone());
                }
            }
            if let Some(id) = asked {
                return id;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    approval
        .decide(DecideRequest::new(
            denied.to_owned(),
            ApprovalDecision::Deny,
        ))
        .await
        .unwrap();
    soon(session.idle("main")).await.unwrap();
    assert_eq!(
        tools.started(),
        ["x0", "x1", "x3"],
        "the denied call never ran and the rest kept their order"
    );
    assert!(
        tools.early().is_empty(),
        "these calls entered before the call they follow returned: {:?}",
        tools.early()
    );
    let events = chain_events(&session, "main", ..).await.unwrap();
    let results = events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ToolResult(data) => Some(data.results.clone()),
            _ => None,
        })
        .flat_map(|results| results.into_iter())
        .collect::<Vec<_>>();
    let denied = results
        .iter()
        .find(|item| item.call_id == "call-x2")
        .expect("the denied call has a result");
    assert_eq!(denied.result.is_error, Some(true), "{denied:?}");
    let _ = agent.close().await;
}
