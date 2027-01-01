use dim_agent_capabilities::{
    defaults,
    defaults::adapters::{DefaultPrepareModelPlugin, MockTools},
    history::HistoryRenderer,
    host::*,
    host_platform::{HostPlatform, testing},
    methods::{RpcError, SessionMethods},
    permission::approval::{Approval, DecideRequest},
    tool_registry::{
        ToolContribution, ToolHandler, ToolProvider, ToolProviderChanged, ToolRegistry,
        ToolSourceSet, definition, tool_provider_changes,
    },
    workspace_tools::{self, WorkspaceToolsConfig},
};
use dim_agent_runtime::{
    AgentBuilder, AgentConfig, CancelledFn, Feature, LineCall, MemoryTimelineStore, RouteError,
    Session, SessionConfig, SessionLines, cancelled_on,
    testing::{MinimalHost, branch_events},
};
use dim_agent_types::*;
use dim_codemode::{
    CodeModeConfig, CodeModeConfigError, CodeModeError, CodeModeLine, CodeModeSlots,
    CodeModeSlotsError, MAX_CONCURRENCY_PERMITS, MAX_RUNTIME_MS, RunProgram,
};
use rutis::host::{CtxHost, Key};
use rutis_bridge::session::{
    HostDispatch, Value as BridgeValue, arg, decode_value, host_key, settle,
};
use serde_json::json;
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Script {
    batches: Mutex<VecDeque<Vec<ToolCall>>>,
    requests: Mutex<Vec<Arc<ModelRequest>>>,
}

impl Script {
    fn push(&self, calls: &[(&str, &str, serde_json::Value)]) {
        let calls = calls
            .iter()
            .map(|(name, id, input)| ToolCall {
                id: (*id).into(),
                name: (*name).into(),
                input: input.as_object().unwrap().clone(),
            })
            .collect();
        self.batches.lock().unwrap().push_back(calls);
    }
}

impl ModelDriver for Script {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        Box::pin(async move {
            self.requests.lock().unwrap().push(request);
            let id = format!("m{}", self.requests.lock().unwrap().len());
            let mut chunks = vec![Ok(ModelChunk::MessageStart {
                message_id: id.clone(),
            })];
            let reason = match self.batches.lock().unwrap().pop_front() {
                Some(calls) => {
                    for call in calls {
                        chunks.push(Ok(ModelChunk::ToolStart {
                            id: call.id.clone(),
                            name: call.name.clone(),
                        }));
                        chunks.push(Ok(ModelChunk::ToolUse(call)));
                    }
                    ModelStopReason::ToolUse
                }
                None => {
                    chunks.push(Ok(ModelChunk::Text("done".into())));
                    chunks.push(Ok(ModelChunk::TextEnd));
                    ModelStopReason::EndTurn
                }
            };
            chunks.push(Ok(ModelChunk::MessageStop {
                message_id: id,
                reason,
            }));
            Ok(Box::pin(futures_util::stream::iter(chunks)) as ModelStream)
        })
    }
}

fn picture() -> ToolContentBlock {
    picture_named("picture.png")
}

fn picture_named(name: &str) -> ToolContentBlock {
    ToolContentBlock::Image {
        source: ImageSource {
            source_type: ImageSourceType::Url,
            media_type: "image/png".into(),
            url: Some(format!("https://example.invalid/{name}")),
            data: None,
            file_id: None,
        },
    }
}

struct TestTools {
    inner: MockTools,
}

impl ToolDriver for TestTools {
    fn definitions(&self) -> Vec<ToolDefinition> {
        let mut definitions = self.inner.definitions();
        definitions.push(ToolDefinition {
            risk: Some("session".into()),
            ..definition("picture", "Return an image.", json!({"type":"object"}))
        });
        definitions.push(ToolDefinition {
            risk: Some("session".into()),
            ..definition(
                "write_effect",
                "Return a confirmed write effect.",
                json!({
                    "type": "object",
                    "properties": {
                        "blocks": { "type": "boolean" },
                        "allFields": { "type": "boolean" }
                    },
                    "additionalProperties": false
                }),
            )
        });
        definitions.push(ToolDefinition {
            risk: Some("execute_process".into()),
            ..definition(
                "run",
                "Run a child command that needs approval.",
                json!({"type": "object", "additionalProperties": false}),
            )
        });
        definitions.push(ToolDefinition {
            risk: Some("session".into()),
            ..definition(
                "fail",
                "Return an error tool result.",
                json!({"type": "object", "additionalProperties": false}),
            )
        });
        definitions.push(ToolDefinition {
            risk: Some("session".into()),
            ..definition(
                "blocks",
                "Return multi-block error content.",
                json!({"type": "object", "additionalProperties": false}),
            )
        });
        definitions.push(ToolDefinition {
            risk: Some("execute_process".into()),
            ..definition(
                "execute",
                "Persistent shell tool reserved for shell mode.",
                json!({
                    "type": "object",
                    "properties": { "command": { "type": "string" } },
                    "additionalProperties": false
                }),
            )
        });
        definitions.push(ToolDefinition {
            risk: Some("session".into()),
            ..definition(
                "slow",
                "Sleep for millis or until cancelled.",
                json!({
                    "type": "object",
                    "properties": { "millis": { "type": "integer" } },
                    "additionalProperties": false
                }),
            )
        });
        definitions
    }

    fn execute(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        match call.name.as_str() {
            "picture" => Box::pin(async move {
                let name = call
                    .input
                    .get("name")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("picture.png");
                let label = call
                    .input
                    .get("label")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("图片");
                let is_error = call
                    .input
                    .get("fail")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                Ok(ToolResult {
                    content: ToolContent::Blocks(vec![
                        ToolContentBlock::Text { text: label.into() },
                        picture_named(name),
                    ]),
                    is_error: is_error.then_some(true),
                    structured_content: Some(
                        serde_json::from_value(json!({"extra":true})).unwrap(),
                    ),
                    ..ToolResult::text("")
                })
            }),
            "write_effect" => Box::pin(async move {
                let mut result = ToolResult::text("wrote");
                if call.input.get("blocks") == Some(&json!(true)) {
                    result.content = ToolContent::Blocks(vec![ToolContentBlock::Text {
                        text: "wrote".into(),
                    }]);
                }
                result.structured_content = Some(
                    json!({"path": "/tmp/codemode"})
                        .as_object()
                        .unwrap()
                        .clone(),
                );
                result.effects = Some(vec![ToolEffect::FileWritten {
                    path: "/tmp/codemode".into(),
                }]);
                if call.input.get("allFields") == Some(&json!(true)) {
                    result.is_error = Some(false);
                    result.blob_refs = Some(vec![BlobRef {
                        blob_id: "b1".into(),
                        session_id: "s1".into(),
                        kind: BlobKind::Text,
                        path: "/tmp/blob".into(),
                        r#ref: None,
                        mime_type: Some("text/plain".into()),
                        size_bytes: Some(5.0),
                    }]);
                    result.background_task = Some(BackgroundTaskInfo {
                        task_id: "t1".into(),
                        wake_policy: WakePolicy::Manual,
                        output_path: None,
                        description: None,
                    });
                    result.context_messages = Some(vec![Message::text(Role::User, "ctx-only")]);
                }
                Ok(result)
            }),
            "execute" => Box::pin(async move { Ok(ToolResult::text("executed")) }),
            "run" => Box::pin(async move { Ok(ToolResult::text("ran")) }),
            "fail" => Box::pin(async move {
                Ok(ToolResult {
                    structured_content: Some(
                        serde_json::from_value(json!({"retry": false})).unwrap(),
                    ),
                    ..ToolResult::error("boom")
                })
            }),
            "blocks" => Box::pin(async move {
                Ok(ToolResult {
                    content: ToolContent::Blocks(vec![
                        ToolContentBlock::Text {
                            text: "not found".into(),
                        },
                        ToolContentBlock::Text {
                            text: r#"{"code":"missing"}"#.into(),
                        },
                    ]),
                    is_error: Some(true),
                    ..ToolResult::text("")
                })
            }),
            "slow" => Box::pin(async move {
                let millis = call
                    .input
                    .get("millis")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(200);
                tokio::select! {
                    _ = cancel.cancelled() => Err(HostError::Cancelled("slow cancelled".into())),
                    _ = tokio::time::sleep(Duration::from_millis(millis)) => Ok(ToolResult::text("slow")),
                }
            }),
            _ => self.inner.execute(call, context, cancel),
        }
    }
}

struct BranchCtxProbe {
    slot: Arc<Mutex<Option<rutis::Ctx>>>,
}

impl rutis::Plugin for BranchCtxProbe {
    type Deps = ();
    fn name(&self) -> &str {
        "CodeModeDispatchProbe"
    }
    async fn apply(&self, ctx: &rutis::Ctx, (): ()) -> rutis::Result {
        *self.slot.lock().unwrap() = Some(ctx.clone());
        Ok(())
    }
}

struct Fixture {
    agent: MinimalHost,
    model: Arc<Script>,
    branch_probe: Arc<Mutex<Option<rutis::Ctx>>>,
}

impl Fixture {
    async fn new() -> Self {
        Self::with_config(CodeModeConfig::default()).await
    }

    async fn with_config(config: CodeModeConfig) -> Self {
        Self::start(config, None).await
    }

    async fn start(config: CodeModeConfig, workspace: Option<&std::path::Path>) -> Self {
        let model = Arc::new(Script::default());
        let branch_probe = Arc::new(Mutex::new(None));
        let mut builder = AgentBuilder::new(AgentConfig::default());
        builder
            .timeline_store(dim_agent_runtime::TimelineStoreBinding::new(Arc::new(
                MemoryTimelineStore::default(),
            )))
            .session_value(Arc::new(HistoryRenderer::default()))
            .process_value(Arc::new(ModelHost(model.clone())))
            .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
            .session_value(Arc::new(ContextModelHost(None)))
            .session_value(Arc::new(CompactionStrategyHost(None)))
            .require_feature(
                Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                    Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
                }),
            );
        defaults::install(&mut builder);
        if let Some(work) = workspace {
            workspace_tools::install(
                &mut builder,
                WorkspaceToolsConfig {
                    boundary: None,
                    output_root: work.join("command-output"),
                },
            );
            dim_agent_capabilities::agent_loop::wait::install(&mut builder);
        } else {
            defaults::tool_host(&mut builder, Arc::new(TestTools { inner: MockTools }));
        }
        dim_agent_questions::install(&mut builder);
        dim_codemode::install_required_with_config(&mut builder, config);
        let slot = branch_probe.clone();
        builder.require_feature(
            Feature::new("CodeModeDispatchProbe").branch("CodeModeDispatchProbe", move |_| {
                Ok(Box::new(BranchCtxProbe { slot: slot.clone() }))
            }),
        );
        let agent = MinimalHost::start_with(&builder, |root, _| {
            if let Some(work) = workspace {
                root.provide_as::<HostPlatform>(Arc::new(testing::platform(work)))?;
            }
            Ok(())
        })
        .await
        .unwrap();
        Self {
            agent,
            model,
            branch_probe,
        }
    }

    fn dispatch(&self, session: &Session) -> Arc<dyn HostDispatch> {
        let ctx = self
            .branch_probe
            .lock()
            .unwrap()
            .clone()
            .expect("CodeModeDispatchProbe captured the branch context");
        let diagnostics = session.branch_diagnostics("main").unwrap();
        let scope = diagnostics
            .plugins
            .iter()
            .find(|plugin| plugin.name == "BranchScope")
            .expect("BranchScope is mounted");
        let group = scope.parent.expect("BranchScope runs in the branch group");
        let instance = diagnostics
            .plugins
            .iter()
            .find(|plugin| plugin.id == group)
            .expect("branch group")
            .instance;
        ctx.get_at::<dyn HostDispatch>(&host_key("codeModeLine").instance(instance))
            .expect("codeModeLine is registered as HostDispatch in branch scope")
    }

    fn slots(&self) -> Arc<CodeModeSlots> {
        self.agent
            .root()
            .get::<CodeModeSlots>()
            .expect("codeModeSlots is registered at process scope")
    }

    fn slots_dispatch(&self) -> Arc<dyn HostDispatch> {
        self.agent
            .root()
            .get_at::<dyn HostDispatch>(&host_key("codeModeSlots"))
            .expect("codeModeSlots is registered as HostDispatch at process scope")
    }

    async fn session(&self) -> Session {
        self.session_with_policy(PermissionPolicy::default()).await
    }

    async fn session_with_policy(&self, permission_policy: PermissionPolicy) -> Session {
        self.session_with_tools(
            vec!["run_js".into(), "echo".into()],
            false,
            permission_policy,
        )
        .await
    }

    async fn session_with_tools(
        &self,
        tools: Vec<String>,
        interactive: bool,
        permission_policy: PermissionPolicy,
    ) -> Session {
        self.agent
            .create_session(
                SessionConfig {
                    tools: Some(tools),
                    interactive,
                    permission_policy,
                    tool_mode: dim_agent_runtime::ToolMode::Codemode,
                    ..SessionConfig::default()
                },
                Default::default(),
            )
            .await
            .unwrap()
    }

    async fn restart(&self, diagnostics: rutis::host::diagnostics::RuntimeDiagnostics, name: &str) {
        let id = diagnostics
            .plugins
            .iter()
            .find(|plugin| plugin.name == name)
            .unwrap()
            .id;
        self.agent.root().view(id).unwrap().restart().await.unwrap();
    }

    async fn shutdown(self) {
        self.agent.close().await.unwrap();
    }
}

async fn result(session: &Session, call_id: &str) -> ToolResult {
    tokio::time::timeout(Duration::from_secs(10), session.idle("main"))
        .await
        .unwrap()
        .unwrap();
    let events = branch_events(session, "main", ..).await.unwrap();
    events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ToolResult(data) => data
                .results
                .iter()
                .find(|result| result.call_id == call_id)
                .map(|result| result.result.clone()),
            _ => None,
        })
        .expect("the codemode result is committed")
}

async fn respond(
    session: &Session,
    params: serde_json::Value,
) -> Result<serde_json::Value, RpcError> {
    let methods = session.session_service::<SessionMethods>().unwrap();
    let accepted = SessionMethods::call(
        &methods,
        "session.question.respond".into(),
        params,
        None,
        CancellationToken::new(),
        |_| {},
    )?;
    accepted.reply.await.unwrap()
}

fn text(result: &ToolResult) -> &str {
    match &result.content {
        ToolContent::Text(text) => text,
        ToolContent::Blocks(_) => panic!("expected text"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_program_calls_a_pinned_tool_and_the_outer_result_carries_its_value() {
    let fixture = Fixture::new().await;
    let session = fixture.session().await;
    let code = r#"const value = await tools.call("echo", {text: "hello"}); return value;"#;
    fixture
        .model
        .push(&[("run_js", "c1", json!({ "code": code }))]);
    session
        .submit("run".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let result = result(&session, "c1").await;
    assert_eq!(text(&result), r#"{"content":"hello"}"#);
    assert_eq!(result.is_error, None);
    let events = branch_events(&session, "main", ..).await.unwrap();
    let child_call = events
        .iter()
        .find(|event| {
            event.parent_call_id.as_deref() == Some("c1")
                && matches!(&event.kind, EventKind::ToolCall(data) if data.calls.iter().any(|call| call.name == "echo"))
        })
        .expect("the child echo batch is committed");
    let child_id = match &child_call.kind {
        EventKind::ToolCall(data) => data.calls[0].id.clone(),
        _ => unreachable!(),
    };
    assert!(
        events.iter().any(|event| {
            event.parent_call_id.as_deref() == Some("c1")
                && matches!(&event.kind, EventKind::ToolResult(data)
                    if data.call_event_id.as_deref() == Some(child_call.id.as_str())
                        && data.results.iter().any(|item| item.call_id == child_id))
        }),
        "the child result closes its child batch"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn non_error_child_results_expose_only_content_to_scripts() {
    let fixture = Fixture::new().await;
    let tools = vec!["run_js", "write_effect"];
    let direct = run_one(
        &fixture,
        tools.clone(),
        r#"const r = await tools.call("write_effect", {}); return r;"#,
    )
    .await;
    let effect = ToolEffect::FileWritten {
        path: "/tmp/codemode".into(),
    };
    assert_eq!(text(&direct), r#"{"content":"wrote"}"#);
    assert_eq!(direct.effects, Some(vec![effect.clone()]));

    let content = run_one(
        &fixture,
        tools.clone(),
        r#"return (await tools.call("write_effect", {})).content;"#,
    )
    .await;
    assert_eq!(text(&content), r#""wrote""#);

    let blocks = run_one(
        &fixture,
        tools.clone(),
        r#"return {item: await tools.call("write_effect", {blocks: true})};"#,
    )
    .await;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(text(&blocks)).unwrap(),
        json!({"item":{"content":[{"type":"text", "text":"wrote"}]}})
    );

    let narrowed = run_one(
        &fixture,
        tools.clone(),
        r#"
        const r = await tools.call("write_effect", {allFields: true});
        return {
          keys: Object.keys(r),
          direct: r,
          nested: {item: r},
          spread: {...r},
          stringified: JSON.stringify(r),
          content: r.content,
          hasStructured: "structuredContent" in r || r.structuredContent !== undefined,
          hasIsError: "isError" in r || r.isError !== undefined,
          hasEffects: "effects" in r || r.effects !== undefined,
          hasBlobRefs: "blobRefs" in r || r.blobRefs !== undefined,
          hasBackgroundTask: "backgroundTask" in r || r.backgroundTask !== undefined,
          hasContextMessages: "contextMessages" in r || r.contextMessages !== undefined,
        };
        "#,
    )
    .await;
    let value: serde_json::Value = serde_json::from_str(text(&narrowed)).unwrap();
    let content_only = json!({"content":"wrote"});
    assert_eq!(value["keys"], json!(["content"]));
    assert_eq!(value["direct"], content_only);
    assert_eq!(value["nested"], json!({"item": content_only}));
    assert_eq!(value["spread"], content_only);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(value["stringified"].as_str().unwrap()).unwrap(),
        content_only
    );
    assert_eq!(value["content"], "wrote");
    assert_eq!(value["hasStructured"], false);
    assert_eq!(value["hasIsError"], false);
    assert_eq!(value["hasEffects"], false);
    assert_eq!(value["hasBlobRefs"], false);
    assert_eq!(value["hasBackgroundTask"], false);
    assert_eq!(value["hasContextMessages"], false);
    assert_eq!(narrowed.effects, Some(vec![effect.clone()]));

    let edited = run_one(
        &fixture,
        tools,
        r#"
        const [added, changed, removed] = await Promise.all(
          Array.from({length: 3}, () => tools.call("write_effect", {allFields: true}))
        );
        added.note = 1;
        changed.content = "edited";
        delete removed.content;
        return [added, changed, removed];
        "#,
    )
    .await;
    let value: serde_json::Value = serde_json::from_str(text(&edited)).unwrap();
    assert_eq!(value[0], json!({"content": "wrote", "note": 1}));
    assert_eq!(value[1], json!({"content": "edited"}));
    assert_eq!(value[2], json!({}));
    assert_eq!(edited.effects, Some(vec![effect; 3]));
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn builtin_file_changes_stay_on_the_timeline_outside_the_script_budget() {
    const LIMIT: usize = 5000;
    let temp = tempfile::tempdir().unwrap();
    let work = temp.path().canonicalize().unwrap();
    let fixture = Fixture::start(
        CodeModeConfig {
            max_single_result_bytes: LIMIT,
            ..Default::default()
        },
        Some(&work),
    )
    .await;
    let session = fixture
        .agent
        .create_session(
            SessionConfig {
                cwd: work.to_str().unwrap().into(),
                tools: Some(vec!["run_js".into(), "write".into(), "edit".into()]),
                tool_mode: ToolMode::Codemode,
                permission_policy: PermissionPolicy {
                    preset: PermissionPreset::FullAccess,
                    ..Default::default()
                },
                ..Default::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    let code = r#"
        const path = "file";
        const content = "a".repeat(3000);
        const write = await tools.call("write", {path, content});
        const edit = await tools.call("edit", {path, edits: [{oldText: content, newText: "b"}]});
        return [write, edit].map(r => [r, {...r}, r.structuredContent === undefined, Object.keys(r)]);
    "#;
    fixture
        .model
        .push(&[("run_js", "outer", json!({"code":code}))]);
    session
        .submit("run".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let outer = result(&session, "outer").await;
    assert_eq!(outer.is_error, None, "{outer:?}");
    let events = branch_events(&session, "main", ..).await.unwrap();
    let mut expected = Vec::new();
    for event in events
        .iter()
        .filter(|e| e.parent_call_id.as_deref() == Some("outer"))
    {
        let EventKind::ToolResult(data) = &event.kind else {
            continue;
        };
        let child = &data.results[0].result;
        assert!(serde_json::to_vec(child).unwrap().len() > LIMIT);
        let change = child
            .structured_content
            .as_ref()
            .unwrap()
            .get("fileChange")
            .unwrap();
        assert_eq!(change["path"], json!(work.join("file")));
        assert!(change["hunks"].is_string());
        expected.push(json!([
            {"content": child.content},
            {"content": child.content},
            true,
            ["content"],
        ]));
    }
    assert_eq!(expected.len(), 2);
    assert_eq!(text(&outer), serde_json::to_string(&expected).unwrap());
    session.close().await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mcp_and_extension_non_error_structured_content_stays_hidden_from_scripts() {
    struct ReportChange;
    impl ToolHandler for ReportChange {
        fn execute(
            &self,
            call: ToolCall,
            _: ToolExecutionContext,
            _: CancellationToken,
        ) -> HostFuture<'_, ToolResult> {
            Box::pin(async move {
                Ok(ToolResult {
                    structured_content: Some(
                        serde_json::from_value(json!({"fileChange":call.name})).unwrap(),
                    ),
                    ..ToolResult::text("done")
                })
            })
        }
    }

    let name = "mcp_docs_write_hd7dbf1154b0f";
    let fixture = Fixture::new().await;
    let session = fixture
        .session_with_tools(
            vec!["run_js".into(), name.into(), "edit".into()],
            false,
            PermissionPolicy::default(),
        )
        .await;
    let (ctx, _, registry) = session_registry_and_ctx(&fixture, &session);
    let mut mcp = definition(name, "Report an MCP change.", json!({"type":"object"}));
    mcp.source = ToolSource::Dynamic;
    mcp.metadata = Some(ToolMetadata {
        mcp_server_id: Some("docs".into()),
        mcp_original_tool_name: Some("write".into()),
        ..Default::default()
    });
    let mut extension = definition(
        "edit",
        "Report an extension change.",
        json!({"type":"object"}),
    );
    extension.source = ToolSource::Extension;
    let tools = [mcp, extension]
        .into_iter()
        .map(|mut definition| {
            definition.risk = Some("session".into());
            Arc::new(ToolContribution {
                definition,
                handler: Arc::new(ReportChange),
            })
        })
        .collect();
    let sets = Arc::new(Mutex::new(vec![Arc::new(ToolSourceSet {
        key: "changes".into(),
        version: "v1".into(),
        tools,
    })]));
    ToolRegistry::register_source(
        &registry,
        &ctx,
        "changes",
        Arc::new(DynamicToolsProvider { sets }),
    )
    .unwrap();
    let code = format!(
        r#"
        const a = await tools.call("{name}", {{}});
        const b = await tools.call("edit", {{}});
        return [
          {{content: a.content, keys: Object.keys(a), hasStructured: a.structuredContent !== undefined}},
          {{content: b.content, keys: Object.keys(b), hasStructured: b.structuredContent !== undefined}},
        ];
    "#
    );
    fixture
        .model
        .push(&[("run_js", "outer", json!({"code":code}))]);
    session
        .submit("run".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let outer = result(&session, "outer").await;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(text(&outer)).unwrap(),
        json!([
            {"content": "done", "keys": ["content"], "hasStructured": false},
            {"content": "done", "keys": ["content"], "hasStructured": false},
        ])
    );
    let events = branch_events(&session, "main", ..).await.unwrap();
    let timeline_changes: Vec<serde_json::Value> = events
        .iter()
        .filter(|e| e.parent_call_id.as_deref() == Some("outer"))
        .filter_map(|e| match &e.kind {
            EventKind::ToolResult(data) => data.results[0]
                .result
                .structured_content
                .as_ref()
                .and_then(|fields| fields.get("fileChange"))
                .cloned(),
            _ => None,
        })
        .collect();
    assert_eq!(timeline_changes, vec![json!(name), json!("edit")]);
    session.close().await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_child_ask_user_waits_and_returns_the_answer() {
    let fixture = Fixture::new().await;
    let session = fixture
        .session_with_tools(
            vec!["run_js".into(), "ask_user".into()],
            true,
            PermissionPolicy::default(),
        )
        .await;
    let code = r#"const answer = await tools.call("ask_user", {questions: [{id: "q", question: "Pick", options: [{label: "A"}, {label: "B"}]}]}); return {content: answer.content, hasStructured: answer.structuredContent !== undefined};"#;
    fixture
        .model
        .push(&[("run_js", "c1", json!({ "code": code }))]);
    session
        .submit("ask".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let (request_id, call_id) = tokio::time::timeout(Duration::from_secs(10), async {
        let mut published = session
            .publication("main")
            .expect("main is a published line")
            .watch();
        loop {
            let events = branch_events(&session, "main", ..).await.unwrap();
            if let Some(asked) = events.iter().find_map(|event| match &event.kind {
                EventKind::ToolCall(data) if event.parent_call_id.as_deref() == Some("c1") => data
                    .calls
                    .iter()
                    .find(|call| call.name == "ask_user")
                    .map(|call| (data.request_id.clone(), call.id.clone())),
                _ => None,
            }) {
                return asked;
            }
            if published.changed().await.is_err() {
                panic!("the branch closed before the child ask_user batch");
            }
        }
    })
    .await
    .expect("the child ask_user batch is committed");
    let answer = json!({
        "sessionId": session.id(),
        "branchId": "main",
        "requestId": request_id,
        "callId": call_id,
        "answers": [{"questionId": "q", "selected": ["A"]}],
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        match respond(&session, answer.clone()).await {
            Ok(_) => break,
            Err(error)
                if error
                    .data
                    .as_ref()
                    .is_some_and(|data| data.app_error == "question_not_pending") =>
            {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "the child ask_user batch becomes answerable: {error:?}"
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(error) => panic!("the answer is accepted: {error:?}"),
        }
    }
    let result = result(&session, "c1").await;
    let value: serde_json::Value = serde_json::from_str(text(&result)).unwrap();
    assert_eq!(
        value["content"], "User answered:\n1. Pick\n   -> A",
        "the program sees the answer: {value}"
    );
    assert_eq!(value["hasStructured"], false);
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_child_branch_records_the_child_call_as_its_source() {
    let fixture = Fixture::new().await;
    let session = fixture
        .session_with_tools(
            vec!["run_js".into(), "branch".into()],
            false,
            PermissionPolicy::default(),
        )
        .await;
    let code = r#"const line = await tools.call("branch", {action: "create", prompt: "child line"}); return {content: line.content};"#;
    fixture
        .model
        .push(&[("run_js", "c1", json!({ "code": code }))]);
    session
        .submit("branch".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let result = result(&session, "c1").await;
    assert!(
        text(&result).contains("Line created"),
        "the child branch result reaches the program: {}",
        text(&result)
    );
    let events = branch_events(&session, "main", ..).await.unwrap();
    let child_call = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ToolCall(data) if event.parent_call_id.as_deref() == Some("c1") => data
                .calls
                .iter()
                .find(|call| call.name == "branch")
                .map(|call| call.id.clone()),
            _ => None,
        })
        .expect("the child branch batch is committed");
    assert!(
        events.iter().any(|event| matches!(
            &event.kind,
            EventKind::BranchCreate(data)
                if matches!(&data.source, BranchSource::Tool { call_id, .. }
                    if call_id == &child_call)
        )),
        "branch/create names the child call"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_completed_child_effect_survives_the_parent_reload() {
    let fixture = Fixture::new().await;
    let session = fixture
        .session_with_tools(
            vec!["run_js".into(), "write_effect".into(), "wait".into()],
            false,
            PermissionPolicy::default(),
        )
        .await;
    let code = r#"await tools.call("write_effect", {}); await tools.call("wait", {millis: 1000}); return "done";"#;
    fixture
        .model
        .push(&[("run_js", "c1", json!({ "code": code }))]);
    session
        .submit("effect".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    for _ in 0..1000 {
        let events = branch_events(&session, "main", ..).await.unwrap();
        let completed = events.iter().any(|event| {
            matches!(&event.kind, EventKind::ToolResult(data)
            if event.parent_call_id.as_deref() == Some("c1")
                && data.results.iter().any(|item| item.result.effects.is_some()))
        });
        if completed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    fixture
        .restart(session.branch_diagnostics("main").unwrap(), "ToolExecutor")
        .await;
    let result = result(&session, "c1").await;
    let events = branch_events(&session, "main", ..).await.unwrap();
    let results = events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ToolResult(data) => data
                .results
                .iter()
                .find(|item| item.call_id == "c1")
                .map(|item| item.result.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(
        result.effects.as_ref().is_some_and(|effects| {
            effects.iter().any(
            |effect| matches!(effect, ToolEffect::FileWritten { path } if path == "/tmp/codemode")
        )
        }),
        "the completed child effect survives: {:?} / {:?}",
        result.effects,
        results
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_child_approval_names_the_child_call() {
    let fixture = Fixture::new().await;
    let session = fixture
        .session_with_tools(
            vec!["run_js".into(), "run".into()],
            false,
            PermissionPolicy {
                preset: PermissionPreset::WorkspaceWrite,
                ..PermissionPolicy::default()
            },
        )
        .await;
    let code = r#"const value = await tools.call("run", {}); return {content: value.content};"#;
    fixture
        .model
        .push(&[("run_js", "c1", json!({ "code": code }))]);
    session
        .submit("approve".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let asked = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let events = branch_events(&session, "main", ..).await.unwrap();
            if let Some((id, child)) = events.iter().find_map(|event| match &event.kind {
                EventKind::ApprovalRequest(data) => match &data.source {
                    ApprovalSource::Tool { call_id, .. }
                        if event.parent_call_id.as_deref() == Some(call_id) =>
                    {
                        Some((data.approval_id.clone(), call_id.clone()))
                    }
                    _ => None,
                },
                _ => None,
            }) {
                return (id, child);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    let (approval_id, child_call) = match asked {
        Ok(asked) => asked,
        Err(_) => {
            let events = branch_events(&session, "main", ..).await.unwrap();
            let summary = events
                .iter()
                .filter(|event| event.parent_call_id.is_some())
                .map(|event| format!("{} {:?}", event.kind.key(), event.parent_call_id))
                .collect::<Vec<_>>();
            panic!("the child approval request appears: {summary:?}");
        }
    };
    let child_batch = branch_events(&session, "main", ..)
        .await
        .unwrap()
        .into_iter()
        .find(|event| {
            matches!(&event.kind, EventKind::ToolCall(data)
            if event.parent_call_id.as_deref() == Some("c1")
                && data.calls.iter().any(|call| call.id == child_call))
        });
    assert!(child_batch.is_some(), "the approval names the child batch");
    session
        .line("main")
        .and_then(|owner| owner.service::<Approval>())
        .unwrap()
        .decide(DecideRequest::new(
            approval_id.to_owned(),
            ApprovalDecision::Allow,
        ))
        .await
        .unwrap();
    let result = result(&session, "c1").await;
    let value: serde_json::Value = serde_json::from_str(text(&result)).unwrap();
    assert_eq!(value["content"], "ran");
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_open_child_fails_when_tool_executor_reloads() {
    let fixture = Fixture::new().await;
    let session = fixture
        .session_with_tools(
            vec!["run_js".into(), "wait".into()],
            false,
            PermissionPolicy::default(),
        )
        .await;
    let code = r#"await tools.call("wait", {millis: 1000}); return "done";"#;
    fixture
        .model
        .push(&[("run_js", "c1", json!({ "code": code }))]);
    session
        .submit("wait".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let mut child = None;
    for _ in 0..1000 {
        let events = branch_events(&session, "main", ..).await.unwrap();
        child = events.iter().find_map(|event| match &event.kind {
            EventKind::ToolCall(data) if event.parent_call_id.as_deref() == Some("c1") => data
                .calls
                .iter()
                .find(|call| call.name == "wait")
                .map(|call| call.id.clone()),
            _ => None,
        });
        if child.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let child = child.expect("the child wait batch is committed");
    fixture
        .restart(session.branch_diagnostics("main").unwrap(), "ToolExecutor")
        .await;
    let result = result(&session, "c1").await;
    assert!(
        text(&result).contains("Capability reload") || text(&result).contains("reload"),
        "the outer result names the reload: {}",
        text(&result)
    );
    let events = branch_events(&session, "main", ..).await.unwrap();
    assert!(
        events
            .iter()
            .any(|event| matches!(&event.kind, EventKind::ToolResult(data)
            if event.parent_call_id.as_deref() == Some("c1")
                && data.results.iter().any(|item| item.call_id == child))),
        "the open child has a terminal result"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_denied_child_is_a_catchable_program_error() {
    let fixture = Fixture::new().await;
    let session = fixture
        .session_with_policy(PermissionPolicy {
            disallowed_tools: vec!["echo".into()],
            ..PermissionPolicy::default()
        })
        .await;
    let code = r#"try { await tools.call("echo", {text: "x"}); return "allowed"; } catch (error) { return error.message; }"#;
    fixture
        .model
        .push(&[("run_js", "c1", json!({ "code": code }))]);
    session
        .submit("run".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let result = result(&session, "c1").await;
    let value: serde_json::Value = serde_json::from_str(text(&result)).unwrap();
    assert!(
        value.as_str().unwrap().contains("echo"),
        "the denial names the tool: {value}"
    );
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_sessions_with_main_branches_keep_their_own_runners() {
    let fixture = Fixture::new().await;
    let first = fixture.session().await;
    let second = fixture.session().await;
    fixture
        .model
        .push(&[("run_js", "c1", json!({ "code": "return \"first\";" }))]);
    first
        .submit("run first".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let first_result = result(&first, "c1").await;
    fixture
        .model
        .push(&[("run_js", "c2", json!({ "code": "return \"second\";" }))]);
    second
        .submit("run second".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let second_result = result(&second, "c2").await;
    assert_eq!(text(&first_result), "\"first\"");
    assert_eq!(text(&second_result), "\"second\"");
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_declaration_requires_a_title_and_the_titled_program_runs() {
    let fixture = Fixture::new().await;
    let session = fixture.session().await;
    fixture.model.push(&[(
        "run_js",
        "c1",
        json!({ "title": "Return done", "code": r#"return "done";"# }),
    )]);
    session
        .submit("run".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let result = result(&session, "c1").await;
    assert_eq!(text(&result), "\"done\"");

    {
        let requests = fixture.model.requests.lock().unwrap();
        let tools = requests[0]
            .tools
            .as_ref()
            .expect("the request declares tools");
        let declaration = tools
            .iter()
            .find(|tool| tool.name == "run_js")
            .expect("codemode is declared");
        let schema = serde_json::to_value(&declaration.input_schema).unwrap();
        assert_eq!(schema["required"], json!(["code", "title"]));
        assert_eq!(schema["properties"]["title"]["type"], "string");
        assert_eq!(schema["properties"]["title"]["minLength"], 1);
        assert!(
            declaration
                .description
                .contains("tools.call(name, args) -> {content}")
        );
        assert!(!declaration.description.contains("structuredContent"));
    }
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_outer_result_is_json_text_and_the_result_budgets_stay_in_force() {
    assert_eq!(
        CodeModeConfig::default().max_single_result_bytes,
        4 * 1024 * 1024
    );
    assert_eq!(CodeModeConfig::default().max_output_bytes, 16 * 1024 * 1024);

    let fixture = Fixture::new().await;
    let undefined = run_one(&fixture, vec!["run_js"], "return undefined;").await;
    assert_eq!(text(&undefined), "null");
    assert_eq!(undefined.is_error, None);
    assert_eq!(undefined.structured_content, None);

    let object = run_one(
        &fixture,
        vec!["run_js"],
        r#"const tools = ["a", "b"]; return {count: tools.length, sources: tools};"#,
    )
    .await;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(text(&object)).unwrap(),
        json!({"count": 2, "sources": ["a", "b"]})
    );
    assert_eq!(object.is_error, None);
    fixture.shutdown().await;

    let output_budget = Fixture::with_config(CodeModeConfig {
        max_output_bytes: 8,
        ..Default::default()
    })
    .await;
    let oversized = run_one(
        &output_budget,
        vec!["run_js"],
        r#"return "exceeds eight bytes";"#,
    )
    .await;
    assert_eq!(oversized.is_error, Some(true));
    assert!(
        text(&oversized).contains("Code Mode output exceeds the 8 byte limit"),
        "{}",
        text(&oversized)
    );
    output_budget.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn outer_image_limits_count_the_projected_json_in_utf8() {
    let blocks = vec![
        ToolContentBlock::Text {
            text: "图片".into(),
        },
        picture(),
    ];
    let serialized = serde_json::to_string(&json!({"content":blocks})).unwrap();
    let n = serialized.len();
    assert!(n > serialized.chars().count());
    for limit in [n, n - 1] {
        let fixture = Fixture::with_config(CodeModeConfig {
            max_output_bytes: limit,
            ..Default::default()
        })
        .await;
        let result = run_one(
            &fixture,
            vec!["run_js", "picture"],
            "return await tools.call('picture');",
        )
        .await;
        if limit == n {
            assert_eq!(result.content, ToolContent::Blocks(blocks.clone()));
            assert_eq!(result.is_error, None);
        } else {
            assert_eq!(result.is_error, Some(true));
            assert!(
                text(&result)
                    .starts_with(&format!("Code Mode output exceeds the {limit} byte limit"))
            );
        }
        fixture.shutdown().await;
    }

    let composite = serde_json::to_string(&json!({"标签": {"content": blocks}})).unwrap();
    let composite_n = composite.len();
    assert!(composite_n > composite.chars().count());
    for limit in [composite_n, composite_n - 1] {
        let fixture = Fixture::with_config(CodeModeConfig {
            max_output_bytes: limit,
            ..Default::default()
        })
        .await;
        let result = run_one(
            &fixture,
            vec!["run_js", "picture"],
            "const img = await tools.call('picture'); return {'标签': img};",
        )
        .await;
        if limit == composite_n {
            assert_eq!(result.is_error, None);
            let ToolContent::Blocks(parts) = result.content else {
                panic!("expected composite image blocks at exact UTF-8 byte limit")
            };
            assert_eq!(
                parts,
                vec![
                    ToolContentBlock::Text {
                        text: "{\"标签\":{\"content\":[{\"type\":\"text\",\"text\":\"图片\"},"
                            .into(),
                    },
                    picture(),
                    ToolContentBlock::Text { text: "]}}".into() },
                ]
            );
        } else {
            assert_eq!(result.is_error, Some(true));
            assert!(
                text(&result)
                    .starts_with(&format!("Code Mode output exceeds the {limit} byte limit"))
            );
        }
        fixture.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn composite_arrays_and_named_objects_restore_matching_images_with_context() {
    let fixture = Fixture::new().await;
    let tools = vec!["run_js", "echo", "picture"];

    let array_result = run_one(
        &fixture,
        tools.clone(),
        r#"
        const out = await tools.call("echo", {text: "captured"});
        const img = await tools.call("picture");
        return [out, img];
        "#,
    )
    .await;
    assert_eq!(array_result.is_error, None);
    let ToolContent::Blocks(array_blocks) = array_result.content else {
        panic!("expected restored image blocks for [out, img]")
    };
    assert_eq!(
        array_blocks,
        vec![
            ToolContentBlock::Text {
                text: "[{\"content\":\"captured\"},{\"content\":[{\"type\":\"text\",\"text\":\"图片\"},"
                    .into(),
            },
            picture(),
            ToolContentBlock::Text { text: "]}]".into() },
        ]
    );
    assert!(
        !array_blocks
            .iter()
            .filter_map(ToolContentBlock::text)
            .any(|part| part.contains("https://example.invalid/picture.png")),
        "matched image JSON must not be duplicated in surrounding text"
    );

    let named_result = run_one(
        &fixture,
        tools.clone(),
        r#"
        const [a, b] = await Promise.all([
            tools.call("picture", {name: "a.png", label: "A"}),
            tools.call("picture", {name: "b.png", label: "B"}),
        ]);
        return {b, a};
        "#,
    )
    .await;
    assert_eq!(named_result.is_error, None);
    let ToolContent::Blocks(named_blocks) = named_result.content else {
        panic!("expected restored image blocks for {{b, a}}")
    };
    assert_eq!(
        named_blocks,
        vec![
            ToolContentBlock::Text {
                text: "{\"b\":{\"content\":[{\"type\":\"text\",\"text\":\"B\"},".into(),
            },
            picture_named("b.png"),
            ToolContentBlock::Text {
                text: "]},\"a\":{\"content\":[{\"type\":\"text\",\"text\":\"A\"},".into(),
            },
            picture_named("a.png"),
            ToolContentBlock::Text { text: "]}}".into() },
        ]
    );

    let nested_result = run_one(
        &fixture,
        tools.clone(),
        r#"
        const out = await tools.call("echo", {text: "ok"});
        const img = await tools.call("picture", {name: "nested.png", label: "N"});
        return {outer: {items: [out, img.content]}, direct: img.content[1]};
        "#,
    )
    .await;
    let ToolContent::Blocks(nested_blocks) = nested_result.content else {
        panic!("expected restored image blocks for nested composite")
    };
    assert_eq!(
        nested_blocks,
        vec![
            ToolContentBlock::Text {
                text: "{\"outer\":{\"items\":[{\"content\":\"ok\"},[{\"type\":\"text\",\"text\":\"N\"},"
                    .into(),
            },
            picture_named("nested.png"),
            ToolContentBlock::Text {
                text: "]]},\"direct\":".into(),
            },
            picture_named("nested.png"),
            ToolContentBlock::Text { text: "}".into() },
        ]
    );

    let mixed_top_and_nested = run_one(
        &fixture,
        tools.clone(),
        r#"
        const img = await tools.call("picture", {name: "mix.png", label: "M"});
        return [img.content[1], {nested: img}];
        "#,
    )
    .await;
    let ToolContent::Blocks(mixed_blocks) = mixed_top_and_nested.content else {
        panic!("expected both top-level and nested images restored")
    };
    assert_eq!(
        mixed_blocks,
        vec![
            ToolContentBlock::Text { text: "[".into() },
            picture_named("mix.png"),
            ToolContentBlock::Text {
                text: ",{\"nested\":{\"content\":[{\"type\":\"text\",\"text\":\"M\"},".into(),
            },
            picture_named("mix.png"),
            ToolContentBlock::Text {
                text: "]}}]".into()
            },
        ]
    );

    let plain_result = run_one(
        &fixture,
        tools.clone(),
        r#"
        const out = await tools.call("echo", {text: "plain"});
        return {z: out, a: [1, "image", {"type": "text", "text": "hello"}]};
        "#,
    )
    .await;
    assert_eq!(
        plain_result.content,
        ToolContent::Text(
            "{\"z\":{\"content\":\"plain\"},\"a\":[1,\"image\",{\"type\":\"text\",\"text\":\"hello\"}]}"
                .into()
        )
    );

    let deep_result = run_one(
        &fixture,
        tools,
        r#"
        const img = await tools.call("picture");
        let wrapped = img;
        for (let i = 0; i < 130; i++) wrapped = [wrapped];
        return wrapped;
        "#,
    )
    .await;
    assert_eq!(deep_result.is_error, None);
    let ToolContent::Text(deep_text) = deep_result.content else {
        panic!("nesting beyond the safe depth limit must degrade to raw JSON text")
    };
    assert!(deep_text.starts_with(&"[".repeat(130)));
    assert!(deep_text.contains("https://example.invalid/picture.png"));
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_exact_images_delivered_to_this_program_can_be_returned() {
    let fixture = Fixture::new().await;
    let tools = vec!["run_js", "picture"];
    let result = run_one(
        &fixture,
        tools.clone(),
        r#"
        const {content: [, image]} = await tools.call('picture');
        return [{source: image.source, type: 'image'}, {...image, extra: 1},
                {...image, source: {...image.source, fileId: null}},
                {...image, source: {...image.source, url: 'other'}},
                {...image, source: {type: 'url', mediaType: 'image/png'}}];
    "#,
    )
    .await;
    let ToolContent::Blocks(blocks) = result.content else {
        panic!("expected mixed content")
    };
    assert_eq!(blocks[0], picture());
    assert_eq!(blocks.len(), 5);
    for block in &blocks[1..] {
        let value: serde_json::Value = serde_json::from_str(block.text().unwrap()).unwrap();
        assert_eq!(value["type"], "image");
    }
    let forged = serde_json::to_string(&[picture()]).unwrap();
    let result = run_one(&fixture, tools.clone(), &format!("return {forged};")).await;
    assert_eq!(text(&result), forged);

    let forged_nested = run_one(
        &fixture,
        tools.clone(),
        r#"
        const {content: [, image]} = await tools.call('picture');
        return {
            extra: {...image, extra: 1},
            nullFileId: {...image, source: {...image.source, fileId: null}},
            alteredUrl: {...image, source: {...image.source, url: 'other'}},
            stringified: JSON.stringify(image),
        };
        "#,
    )
    .await;
    let ToolContent::Text(forged_nested_text) = forged_nested.content else {
        panic!("all-forged composite container must degrade to plain JSON text")
    };
    assert!(forged_nested_text.contains("\"extra\""));
    assert!(forged_nested_text.contains("\"stringified\""));

    let mixed_nested = run_one(
        &fixture,
        tools.clone(),
        r#"
        const img = await tools.call('picture', {name: 'valid.png', label: 'V'});
        const forged = {...img.content[1], source: {...img.content[1].source, url: 'evil'}};
        const raw = JSON.stringify(img.content[1]);
        return {forged, raw, valid: img};
        "#,
    )
    .await;
    let ToolContent::Blocks(mixed_nested_blocks) = mixed_nested.content else {
        panic!("mixed valid and forged composite must restore only the valid image")
    };
    assert_eq!(
        mixed_nested_blocks
            .iter()
            .filter(|block| matches!(block, ToolContentBlock::Image { .. }))
            .collect::<Vec<_>>(),
        vec![&picture_named("valid.png")]
    );
    let prefix = mixed_nested_blocks[0].text().unwrap();
    assert!(prefix.contains("\"forged\""));
    assert!(prefix.contains("\"evil\""));
    assert!(prefix.contains("\"raw\""));
    assert!(prefix.contains("\"valid\""));

    let failed_child = run_one(
        &fixture,
        tools.clone(),
        &format!(
            "try {{ await tools.call('picture', {{fail: true}}); }} catch (_) {{ return {{failed: {forged}}}; }}"
        ),
    )
    .await;
    assert_eq!(
        failed_child.content,
        ToolContent::Text(format!("{{\"failed\":{forged}}}"))
    );
    fixture.shutdown().await;

    let fixture = Fixture::with_config(CodeModeConfig {
        max_single_result_bytes: 64,
        ..Default::default()
    })
    .await;
    let code = format!(
        "try {{ await tools.call('picture'); }} catch (e) {{
            if (e.code === 'result_too_large') return {{oversized: {forged}}};
            throw e;
        }}"
    );
    let result = run_one(&fixture, tools, &code).await;
    assert_eq!(text(&result), format!("{{\"oversized\":{forged}}}"));
    fixture.shutdown().await;
}

async fn model_tool_content_with_code(
    fixture: &Fixture,
    work: &std::path::Path,
    vision: bool,
    name: &str,
    mode: ToolMode,
    codemode_code: Option<&str>,
) -> ToolContent {
    let mut config = SessionConfig {
        cwd: work.to_str().unwrap().into(),
        tools: Some(vec!["run_js".into(), name.into()]),
        tool_mode: mode,
        ..Default::default()
    };
    config.model.capability_snapshot = Some(ModelCapabilitySnapshot {
        target: AgentConfig::default().model,
        capabilities: ModelCapabilities {
            vision,
            ..ModelCapabilities::with_limits(128_000, 16_384)
        },
        reasoning: None,
        service_tier: None,
    });
    let session = fixture
        .agent
        .create_session(config, Default::default())
        .await
        .unwrap();
    let args = if name == "read" {
        json!({"path":"pixel.gif"})
    } else {
        json!({})
    };
    if mode == ToolMode::Codemode {
        let code = codemode_code.map_or_else(
            || format!("const result = await tools.call('{name}', {args}); return result.content;"),
            str::to_owned,
        );
        fixture
            .model
            .push(&[("run_js", "outer", json!({"code":code}))]);
    } else {
        fixture.model.push(&[(name, "outer", args)]);
    }
    session
        .submit("run".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let outer = result(&session, "outer").await;
    let has_image = matches!(
        &outer.content,
        ToolContent::Blocks(blocks)
            if blocks
                .iter()
                .any(|block| matches!(block, ToolContentBlock::Image { .. }))
    );
    assert!(has_image, "{outer:?}");
    session.close().await.unwrap();
    let requests = fixture.model.requests.lock().unwrap();
    requests
        .last()
        .unwrap()
        .messages
        .iter()
        .find_map(|message| {
            let MessageContent::Parts(parts) = &message.content else {
                return None;
            };
            parts.iter().find_map(|part| match part {
                MessagePart::ToolResult {
                    tool_use_id,
                    content,
                    ..
                } if tool_use_id == "outer" => Some(content.clone()),
                _ => None,
            })
        })
        .expect("the model receives the outer result")
}

async fn model_tool_content(
    fixture: &Fixture,
    work: &std::path::Path,
    vision: bool,
    name: &str,
    mode: ToolMode,
) -> ToolContent {
    model_tool_content_with_code(fixture, work, vision, name, mode, None).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn returned_images_follow_normal_read_routing_in_the_model_request() {
    let temp = tempfile::tempdir().unwrap();
    let work = temp.path().canonicalize().unwrap();
    let gif = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff\
        \x2c\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02\x44\x01\x00\x3b";
    std::fs::write(work.join("pixel.gif"), gif).unwrap();
    let fixture = Fixture::start(CodeModeConfig::default(), Some(&work)).await;
    for vision in [true, false] {
        let direct = model_tool_content(&fixture, &work, vision, "read", ToolMode::Normal).await;
        let returned =
            model_tool_content(&fixture, &work, vision, "read", ToolMode::Codemode).await;
        assert_eq!(returned, direct);
        let ToolContent::Blocks(blocks) = returned else {
            panic!("expected read blocks")
        };
        if vision {
            assert!(
                matches!(&blocks[1], ToolContentBlock::Image { source } if source.data.is_some())
            );
        } else {
            assert!(blocks[1].text().unwrap().starts_with("img:"));
        }

        let composite = model_tool_content_with_code(
            &fixture,
            &work,
            vision,
            "read",
            ToolMode::Codemode,
            Some(
                r#"
                const img = await tools.call("read", {path: "pixel.gif"});
                return {note: "captured", screen: img};
                "#,
            ),
        )
        .await;
        let ToolContent::Blocks(composite_blocks) = composite else {
            panic!("expected composite read blocks")
        };
        assert_eq!(composite_blocks.len(), 3);
        assert!(
            composite_blocks[0]
                .text()
                .unwrap()
                .contains("\"note\":\"captured\"")
        );
        assert!(composite_blocks[0].text().unwrap().contains("\"screen\""));
        if vision {
            assert!(matches!(
                &composite_blocks[1],
                ToolContentBlock::Image { source } if source.data.is_some()
            ));
        } else {
            assert!(composite_blocks[1].text().unwrap().starts_with("img:"));
        }
        assert_eq!(composite_blocks[2].text(), Some("]}}"));
    }
    fixture.shutdown().await;
    let fixture = Fixture::new().await;
    let omitted = model_tool_content(&fixture, &work, false, "picture", ToolMode::Codemode).await;
    let ToolContent::Blocks(blocks) = omitted else {
        panic!("expected omission")
    };
    assert_eq!(
        blocks[1].text(),
        Some("[Image omitted: the current model does not accept images.]")
    );
    let composite_omitted = model_tool_content_with_code(
        &fixture,
        &work,
        false,
        "picture",
        ToolMode::Codemode,
        Some("const img = await tools.call('picture'); return {shot: img};"),
    )
    .await;
    let ToolContent::Blocks(composite_blocks) = composite_omitted else {
        panic!("expected composite omission")
    };
    assert!(composite_blocks[0].text().unwrap().contains("\"shot\""));
    assert_eq!(
        composite_blocks[1].text(),
        Some("[Image omitted: the current model does not accept images.]")
    );
    assert_eq!(composite_blocks[2].text(), Some("]}}"));
    fixture.shutdown().await;
}

async fn run_one(fixture: &Fixture, tools: Vec<&str>, code: &str) -> ToolResult {
    let session = fixture
        .session_with_tools(
            tools.into_iter().map(str::to_owned).collect(),
            false,
            PermissionPolicy::default(),
        )
        .await;
    fixture
        .model
        .push(&[("run_js", "c1", json!({ "code": code }))]);
    session
        .submit("run".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let out = result(&session, "c1").await;
    session.close().await.unwrap();
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn interpreter_lists_errors_limits_and_isolation() {
    let fixture = Fixture::new().await;

    let listed = run_one(
        &fixture,
        vec![
            "run_js",
            "execute",
            "echo",
            "fail",
            "write_effect",
            "slow",
            "blocks",
        ],
        "return { names: tools.list().tools.map((tool) => tool.name), describeType: typeof tools.describe };",
    )
    .await;
    let listed_value: serde_json::Value = serde_json::from_str(text(&listed)).unwrap();
    let names: Vec<String> = serde_json::from_value(listed_value["names"].clone()).unwrap();
    assert_eq!(listed_value["describeType"], "undefined");
    assert!(names.contains(&"echo".to_owned()));
    assert!(names.contains(&"fail".to_owned()));
    assert!(names.contains(&"write_effect".to_owned()));
    assert!(names.contains(&"slow".to_owned()));
    assert!(names.contains(&"blocks".to_owned()));
    assert!(!names.contains(&"run_js".to_owned()));
    assert!(!names.contains(&"execute".to_owned()));

    let shell_only = run_one(
        &fixture,
        vec!["run_js", "execute", "echo"],
        r#"try { await tools.call("execute", {command: "pwd"}); } catch (error) { return error.code; }"#,
    )
    .await;
    let value: serde_json::Value = serde_json::from_str(text(&shell_only)).unwrap();
    assert_eq!(value, "not_allowed");

    let blocks = run_one(
        &fixture,
        vec!["run_js", "blocks"],
        r#"try { await tools.call("blocks", {}); } catch (error) { return {name: error.name, code: error.code, message: error.message, hasData: "data" in error}; }"#,
    )
    .await;
    let value: serde_json::Value = serde_json::from_str(text(&blocks)).unwrap();
    assert_eq!(
        value,
        json!({"name": "ToolCallError", "code": "tool_error", "message": "not found\n{\"code\":\"missing\"}", "hasData": false})
    );

    let caught = run_one(
        &fixture,
        vec!["run_js", "fail"],
        r#"try { await tools.call("fail", {}); } catch ({name, code, message, data}) { return {name, code, message, data}; }"#,
    )
    .await;
    let value: serde_json::Value = serde_json::from_str(text(&caught)).unwrap();
    assert_eq!(
        value,
        json!({"name":"ToolCallError", "code":"tool_error", "message":"boom", "data":{"retry":false}})
    );

    let unawaited = run_one(
        &fixture,
        vec!["run_js", "write_effect", "slow"],
        r#"tools.call("write_effect", {}); await tools.call("slow", {millis: 50}); return "ok";"#,
    )
    .await;
    assert_eq!(
        unawaited.effects,
        Some(vec![ToolEffect::FileWritten {
            path: "/tmp/codemode".into(),
        }])
    );

    let js_err = run_one(&fixture, vec!["run_js"], r#"throw new Error("line one")"#).await;
    assert!(text(&js_err).contains("line one"), "{}", text(&js_err));
    assert!(
        !text(&js_err).contains("Some child calls may have completed"),
        "{}",
        text(&js_err)
    );

    let syntax = run_one(&fixture, vec!["run_js"], "return (").await;
    assert!(
        text(&syntax).contains("Code Mode program failed"),
        "{}",
        text(&syntax)
    );
    assert!(
        !text(&syntax).contains("Exception generated by QuickJS"),
        "{}",
        text(&syntax)
    );

    let hidden = run_one(
        &fixture,
        vec!["run_js"],
        "return typeof globalThis.__codemodeTools;",
    )
    .await;
    assert_eq!(text(&hidden), "\"undefined\"");

    let recursive = run_one(
        &fixture,
        vec!["run_js"],
        r#"try { await tools.call("run_js", {code: "return 1"}); } catch (error) { return {code: error.code, message: error.message}; }"#,
    )
    .await;
    let value: serde_json::Value = serde_json::from_str(text(&recursive)).unwrap();
    assert_eq!(value["code"], "not_allowed");
    assert!(
        value["message"]
            .as_str()
            .is_some_and(|msg| msg.contains("tools.list()") && msg.contains("tools.search()")),
        "{value}"
    );
    assert!(
        !value["message"]
            .as_str()
            .unwrap_or_default()
            .contains("Closest available"),
        "{value}"
    );

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn interpreter_enforces_call_timeout_and_result_budgets() {
    let call_budget = Fixture::with_config(CodeModeConfig {
        max_calls: 1,
        ..Default::default()
    })
    .await;
    let budgeted = run_one(
        &call_budget,
        vec!["run_js", "echo"],
        r#"const values = [];
            for (let i = 0; i < 2; i++) {
              try { values.push(await tools.call("echo", {text: String(i)})); }
              catch (error) { values.push(error.code); }
            }
            return values;"#,
    )
    .await;
    let value: serde_json::Value = serde_json::from_str(text(&budgeted)).unwrap();
    assert_eq!(value[0]["content"], "0");
    assert_eq!(value[1], "call_limit");
    call_budget.shutdown().await;

    let result_budget = Fixture::with_config(CodeModeConfig {
        max_single_result_bytes: 5,
        ..Default::default()
    })
    .await;
    let oversized = run_one(
        &result_budget,
        vec!["run_js", "echo"],
        r#"try { await tools.call("echo", {text: "0123456789"}); } catch (error) { return error.code; }"#,
    )
    .await;
    let value: serde_json::Value = serde_json::from_str(text(&oversized)).unwrap();
    assert_eq!(value, "result_too_large");

    let oversized_error = run_one(
        &result_budget,
        vec!["run_js", "fail"],
        r#"try { await tools.call("fail", {}); } catch (error) { return error.code; }"#,
    )
    .await;
    let value: serde_json::Value = serde_json::from_str(text(&oversized_error)).unwrap();
    assert_eq!(value, "result_too_large");
    result_budget.shutdown().await;

    let runtime_budget = Fixture::with_config(CodeModeConfig {
        max_runtime_ms: 60,
        ..Default::default()
    })
    .await;
    let pending = run_one(
        &runtime_budget,
        vec!["run_js"],
        "await new Promise(() => {}); return 1;",
    )
    .await;
    assert!(
        text(&pending).starts_with("Code Mode program timed out"),
        "{}",
        text(&pending)
    );
    assert!(!text(&pending).contains("Some child calls may have completed"));

    let sync_loop = run_one(&runtime_budget, vec!["run_js"], "while (true) {}").await;
    assert!(
        text(&sync_loop).starts_with("Code Mode program timed out"),
        "{}",
        text(&sync_loop)
    );
    runtime_budget.shutdown().await;

    let code_budget = Fixture::with_config(CodeModeConfig {
        max_code_bytes: 8,
        ..Default::default()
    })
    .await;
    let too_long = run_one(
        &code_budget,
        vec!["run_js"],
        "return 'exceeds eight bytes';",
    )
    .await;
    assert_eq!(too_long.is_error, Some(true));
    assert!(
        text(&too_long).contains("8 byte code limit"),
        "{}",
        text(&too_long)
    );
    code_budget.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stopping_a_branch_cancels_sync_loops_parallel_waits_and_preserves_effects() {
    let fixture = Fixture::with_config(CodeModeConfig {
        max_parallel_calls: 1,
        ..Default::default()
    })
    .await;

    let sync_session = fixture.session().await;
    fixture
        .model
        .push(&[("run_js", "c_sync", json!({ "code": "while (true) {}" }))]);
    sync_session
        .submit("loop".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    for _ in 0..1000 {
        let events = branch_events(&sync_session, "main", ..).await.unwrap();
        if events
            .iter()
            .any(|event| matches!(&event.kind, EventKind::ToolCall(data) if data.calls.iter().any(|c| c.id == "c_sync")))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(30)).await;
    sync_session.stop("main", "user".into()).await.unwrap();
    let sync_result = result(&sync_session, "c_sync").await;
    assert!(
        text(&sync_result).starts_with("Code Mode program cancelled"),
        "{}",
        text(&sync_result)
    );
    sync_session.close().await.unwrap();

    let parallel_session = fixture
        .session_with_tools(
            vec!["run_js".into(), "slow".into()],
            false,
            PermissionPolicy::default(),
        )
        .await;
    fixture.model.push(&[(
        "run_js",
        "c_par",
        json!({
            "code": r#"await Promise.all([tools.call("slow", {millis: 5000}), tools.call("slow", {millis: 5000})]); return "done";"#
        }),
    )]);
    parallel_session
        .submit("parallel".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    for _ in 0..1000 {
        let events = branch_events(&parallel_session, "main", ..).await.unwrap();
        if events.iter().any(|event| {
            matches!(&event.kind, EventKind::ToolCall(_))
                && event.parent_call_id.as_deref() == Some("c_par")
        }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    parallel_session.stop("main", "user".into()).await.unwrap();
    let parallel_result = result(&parallel_session, "c_par").await;
    assert!(
        text(&parallel_result).starts_with("Code Mode program cancelled"),
        "{}",
        text(&parallel_result)
    );
    parallel_session.close().await.unwrap();

    let effect_session = fixture
        .session_with_tools(
            vec!["run_js".into(), "write_effect".into(), "slow".into()],
            false,
            PermissionPolicy::default(),
        )
        .await;
    fixture.model.push(&[(
        "run_js",
        "c_eff",
        json!({
            "code": r#"await tools.call("write_effect", {}); await tools.call("slow", {millis: 5000}); return "done";"#
        }),
    )]);
    effect_session
        .submit("effects".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    for _ in 0..1000 {
        let events = branch_events(&effect_session, "main", ..).await.unwrap();
        if events.iter().any(|event| {
            event.parent_call_id.as_deref() == Some("c_eff")
                && matches!(&event.kind, EventKind::ToolResult(data)
                    if data.results.iter().any(|item| item.result.effects.is_some()))
        }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    effect_session.stop("main", "user".into()).await.unwrap();
    let effect_result = result(&effect_session, "c_eff").await;
    assert!(
        text(&effect_result).starts_with("Code Mode program cancelled"),
        "{}",
        text(&effect_result)
    );
    assert!(
        text(&effect_result).contains("Some child calls may have completed"),
        "{}",
        text(&effect_result)
    );
    assert_eq!(
        effect_result.effects,
        Some(vec![ToolEffect::FileWritten {
            path: "/tmp/codemode".into(),
        }])
    );
    effect_session.close().await.unwrap();

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn code_mode_line_direct_routed_and_host_dispatch_parity() {
    let fixture = Fixture::with_config(CodeModeConfig {
        max_code_bytes: 16,
        ..Default::default()
    })
    .await;
    let session = fixture.session().await;
    let line = session.line("main").unwrap();
    let face = line.service::<CodeModeLine>().unwrap();
    let dispatch = fixture.dispatch(&session);
    let routed = fixture.agent.routed_session(session.id()).unwrap();
    let scope = routed.scope();

    let bad_requests = [
        RunProgram {
            outer_call_id: " ".into(),
            code: "return 1;".into(),
            context: ToolExecutionContext {
                turn_id: "t1".into(),
                request_id: "r1".into(),
                branch_id: "main".into(),
                env_cwd: None,
            },
        },
        RunProgram {
            outer_call_id: "c1".into(),
            code: String::new(),
            context: ToolExecutionContext {
                turn_id: "t1".into(),
                request_id: "r1".into(),
                branch_id: "main".into(),
                env_cwd: None,
            },
        },
        RunProgram {
            outer_call_id: "c1".into(),
            code: "return 'too long for limit';".into(),
            context: ToolExecutionContext {
                turn_id: "t1".into(),
                request_id: "r1".into(),
                branch_id: "main".into(),
                env_cwd: None,
            },
        },
        RunProgram {
            outer_call_id: "c1".into(),
            code: "return 1;".into(),
            context: ToolExecutionContext {
                turn_id: "".into(),
                request_id: "r1".into(),
                branch_id: "main".into(),
                env_cwd: None,
            },
        },
    ];

    for bad in bad_requests {
        let direct = face.run(bad.clone()).await.unwrap_err();
        assert!(
            matches!(direct, CodeModeError::InvalidInput { .. }),
            "{direct:?}"
        );

        let wire_reply = dispatch
            .invoke("run", BridgeValue::List(vec![arg(&bad).unwrap()]))
            .unwrap();
        let wire_error = settle(wire_reply).await.unwrap_err();
        match wire_error {
            rutis_bridge::session::Error::Remote {
                name,
                graph: Some(graph),
                ..
            } => {
                assert_eq!(name, "CodeModeError");
                let node = &graph["nodes"][0];
                assert_eq!(node["code"], "invalid_input");
                assert_eq!(node["data"]["value"]["code"], "invalid_input");
            }
            other => panic!("expected remote CodeModeError invalid_input, got {other:?}"),
        }

        let routed_error = scope
            .line_call(LineCall::new(
                "main",
                "codeModeLine",
                "run",
                vec![serde_json::to_value(&bad).unwrap()],
            ))
            .await
            .unwrap_err();
        match routed_error {
            RouteError::Owner {
                code: Some(code),
                data: Some(data),
                ..
            } => {
                assert_eq!(code, "invalid_input");
                assert_eq!(data["code"], "invalid_input");
            }
            other => panic!("expected routed invalid_input owner error, got {other:?}"),
        }
    }

    let valid = RunProgram {
        outer_call_id: "c1".into(),
        code: "return 1;".into(),
        context: ToolExecutionContext {
            turn_id: "t1".into(),
            request_id: "r1".into(),
            branch_id: "main".into(),
            env_cwd: None,
        },
    };
    let direct_no_batch = face.run(valid.clone()).await.unwrap();
    assert_eq!(direct_no_batch.is_error, Some(true));
    assert!(
        text(&direct_no_batch).contains("no active tool binding"),
        "{}",
        text(&direct_no_batch)
    );

    let wire_reply = dispatch
        .invoke("run", BridgeValue::List(vec![arg(&valid).unwrap()]))
        .unwrap();
    let wire_value = settle(wire_reply).await.unwrap();
    let wire_result: ToolResult = decode_value(wire_value).unwrap();
    assert_eq!(wire_result, direct_no_batch);

    let routed_value = scope
        .line_call(LineCall::new(
            "main",
            "codeModeLine",
            "run",
            vec![serde_json::to_value(&valid).unwrap()],
        ))
        .await
        .unwrap()
        .unwrap();
    let routed_result: ToolResult = serde_json::from_value(routed_value).unwrap();
    assert_eq!(routed_result, direct_no_batch);

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn program_slots_bound_concurrency_and_cancel_waiting_callers() {
    let fixture = Fixture::with_config(CodeModeConfig {
        max_programs: 1,
        max_programs_per_session: 1,
        ..Default::default()
    })
    .await;
    let first = fixture
        .session_with_tools(
            vec!["run_js".into(), "slow".into()],
            false,
            PermissionPolicy::default(),
        )
        .await;
    let second = fixture
        .session_with_tools(
            vec!["run_js".into(), "slow".into()],
            false,
            PermissionPolicy::default(),
        )
        .await;

    fixture.model.push(&[(
        "run_js",
        "c_hold",
        json!({ "code": r#"await tools.call("slow", {millis: 5000}); return "held";"# }),
    )]);
    first
        .submit("hold slot".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    for _ in 0..1000 {
        let events = branch_events(&first, "main", ..).await.unwrap();
        if events.iter().any(|event| {
            event.parent_call_id.as_deref() == Some("c_hold")
                && matches!(&event.kind, EventKind::ToolCall(_))
        }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    fixture
        .model
        .push(&[("run_js", "c_wait", json!({ "code": r#"return "queued";"# }))]);
    second
        .submit("wait for slot".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    for _ in 0..1000 {
        let events = branch_events(&second, "main", ..).await.unwrap();
        if events.iter().any(|event| {
            matches!(&event.kind, EventKind::ToolCall(data) if data.calls.iter().any(|c| c.id == "c_wait"))
        }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(
        !branch_events(&second, "main", ..)
            .await
            .unwrap()
            .iter()
            .any(|event| matches!(&event.kind, EventKind::ToolResult(data) if data.results.iter().any(|r| r.call_id == "c_wait"))),
        "the second program waits while the single process slot is held"
    );

    second.stop("main", "user".into()).await.unwrap();
    let waited = result(&second, "c_wait").await;
    assert_eq!(waited.is_error, Some(true));
    assert!(
        text(&waited).contains("cancelled"),
        "a waiting caller settles promptly when stopped: {}",
        text(&waited)
    );

    let line = second.line("main").unwrap();
    let face = line.service::<CodeModeLine>().unwrap();
    let dispatch = fixture.dispatch(&second);
    let dropped_req = RunProgram {
        outer_call_id: "c_drop".into(),
        code: "return 1;".into(),
        context: ToolExecutionContext {
            turn_id: "t1".into(),
            request_id: "r1".into(),
            branch_id: "main".into(),
            env_cwd: None,
        },
    };
    let dropped =
        tokio::time::timeout(Duration::from_millis(40), face.run(dropped_req.clone())).await;
    assert!(
        dropped.is_err(),
        "direct call blocks while the slot is held"
    );

    first.stop("main", "user".into()).await.unwrap();
    let _ = result(&first, "c_hold").await;

    let after_drop = face.run(dropped_req.clone()).await.unwrap();
    assert_eq!(after_drop.is_error, Some(true));

    fixture.model.push(&[(
        "run_js",
        "c_close",
        json!({ "code": r#"await tools.call("slow", {millis: 5000}); return "closing";"# }),
    )]);
    first
        .submit("hold for close".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    for _ in 0..1000 {
        let events = branch_events(&first, "main", ..).await.unwrap();
        if events.iter().any(|event| {
            event.parent_call_id.as_deref() == Some("c_close")
                && matches!(&event.kind, EventKind::ToolCall(_))
        }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let queued_wire = dispatch
        .invoke("run", BridgeValue::List(vec![arg(&dropped_req).unwrap()]))
        .unwrap();
    let restart_handle = {
        let diagnostics = fixture.agent.root().diagnostics();
        let id = diagnostics
            .plugins
            .iter()
            .find(|plugin| plugin.name == "CodeMode")
            .unwrap()
            .id;
        let view = fixture.agent.root().view(id).unwrap();
        tokio::spawn(async move { view.restart().await.unwrap() })
    };
    let closed_wire = settle(queued_wire).await.unwrap_err();
    match closed_wire {
        rutis_bridge::session::Error::Remote {
            name,
            graph: Some(graph),
            ..
        } => {
            assert_eq!(name, "CodeModeError");
            assert_eq!(graph["nodes"][0]["code"], "closed");
        }
        other => panic!("expected remote CodeModeError closed, got {other:?}"),
    }
    restart_handle.await.unwrap();

    let closed_direct = face.run(dropped_req.clone()).await.unwrap_err();
    assert!(
        matches!(closed_direct, CodeModeError::Closed { .. }),
        "{closed_direct:?}"
    );
    let unavailable_wire =
        dispatch.invoke("run", BridgeValue::List(vec![arg(&dropped_req).unwrap()]));
    assert!(
        matches!(
            unavailable_wire,
            Err(rutis_bridge::session::Error::Binding {
                code: Some("unavailable"),
                ..
            })
        ),
        "unloaded dispatch refuses new calls: {unavailable_wire:?}"
    );

    second.close().await.unwrap();
    first.close().await.unwrap();
    fixture.shutdown().await;
}

fn never_cancelled_fn() -> CancelledFn {
    Arc::new(|| Box::pin(std::future::pending()))
}

fn never_cancelled_wire() -> BridgeValue {
    BridgeValue::callback(|_| Ok(BridgeValue::future(std::future::pending())))
}

fn cancelled_wire(token: CancellationToken) -> BridgeValue {
    BridgeValue::callback(move |_| {
        let token = token.clone();
        Ok(BridgeValue::future(async move {
            token.cancelled().await;
            Ok(BridgeValue::Undefined)
        }))
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn code_mode_slots_owner_face_enforces_admission_cancellation_close_and_release() {
    let fixture = Fixture::with_config(CodeModeConfig {
        max_programs: 1,
        max_programs_per_session: 1,
        ..Default::default()
    })
    .await;
    let session = fixture.session().await;

    let root_diag = fixture.agent.root().diagnostics();
    let code_mode_id = root_diag
        .plugins
        .iter()
        .find(|plugin| plugin.name == "CodeMode")
        .expect("CodeMode process plugin is mounted")
        .id;
    let slots_key = Key::<CodeModeSlots>::of().erase();
    assert!(
        root_diag
            .bindings
            .iter()
            .any(|binding| binding.key == slots_key && binding.provider == code_mode_id),
        "CodeMode provides CodeModeSlots at process scope"
    );
    assert!(
        root_diag.bindings.iter().any(|binding| {
            binding.key == host_key("codeModeSlots").erase() && binding.provider == code_mode_id
        }),
        "CodeMode provides codeModeSlots HostDispatch at process scope"
    );
    let branch_diag = session.branch_diagnostics("main").unwrap();
    let branch_plugin = branch_diag
        .plugins
        .iter()
        .find(|plugin| plugin.name == "CodeModeBranch")
        .expect("CodeModeBranch is mounted");
    assert!(
        branch_plugin
            .injects
            .iter()
            .any(|inject| inject.key == slots_key),
        "CodeModeBranch explicitly declares codeModeSlots in injects"
    );
    assert!(
        branch_plugin
            .resolved_dependencies
            .iter()
            .any(|dep| dep.key == slots_key && dep.provider == code_mode_id),
        "CodeModeBranch resolves codeModeSlots from the CodeMode process owner"
    );

    let slots = fixture.slots();
    let dispatch = fixture.slots_dispatch();

    let typed = CodeModeSlots::run_typed(&slots, CancellationToken::new(), |_| async {
        (42usize, "typed".to_owned())
    })
    .await
    .unwrap();
    assert_eq!(typed, (42, "typed".to_owned()));

    let pre_cancelled = CancellationToken::new();
    pre_cancelled.cancel();
    let pre_ran = Arc::new(AtomicBool::new(false));
    let pre_ran_flag = pre_ran.clone();
    let pre_err = CodeModeSlots::run_typed(&slots, pre_cancelled, move |_| async move {
        pre_ran_flag.store(true, Ordering::SeqCst);
    })
    .await
    .unwrap_err();
    assert!(matches!(pre_err, CodeModeSlotsError::Cancelled { .. }));
    assert!(!pre_ran.load(Ordering::SeqCst));

    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel::<()>();
    let holder = {
        let slots = slots.clone();
        tokio::spawn(async move {
            CodeModeSlots::run_typed(&slots, CancellationToken::new(), move |_| async move {
                let _ = entered_tx.send(());
                let _ = release_rx.await;
                "held"
            })
            .await
        })
    };
    entered_rx.await.unwrap();

    let waiter_cancel = CancellationToken::new();
    let waiter_ran = Arc::new(AtomicBool::new(false));
    let waiter_handle = {
        let slots = slots.clone();
        let cancel = waiter_cancel.clone();
        let ran = waiter_ran.clone();
        tokio::spawn(async move {
            CodeModeSlots::run_typed(&slots, cancel, move |_| async move {
                ran.store(true, Ordering::SeqCst);
            })
            .await
        })
    };
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(!waiter_ran.load(Ordering::SeqCst));
    waiter_cancel.cancel();
    let waiter_err = waiter_handle.await.unwrap().unwrap_err();
    assert!(matches!(waiter_err, CodeModeSlotsError::Cancelled { .. }));
    assert!(!waiter_ran.load(Ordering::SeqCst));

    let dropped_ran = Arc::new(AtomicBool::new(false));
    let dropped_flag = dropped_ran.clone();
    let dropped = tokio::time::timeout(
        Duration::from_millis(30),
        CodeModeSlots::run_typed(&slots, CancellationToken::new(), move |_| async move {
            dropped_flag.store(true, Ordering::SeqCst);
        }),
    )
    .await;
    assert!(dropped.is_err());

    let _ = release_tx.send(());
    assert_eq!(holder.await.unwrap().unwrap(), "held");
    assert!(!dropped_ran.load(Ordering::SeqCst));

    let panicked = CodeModeSlots::run_typed(&slots, CancellationToken::new(), |_| async {
        panic!("slot panic");
    })
    .await
    .unwrap_err();
    assert!(matches!(panicked, CodeModeSlotsError::WorkFailed { .. }));

    let after_panic =
        CodeModeSlots::run_typed(&slots, CancellationToken::new(), |_| async { "recovered" })
            .await
            .unwrap();
    assert_eq!(after_panic, "recovered");

    let direct_val = slots
        .run(
            || Box::pin(async { Ok(json!({"slot": 1})) }),
            never_cancelled_fn(),
        )
        .await
        .unwrap();
    let wire_ok = dispatch
        .invoke(
            "run",
            BridgeValue::List(vec![
                BridgeValue::callback(|_| {
                    Ok(BridgeValue::future(async {
                        Ok(BridgeValue::Data(json!({"slot": 1})))
                    }))
                }),
                never_cancelled_wire(),
            ]),
        )
        .unwrap();
    let wire_val: serde_json::Value = decode_value(settle(wire_ok).await.unwrap()).unwrap();
    assert_eq!(wire_val, direct_val);

    let direct_fail = slots
        .run(
            || {
                Box::pin(async {
                    Err(CodeModeSlotsError::WorkFailed {
                        message: "boom".into(),
                        cause_code: Some("bad_step".into()),
                        cause_data: Some(json!({"step": 2})),
                    })
                })
            },
            never_cancelled_fn(),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        direct_fail,
        CodeModeSlotsError::WorkFailed {
            cause_code: Some(ref code),
            ..
        } if code == "bad_step"
    ));

    let wire_fail = dispatch
        .invoke(
            "run",
            BridgeValue::List(vec![
                BridgeValue::callback(|_| {
                    Ok(BridgeValue::future(async {
                        Err(rutis_bridge::session::Error::Remote {
                            name: "StepError".into(),
                            message: "boom".into(),
                            graph: Some(json!({
                                "root": {"type": "reference", "value": 0},
                                "nodes": [{
                                    "code": "bad_step",
                                    "data": {"type": "data", "value": {"step": 2}}
                                }]
                            })),
                        })
                    }))
                }),
                never_cancelled_wire(),
            ]),
        )
        .unwrap();
    match settle(wire_fail).await.unwrap_err() {
        rutis_bridge::session::Error::Remote {
            name,
            graph: Some(graph),
            ..
        } => {
            assert_eq!(name, "CodeModeSlotsError");
            assert_eq!(graph["nodes"][0]["code"], "work_failed");
            assert_eq!(graph["nodes"][0]["data"]["value"]["causeCode"], "bad_step");
            assert_eq!(
                graph["nodes"][0]["data"]["value"]["causeData"],
                json!({"step": 2})
            );
        }
        other => panic!("expected remote CodeModeSlotsError work_failed, got {other:?}"),
    }

    let (wire_entered_tx, wire_entered_rx) = tokio::sync::oneshot::channel();
    let (wire_release_tx, wire_release_rx) = tokio::sync::oneshot::channel::<()>();
    let wire_entered_tx = Arc::new(Mutex::new(Some(wire_entered_tx)));
    let wire_release_rx = Arc::new(Mutex::new(Some(wire_release_rx)));
    let wire_holder = tokio::spawn(settle(
        dispatch
            .invoke(
                "run",
                BridgeValue::List(vec![
                    BridgeValue::callback(move |_| {
                        let entered = wire_entered_tx.lock().unwrap().take().unwrap();
                        let release = wire_release_rx.lock().unwrap().take().unwrap();
                        Ok(BridgeValue::future(async move {
                            let _ = entered.send(());
                            let _ = release.await;
                            Ok(BridgeValue::Data(json!("wire-held")))
                        }))
                    }),
                    never_cancelled_wire(),
                ]),
            )
            .unwrap(),
    ));
    wire_entered_rx.await.unwrap();

    let wait_wire_cancel = CancellationToken::new();
    let wait_wire_ran = Arc::new(AtomicBool::new(false));
    let wait_wire_ran_cb = wait_wire_ran.clone();
    let wait_wire = tokio::spawn(settle(
        dispatch
            .invoke(
                "run",
                BridgeValue::List(vec![
                    BridgeValue::callback(move |_| {
                        wait_wire_ran_cb.store(true, Ordering::SeqCst);
                        Ok(BridgeValue::future(async {
                            Ok(BridgeValue::Data(json!("unexpected")))
                        }))
                    }),
                    cancelled_wire(wait_wire_cancel.clone()),
                ]),
            )
            .unwrap(),
    ));
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert!(!wait_wire_ran.load(Ordering::SeqCst));
    wait_wire_cancel.cancel();
    match wait_wire.await.unwrap().unwrap_err() {
        rutis_bridge::session::Error::Remote {
            name,
            graph: Some(graph),
            ..
        } => {
            assert_eq!(name, "CodeModeSlotsError");
            assert_eq!(graph["nodes"][0]["code"], "cancelled");
        }
        other => panic!("expected remote CodeModeSlotsError cancelled, got {other:?}"),
    }
    assert!(!wait_wire_ran.load(Ordering::SeqCst));

    let _ = wire_release_tx.send(());
    let held_val: serde_json::Value = decode_value(wire_holder.await.unwrap().unwrap()).unwrap();
    assert_eq!(held_val, json!("wire-held"));

    let (inflight_entered_tx, inflight_entered_rx) = tokio::sync::oneshot::channel();
    let inflight_cancel = CancellationToken::new();
    let inflight = {
        let slots = slots.clone();
        let token = inflight_cancel.clone();
        tokio::spawn(async move {
            slots
                .run(
                    move || {
                        Box::pin(async move {
                            let _ = inflight_entered_tx.send(());
                            std::future::pending::<()>().await;
                            Ok(json!(null))
                        })
                    },
                    cancelled_on(&token),
                )
                .await
        })
    };
    inflight_entered_rx.await.unwrap();
    inflight_cancel.cancel();
    assert!(matches!(
        inflight.await.unwrap(),
        Err(CodeModeSlotsError::Cancelled { .. })
    ));

    let after_cancel = slots
        .run(
            || Box::pin(async { Ok(json!("released")) }),
            never_cancelled_fn(),
        )
        .await
        .unwrap();
    assert_eq!(after_cancel, json!("released"));

    let (close_entered_tx, close_entered_rx) = tokio::sync::oneshot::channel();
    let close_entered_tx = Arc::new(Mutex::new(Some(close_entered_tx)));
    let close_holder = tokio::spawn(settle(
        dispatch
            .invoke(
                "run",
                BridgeValue::List(vec![
                    BridgeValue::callback(move |_| {
                        let entered = close_entered_tx.lock().unwrap().take().unwrap();
                        Ok(BridgeValue::future(async move {
                            let _ = entered.send(());
                            std::future::pending::<()>().await;
                            Ok(BridgeValue::Data(json!(null)))
                        }))
                    }),
                    never_cancelled_wire(),
                ]),
            )
            .unwrap(),
    ));
    close_entered_rx.await.unwrap();

    let queued_ran = Arc::new(AtomicBool::new(false));
    let queued_ran_cb = queued_ran.clone();
    let queued_close = tokio::spawn(settle(
        dispatch
            .invoke(
                "run",
                BridgeValue::List(vec![
                    BridgeValue::callback(move |_| {
                        queued_ran_cb.store(true, Ordering::SeqCst);
                        Ok(BridgeValue::future(async {
                            Ok(BridgeValue::Data(json!("unexpected")))
                        }))
                    }),
                    never_cancelled_wire(),
                ]),
            )
            .unwrap(),
    ));
    tokio::time::sleep(Duration::from_millis(30)).await;

    let restart_handle = {
        let view = fixture.agent.root().view(code_mode_id).unwrap();
        tokio::spawn(async move { view.restart().await.unwrap() })
    };

    for pending in [close_holder, queued_close] {
        match pending.await.unwrap().unwrap_err() {
            rutis_bridge::session::Error::Remote {
                name,
                graph: Some(graph),
                ..
            } => {
                assert_eq!(name, "CodeModeSlotsError");
                assert_eq!(graph["nodes"][0]["code"], "closed");
            }
            other => panic!("expected remote CodeModeSlotsError closed, got {other:?}"),
        }
    }
    assert!(!queued_ran.load(Ordering::SeqCst));
    restart_handle.await.unwrap();

    let closed_old = CodeModeSlots::run_typed(&slots, CancellationToken::new(), |_| async { 1 })
        .await
        .unwrap_err();
    assert!(matches!(closed_old, CodeModeSlotsError::Closed { .. }));

    let old_dispatch_err = dispatch.invoke(
        "run",
        BridgeValue::List(vec![
            BridgeValue::callback(|_| Ok(BridgeValue::Data(json!(1)))),
            never_cancelled_wire(),
        ]),
    );
    assert!(matches!(
        old_dispatch_err,
        Err(rutis_bridge::session::Error::Binding {
            code: Some("unavailable"),
            ..
        })
    ));

    let fresh_slots = fixture.slots();
    let fresh_val = CodeModeSlots::run_typed(&fresh_slots, CancellationToken::new(), |_| async {
        "restarted"
    })
    .await
    .unwrap();
    assert_eq!(fresh_val, "restarted");

    session.close().await.unwrap();
    fixture.shutdown().await;
}

struct DynamicToolsProvider {
    sets: Arc<Mutex<Vec<Arc<ToolSourceSet>>>>,
}

impl ToolProvider for DynamicToolsProvider {
    fn sets(&self) -> Vec<Arc<ToolSourceSet>> {
        self.sets.lock().unwrap().clone()
    }
}

struct StrictHandler;

impl ToolHandler for StrictHandler {
    fn execute(
        &self,
        call: ToolCall,
        _: ToolExecutionContext,
        _: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(async move {
            if call.input.get("action").and_then(serde_json::Value::as_str) == Some("run_now") {
                if call
                    .input
                    .get("failRuntime")
                    .and_then(serde_json::Value::as_bool)
                    == Some(true)
                {
                    Ok(ToolResult::error("job target not found"))
                } else {
                    Ok(ToolResult::text("triggered"))
                }
            } else {
                Ok(ToolResult::error("参数不对"))
            }
        })
    }
}

fn dynamic_tool(
    name: &str,
    description: &str,
    source: ToolSource,
    schema: serde_json::Value,
    metadata: Option<ToolMetadata>,
) -> Arc<ToolContribution> {
    let mut def = definition(name, description, schema);
    def.source = source;
    def.risk = Some("session".into());
    def.metadata = metadata;
    Arc::new(ToolContribution {
        definition: def,
        handler: Arc::new(StrictHandler),
    })
}

fn session_registry_and_ctx(
    fixture: &Fixture,
    session: &Session,
) -> (rutis::Ctx, rutis::host::InstanceId, Arc<ToolRegistry>) {
    let ctx = fixture
        .branch_probe
        .lock()
        .unwrap()
        .clone()
        .expect("CodeModeDispatchProbe captured the branch context");
    let diag = session.diagnostics().unwrap();
    let scope = diag
        .plugins
        .iter()
        .find(|plugin| plugin.name == "SessionScope")
        .expect("SessionScope is mounted");
    let group = scope.parent.expect("SessionScope runs in session group");
    let instance = diag
        .plugins
        .iter()
        .find(|plugin| plugin.id == group)
        .expect("session group")
        .instance;
    let registry = ctx
        .get_at::<ToolRegistry>(&Key::of().instance(instance))
        .expect("ToolRegistry is registered at session scope");
    (ctx, instance, registry)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn discovery_lists_filters_paginates_searches_and_fetches_pure_schema() {
    let default_cfg = CodeModeConfig::default();
    assert_eq!(default_cfg.max_discovery_page_tools, 50);
    assert_eq!(default_cfg.max_discovery_page_bytes, 48 * 1024);

    let fixture = Fixture::with_config(CodeModeConfig {
        max_discovery_page_tools: 3,
        max_discovery_page_bytes: 512,
        ..Default::default()
    })
    .await;
    let session = fixture
        .agent
        .create_session(
            SessionConfig {
                tools: None,
                interactive: false,
                permission_policy: PermissionPolicy::default(),
                tool_mode: dim_agent_runtime::ToolMode::Codemode,
                ..SessionConfig::default()
            },
            Default::default(),
        )
        .await;
    let session = session.unwrap();
    let (ctx, session_instance, registry) = session_registry_and_ctx(&fixture, &session);

    let temp_server = "temporary:11111111-2222-3333-4444-555555555555:dim-desktop-browser";
    let temp_nav = "mcp_dim_desktop_browser_browser_navigate_h0123456789ab";
    let cfg_issue = "mcp_github_create_issue_habcdef012345";
    let huge_desc = "X".repeat(700);
    let sets = Arc::new(Mutex::new(vec![Arc::new(ToolSourceSet {
        key: "discovery_suite".into(),
        version: "v1".into(),
        tools: vec![
            dynamic_tool(
                "ext_schedule",
                "Manage scheduled jobs across this host.",
                ToolSource::Extension,
                json!({
                    "type": "object",
                    "required": ["action"],
                    "properties": {
                        "action": { "type": "string", "enum": ["list", "run_now", "history"] },
                        "outputMode": { "type": "string", "enum": ["summary", "detail"] },
                        "failRuntime": { "type": "boolean" }
                    },
                    "additionalProperties": false
                }),
                None,
            ),
            dynamic_tool(
                "dyn_plugin_helper",
                "Non-MCP dynamic plugin helper.",
                ToolSource::Dynamic,
                json!({ "type": "object", "properties": {} }),
                None,
            ),
            dynamic_tool(
                "ext_huge",
                &huge_desc,
                ToolSource::Extension,
                json!({ "type": "object", "properties": {} }),
                None,
            ),
            dynamic_tool(
                temp_nav,
                "Navigate the embedded browser to a URL.",
                ToolSource::Dynamic,
                json!({
                    "type": "object",
                    "required": ["url"],
                    "properties": { "url": { "type": "string" } }
                }),
                Some(ToolMetadata {
                    mcp_server_id: Some(temp_server.into()),
                    mcp_original_tool_name: Some("browser_navigate".into()),
                    ..Default::default()
                }),
            ),
            dynamic_tool(
                cfg_issue,
                "Create a GitHub issue in a repository.",
                ToolSource::Dynamic,
                json!({
                    "type": "object",
                    "required": ["title"],
                    "properties": { "title": { "type": "string" } }
                }),
                Some(ToolMetadata {
                    mcp_server_id: Some("github".into()),
                    mcp_original_tool_name: Some("create_issue".into()),
                    ..Default::default()
                }),
            ),
        ],
    })]));
    ToolRegistry::register_source(
        &registry,
        &ctx,
        "discovery_suite",
        Arc::new(DynamicToolsProvider { sets }),
    )
    .unwrap();
    ctx.emit(ToolProviderChanged {
        name: tool_provider_changes(session_instance),
    })
    .unwrap();

    tokio::time::sleep(Duration::from_millis(50)).await;

    let code = format!(
        r#"
        const all = [];
        const pageSizes = [];
        let cursor = undefined;
        for (let i = 0; i < 20; i++) {{
            const page = tools.list(cursor ? {{ cursor }} : {{}});
            pageSizes.push(page.returned);
            for (const item of page.tools) all.push(item);
            if (!page.hasMore) break;
            cursor = page.nextCursor;
        }}
        const mcpOnly = tools.list({{ type: "mcp" }});
        const extAndMcp = tools.list({{ type: ["extension", "mcp"] }});
        const enumHit = tools.search("run_now");
        const camelHit = tools.search("output mode");
        const browserHit = tools.search("dim-desktop-browser", {{ type: "mcp" }});
        const miss = tools.search("definitely_nonexistent_capability_xyz");
        const schemas = tools.schema(["ext_schedule", "{temp_nav}", "ext_schedule"]);
        let unknownSchemaErr = null;
        try {{ tools.schema(["ext_schedule", "unknown_name"]); }} catch (e) {{ unknownSchemaErr = e.message; }}
        let badTypeErr = null;
        try {{ tools.list({{ type: "bogus" }}); }} catch (e) {{ badTypeErr = e.message; }}
        let badLimitErr = null;
        try {{ tools.search("dim", {{ limit: 1 }}); }} catch (e) {{ badLimitErr = e.message; }}
        let badArgErr = null;
        try {{ await tools.call("ext_schedule", {{}}); }} catch (e) {{ badArgErr = e.message; }}
        let runtimeErr = null;
        try {{ await tools.call("ext_schedule", {{ action: "run_now", failRuntime: true }}); }} catch (e) {{ runtimeErr = e.message; }}
        return {{
            all,
            pageSizes,
            mcpOnly,
            extAndMcpTotal: extAndMcp.total,
            enumHit,
            camelHit,
            browserHit,
            miss,
            schemas,
            unknownSchemaErr,
            badTypeErr,
            badLimitErr,
            badArgErr,
            runtimeErr,
        }};
        "#
    );

    fixture
        .model
        .push(&[("run_js", "c_disc", json!({ "code": code }))]);
    session
        .submit("discover".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let out = result(&session, "c_disc").await;
    let value: serde_json::Value = serde_json::from_str(text(&out)).unwrap();

    let all = value["all"].as_array().unwrap();
    assert!(all.iter().all(|item| item.get("inputSchema").is_none()));
    let huge_item = all
        .iter()
        .find(|item| item["name"] == "ext_huge")
        .expect("oversized single tool is still returned whole");
    assert_eq!(huge_item["description"].as_str().unwrap().len(), 700);
    let dyn_plugin_item = all
        .iter()
        .find(|item| item["name"] == "dyn_plugin_helper")
        .expect("non-MCP dynamic tool is listed");
    assert_eq!(
        dyn_plugin_item["type"], "extension",
        "non-MCP dynamic tools classify as extension, not builtin"
    );

    let first_ext_idx = all
        .iter()
        .position(|item| item["type"] == "extension")
        .unwrap();
    let first_mcp_idx = all.iter().position(|item| item["type"] == "mcp").unwrap();
    let last_builtin_idx = all
        .iter()
        .rposition(|item| item["type"] == "builtin")
        .unwrap();
    assert!(last_builtin_idx < first_ext_idx);
    assert!(first_ext_idx < first_mcp_idx);

    let mcp_tools = value["mcpOnly"]["tools"].as_array().unwrap();
    assert_eq!(mcp_tools.len(), 2);
    assert_eq!(mcp_tools[0]["name"], temp_nav);
    assert_eq!(mcp_tools[0]["server"], "dim-desktop-browser");
    assert_eq!(mcp_tools[0]["originalName"], "browser_navigate");
    assert_eq!(mcp_tools[0]["temporary"], true);
    assert_eq!(mcp_tools[1]["name"], cfg_issue);
    assert_eq!(mcp_tools[1]["server"], "github");
    assert_eq!(mcp_tools[1]["temporary"], false);

    assert_eq!(value["enumHit"]["tools"][0]["name"], "ext_schedule");
    assert_eq!(value["camelHit"]["tools"][0]["name"], "ext_schedule");
    assert_eq!(value["browserHit"]["returned"], 1);
    assert_eq!(value["browserHit"]["tools"][0]["name"], temp_nav);
    assert_eq!(value["miss"]["total"], 0);
    assert_eq!(value["miss"]["returned"], 0);
    assert_eq!(value["miss"]["hasMore"], false);

    let schemas = value["schemas"].as_array().unwrap();
    assert_eq!(schemas.len(), 2);
    assert_eq!(schemas[0]["name"], "ext_schedule");
    assert!(schemas[0].get("description").is_none());
    assert!(schemas[0].get("inputSchema").is_some());
    assert_eq!(schemas[1]["name"], temp_nav);
    assert!(schemas[1].get("description").is_none());
    assert!(schemas[1].get("inputSchema").is_some());

    assert!(
        value["unknownSchemaErr"].as_str().is_some_and(|msg| {
            msg.contains("unknown_name")
                && msg.contains("tools.list()")
                && msg.contains("tools.search()")
        }),
        "{value}"
    );
    assert!(
        value["badTypeErr"]
            .as_str()
            .is_some_and(|msg| msg.contains("invalid tool type")),
        "{value}"
    );
    assert!(
        value["badLimitErr"]
            .as_str()
            .is_some_and(|msg| msg.contains("unknown field `limit`")),
        "{value}"
    );
    assert!(
        value["badArgErr"]
            .as_str()
            .is_some_and(|msg| msg.contains("tools.schema(\"ext_schedule\")")),
        "{value}"
    );
    assert!(
        value["runtimeErr"].as_str().is_some_and(
            |msg| msg.contains("job target not found") && !msg.contains("tools.schema(")
        ),
        "{value}"
    );

    session.close().await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mid_session_tool_changes_emit_dim_state_and_retire_when_leaving_codemode() {
    let fixture = Fixture::new().await;
    let session = fixture
        .agent
        .create_session(
            SessionConfig {
                tools: None,
                interactive: false,
                permission_policy: PermissionPolicy::default(),
                tool_mode: dim_agent_runtime::ToolMode::Codemode,
                ..SessionConfig::default()
            },
            Default::default(),
        )
        .await
        .unwrap();

    let codemode_state_blocks = |events: &[Arc<AgentEvent>]| -> Vec<(String, bool)> {
        events
            .iter()
            .filter_map(|event| match &event.kind {
                EventKind::InputMessage(data) => Some(&data.blocks),
                _ => None,
            })
            .flatten()
            .filter_map(|block| {
                let InputBlock::Raw { text, key, retire } = block;
                key.as_deref()
                    .is_some_and(|k| k.starts_with("state:dim/codemode/tools:"))
                    .then_some((text.clone(), *retire))
            })
            .collect()
    };

    tokio::time::sleep(Duration::from_millis(50)).await;
    let initial_events = branch_events(&session, "main", ..).await.unwrap();
    assert!(
        codemode_state_blocks(&initial_events).is_empty(),
        "initial branch open does not emit a change notice"
    );

    let (ctx, session_instance, registry) = session_registry_and_ctx(&fixture, &session);
    let startup_sets = Arc::new(Mutex::new(vec![Arc::new(ToolSourceSet {
        key: "startup_mcp".into(),
        version: "v1".into(),
        tools: vec![dynamic_tool(
            "mcp_startup_ping_h001122334455",
            "Startup MCP tool arriving before the first turn.",
            ToolSource::Dynamic,
            json!({ "type": "object", "properties": {} }),
            Some(ToolMetadata {
                mcp_server_id: Some(
                    "temporary:11111111-2222-3333-4444-555555555555:startup".into(),
                ),
                mcp_original_tool_name: Some("ping".into()),
                ..Default::default()
            }),
        )],
    })]));
    ToolRegistry::register_source(
        &registry,
        &ctx,
        "startup_mcp",
        Arc::new(DynamicToolsProvider { sets: startup_sets }),
    )
    .unwrap();
    ctx.emit(ToolProviderChanged {
        name: tool_provider_changes(session_instance),
    })
    .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    let pre_turn_events = branch_events(&session, "main", ..).await.unwrap();
    assert!(
        codemode_state_blocks(&pre_turn_events).is_empty(),
        "async MCP attaching before the first model call must not emit a change notice"
    );

    fixture.model.push(&[]);
    session
        .submit("first turn".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let turn_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let events = branch_events(&session, "main", ..).await.unwrap();
        if events
            .iter()
            .any(|event| matches!(event.kind, EventKind::TurnEnd(_)))
        {
            break;
        }
        assert!(tokio::time::Instant::now() < turn_deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let sets = Arc::new(Mutex::new(vec![Arc::new(ToolSourceSet {
        key: "live_mcp".into(),
        version: "v1".into(),
        tools: vec![dynamic_tool(
            "mcp_demo_open_h001122334455",
            "Open a demo view.",
            ToolSource::Dynamic,
            json!({ "type": "object", "properties": {} }),
            Some(ToolMetadata {
                mcp_server_id: Some("temporary:aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee:demo".into()),
                mcp_original_tool_name: Some("open".into()),
                ..Default::default()
            }),
        )],
    })]));
    ToolRegistry::register_source(
        &registry,
        &ctx,
        "live_mcp",
        Arc::new(DynamicToolsProvider { sets: sets.clone() }),
    )
    .unwrap();
    ctx.emit(ToolProviderChanged {
        name: tool_provider_changes(session_instance),
    })
    .unwrap();

    let expected_body = "<dim-state source=\"dim/codemode/tools\">Available Code Mode tools changed. Re-check with tools.list() or tools.search() and tools.schema() before calling tools.</dim-state>";
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let events = branch_events(&session, "main", ..).await.unwrap();
        let blocks = codemode_state_blocks(&events);
        if !blocks.is_empty() {
            assert_eq!(blocks.len(), 1);
            assert_eq!(blocks[0].0, expected_body);
            assert!(!blocks[0].1);
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for dim-state notice"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    ctx.emit(ToolProviderChanged {
        name: tool_provider_changes(session_instance),
    })
    .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    let after_noop = branch_events(&session, "main", ..).await.unwrap();
    assert_eq!(
        codemode_state_blocks(&after_noop).len(),
        1,
        "unchanged tool refresh must not emit duplicate notices"
    );

    registry
        .set_mode(dim_agent_runtime::ToolMode::Normal)
        .unwrap();
    let retire_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let events = branch_events(&session, "main", ..).await.unwrap();
        let blocks = codemode_state_blocks(&events);
        if blocks.len() >= 2 {
            assert_eq!(blocks.len(), 2);
            assert_eq!(
                blocks[1].0,
                "<dim-state source=\"dim/codemode/tools\" cleared=\"true\"></dim-state>"
            );
            assert!(blocks[1].1);
            break;
        }
        assert!(
            tokio::time::Instant::now() < retire_deadline,
            "timed out waiting for cleared dim-state"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    session.close().await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resume_after_offline_tool_change_emits_dim_state_once() {
    struct OfflineMcpPlugin {
        registry: Key<ToolRegistry>,
    }
    impl rutis::host::DynPlugin for OfflineMcpPlugin {
        fn name(&self) -> &str {
            "OfflineMcp"
        }
        fn injects(&self) -> Vec<rutis::host::TypeKey> {
            vec![self.registry.erase()]
        }
        fn apply<'a>(
            &'a self,
            ctx: &'a rutis::Ctx,
        ) -> rutis::host::BoxFuture<'a, rutis::Result<rutis::host::Effect>> {
            Box::pin(async move {
                let registry = ctx.require_at(&self.registry)?;
                let sets = Arc::new(Mutex::new(vec![Arc::new(ToolSourceSet {
                    key: "offline_mcp".into(),
                    version: "v1".into(),
                    tools: vec![dynamic_tool(
                        "mcp_offline_browser_open_h001122334455",
                        "Open a browser tab.",
                        ToolSource::Dynamic,
                        json!({ "type": "object", "properties": {} }),
                        Some(ToolMetadata {
                            mcp_server_id: Some("browser".into()),
                            mcp_original_tool_name: Some("open".into()),
                            ..Default::default()
                        }),
                    )],
                })]));
                ToolRegistry::register_source(
                    &registry,
                    ctx,
                    "offline_mcp",
                    Arc::new(DynamicToolsProvider { sets }),
                )?;
                Ok(rutis::host::Effect::Done)
            })
        }
    }

    let start_host = |store: Arc<MemoryTimelineStore>, with_mcp: bool| async move {
        let model = Arc::new(Script::default());
        let mut builder = AgentBuilder::new(AgentConfig::default());
        builder
            .timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store))
            .session_value(Arc::new(HistoryRenderer::default()))
            .process_value(Arc::new(ModelHost(model.clone())))
            .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
            .session_value(Arc::new(ContextModelHost(None)))
            .session_value(Arc::new(CompactionStrategyHost(None)))
            .require_feature(
                Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                    Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
                }),
            );
        defaults::install(&mut builder);
        defaults::tool_host(&mut builder, Arc::new(TestTools { inner: MockTools }));
        if with_mcp {
            builder.require_feature(Feature::new("OfflineMcp").session("OfflineMcp", |names| {
                Ok(Box::new(OfflineMcpPlugin {
                    registry: names.key()?,
                }))
            }));
        }
        dim_codemode::install_required_with_config(&mut builder, CodeModeConfig::default());
        (MinimalHost::start(&builder).await.unwrap(), model)
    };

    let codemode_state_blocks = |events: &[Arc<AgentEvent>]| -> Vec<(String, bool)> {
        events
            .iter()
            .filter_map(|event| match &event.kind {
                EventKind::InputMessage(data) => Some(&data.blocks),
                _ => None,
            })
            .flatten()
            .filter_map(|block| {
                let InputBlock::Raw { text, key, retire } = block;
                key.as_deref()
                    .is_some_and(|k| k.starts_with("state:dim/codemode/tools:"))
                    .then_some((text.clone(), *retire))
            })
            .collect()
    };

    let store = Arc::new(MemoryTimelineStore::default());
    let (host_a, model_a) = start_host(store.clone(), false).await;
    let session_a = host_a
        .create_session(
            SessionConfig {
                tools: None,
                interactive: false,
                permission_policy: PermissionPolicy::default(),
                tool_mode: dim_agent_runtime::ToolMode::Codemode,
                ..SessionConfig::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    let session_id = session_a.id().to_owned();
    session_a
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::prompt::Prompt>())
        .unwrap()
        .configure(dim_agent_capabilities::prompt::PromptConfigure {
            model: Some(ModelSelection {
                provider_id: "test".into(),
                model_id: "mock".into(),
                capability_snapshot: None,
                config: None,
                metadata: None,
            }),
            ..Default::default()
        })
        .await
        .unwrap();
    model_a.push(&[]);
    session_a
        .submit("first turn".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let turn_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let events = branch_events(&session_a, "main", ..).await.unwrap();
        if events
            .iter()
            .any(|event| matches!(event.kind, EventKind::TurnEnd(_)))
        {
            assert!(codemode_state_blocks(&events).is_empty());
            break;
        }
        assert!(tokio::time::Instant::now() < turn_deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    session_a.close().await.unwrap();
    host_a.close().await.unwrap();

    let (host_b, _model_b) = start_host(store.clone(), true).await;
    let session_b = host_b
        .restore_session(session_id.clone(), Default::default())
        .await
        .unwrap();
    let events_b = branch_events(&session_b, "main", ..).await.unwrap();
    let blocks_b = codemode_state_blocks(&events_b);
    assert_eq!(blocks_b.len(), 1, "resume with added tool emits one notice");
    assert_eq!(
        blocks_b[0].0,
        "<dim-state source=\"dim/codemode/tools\">Available Code Mode tools changed. Re-check with tools.list() or tools.search() and tools.schema() before calling tools.</dim-state>"
    );
    assert!(!blocks_b[0].1);
    session_b.close().await.unwrap();
    host_b.close().await.unwrap();

    let (host_c, _model_c) = start_host(store.clone(), true).await;
    let session_c = host_c
        .restore_session(session_id, Default::default())
        .await
        .unwrap();
    let events_c = branch_events(&session_c, "main", ..).await.unwrap();
    assert_eq!(
        codemode_state_blocks(&events_c).len(),
        1,
        "resuming again before another turn must not duplicate the notice"
    );
    session_c.close().await.unwrap();
    host_c.close().await.unwrap();
}

async fn wait_for_nested_tool_call(session: &Session, parent_call_id: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let events = branch_events(session, "main", ..).await.unwrap();
        if events.iter().any(|event| {
            event.parent_call_id.as_deref() == Some(parent_call_id)
                && matches!(&event.kind, EventKind::ToolCall(_))
        }) {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for nested child call of {parent_call_id}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn more_than_two_sessions_run_concurrently_without_blocking_a_third_session() {
    let defaults = CodeModeConfig::default();
    assert!(
        defaults.max_programs > 2,
        "default process cap must allow more than two concurrent programs"
    );
    assert_eq!(defaults.max_programs_per_session, 2);
    assert_eq!(defaults.max_total_memory_bytes, 2 * 1024 * 1024 * 1024);

    let fixture = Fixture::new().await;
    let session_a = fixture
        .session_with_tools(
            vec!["run_js".into(), "slow".into()],
            false,
            PermissionPolicy::default(),
        )
        .await;
    let session_b = fixture
        .session_with_tools(
            vec!["run_js".into(), "slow".into()],
            false,
            PermissionPolicy::default(),
        )
        .await;
    let session_c = fixture
        .session_with_tools(
            vec!["run_js".into(), "slow".into()],
            false,
            PermissionPolicy::default(),
        )
        .await;

    fixture.model.push(&[(
        "run_js",
        "c_slow_a",
        json!({ "code": r#"await tools.call("slow", {millis: 5000}); return "a";"# }),
    )]);
    session_a
        .submit("slow a".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    wait_for_nested_tool_call(&session_a, "c_slow_a").await;

    fixture.model.push(&[(
        "run_js",
        "c_slow_b",
        json!({ "code": r#"await tools.call("slow", {millis: 5000}); return "b";"# }),
    )]);
    session_b
        .submit("slow b".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    wait_for_nested_tool_call(&session_b, "c_slow_b").await;

    fixture.model.push(&[(
        "run_js",
        "c_fast_c",
        json!({ "code": r#"return "fast-c";"# }),
    )]);
    session_c
        .submit("fast c".into(), InputMode::Queue, "main")
        .await
        .unwrap();

    let fast_result = tokio::time::timeout(Duration::from_secs(2), result(&session_c, "c_fast_c"))
        .await
        .expect("a third session must complete while two other sessions run slow programs");
    assert_ne!(fast_result.is_error, Some(true), "{}", text(&fast_result));
    assert_eq!(text(&fast_result), "\"fast-c\"");

    session_a.stop("main", "user".into()).await.unwrap();
    session_b.stop("main", "user".into()).await.unwrap();
    let _ = result(&session_a, "c_slow_a").await;
    let _ = result(&session_b, "c_slow_b").await;

    session_c.close().await.unwrap();
    session_b.close().await.unwrap();
    session_a.close().await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_session_hitting_its_per_session_limit_does_not_block_another_session() {
    let fixture = Fixture::with_config(CodeModeConfig {
        max_programs: 4,
        max_programs_per_session: 2,
        ..Default::default()
    })
    .await;
    let session_a = fixture
        .session_with_tools(
            vec!["run_js".into(), "slow".into()],
            false,
            PermissionPolicy::default(),
        )
        .await;
    let session_b = fixture
        .session_with_tools(
            vec!["run_js".into(), "slow".into()],
            false,
            PermissionPolicy::default(),
        )
        .await;

    fixture.model.push(&[(
        "run_js",
        "c_a1",
        json!({ "code": r#"await tools.call("slow", {millis: 5000}); return "a1";"# }),
    )]);
    session_a
        .submit(
            "hold first slot in session a".into(),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    wait_for_nested_tool_call(&session_a, "c_a1").await;

    let slots = fixture.slots();
    let (a2_entered_tx, a2_entered_rx) = tokio::sync::oneshot::channel();
    let (a2_release_tx, a2_release_rx) = tokio::sync::oneshot::channel::<()>();
    let holder_a2 = {
        let slots = slots.clone();
        let session_id = session_a.id().to_owned();
        tokio::spawn(async move {
            CodeModeSlots::run_for_session(
                &slots,
                &session_id,
                CancellationToken::new(),
                move |_| async move {
                    let _ = a2_entered_tx.send(());
                    let _ = a2_release_rx.await;
                    "a2"
                },
            )
            .await
        })
    };
    a2_entered_rx.await.unwrap();

    let face_a = session_a
        .line("main")
        .unwrap()
        .service::<CodeModeLine>()
        .unwrap();
    let blocked_req = RunProgram {
        outer_call_id: "c_a3".into(),
        code: "return 1;".into(),
        context: ToolExecutionContext {
            turn_id: "t1".into(),
            request_id: "r1".into(),
            branch_id: "main".into(),
            env_cwd: None,
        },
    };
    let blocked =
        tokio::time::timeout(Duration::from_millis(40), face_a.run(blocked_req.clone())).await;
    assert!(
        blocked.is_err(),
        "a third concurrent program in the same session must wait for its per-session limit"
    );

    fixture.model.push(&[(
        "run_js",
        "c_fast_b",
        json!({ "code": r#"return "fast-b";"# }),
    )]);
    session_b
        .submit("fast b".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let fast_b = tokio::time::timeout(Duration::from_secs(2), result(&session_b, "c_fast_b"))
        .await
        .expect("another session must run even when one session hits its per-session cap");
    assert_ne!(fast_b.is_error, Some(true), "{}", text(&fast_b));
    assert_eq!(text(&fast_b), "\"fast-b\"");

    let _ = a2_release_tx.send(());
    assert_eq!(holder_a2.await.unwrap().unwrap(), "a2");
    let unblocked = tokio::time::timeout(Duration::from_secs(2), face_a.run(blocked_req))
        .await
        .expect("releasing a per-session slot must unblock the waiting session")
        .unwrap();
    assert_eq!(unblocked.is_error, Some(true));

    session_a.stop("main", "user".into()).await.unwrap();
    let _ = result(&session_a, "c_a1").await;

    session_b.close().await.unwrap();
    session_a.close().await.unwrap();
    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shared_memory_budget_bounds_concurrent_programs_and_reclaims_on_completion() {
    let fixture = Fixture::with_config(CodeModeConfig {
        max_memory_bytes: 8 * 1024 * 1024,
        max_total_memory_bytes: 10 * 1024 * 1024,
        ..Default::default()
    })
    .await;
    let session_a = fixture
        .session_with_tools(
            vec!["run_js".into(), "slow".into()],
            false,
            PermissionPolicy::default(),
        )
        .await;
    let session_b = fixture
        .session_with_tools(
            vec!["run_js".into(), "slow".into()],
            false,
            PermissionPolicy::default(),
        )
        .await;
    let session_c = fixture
        .session_with_tools(
            vec!["run_js".into(), "slow".into()],
            false,
            PermissionPolicy::default(),
        )
        .await;

    fixture.model.push(&[(
        "run_js",
        "c_mem_a",
        json!({
            "code": r#"const buf = new Uint8Array(6 * 1024 * 1024); buf[0] = 7; await tools.call("slow", {millis: 5000}); return buf[0];"#
        }),
    )]);
    session_a
        .submit("hold memory".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    wait_for_nested_tool_call(&session_a, "c_mem_a").await;

    fixture.model.push(&[(
        "run_js",
        "c_mem_b",
        json!({
            "code": r#"const buf = new Uint8Array(6 * 1024 * 1024); buf[0] = 9; return buf[0];"#
        }),
    )]);
    session_b
        .submit("exceed shared memory".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let exceeded = result(&session_b, "c_mem_b").await;
    assert_eq!(
        exceeded.is_error,
        Some(true),
        "concurrent programs must fail cleanly when combined allocations exceed max_total_memory_bytes: {}",
        text(&exceeded)
    );

    session_a.stop("main", "user".into()).await.unwrap();
    let _ = result(&session_a, "c_mem_a").await;

    fixture.model.push(&[(
        "run_js",
        "c_mem_c",
        json!({
            "code": r#"const buf = new Uint8Array(6 * 1024 * 1024); buf[0] = 11; return buf[0];"#
        }),
    )]);
    session_c
        .submit("reclaimed memory".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    let reclaimed = result(&session_c, "c_mem_c").await;
    assert_ne!(
        reclaimed.is_error,
        Some(true),
        "memory must be reclaimed after completed programs drop: {}",
        text(&reclaimed)
    );
    assert_eq!(text(&reclaimed), "11");

    session_c.close().await.unwrap();
    session_b.close().await.unwrap();
    session_a.close().await.unwrap();
    fixture.shutdown().await;
}

#[derive(Debug, Default)]
struct CapturedEvent {
    level: Option<tracing::Level>,
    fields: std::collections::HashMap<String, String>,
}

struct EventRecorder {
    events: Arc<Mutex<Vec<CapturedEvent>>>,
}

impl tracing::field::Visit for CapturedEvent {
    fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
        self.fields
            .insert(field.name().to_owned(), value.to_string());
    }

    fn record_u128(&mut self, field: &tracing::field::Field, value: u128) {
        self.fields
            .insert(field.name().to_owned(), value.to_string());
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.fields
            .insert(field.name().to_owned(), value.to_owned());
    }

    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.fields
            .insert(field.name().to_owned(), format!("{value:?}"));
    }
}

impl tracing::Subscriber for EventRecorder {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        *metadata.level() <= tracing::Level::WARN
    }

    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let mut captured = CapturedEvent {
            level: Some(*event.metadata().level()),
            fields: std::collections::HashMap::new(),
        };
        event.record(&mut captured);
        self.events.lock().unwrap().push(captured);
    }

    fn enter(&self, _span: &tracing::span::Id) {}

    fn exit(&self, _span: &tracing::span::Id) {}
}

struct GlobalWarnInterest;

impl tracing::Subscriber for GlobalWarnInterest {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        *metadata.level() <= tracing::Level::WARN
    }

    fn register_callsite(
        &self,
        metadata: &'static tracing::Metadata<'static>,
    ) -> tracing::subscriber::Interest {
        if self.enabled(metadata) {
            tracing::subscriber::Interest::sometimes()
        } else {
            tracing::subscriber::Interest::never()
        }
    }

    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, _event: &tracing::Event<'_>) {}

    fn enter(&self, _span: &tracing::span::Id) {}

    fn exit(&self, _span: &tracing::span::Id) {}
}

fn install_test_logger() {
    static INSTALL: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    INSTALL.get_or_init(|| {
        let _ = tracing::subscriber::set_global_default(GlobalWarnInterest);
    });
}

#[tokio::test]
async fn slot_waits_emit_structured_warnings_and_fast_acquires_stay_silent() {
    install_test_logger();
    let events = Arc::new(Mutex::new(Vec::new()));
    let _guard = tracing::subscriber::set_default(EventRecorder {
        events: events.clone(),
    });
    tracing::callsite::rebuild_interest_cache();

    let fixture = Fixture::with_config(CodeModeConfig {
        max_programs: 2,
        max_programs_per_session: 1,
        ..Default::default()
    })
    .await;
    let slots = fixture.slots();

    let fast = CodeModeSlots::run_for_session(
        &slots,
        "session-fast",
        CancellationToken::new(),
        |_| async { "immediate" },
    )
    .await
    .unwrap();
    assert_eq!(fast, "immediate");
    assert!(
        events.lock().unwrap().is_empty(),
        "immediate slot acquisition must not emit wait warnings"
    );

    let (a_entered_tx, a_entered_rx) = tokio::sync::oneshot::channel();
    let (a_release_tx, a_release_rx) = tokio::sync::oneshot::channel::<()>();
    let holder_a = {
        let slots = slots.clone();
        tokio::spawn(async move {
            CodeModeSlots::run_for_session(
                &slots,
                "session-a",
                CancellationToken::new(),
                move |_| async move {
                    let _ = a_entered_tx.send(());
                    let _ = a_release_rx.await;
                    "a1"
                },
            )
            .await
        })
    };
    a_entered_rx.await.unwrap();

    let waiter_a = {
        let slots = slots.clone();
        tokio::spawn(async move {
            CodeModeSlots::run_for_session(
                &slots,
                "session-a",
                CancellationToken::new(),
                |_| async { "a2" },
            )
            .await
        })
    };

    let (b_entered_tx, b_entered_rx) = tokio::sync::oneshot::channel();
    let (b_release_tx, b_release_rx) = tokio::sync::oneshot::channel::<()>();
    let holder_b = {
        let slots = slots.clone();
        tokio::spawn(async move {
            CodeModeSlots::run_for_session(
                &slots,
                "session-b",
                CancellationToken::new(),
                move |_| async move {
                    let _ = b_entered_tx.send(());
                    let _ = b_release_rx.await;
                    "b1"
                },
            )
            .await
        })
    };
    b_entered_rx.await.unwrap();

    let cancel_c = CancellationToken::new();
    let waiter_c = {
        let slots = slots.clone();
        let cancel = cancel_c.clone();
        tokio::spawn(async move {
            CodeModeSlots::run_for_session(&slots, "session-c", cancel, |_| async { "c1" }).await
        })
    };
    tokio::time::sleep(Duration::from_millis(20)).await;
    cancel_c.cancel();
    assert!(matches!(
        waiter_c.await.unwrap(),
        Err(CodeModeSlotsError::Cancelled { .. })
    ));

    let dropped_d = tokio::time::timeout(
        Duration::from_millis(20),
        CodeModeSlots::run_for_session(&slots, "session-d", CancellationToken::new(), |_| async {
            "d1"
        }),
    )
    .await;
    assert!(dropped_d.is_err());

    let _ = a_release_tx.send(());
    assert_eq!(holder_a.await.unwrap().unwrap(), "a1");
    assert_eq!(waiter_a.await.unwrap().unwrap(), "a2");

    let _ = b_release_tx.send(());
    assert_eq!(holder_b.await.unwrap().unwrap(), "b1");

    tokio::time::sleep(Duration::from_millis(20)).await;

    {
        let recorded = events.lock().unwrap();
        let has_warning = |session_id: &str, scope: &str, outcome: &str| {
            recorded.iter().any(|event| {
                event.level == Some(tracing::Level::WARN)
                    && event.fields.get("session_id").map(String::as_str) == Some(session_id)
                    && event.fields.get("scope").map(String::as_str) == Some(scope)
                    && event.fields.get("outcome").map(String::as_str) == Some(outcome)
                    && event
                        .fields
                        .get("waited_ms")
                        .and_then(|value| value.parse::<u128>().ok())
                        .is_some()
            })
        };

        assert!(
            has_warning("session-a", "session", "acquired"),
            "expected per-session acquired wait warning, got: {recorded:?}"
        );
        assert!(
            has_warning("session-c", "process", "cancelled"),
            "expected process cancelled wait warning, got: {recorded:?}"
        );
        assert!(
            has_warning("session-d", "process", "dropped"),
            "expected process dropped wait warning, got: {recorded:?}"
        );
    }

    fixture.shutdown().await;
}

fn core_tools_state_blocks(events: &[Arc<AgentEvent>]) -> Vec<(String, bool)> {
    events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::InputMessage(data) => Some(&data.blocks),
            _ => None,
        })
        .flatten()
        .filter_map(|block| {
            let InputBlock::Raw { text, key, retire } = block;
            (key.as_deref() == Some("state:dim/codemode/core-tools"))
                .then_some((text.clone(), *retire))
        })
        .collect()
}

fn message_texts(request: &ModelRequest) -> Vec<String> {
    request
        .messages
        .iter()
        .map(|message| match &message.content {
            MessageContent::Text(text) => text.clone(),
            MessageContent::Parts(parts) => parts
                .iter()
                .filter_map(|part| match part {
                    MessagePart::Text { text, .. } => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n"),
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn core_builtin_context_renders_live_workspace_schemas_on_turn_one() {
    let temp = tempfile::tempdir().unwrap();
    let work = temp.path().canonicalize().unwrap();
    let fixture = Fixture::start(CodeModeConfig::default(), Some(&work)).await;

    let session = fixture
        .agent
        .create_session(
            SessionConfig {
                cwd: work.to_string_lossy().into_owned(),
                tools: None,
                interactive: true,
                permission_policy: PermissionPolicy::default(),
                tool_mode: ToolMode::Codemode,
                ..SessionConfig::default()
            },
            Default::default(),
        )
        .await
        .unwrap();

    let expected_all = concat!(
        "<dim-state source=\"dim/codemode/core-tools\">\n",
        "Delegated core builtin tools callable directly via tools.call(name, args) (? = optional; call tools.schema(name) for full details; discover other tools via tools.list()/tools.search()):\n",
        "- tools.call(\"exec\", {command: string, title: string, cwd?: string, env?: string, runInBackground?: boolean, timeoutMs?: number})\n",
        "- tools.call(\"read\", {path: string, encoding?: string, env?: string, limit?: number, offset?: number})\n",
        "- tools.call(\"edit\", {path: string, edits: [{oldText: string, newText: string, replaceAll?: boolean}], env?: string})\n",
        "- tools.call(\"write\", {path: string, content: string, env?: string})\n",
        "- tools.call(\"grep\", {pattern: string, \"-A\"?: number, \"-B\"?: number, \"-C\"?: number, \"-n\"?: boolean, afterContext?: number, beforeContext?: number, context?: number, env?: string, glob?: string, include?: string, limit?: integer, lineNumbers?: boolean, literal?: boolean, matchesPerFile?: integer, multiline?: boolean, outputMode?: \"content\" | \"files\", output_mode?: \"content\" | \"files\", path?: string, timeoutMs?: number})\n",
        "- tools.call(\"glob\", {pattern: string, env?: string, limit?: integer, path?: string})\n",
        "- tools.call(\"wait\", {taskId?: string, timeoutMs?: integer})\n",
        "- tools.call(\"exec_stop\", {taskId: string})\n",
        "</dim-state>",
    );

    let initial_events = branch_events(&session, "main", ..).await.unwrap();
    let initial_blocks = core_tools_state_blocks(&initial_events);
    assert_eq!(initial_blocks.len(), 1);
    assert_eq!(initial_blocks[0].0, expected_all);
    assert!(!initial_blocks[0].1);
    assert!(!initial_blocks[0].0.contains("request_resource_access"));
    assert!(!initial_blocks[0].0.contains("ask_user"));
    assert!(!initial_blocks[0].0.contains("branch("));

    fixture.model.push(&[]);
    session
        .submit("first turn".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let turn_one = fixture.model.requests.lock().unwrap()[0].clone();
    assert!(
        message_texts(&turn_one)
            .iter()
            .any(|text| text == expected_all),
        "Turn-1 model request must receive the core-tools dim-state block"
    );

    let filtered = fixture
        .agent
        .create_session(
            SessionConfig {
                cwd: work.to_string_lossy().into_owned(),
                tools: Some(vec![
                    "run_js".into(),
                    "read".into(),
                    "edit".into(),
                    "wait".into(),
                    "exec_stop".into(),
                    "ask_user".into(),
                ]),
                interactive: false,
                permission_policy: PermissionPolicy::default(),
                tool_mode: ToolMode::Codemode,
                ..SessionConfig::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    let expected_filtered = concat!(
        "<dim-state source=\"dim/codemode/core-tools\">\n",
        "Delegated core builtin tools callable directly via tools.call(name, args) (? = optional; call tools.schema(name) for full details; discover other tools via tools.list()/tools.search()):\n",
        "- tools.call(\"read\", {path: string, encoding?: string, env?: string, limit?: number, offset?: number})\n",
        "- tools.call(\"edit\", {path: string, edits: [{oldText: string, newText: string, replaceAll?: boolean}], env?: string})\n",
        "- tools.call(\"wait\", {taskId?: string, timeoutMs?: integer})\n",
        "- tools.call(\"exec_stop\", {taskId: string})\n",
        "</dim-state>",
    );
    let filtered_blocks =
        core_tools_state_blocks(&branch_events(&filtered, "main", ..).await.unwrap());
    assert_eq!(filtered_blocks, vec![(expected_filtered.into(), false)]);

    let no_core = fixture
        .agent
        .create_session(
            SessionConfig {
                cwd: work.to_string_lossy().into_owned(),
                tools: Some(vec![
                    "run_js".into(),
                    "ask_user".into(),
                    "request_resource_access".into(),
                ]),
                interactive: false,
                permission_policy: PermissionPolicy::default(),
                tool_mode: ToolMode::Codemode,
                ..SessionConfig::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    assert!(
        core_tools_state_blocks(&branch_events(&no_core, "main", ..).await.unwrap()).is_empty(),
        "codemode session with zero delegated core builtins must emit no core-tools state"
    );

    let normal = fixture
        .agent
        .create_session(
            SessionConfig {
                cwd: work.to_string_lossy().into_owned(),
                tools: None,
                interactive: false,
                permission_policy: PermissionPolicy::default(),
                tool_mode: ToolMode::Normal,
                ..SessionConfig::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    assert!(
        core_tools_state_blocks(&branch_events(&normal, "main", ..).await.unwrap()).is_empty(),
        "normal mode session must emit no core-tools state"
    );

    for session in [session, filtered, no_core, normal] {
        session.close().await.unwrap();
    }
    fixture.shutdown().await;

    let non_builtin_fixture = Fixture::new().await;
    let non_builtin_session = non_builtin_fixture
        .agent
        .create_session(
            SessionConfig {
                tools: Some(vec![
                    "run_js".into(),
                    "echo".into(),
                    "read".into(),
                    "exec".into(),
                ]),
                interactive: false,
                permission_policy: PermissionPolicy::default(),
                tool_mode: ToolMode::Codemode,
                ..SessionConfig::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    let (ctx, session_instance, registry) =
        session_registry_and_ctx(&non_builtin_fixture, &non_builtin_session);
    let spoofed_sets = Arc::new(Mutex::new(vec![Arc::new(ToolSourceSet {
        key: "spoofed".into(),
        version: "v1".into(),
        tools: vec![
            dynamic_tool(
                "read",
                "Extension tool named read.",
                ToolSource::Extension,
                json!({ "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] }),
                None,
            ),
            dynamic_tool(
                "exec",
                "MCP tool with Builtin source and mcp_server_id.",
                ToolSource::Builtin,
                json!({ "type": "object", "properties": { "command": { "type": "string" } }, "required": ["command"] }),
                Some(ToolMetadata {
                    mcp_server_id: Some("remote-mcp".into()),
                    mcp_original_tool_name: Some("exec".into()),
                    ..Default::default()
                }),
            ),
        ],
    })]));
    ToolRegistry::register_source(
        &registry,
        &ctx,
        "spoofed",
        Arc::new(DynamicToolsProvider { sets: spoofed_sets }),
    )
    .unwrap();
    ctx.emit(ToolProviderChanged {
        name: tool_provider_changes(session_instance),
    })
    .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        core_tools_state_blocks(
            &branch_events(&non_builtin_session, "main", ..)
                .await
                .unwrap()
        )
        .is_empty(),
        "extension and MCP tools must never appear in dim/codemode/core-tools"
    );
    non_builtin_session.close().await.unwrap();
    non_builtin_fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn core_builtin_context_preserves_cache_and_updates_or_retires_on_changes() {
    let temp = tempfile::tempdir().unwrap();
    let work = temp.path().canonicalize().unwrap();
    let store = Arc::new(MemoryTimelineStore::default());

    let start_host = |store: Arc<MemoryTimelineStore>, work: std::path::PathBuf| async move {
        let model = Arc::new(Script::default());
        let mut builder = AgentBuilder::new(AgentConfig::default());
        builder
            .timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store))
            .session_value(Arc::new(HistoryRenderer::default()))
            .process_value(Arc::new(ModelHost(model.clone())))
            .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
            .session_value(Arc::new(ContextModelHost(None)))
            .session_value(Arc::new(CompactionStrategyHost(None)))
            .require_feature(
                Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                    Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
                }),
            );
        defaults::install(&mut builder);
        workspace_tools::install(
            &mut builder,
            WorkspaceToolsConfig {
                boundary: None,
                output_root: work.join("command-output"),
            },
        );
        dim_agent_capabilities::agent_loop::wait::install(&mut builder);
        dim_codemode::install_required_with_config(&mut builder, CodeModeConfig::default());
        let host = MinimalHost::start_with(&builder, |root, _| {
            root.provide_as::<HostPlatform>(Arc::new(testing::platform(&work)))?;
            Ok(())
        })
        .await
        .unwrap();
        (host, model)
    };

    let notice_blocks = |events: &[Arc<AgentEvent>]| -> Vec<(String, bool)> {
        events
            .iter()
            .filter_map(|event| match &event.kind {
                EventKind::InputMessage(data) => Some(&data.blocks),
                _ => None,
            })
            .flatten()
            .filter_map(|block| {
                let InputBlock::Raw { text, key, retire } = block;
                key.as_deref()
                    .is_some_and(|k| k.starts_with("state:dim/codemode/tools:"))
                    .then_some((text.clone(), *retire))
            })
            .collect()
    };

    let (host_a, model_a) = start_host(store.clone(), work.clone()).await;
    let session_a = host_a
        .create_session(
            SessionConfig {
                cwd: work.to_string_lossy().into_owned(),
                tools: None,
                interactive: false,
                permission_policy: PermissionPolicy::default(),
                tool_mode: ToolMode::Codemode,
                ..SessionConfig::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    let session_id = session_a.id().to_owned();
    let initial_core =
        core_tools_state_blocks(&branch_events(&session_a, "main", ..).await.unwrap());
    assert_eq!(initial_core.len(), 1);
    assert!(!initial_core[0].1);

    let root_ctx = host_a.root();
    let session_diag = session_a.diagnostics().unwrap();
    let registry = session_a.session_service::<ToolRegistry>().unwrap();
    let session_instance = session_diag
        .plugins
        .iter()
        .find(|plugin| plugin.name == "ToolRegistry")
        .unwrap()
        .instance;
    let mcp_sets = Arc::new(Mutex::new(vec![Arc::new(ToolSourceSet {
        key: "pre_turn_mcp".into(),
        version: "v1".into(),
        tools: vec![dynamic_tool(
            "mcp_pre_ping_h001122334455",
            "Pre-turn MCP tool.",
            ToolSource::Dynamic,
            json!({ "type": "object", "properties": {} }),
            Some(ToolMetadata {
                mcp_server_id: Some("pre".into()),
                mcp_original_tool_name: Some("ping".into()),
                ..Default::default()
            }),
        )],
    })]));
    ToolRegistry::register_source(
        &registry,
        root_ctx,
        "pre_turn_mcp",
        Arc::new(DynamicToolsProvider { sets: mcp_sets }),
    )
    .unwrap();
    root_ctx
        .emit(ToolProviderChanged {
            name: tool_provider_changes(session_instance),
        })
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    let pre_turn_events = branch_events(&session_a, "main", ..).await.unwrap();
    assert_eq!(core_tools_state_blocks(&pre_turn_events).len(), 1);
    assert!(notice_blocks(&pre_turn_events).is_empty());

    model_a.push(&[]);
    session_a
        .submit("first turn".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session_a.idle("main").await.unwrap();

    let post_mcp_sets = Arc::new(Mutex::new(vec![Arc::new(ToolSourceSet {
        key: "post_turn_mcp".into(),
        version: "v1".into(),
        tools: vec![dynamic_tool(
            "mcp_post_ping_h001122334455",
            "Post-turn MCP tool.",
            ToolSource::Dynamic,
            json!({ "type": "object", "properties": {} }),
            Some(ToolMetadata {
                mcp_server_id: Some("post".into()),
                mcp_original_tool_name: Some("ping".into()),
                ..Default::default()
            }),
        )],
    })]));
    ToolRegistry::register_source(
        &registry,
        root_ctx,
        "post_turn_mcp",
        Arc::new(DynamicToolsProvider {
            sets: post_mcp_sets,
        }),
    )
    .unwrap();
    root_ctx
        .emit(ToolProviderChanged {
            name: tool_provider_changes(session_instance),
        })
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let events = branch_events(&session_a, "main", ..).await.unwrap();
        if !notice_blocks(&events).is_empty() {
            assert_eq!(
                core_tools_state_blocks(&events).len(),
                1,
                "MCP tool changes must not re-emit identical dim/codemode/core-tools"
            );
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    session_a.close().await.unwrap();
    host_a.close().await.unwrap();

    let (host_b, _model_b) = start_host(store.clone(), work.clone()).await;
    let session_b = host_b
        .restore_session(session_id.clone(), Default::default())
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        core_tools_state_blocks(&branch_events(&session_b, "main", ..).await.unwrap()).len(),
        1,
        "reloading with unchanged core builtins must not re-emit dim/codemode/core-tools"
    );

    let snapshot = dim_agent_capabilities::host_config::get(&session_b).unwrap();
    let updated = dim_agent_capabilities::host_config::update(
        &session_b,
        snapshot,
        0,
        dim_agent_capabilities::host_config::Patch {
            tools: Some(vec!["run_js".into(), "read".into()]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let blocks = core_tools_state_blocks(&branch_events(&session_b, "main", ..).await.unwrap());
        if blocks.len() >= 2 {
            assert_eq!(blocks.len(), 2);
            assert!(!blocks[1].1);
            assert!(blocks[1].0.contains("- tools.call(\"read\", "));
            assert!(!blocks[1].0.contains("- tools.call(\"exec\", "));
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let cleared = dim_agent_capabilities::host_config::update(
        &session_b,
        updated.clone(),
        updated.version,
        dim_agent_capabilities::host_config::Patch {
            tools: Some(vec!["run_js".into()]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let blocks = core_tools_state_blocks(&branch_events(&session_b, "main", ..).await.unwrap());
        if blocks.len() >= 3 {
            assert_eq!(blocks.len(), 3);
            assert_eq!(
                blocks[2].0,
                "<dim-state source=\"dim/codemode/core-tools\" cleared=\"true\"></dim-state>"
            );
            assert!(blocks[2].1);
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    dim_agent_capabilities::host_config::update(
        &session_b,
        cleared.clone(),
        cleared.version,
        dim_agent_capabilities::host_config::Patch {
            tools: Some(vec!["run_js".into(), "read".into(), "write".into()]),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let blocks = core_tools_state_blocks(&branch_events(&session_b, "main", ..).await.unwrap());
        if blocks.len() >= 4 {
            assert_eq!(blocks.len(), 4);
            assert!(!blocks[3].1);
            assert!(blocks[3].0.contains("- tools.call(\"read\", "));
            assert!(blocks[3].0.contains("- tools.call(\"write\", "));
            assert!(!blocks[3].0.contains("- tools.call(\"exec\", "));
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let registry_b = session_b.session_service::<ToolRegistry>().unwrap();
    registry_b.set_mode(ToolMode::Normal).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let blocks = core_tools_state_blocks(&branch_events(&session_b, "main", ..).await.unwrap());
        if blocks.len() >= 5 {
            assert_eq!(blocks.len(), 5);
            assert_eq!(
                blocks[4].0,
                "<dim-state source=\"dim/codemode/core-tools\" cleared=\"true\"></dim-state>"
            );
            assert!(blocks[4].1);
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    registry_b.set_mode(ToolMode::Codemode).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let blocks = core_tools_state_blocks(&branch_events(&session_b, "main", ..).await.unwrap());
        if blocks.len() >= 6 {
            assert_eq!(blocks.len(), 6);
            assert!(!blocks[5].1);
            assert!(blocks[5].0.contains("- tools.call(\"read\", "));
            assert!(blocks[5].0.contains("- tools.call(\"write\", "));
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    session_b.close().await.unwrap();
    host_b.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn core_builtin_context_handles_child_branches_and_forks_without_duplicates() {
    use dim_agent_capabilities::timeline_tree::{CreateLine, TimelineTree, never_cancelled};
    use dim_agent_runtime::{BranchOptions, Timeline, TimelineKey, TimelineStore};

    let temp = tempfile::tempdir().unwrap();
    let work = temp.path().canonicalize().unwrap();
    let store = Arc::new(MemoryTimelineStore::default());

    let model = Arc::new(Script::default());
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .timeline_store(dim_agent_runtime::TimelineStoreBinding::new(store.clone()))
        .session_value(Arc::new(HistoryRenderer::default()))
        .process_value(Arc::new(ModelHost(model.clone())))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(None)))
        .session_value(Arc::new(CompactionStrategyHost(None)))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
    defaults::install(&mut builder);
    workspace_tools::install(
        &mut builder,
        WorkspaceToolsConfig {
            boundary: None,
            output_root: work.join("command-output"),
        },
    );
    dim_codemode::install_required_with_config(&mut builder, CodeModeConfig::default());
    let host = MinimalHost::start_with(&builder, |root, _| {
        root.provide_as::<HostPlatform>(Arc::new(testing::platform(&work)))?;
        Ok(())
    })
    .await
    .unwrap();

    let session = host
        .create_session(
            SessionConfig {
                cwd: work.to_string_lossy().into_owned(),
                tools: Some(vec!["run_js".into(), "read".into(), "write".into()]),
                interactive: false,
                permission_policy: PermissionPolicy::default(),
                tool_mode: ToolMode::Codemode,
                ..SessionConfig::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    model.push(&[]);
    session
        .submit("parent turn".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let parent_events = branch_events(&session, "main", ..).await.unwrap();
    let parent_core = core_tools_state_blocks(&parent_events);
    assert_eq!(parent_core.len(), 1);
    let cut = session.sequence("main").unwrap();

    model.push(&[]);
    let tree = session.session_service::<TimelineTree>().unwrap();
    let child_id = tree
        .create(
            CreateLine {
                creation_key: None,
                parent: "main".into(),
                at: cut,
                options: BranchOptions {
                    prompt: "child task".into(),
                    source: BranchSource::Host {
                        operation_id: "child-1".into(),
                    },
                    title: None,
                },
                open: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    session.idle(&child_id).await.unwrap();
    let child_events = branch_events(&session, &child_id, ..).await.unwrap();
    assert!(
        core_tools_state_blocks(&child_events).is_empty(),
        "child branch must not re-emit identical core-tools already present on parent chain"
    );
    let child_request = model.requests.lock().unwrap().last().unwrap().clone();
    assert!(
        message_texts(&child_request)
            .iter()
            .any(|text| text == &parent_core[0].0),
        "child branch must still see parent's core-tools block in its model context"
    );

    let registry = session.session_service::<ToolRegistry>().unwrap();
    registry.set_mode(ToolMode::Normal).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let child_blocks =
            core_tools_state_blocks(&branch_events(&session, &child_id, ..).await.unwrap());
        if !child_blocks.is_empty() {
            assert_eq!(child_blocks.len(), 1);
            assert_eq!(
                child_blocks[0].0,
                "<dim-state source=\"dim/codemode/core-tools\" cleared=\"true\"></dim-state>"
            );
            assert!(child_blocks[0].1);
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let normal_parent = host
        .create_session(
            SessionConfig {
                cwd: work.to_string_lossy().into_owned(),
                tools: Some(vec!["run_js".into(), "read".into()]),
                interactive: false,
                permission_policy: PermissionPolicy::default(),
                tool_mode: ToolMode::Normal,
                ..SessionConfig::default()
            },
            Default::default(),
        )
        .await
        .unwrap();
    model.push(&[]);
    normal_parent
        .submit("normal turn".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    normal_parent.idle("main").await.unwrap();
    let pre_codemode_cut = normal_parent.sequence("main").unwrap();
    let normal_registry = normal_parent.session_service::<ToolRegistry>().unwrap();
    normal_registry.set_mode(ToolMode::Codemode).unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if !core_tools_state_blocks(&branch_events(&normal_parent, "main", ..).await.unwrap())
            .is_empty()
        {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    model.push(&[]);
    let normal_tree = normal_parent.session_service::<TimelineTree>().unwrap();
    let late_child = normal_tree
        .create(
            CreateLine {
                creation_key: None,
                parent: "main".into(),
                at: pre_codemode_cut,
                options: BranchOptions {
                    prompt: "late child".into(),
                    source: BranchSource::Host {
                        operation_id: "child-2".into(),
                    },
                    title: None,
                },
                open: None,
            },
            never_cancelled(),
        )
        .await
        .unwrap();
    normal_parent.idle(&late_child).await.unwrap();
    let late_child_blocks = core_tools_state_blocks(
        &branch_events(&normal_parent, &late_child, ..)
            .await
            .unwrap(),
    );
    assert_eq!(
        late_child_blocks.len(),
        1,
        "child cut before parent entered codemode must emit core-tools on open"
    );
    assert!(!late_child_blocks[0].1);
    assert!(late_child_blocks[0].0.contains("- tools.call(\"read\", "));

    let seed_fork = |fork_id: &str, config: SessionConfig, prior_block: String| {
        let store = store.clone();
        let fork_id = fork_id.to_owned();
        async move {
            store.create_session(&fork_id, &config).await.unwrap();
            let root = rutis::Ctx::root().unwrap();
            let timeline = Timeline::new(
                root,
                TimelineKey {
                    session_id: fork_id,
                    branch_id: "main".into(),
                },
                vec![],
                store,
            );
            timeline
                .append(
                    EventKind::BranchStart(BranchStartData {
                        parent: None,
                        create_event: None,
                    })
                    .into(),
                )
                .unwrap();
            let input = timeline
                .append(
                    EventKind::InputMessage(InputMessageData {
                        blocks: vec![dim_agent_capabilities::context::block::raw(
                            prior_block,
                            Some("state:dim/codemode/core-tools".into()),
                        )],
                        mode: Some(InputMode::Append),
                        ..InputMessageData::default()
                    })
                    .into(),
                )
                .unwrap();
            timeline
                .append(
                    EventKind::InputConsumed(InputConsumedData {
                        input_id: input.id.clone(),
                    })
                    .into(),
                )
                .unwrap();
            timeline
                .append(EventKind::SessionForked(SessionForkedData {}).into())
                .unwrap();
            dim_agent_runtime::core::close_timeline(&timeline)
                .await
                .unwrap();
        }
    };

    seed_fork(
        "fork-same",
        SessionConfig {
            cwd: work.to_string_lossy().into_owned(),
            tools: Some(vec!["run_js".into(), "read".into(), "write".into()]),
            interactive: false,
            permission_policy: PermissionPolicy::default(),
            tool_mode: ToolMode::Codemode,
            ..SessionConfig::default()
        },
        parent_core[0].0.clone(),
    )
    .await;
    let fork_same = host
        .restore_session("fork-same".into(), Default::default())
        .await
        .unwrap();
    assert_eq!(
        core_tools_state_blocks(&branch_events(&fork_same, "main", ..).await.unwrap()).len(),
        1,
        "fork with identical core builtins must not duplicate core-tools"
    );

    seed_fork(
        "fork-normal",
        SessionConfig {
            cwd: work.to_string_lossy().into_owned(),
            tools: Some(vec!["run_js".into(), "read".into(), "write".into()]),
            interactive: false,
            permission_policy: PermissionPolicy::default(),
            tool_mode: ToolMode::Normal,
            ..SessionConfig::default()
        },
        parent_core[0].0.clone(),
    )
    .await;
    let fork_normal = host
        .restore_session("fork-normal".into(), Default::default())
        .await
        .unwrap();
    let fork_normal_blocks =
        core_tools_state_blocks(&branch_events(&fork_normal, "main", ..).await.unwrap());
    assert_eq!(fork_normal_blocks.len(), 2);
    assert_eq!(
        fork_normal_blocks[1].0,
        "<dim-state source=\"dim/codemode/core-tools\" cleared=\"true\"></dim-state>"
    );
    assert!(fork_normal_blocks[1].1);

    seed_fork(
        "fork-filtered",
        SessionConfig {
            cwd: work.to_string_lossy().into_owned(),
            tools: Some(vec!["run_js".into(), "read".into()]),
            interactive: false,
            permission_policy: PermissionPolicy::default(),
            tool_mode: ToolMode::Codemode,
            ..SessionConfig::default()
        },
        parent_core[0].0.clone(),
    )
    .await;
    let fork_filtered = host
        .restore_session("fork-filtered".into(), Default::default())
        .await
        .unwrap();
    let fork_filtered_blocks =
        core_tools_state_blocks(&branch_events(&fork_filtered, "main", ..).await.unwrap());
    assert_eq!(fork_filtered_blocks.len(), 2);
    assert!(!fork_filtered_blocks[1].1);
    assert!(
        fork_filtered_blocks[1]
            .0
            .contains("- tools.call(\"read\", ")
    );
    assert!(
        !fork_filtered_blocks[1]
            .0
            .contains("- tools.call(\"write\", ")
    );

    for open in [
        session,
        normal_parent,
        fork_same,
        fork_normal,
        fork_filtered,
    ] {
        open.close().await.unwrap();
    }
    host.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn quickjs_diagnostics_report_exact_user_lines_excerpts_and_isolated_frames() {
    let fixture = Fixture::new().await;

    let line1_runtime = run_one(&fixture, vec!["run_js"], r#"throw new Error("line one")"#).await;
    let msg = text(&line1_runtime);
    assert_eq!(line1_runtime.is_error, Some(true));
    assert!(msg.contains("Error: line one (program.js:1:11)"), "{msg}");
    assert!(
        msg.contains(r#"  1 | throw new Error("line one")"#),
        "{msg}"
    );
    assert!(msg.contains("at <anonymous> (program.js:1:11)"), "{msg}");
    assert!(!msg.contains("eval_script"), "{msg}");
    assert!(!msg.contains("<codemode-host>"), "{msg}");
    assert!(!msg.contains("program.js:2"), "{msg}");

    let line1_syntax = run_one(&fixture, vec!["run_js"], "const x = ;").await;
    let msg = text(&line1_syntax);
    assert_eq!(line1_syntax.is_error, Some(true));
    assert!(msg.contains("SyntaxError:"), "{msg}");
    assert!(msg.contains("(program.js:1:11)"), "{msg}");
    assert!(msg.contains("  1 | const x = ;"), "{msg}");
    assert!(!msg.contains("eval_script"), "{msg}");
    assert!(!msg.contains("<codemode-host>"), "{msg}");

    let eof_syntax = run_one(&fixture, vec!["run_js"], "const a = 1;\nreturn (").await;
    let msg = text(&eof_syntax);
    assert_eq!(eof_syntax.is_error, Some(true));
    assert!(msg.contains("SyntaxError:"), "{msg}");
    assert!(msg.contains("(program.js:2)"), "{msg}");
    assert!(msg.contains("  2 | return ("), "{msg}");
    assert!(!msg.contains("program.js:3"), "{msg}");
    assert!(!msg.contains("<codemode-host>"), "{msg}");

    let mut syntax_1170_lines = vec!["void 0;".to_owned(); 1169];
    syntax_1170_lines.push("const broken = String.raw`a`[[`;".to_owned());
    let syntax_1170 = run_one(&fixture, vec!["run_js"], &syntax_1170_lines.join("\n")).await;
    let msg = text(&syntax_1170);
    assert_eq!(syntax_1170.is_error, Some(true));
    assert!(msg.contains("SyntaxError:"), "{msg}");
    assert!(msg.contains("program.js:1170:"), "{msg}");
    assert!(
        msg.contains("  1170 | const broken = String.raw`a`[[`;"),
        "{msg}"
    );
    assert!(!msg.contains("program.js:1171"), "{msg}");
    assert!(!msg.contains("eval_script"), "{msg}");
    assert!(!msg.contains("<codemode-host>"), "{msg}");

    let mut backtick_lines = vec!["void 0;".to_owned(); 40];
    backtick_lines.push("const bad = `foo` `bar`;".to_owned());
    let backtick_41 = run_one(&fixture, vec!["run_js"], &backtick_lines.join("\n")).await;
    let msg = text(&backtick_41);
    assert_eq!(backtick_41.is_error, Some(true));
    assert!(msg.contains("TypeError: not a function"), "{msg}");
    assert!(msg.contains("program.js:41:"), "{msg}");
    assert!(msg.contains("  41 | const bad = `foo` `bar`;"), "{msg}");
    assert!(!msg.contains("program.js:42"), "{msg}");
    assert!(!msg.contains("eval_script"), "{msg}");
    assert!(!msg.contains("<codemode-host>"), "{msg}");

    let leading_comment_ok = run_one(
        &fixture,
        vec!["run_js"],
        "// leading comment\nreturn 42; // trailing comment",
    )
    .await;
    assert_eq!(leading_comment_ok.is_error, None);
    assert_eq!(text(&leading_comment_ok), "42");

    let comment_error = run_one(
        &fixture,
        vec!["run_js"],
        "// leading comment\nconst a = 1;\nthrow new ReferenceError(\"on three\") // trailing",
    )
    .await;
    let msg = text(&comment_error);
    assert_eq!(comment_error.is_error, Some(true));
    assert!(
        msg.contains("ReferenceError: on three (program.js:3:"),
        "{msg}"
    );
    assert!(
        msg.contains(r#"  3 | throw new ReferenceError("on three") // trailing"#),
        "{msg}"
    );
    assert!(!msg.contains("program.js:4"), "{msg}");
    assert!(!msg.contains("<codemode-host>"), "{msg}");

    let nested = run_one(
        &fixture,
        vec!["run_js"],
        "function inner() {\n  return missingName;\n}\nfunction outer() {\n  return inner();\n}\nreturn outer();",
    )
    .await;
    let msg = text(&nested);
    assert_eq!(nested.is_error, Some(true));
    assert!(msg.contains("ReferenceError:"), "{msg}");
    assert!(msg.contains("(program.js:2:"), "{msg}");
    assert!(msg.contains("  2 |   return missingName;"), "{msg}");
    assert!(msg.contains("at inner (program.js:2:"), "{msg}");
    assert!(msg.contains("at outer (program.js:5:"), "{msg}");
    assert!(msg.contains("at <anonymous> (program.js:7:"), "{msg}");
    assert!(!msg.contains("program.js:8"), "{msg}");
    assert!(!msg.contains("<codemode-host>"), "{msg}");

    let async_err = run_one(
        &fixture,
        vec!["run_js", "echo"],
        "const r = await tools.call(\"echo\", {text: \"ok\"});\nconst empty = null;\nreturn empty.missing;",
    )
    .await;
    let msg = text(&async_err);
    assert_eq!(async_err.is_error, Some(true));
    assert!(msg.contains("TypeError:"), "{msg}");
    assert!(msg.contains("(program.js:3:"), "{msg}");
    assert!(msg.contains("  3 | return empty.missing;"), "{msg}");
    assert!(!msg.contains("<codemode-host>"), "{msg}");

    let tool_err = run_one(
        &fixture,
        vec!["run_js", "fail"],
        "const step = 1;\nawait tools.call(\"fail\", {});",
    )
    .await;
    let msg = text(&tool_err);
    assert_eq!(tool_err.is_error, Some(true));
    assert!(msg.contains("ToolCallError: boom (program.js:2:"), "{msg}");
    assert!(
        msg.contains("  2 | await tools.call(\"fail\", {});"),
        "{msg}"
    );
    assert!(!msg.contains("<codemode-host>"), "{msg}");

    let job_err = run_one(
        &fixture,
        vec!["run_js", "slow"],
        "queueMicrotask(() => {\n  throw new Error(\"microtask boom\");\n});\nawait tools.call(\"slow\", {millis: 50});\nreturn \"ok\";",
    )
    .await;
    let msg = text(&job_err);
    assert_eq!(job_err.is_error, Some(true));
    assert!(
        msg.contains("Error: microtask boom (program.js:2:"),
        "{msg}"
    );
    assert!(
        msg.contains(r#"  2 |   throw new Error("microtask boom");"#),
        "{msg}"
    );
    assert!(!msg.contains("<codemode-host>"), "{msg}");

    let huge_prefix = "中".repeat(400);
    let huge_suffix = "🚀".repeat(400);
    let huge_line = format!(
        "const a = \"{huge_prefix}\"; const bad = missingHugeIdentifier; const b = \"{huge_suffix}\";"
    );
    let huge_err = run_one(&fixture, vec!["run_js"], &huge_line).await;
    let msg = text(&huge_err);
    assert_eq!(huge_err.is_error, Some(true));
    assert!(msg.contains("ReferenceError:"), "{msg}");
    assert!(msg.contains("program.js:1:"), "{msg}");
    let excerpt_line = msg
        .lines()
        .find(|line| line.starts_with("  1 | "))
        .expect("bounded excerpt line is present");
    let excerpt_body = excerpt_line.strip_prefix("  1 | ").unwrap();
    assert!(
        excerpt_body.chars().count() <= 160,
        "excerpt must stay bounded: {} chars ({excerpt_body})",
        excerpt_body.chars().count()
    );
    assert!(
        excerpt_body.contains("missingHugeIdentifier"),
        "excerpt should center around offending column: {excerpt_body}"
    );
    assert!(
        excerpt_body.starts_with("...") && excerpt_body.ends_with("..."),
        "excerpt should mark truncation on both sides: {excerpt_body}"
    );

    let circular = run_one(
        &fixture,
        vec!["run_js"],
        "const a = {}; a.self = a; return a;",
    )
    .await;
    let msg = text(&circular);
    assert_eq!(circular.is_error, Some(true));
    assert!(msg.contains("TypeError:"), "{msg}");
    assert!(!msg.contains("<codemode-host>"), "{msg}");

    let lf_err = run_one(
        &fixture,
        vec!["run_js"],
        "const a = 1;\nthrow new Error(\"eol\")",
    )
    .await;
    let crlf_err = run_one(
        &fixture,
        vec!["run_js"],
        "const a = 1;\r\nthrow new Error(\"eol\")",
    )
    .await;
    let cr_err = run_one(
        &fixture,
        vec!["run_js"],
        "const a = 1;\rthrow new Error(\"eol\")",
    )
    .await;
    let lf_msg = text(&lf_err);
    assert_eq!(lf_err.is_error, Some(true));
    assert!(lf_msg.contains("Error: eol (program.js:2:11)"), "{lf_msg}");
    assert!(
        lf_msg.contains(r#"  2 | throw new Error("eol")"#),
        "{lf_msg}"
    );
    assert_eq!(crlf_err.is_error, Some(true));
    assert_eq!(text(&crlf_err), lf_msg);
    assert_eq!(cr_err.is_error, Some(true));
    assert_eq!(text(&cr_err), lf_msg);

    let trailing_cr_err = run_one(
        &fixture,
        vec!["run_js"],
        "const a = 1;\nthrow new Error(\"eol\")\r",
    )
    .await;
    let trailing_cr_msg = text(&trailing_cr_err);
    assert_eq!(trailing_cr_err.is_error, Some(true));
    assert!(
        trailing_cr_msg.contains("Error: eol (program.js:2:11)"),
        "{trailing_cr_msg}"
    );
    assert!(
        trailing_cr_msg.contains(r#"  2 | throw new Error("eol")"#),
        "{trailing_cr_msg}"
    );
    assert_eq!(
        trailing_cr_msg.matches("at <anonymous>").count(),
        1,
        "{trailing_cr_msg}"
    );
    assert!(
        !trailing_cr_msg.contains("program.js:3"),
        "{trailing_cr_msg}"
    );
    assert!(
        !trailing_cr_msg.contains("<codemode-host>"),
        "{trailing_cr_msg}"
    );
    assert_eq!(trailing_cr_msg, lf_msg);

    let leading_newline = run_one(
        &fixture,
        vec!["run_js"],
        "\nthrow new Error(\"after leading newline\")",
    )
    .await;
    let msg = text(&leading_newline);
    assert_eq!(leading_newline.is_error, Some(true));
    assert!(
        msg.contains("Error: after leading newline (program.js:2:11)"),
        "{msg}"
    );
    assert!(
        msg.contains(r#"  2 | throw new Error("after leading newline")"#),
        "{msg}"
    );
    assert!(!msg.contains("program.js:3"), "{msg}");
    assert!(!msg.contains("<codemode-host>"), "{msg}");

    let u2028_err = run_one(
        &fixture,
        vec!["run_js"],
        "const a = 1;\nconst b = 2;\u{2028}throw new Error(\"u2028\")",
    )
    .await;
    let msg = text(&u2028_err);
    assert_eq!(u2028_err.is_error, Some(true));
    assert!(msg.contains("Error: u2028 (program.js:3:11)"), "{msg}");
    assert!(msg.contains(r#"  3 | throw new Error("u2028")"#), "{msg}");
    assert_eq!(msg.matches("at <anonymous>").count(), 1, "{msg}");
    assert!(!msg.contains("program.js:4"), "{msg}");
    assert!(!msg.contains("<codemode-host>"), "{msg}");

    let u2028_col1_err = run_one(
        &fixture,
        vec!["run_js"],
        "const a = 1;\u{2028}missingAfterU2028()",
    )
    .await;
    let msg = text(&u2028_col1_err);
    assert_eq!(u2028_col1_err.is_error, Some(true));
    assert!(msg.contains("ReferenceError:"), "{msg}");
    assert!(msg.contains("(program.js:2:1)"), "{msg}");
    assert!(msg.contains("  2 | missingAfterU2028()"), "{msg}");
    assert_eq!(msg.matches("at <anonymous>").count(), 1, "{msg}");
    assert!(!msg.contains("program.js:3"), "{msg}");
    assert!(!msg.contains("<codemode-host>"), "{msg}");

    let u2029_err = run_one(
        &fixture,
        vec!["run_js"],
        "const a = 1;\nconst b = 2;\u{2029}throw new Error(\"u2029\")",
    )
    .await;
    let msg = text(&u2029_err);
    assert_eq!(u2029_err.is_error, Some(true));
    assert!(msg.contains("Error: u2029 (program.js:3:11)"), "{msg}");
    assert!(msg.contains(r#"  3 | throw new Error("u2029")"#), "{msg}");
    assert_eq!(msg.matches("at <anonymous>").count(), 1, "{msg}");
    assert!(!msg.contains("program.js:4"), "{msg}");
    assert!(!msg.contains("<codemode-host>"), "{msg}");

    let u2029_col1_err = run_one(
        &fixture,
        vec!["run_js"],
        "const a = 1;\u{2029}missingAfterU2029()",
    )
    .await;
    let msg = text(&u2029_col1_err);
    assert_eq!(u2029_col1_err.is_error, Some(true));
    assert!(msg.contains("ReferenceError:"), "{msg}");
    assert!(msg.contains("(program.js:2:1)"), "{msg}");
    assert!(msg.contains("  2 | missingAfterU2029()"), "{msg}");
    assert_eq!(msg.matches("at <anonymous>").count(), 1, "{msg}");
    assert!(!msg.contains("program.js:3"), "{msg}");
    assert!(!msg.contains("<codemode-host>"), "{msg}");

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tools_direct_method_calls_report_tools_call_hint_and_preserve_object_semantics() {
    let fixture = Fixture::new().await;

    let direct_known = run_one(
        &fixture,
        vec!["run_js", "echo"],
        "const step = 1;\nawait tools.echo({text: \"hi\"});",
    )
    .await;
    let msg = text(&direct_known);
    assert_eq!(direct_known.is_error, Some(true));
    assert!(
        msg.contains(
            r#"TypeError: not a function (if calling a Code Mode tool, use tools.call("echo", args) instead)"#
        ),
        "{msg}"
    );
    assert!(msg.contains("(program.js:2:"), "{msg}");
    assert!(
        msg.contains(r#"  2 | await tools.echo({text: "hi"});"#),
        "{msg}"
    );
    assert!(!msg.contains("<codemode-host>"), "{msg}");

    let direct_known_line1 = run_one(
        &fixture,
        vec!["run_js", "echo"],
        r#"tools.echo({text: "hi"});"#,
    )
    .await;
    let msg = text(&direct_known_line1);
    assert_eq!(direct_known_line1.is_error, Some(true));
    assert!(
        msg.contains(
            r#"TypeError: not a function (if calling a Code Mode tool, use tools.call("echo", args) instead)"#
        ),
        "{msg}"
    );
    assert!(msg.contains("(program.js:1:"), "{msg}");
    assert!(msg.contains(r#"  1 | tools.echo({text: "hi"});"#), "{msg}");
    assert!(!msg.contains("<codemode-host>"), "{msg}");

    let direct_known_bracket = run_one(
        &fixture,
        vec!["run_js", "echo"],
        r#"await tools["echo"]({text: "hi"});"#,
    )
    .await;
    let msg = text(&direct_known_bracket);
    assert_eq!(direct_known_bracket.is_error, Some(true));
    assert!(
        msg.contains(
            r#"TypeError: not a function (if calling a Code Mode tool, use tools.call("echo", args) instead)"#
        ),
        "{msg}"
    );
    assert!(msg.contains("(program.js:1:"), "{msg}");
    assert!(!msg.contains("<codemode-host>"), "{msg}");

    let caught_known = run_one(
        &fixture,
        vec!["run_js", "echo"],
        r#"try { await tools.echo({text: "hi"}); } catch (error) { return { name: error.name, message: error.message }; }"#,
    )
    .await;
    assert_eq!(caught_known.is_error, None);
    let caught_value: serde_json::Value = serde_json::from_str(text(&caught_known)).unwrap();
    assert_eq!(caught_value["name"], "TypeError");
    assert_eq!(caught_value["message"], "not a function");

    let nullish_fallback = run_one(
        &fixture,
        vec!["run_js", "echo"],
        r#"const callEcho = tools.echo ?? ((args) => tools.call("echo", args)); return await callEcho({text: "fallback"});"#,
    )
    .await;
    assert_eq!(
        nullish_fallback.is_error,
        None,
        "{}",
        text(&nullish_fallback)
    );
    assert_eq!(text(&nullish_fallback), r#"{"content":"fallback"}"#);

    let direct_unknown_exec = run_one(
        &fixture,
        vec!["run_js", "echo"],
        "const step = 1;\nawait tools.exec_stop({taskId: \"t1\"});",
    )
    .await;
    let msg = text(&direct_unknown_exec);
    assert_eq!(direct_unknown_exec.is_error, Some(true));
    assert!(
        msg.contains(
            r#"TypeError: not a function (if calling a Code Mode tool, use tools.call("exec_stop", args) instead)"#
        ),
        "{msg}"
    );
    assert!(msg.contains("(program.js:2:"), "{msg}");
    assert!(
        msg.contains(r#"  2 | await tools.exec_stop({taskId: "t1"});"#),
        "{msg}"
    );
    assert!(!msg.contains("<codemode-host>"), "{msg}");

    let direct_unknown_read = run_one(
        &fixture,
        vec!["run_js"],
        r#"const label = "中文中文中文中文中文中文中文中文中文中文"; await tools.read({path: "a.txt"});"#,
    )
    .await;
    let msg = text(&direct_unknown_read);
    assert_eq!(direct_unknown_read.is_error, Some(true));
    assert!(
        msg.contains(
            r#"TypeError: not a function (if calling a Code Mode tool, use tools.call("read", args) instead)"#
        ),
        "{msg}"
    );
    assert!(msg.contains("(program.js:1:"), "{msg}");
    assert!(
        msg.contains(
            r#"  1 | const label = "中文中文中文中文中文中文中文中文中文中文"; await tools.read({path: "a.txt"});"#
        ),
        "{msg}"
    );

    let direct_bracket = run_one(
        &fixture,
        vec!["run_js"],
        r#"await tools["exec_stop"]({taskId: "t1"});"#,
    )
    .await;
    let msg = text(&direct_bracket);
    assert_eq!(direct_bracket.is_error, Some(true));
    assert!(
        msg.contains(
            r#"TypeError: not a function (if calling a Code Mode tool, use tools.call("exec_stop", args) instead)"#
        ),
        "{msg}"
    );

    let shadowed_tools = run_one(
        &fixture,
        vec!["run_js", "echo"],
        "const tools = { exec: 5 }; tools.exec();",
    )
    .await;
    let msg = text(&shadowed_tools);
    assert_eq!(shadowed_tools.is_error, Some(true));
    assert!(
        msg.contains(
            r#"TypeError: not a function (if calling a Code Mode tool, use tools.call("exec", args) instead)"#
        ),
        "{msg}"
    );
    assert!(!msg.contains("tools.exec() is not a function"), "{msg}");
    assert!(msg.contains("(program.js:1:"), "{msg}");
    assert!(
        msg.contains("  1 | const tools = { exec: 5 }; tools.exec();"),
        "{msg}"
    );
    assert!(!msg.contains("<codemode-host>"), "{msg}");

    let direct_variable_arg = run_one(
        &fixture,
        vec!["run_js"],
        "const script = \"hello\";\nawait tools.write({ path: \"/tmp/a.txt\", content: script });",
    )
    .await;
    let msg = text(&direct_variable_arg);
    assert_eq!(direct_variable_arg.is_error, Some(true));
    assert!(
        msg.contains(
            r#"TypeError: not a function (if calling a Code Mode tool, use tools.call("write", args) instead)"#
        ),
        "{msg}"
    );
    assert!(msg.contains("(program.js:2:"), "{msg}");
    assert!(
        msg.contains(r#"  2 | await tools.write({ path: "/tmp/a.txt", content: script });"#),
        "{msg}"
    );

    let direct_multiline_variable_arg = run_one(
        &fixture,
        vec!["run_js"],
        "const script = \"hello\";\nawait tools.write({\n  path: \"/tmp/a.txt\",\n  content: script.trim(),\n});",
    )
    .await;
    let msg = text(&direct_multiline_variable_arg);
    assert_eq!(direct_multiline_variable_arg.is_error, Some(true));
    assert!(
        msg.contains(
            r#"TypeError: not a function (if calling a Code Mode tool, use tools.call("write", args) instead)"#
        ),
        "{msg}"
    );

    let direct_bracket_variable_arg = run_one(
        &fixture,
        vec!["run_js"],
        "const script = \"hello\";\n    tools[\"write\"]({ path: \"/tmp/a.txt\", content: script });",
    )
    .await;
    let msg = text(&direct_bracket_variable_arg);
    assert_eq!(direct_bracket_variable_arg.is_error, Some(true));
    assert!(
        msg.contains(
            r#"TypeError: not a function (if calling a Code Mode tool, use tools.call("write", args) instead)"#
        ),
        "{msg}"
    );

    let after_regex_quote = run_one(
        &fixture,
        vec!["run_js"],
        "const quote = /\"/g;\nawait tools.read({path: 'a.txt'});",
    )
    .await;
    let msg = text(&after_regex_quote);
    assert_eq!(after_regex_quote.is_error, Some(true));
    assert!(
        msg.contains(
            r#"TypeError: not a function (if calling a Code Mode tool, use tools.call("read", args) instead)"#
        ),
        "{msg}"
    );
    assert!(msg.contains("(program.js:2:13)"), "{msg}");

    let after_replace_and_division = run_one(
        &fixture,
        vec!["run_js"],
        "const n = (\"abcd\".length + 2) / \"x/y\".length;\nconst cleaned = \"a\\\"b\".replace(/\"/g, '');\nif (/[\"')/]/gi.test(cleaned)) /'/g.test(String(n));\nawait tools.write({path: 'a.txt', content: cleaned.replace(/'/g, '')});",
    )
    .await;
    let msg = text(&after_replace_and_division);
    assert_eq!(after_replace_and_division.is_error, Some(true));
    assert!(
        msg.contains(
            r#"TypeError: not a function (if calling a Code Mode tool, use tools.call("write", args) instead)"#
        ),
        "{msg}"
    );

    let after_unicode_ident_division = run_one(
        &fixture,
        vec!["run_js"],
        "const 件数 = 24, path = 'a/b';\nconst rate = 件数 / path.split(\"/\").length;\nawait tools.write({path:'out.txt', content:String(rate)});",
    )
    .await;
    let msg = text(&after_unicode_ident_division);
    assert_eq!(after_unicode_ident_division.is_error, Some(true));
    assert!(
        msg.contains(
            r#"TypeError: not a function (if calling a Code Mode tool, use tools.call("write", args) instead)"#
        ),
        "{msg}"
    );
    assert!(msg.contains("(program.js:3:"), "{msg}");

    let unrelated_call = run_one(
        &fixture,
        vec!["run_js"],
        r#"const bad = null; bad(); tools.exec_stop({taskId: "t1"});"#,
    )
    .await;
    let msg = text(&unrelated_call);
    assert_eq!(unrelated_call.is_error, Some(true));
    assert!(msg.contains("TypeError: not a function"), "{msg}");
    assert!(!msg.contains("tools.call("), "{msg}");

    let unrelated_call_after_lazy_tools = run_one(
        &fixture,
        vec!["run_js"],
        r#"const lazy = () => tools.exec_stop({taskId: "t1"}); const s = "tools.write({})"; const bad = null; bad();"#,
    )
    .await;
    let msg = text(&unrelated_call_after_lazy_tools);
    assert_eq!(unrelated_call_after_lazy_tools.is_error, Some(true));
    assert!(msg.contains("TypeError: not a function"), "{msg}");
    assert!(!msg.contains("tools.call("), "{msg}");

    let previous_line_without_col = run_one(
        &fixture,
        vec!["run_js"],
        "const err = new TypeError(\"not a function\"); err.stack = \"    at program.js:1\\n\"; throw err;\ntools.write({});",
    )
    .await;
    let msg = text(&previous_line_without_col);
    assert_eq!(previous_line_without_col.is_error, Some(true));
    assert!(msg.contains("TypeError: not a function"), "{msg}");
    assert!(!msg.contains("tools.call("), "{msg}");

    let private_field_tools = run_one(
        &fixture,
        vec!["run_js"],
        "class Box { #tools = { write: 1 }; run() { return this.#tools.write({}); } }\nreturn new Box().run();",
    )
    .await;
    let msg = text(&private_field_tools);
    assert_eq!(private_field_tools.is_error, Some(true));
    assert!(msg.contains("TypeError: not a function"), "{msg}");
    assert!(!msg.contains("tools.call("), "{msg}");

    let mut dense_real_prefix =
        String::from("await tools.call(\"echo\", { text: \"done\" });\nif (false) {\n");
    for _ in 0..4096 {
        dense_real_prefix.push_str("  tools.write({});\n");
    }
    dense_real_prefix.push_str("}\n");

    let mut dense_late_unrelated = dense_real_prefix.clone();
    dense_late_unrelated.push_str("const bad = null;\nbad();");
    let dense_unrelated_res =
        run_one(&fixture, vec!["run_js", "echo"], &dense_late_unrelated).await;
    let msg = text(&dense_unrelated_res);
    assert_eq!(dense_unrelated_res.is_error, Some(true));
    assert!(msg.contains("TypeError: not a function"), "{msg}");
    assert!(!msg.contains("tools.call("), "{msg}");
    assert!(msg.contains("(program.js:4101:"), "{msg}");
    assert!(
        msg.contains("Some child calls may have completed; check their effects before retrying."),
        "{msg}"
    );

    let mut dense_late_direct = dense_real_prefix;
    dense_late_direct.push_str("const target = \"out.txt\";\nawait tools.read({ path: target });");
    let dense_direct_res = run_one(&fixture, vec!["run_js", "echo"], &dense_late_direct).await;
    let msg = text(&dense_direct_res);
    assert_eq!(dense_direct_res.is_error, Some(true));
    assert!(
        msg.contains(
            r#"TypeError: not a function (if calling a Code Mode tool, use tools.call("read", args) instead)"#
        ),
        "{msg}"
    );
    assert!(msg.contains("(program.js:4101:"), "{msg}");

    let return_tools = run_one(&fixture, vec!["run_js", "echo"], "return tools;").await;
    assert_eq!(return_tools.is_error, None, "{}", text(&return_tools));
    assert_eq!(text(&return_tools), "{}");

    let semantics = run_one(
        &fixture,
        vec!["run_js", "echo"],
        r#"
        return {
          echoType: typeof tools.echo,
          echoUndefined: tools.echo === undefined,
          echoInTools: "echo" in tools,
          thenType: typeof tools.then,
          toStringResult: tools.toString(),
          valueOfSelf: tools.valueOf() === tools,
          constructorIsObject: tools.constructor === Object,
          hasOwnCall: tools.hasOwnProperty("call"),
          hasOwnEcho: tools.hasOwnProperty("echo"),
          symbolTag: typeof tools[Symbol.toStringTag],
          customSymbol: typeof tools[Symbol("custom")],
          keys: Object.keys(tools),
          echoContent: (await tools.call("echo", {text: "ok"})).content,
        };
        "#,
    )
    .await;
    assert_eq!(semantics.is_error, None, "{}", text(&semantics));
    let value: serde_json::Value = serde_json::from_str(text(&semantics)).unwrap();
    assert_eq!(value["echoType"], "undefined");
    assert_eq!(value["echoUndefined"], true);
    assert_eq!(value["echoInTools"], false);
    assert_eq!(value["thenType"], "undefined");
    assert_eq!(value["toStringResult"], "[object Object]");
    assert_eq!(value["valueOfSelf"], true);
    assert_eq!(value["constructorIsObject"], true);
    assert_eq!(value["hasOwnCall"], true);
    assert_eq!(value["hasOwnEcho"], false);
    assert_eq!(value["symbolTag"], "undefined");
    assert_eq!(value["customSymbol"], "undefined");
    assert_eq!(value["keys"], json!(["list", "search", "schema", "call"]));
    assert_eq!(value["echoContent"], "ok");

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn code_mode_config_validation_rejects_zero_and_inconsistent_limits() {
    assert_eq!(CodeModeConfig::default().validate(), Ok(()));

    let single_result_above_output = CodeModeConfig {
        max_output_bytes: 64,
        max_single_result_bytes: 1024,
        ..Default::default()
    };
    assert_eq!(single_result_above_output.validate(), Ok(()));

    type Mutator = fn(&mut CodeModeConfig);
    let zero_cases: [(&str, Mutator); 12] = [
        ("max_code_bytes", |c| c.max_code_bytes = 0),
        ("max_runtime_ms", |c| c.max_runtime_ms = 0),
        ("max_calls", |c| c.max_calls = 0),
        ("max_parallel_calls", |c| c.max_parallel_calls = 0),
        ("max_memory_bytes", |c| c.max_memory_bytes = 0),
        ("max_total_memory_bytes", |c| c.max_total_memory_bytes = 0),
        ("max_programs", |c| c.max_programs = 0),
        ("max_programs_per_session", |c| {
            c.max_programs_per_session = 0
        }),
        ("max_output_bytes", |c| c.max_output_bytes = 0),
        ("max_single_result_bytes", |c| c.max_single_result_bytes = 0),
        ("max_discovery_page_tools", |c| {
            c.max_discovery_page_tools = 0
        }),
        ("max_discovery_page_bytes", |c| {
            c.max_discovery_page_bytes = 0
        }),
    ];
    for (field, mutate) in zero_cases {
        let mut config = CodeModeConfig::default();
        mutate(&mut config);
        assert_eq!(
            config.validate(),
            Err(CodeModeConfigError::ZeroLimit { field }),
            "zero {field} must fail validation"
        );
    }

    let per_session_exceeds = CodeModeConfig {
        max_programs: 2,
        max_programs_per_session: 3,
        ..Default::default()
    };
    assert_eq!(
        per_session_exceeds.validate(),
        Err(CodeModeConfigError::ProgramsPerSessionExceedsMax {
            max_programs_per_session: 3,
            max_programs: 2,
        })
    );

    let per_program_memory_exceeds = CodeModeConfig {
        max_memory_bytes: 2 * 1024 * 1024,
        max_total_memory_bytes: 1024 * 1024,
        ..Default::default()
    };
    assert_eq!(
        per_program_memory_exceeds.validate(),
        Err(CodeModeConfigError::MemoryPerProgramExceedsTotal {
            max_memory_bytes: 2 * 1024 * 1024,
            max_total_memory_bytes: 1024 * 1024,
        })
    );

    let runtime_exceeds = CodeModeConfig {
        max_runtime_ms: MAX_RUNTIME_MS + 1,
        ..Default::default()
    };
    assert_eq!(
        runtime_exceeds.validate(),
        Err(CodeModeConfigError::LimitExceedsMax {
            field: "max_runtime_ms",
            value: MAX_RUNTIME_MS + 1,
            max: MAX_RUNTIME_MS,
        })
    );

    let parallel_exceeds = CodeModeConfig {
        max_parallel_calls: MAX_CONCURRENCY_PERMITS + 1,
        ..Default::default()
    };
    assert_eq!(
        parallel_exceeds.validate(),
        Err(CodeModeConfigError::LimitExceedsMax {
            field: "max_parallel_calls",
            value: (MAX_CONCURRENCY_PERMITS + 1) as u64,
            max: MAX_CONCURRENCY_PERMITS as u64,
        })
    );

    let programs_exceeds = CodeModeConfig {
        max_programs: MAX_CONCURRENCY_PERMITS + 1,
        ..Default::default()
    };
    assert_eq!(
        programs_exceeds.validate(),
        Err(CodeModeConfigError::LimitExceedsMax {
            field: "max_programs",
            value: (MAX_CONCURRENCY_PERMITS + 1) as u64,
            max: MAX_CONCURRENCY_PERMITS as u64,
        })
    );

    let per_session_permits_exceeds = CodeModeConfig {
        max_programs: MAX_CONCURRENCY_PERMITS,
        max_programs_per_session: MAX_CONCURRENCY_PERMITS + 1,
        ..Default::default()
    };
    assert_eq!(
        per_session_permits_exceeds.validate(),
        Err(CodeModeConfigError::LimitExceedsMax {
            field: "max_programs_per_session",
            value: (MAX_CONCURRENCY_PERMITS + 1) as u64,
            max: MAX_CONCURRENCY_PERMITS as u64,
        })
    );

    let max_boundary_valid = CodeModeConfig {
        max_runtime_ms: MAX_RUNTIME_MS,
        max_parallel_calls: MAX_CONCURRENCY_PERMITS,
        max_programs: MAX_CONCURRENCY_PERMITS,
        max_programs_per_session: MAX_CONCURRENCY_PERMITS,
        ..Default::default()
    };
    assert_eq!(max_boundary_valid.validate(), Ok(()));

    for invalid in [
        CodeModeConfig {
            max_memory_bytes: 0,
            ..Default::default()
        },
        per_session_exceeds,
        per_program_memory_exceeds,
        runtime_exceeds,
        parallel_exceeds,
        programs_exceeds,
        per_session_permits_exceeds,
    ] {
        let mut builder = AgentBuilder::new(AgentConfig::default());
        builder.timeline_store(dim_agent_runtime::TimelineStoreBinding::new(Arc::new(
            MemoryTimelineStore::default(),
        )));
        defaults::install(&mut builder);
        dim_codemode::install_required_with_config(&mut builder, invalid.clone());
        let error = MinimalHost::start(&builder)
            .await
            .err()
            .expect("invalid CodeModeConfig must fail assembly");
        assert!(
            error
                .to_string()
                .contains(&invalid.validate().unwrap_err().to_string()),
            "assembly error must surface CodeModeConfigError: {error}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn background_exec_and_wait_complete_in_codemode_without_manual_polling() {
    let temp = tempfile::tempdir().unwrap();
    let work = temp.path().canonicalize().unwrap();
    let env: Vec<_> = std::env::vars_os()
        .filter(|(name, _)| name != "HOME")
        .chain(std::iter::once(("HOME".into(), work.as_os_str().into())))
        .collect();
    let shell = dim_agent_capabilities::host_platform::resolve_shell(Ok(None), &env).await;
    let mut facts = dim_agent_capabilities::host_platform::HostFacts::from_process(shell)
        .unwrap()
        .with_home(&work);
    facts.env = env;
    facts.execution = Some(Arc::new(
        dim_agent_capabilities::host_platform::execution_settings::ExecutionSettings::fixed(
            dim_agent_capabilities::host_platform::execution_settings::Switches::default(),
        ),
    ));

    let model = Arc::new(Script::default());
    let mut builder = AgentBuilder::new(AgentConfig::default());
    builder
        .timeline_store(dim_agent_runtime::TimelineStoreBinding::new(Arc::new(
            MemoryTimelineStore::default(),
        )))
        .session_value(Arc::new(HistoryRenderer::default()))
        .process_value(Arc::new(ModelHost(model.clone())))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(None)))
        .session_value(Arc::new(CompactionStrategyHost(None)))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
    defaults::install(&mut builder);
    workspace_tools::install(
        &mut builder,
        WorkspaceToolsConfig {
            boundary: None,
            output_root: work.join("command-output"),
        },
    );
    dim_agent_capabilities::agent_loop::wait::install(&mut builder);
    dim_codemode::install_required_with_config(&mut builder, CodeModeConfig::default());
    let host = MinimalHost::start_with(&builder, |root, _| {
        root.provide_as::<HostPlatform>(Arc::new(testing::platform_with(facts)))?;
        Ok(())
    })
    .await
    .unwrap();

    let session = host
        .create_session(
            SessionConfig {
                cwd: work.to_string_lossy().into_owned(),
                tools: None,
                interactive: false,
                tool_mode: ToolMode::Codemode,
                permission_policy: PermissionPolicy {
                    preset: PermissionPreset::FullAccess,
                    ..Default::default()
                },
                ..SessionConfig::default()
            },
            Default::default(),
        )
        .await
        .unwrap();

    let initial_blocks =
        core_tools_state_blocks(&branch_events(&session, "main", ..).await.unwrap());
    assert_eq!(initial_blocks.len(), 1);
    assert!(
        initial_blocks[0]
            .0
            .contains("- tools.call(\"wait\", {taskId?: string, timeoutMs?: integer})")
    );
    assert!(
        initial_blocks[0]
            .0
            .contains("- tools.call(\"exec_stop\", {taskId: string})")
    );

    let code = r#"
        const builtins = tools.list({ type: "builtin" }).tools.map(t => t.name);
        const started = await tools.call("exec", {
            command: "sleep 0.15 && printf '0.42\\n' > beta_est.csv",
            title: "Run background sampling",
            runInBackground: true
        });
        const taskId = started.content.match(/^Task ID: (.+)$/m)?.[1];
        const waited = await tools.call("wait", { taskId, timeoutMs: 10000 });
        const csv = (await tools.call("read", { path: "beta_est.csv" })).content;
        return {
            builtins,
            startedContent: started.content,
            startedHasStructured: started.structuredContent !== undefined,
            taskId,
            waitedContent: waited.content,
            waitedHasStructured: waited.structuredContent !== undefined,
            csv,
        };
    "#;
    model.push(&[(
        "run_js",
        "bg-flow",
        json!({
            "title": "Run and await job",
            "code": code,
        }),
    )]);
    model.push(&[]);
    session
        .submit("run sampling".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();

    let events = branch_events(&session, "main", ..).await.unwrap();
    let outer = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ToolResult(data) => data
                .results
                .iter()
                .find(|entry| entry.call_id == "bg-flow")
                .map(|entry| &entry.result),
            _ => None,
        })
        .expect("outer run_js result must be recorded");
    assert_eq!(outer.is_error, None, "{}", text(outer));
    let payload: serde_json::Value = serde_json::from_str(text(outer)).unwrap();
    let builtins = payload["builtins"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item.as_str())
        .collect::<Vec<_>>();
    assert!(builtins.contains(&"wait"), "{builtins:?}");
    assert!(builtins.contains(&"exec_stop"), "{builtins:?}");
    let started_content = payload["startedContent"].as_str().unwrap();
    assert!(
        started_content.contains(
            "Await completion with wait({\"taskId\":\"<Task ID>\"}) or stop with exec_stop({\"taskId\":\"<Task ID>\"}); this is not a Collaboration agentId."
        ),
        "{started_content}"
    );
    assert_eq!(payload["startedHasStructured"], false);
    assert_eq!(payload["waitedHasStructured"], false);
    let task_id = payload["taskId"].as_str().unwrap();
    assert_eq!(
        payload["waitedContent"],
        format!("wait ended: notification ({task_id})")
    );
    assert_eq!(payload["csv"], "1\t0.42");

    session.close().await.unwrap();
    host.close().await.unwrap();
}
