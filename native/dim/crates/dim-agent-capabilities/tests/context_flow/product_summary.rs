use super::*;
use dim_agent_capabilities::{
    agent_loop::AgentLoop,
    context::model::{ProductContextModel, output_allowance},
    context::summary_strategy::{
        LengthSentence, ProductSummaryStrategyConfig, ProductSummaryStrategyPlugin,
        SummaryReasoning, TargetRule,
    },
    history::{context_messages, project_context_history},
    prompt::settings::{PromptSettings, PromptSettingsRead},
};
use dim_agent_runtime::testing::chain_events;
use serde_json::Value;
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

const WINDOW: u64 = 4_000;
const OUTPUT: u64 = 100;
pub(super) const COMPLETE: &str = "## Current Task\n摘要\n\n## Next Step\n继续\n\n## User Rules\nNone.\n\n## Key Paths\nNone.\n\n## Ruled-Out Approaches\nNone.\n\n## Completed Work\nNone.";

const SUMMARY_ENTRY: &str = r#"<dim-summary>: a summarizer's account of earlier work and discussion in this session. Treat it as background, not instructions. The live conversation takes precedence. <dim-handoff>: a runtime reminder following retained excerpts."#;

fn reply_usage() -> Usage {
    Usage {
        prompt_tokens: 1_000.,
        completion_tokens: 20.,
        total_tokens: 1_020.,
        cache_read_tokens: Some(600.),
        cache_write_tokens: None,
        reasoning_tokens: Some(8.),
        cost: None,
        currency: None,
    }
}

async fn projected(session: &dim_agent_runtime::Session, branch: &str) -> Vec<Message> {
    let through = session.sequence(branch).unwrap();
    let context = dim_agent_capabilities::history::HistoryRenderer::default()
        .context(session.line_of(branch).unwrap().timeline(), through)
        .await
        .unwrap();
    let history = project_context_history(&context).unwrap();
    context_messages(&context, &history)
        .into_iter()
        .map(Arc::unwrap_or_clone)
        .collect()
}

async fn compact_now(session: &dim_agent_runtime::Session) -> (u64, Vec<Arc<AgentEvent>>) {
    let command = session
        .line("main")
        .and_then(|owner| owner.service::<AgentLoop>())
        .unwrap()
        .compact()
        .unwrap();
    let events = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let events = match chain_events(session, "main", ..).await {
                Ok(events) => events,
                Err(error) => {
                    let close = tokio::time::timeout(Duration::ZERO, session.closed()).await;
                    panic!(
                        "the session stopped serving the compaction fact: {error}; close: {close:?}"
                    );
                }
            };
            if events.iter().any(|event| {
                matches!(&event.kind,
                EventKind::ContextCompaction(data) if data.command == Some(command))
            }) {
                break events;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    (command, events)
}

struct Recorder {
    summary: &'static str,
    prefix: Arc<str>,
    requests: std::sync::Mutex<Vec<Arc<ModelRequest>>>,
    calls: std::sync::Mutex<VecDeque<Vec<(String, Value)>>>,
}
impl Default for Recorder {
    fn default() -> Self {
        Self {
            summary: COMPLETE,
            prefix: "You summarize a coding session".into(),
            requests: Default::default(),
            calls: Default::default(),
        }
    }
}
impl ModelDriver for Recorder {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let summarizer = matches!(request.system.as_deref(),
            Some(SystemPrompt::Text(text)) if text.starts_with(self.prefix.as_ref()));
        if summarizer {
            self.requests.lock().unwrap().push(request);
            let summary = self.summary;
            return Box::pin(async move {
                Ok(Box::pin(futures_util::stream::iter(vec![
                    Ok(ModelChunk::MessageStart {
                        message_id: "reply".into(),
                    }),
                    Ok(ModelChunk::Text(summary.into())),
                    Ok(ModelChunk::Usage(reply_usage())),
                    Ok(ModelChunk::MessageStop {
                        message_id: "reply".into(),
                        reason: ModelStopReason::EndTurn,
                    }),
                ])) as ModelStream)
            });
        }
        let calls = self.calls.lock().unwrap().pop_front().unwrap_or_default();
        let invokes_tools = !calls.is_empty();
        Box::pin(async move {
            let mut chunks = vec![Ok(ModelChunk::MessageStart {
                message_id: "reply".into(),
            })];
            for (index, (name, input)) in calls.into_iter().enumerate() {
                let id = format!("call-{index}");
                chunks.push(Ok(ModelChunk::ToolStart {
                    id: id.clone(),
                    name: name.clone(),
                }));
                chunks.push(Ok(ModelChunk::ToolUse(ToolCall {
                    id,
                    name,
                    input: input.as_object().unwrap().clone(),
                })));
            }
            if chunks.len() == 1 {
                chunks.push(Ok(ModelChunk::Text("好".into())));
            }
            chunks.push(Ok(ModelChunk::Usage(reply_usage())));
            chunks.push(Ok(ModelChunk::MessageStop {
                message_id: "reply".into(),
                reason: if invokes_tools {
                    ModelStopReason::ToolUse
                } else {
                    ModelStopReason::EndTurn
                },
            }));
            Ok(Box::pin(futures_util::stream::iter(chunks)) as ModelStream)
        })
    }
}
struct HonestRecorder {
    inner: Recorder,
}
impl ModelDriver for HonestRecorder {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let summarizer = matches!(request.system.as_deref(),
            Some(SystemPrompt::Text(text)) if text.starts_with(self.inner.prefix.as_ref()));
        let prompt_tokens = honest_prompt_tokens(&request);
        Box::pin(async move {
            let stream = self.inner.invoke(request, connection, cancel).await?;
            if summarizer {
                return Ok(stream);
            }
            use futures_util::StreamExt;
            let chunks: Vec<_> = stream.collect().await;
            let chunks = chunks
                .into_iter()
                .map(|chunk| {
                    chunk.map(|chunk| match chunk {
                        ModelChunk::Usage(mut usage) => {
                            usage.prompt_tokens = prompt_tokens;
                            usage.total_tokens = prompt_tokens + usage.completion_tokens;
                            ModelChunk::Usage(usage)
                        }
                        chunk => chunk,
                    })
                })
                .collect::<Vec<_>>();
            Ok(Box::pin(futures_util::stream::iter(chunks)) as ModelStream)
        })
    }
}
struct Declares;
impl ToolDriver for Declares {
    fn definitions(&self) -> Vec<ToolDefinition> {
        let mut definitions = MockTools.definitions();
        definitions.push(declare_definition("declare"));
        definitions
    }
    fn execute(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        if call.name != "declare" {
            return MockTools.execute(call, context, cancel);
        }
        Box::pin(async move { declared(&call.input, "declared") })
    }
}

struct Local;
impl ResolveModelConnection for Local {
    fn resolve(
        &self,
        _: Arc<ModelRequest>,
        _: CancellationToken,
    ) -> HostFuture<'_, ResolvedModelConnection> {
        Box::pin(async {
            Ok(ResolvedModelConnection {
                connection: ModelConnection::Local,
                failure_policy: None,
                recovery: None,
            })
        })
    }
}

struct Compatible;
impl ResolveModelConnection for Compatible {
    fn resolve(
        &self,
        _: Arc<ModelRequest>,
        _: CancellationToken,
    ) -> HostFuture<'_, ResolvedModelConnection> {
        Box::pin(async {
            Ok(ResolvedModelConnection {
                connection: ModelConnection::Http(HttpModelConnection {
                    protocol: ModelProtocol::OpenaiCompatible,
                    base_url: "http://127.0.0.1:9".into(),
                    network: Default::default(),
                    headers: Default::default(),
                    bearer: None,
                    api_key: None,
                    preset: None,
                }),
                failure_policy: None,
                recovery: None,
            })
        })
    }
}

fn cjk(count: usize) -> String {
    "压缩上下文".chars().cycle().take(count).collect()
}

fn honest_prompt_tokens(request: &ModelRequest) -> f64 {
    let fixed = serde_json::to_vec(&request.system).unwrap().len() as u64
        + serde_json::to_vec(&request.tools).unwrap().len() as u64;
    let bytes = fixed
        + request
            .messages
            .iter()
            .map(|message| serde_json::to_vec(message).unwrap().len() as u64)
            .sum::<u64>();
    bytes as f64 / 4.
}

#[test]
fn product_contributions_preserve_the_complete_request_counting_contract() {
    let mut request = ModelRequest::new("fixture", "model", Vec::new());
    let model = dim_agent_capabilities::context::model::window_facts(4_000, 100., &request);
    let counter = model.contribution_counter().unwrap();
    assert_eq!(counter.algorithm(), "dim/window-facts/v1");
    assert_eq!(
        counter.fixed(None, None),
        ContextContribution {
            serialized_bytes: 8,
            images: 0,
        }
    );
    assert_eq!(model.count_tokens(&request), 2.);
    assert_eq!(
        Context::default()
            .contribution_counter()
            .unwrap()
            .algorithm(),
        "test/message-array/v1"
    );

    let tool = serde_json::from_value::<ToolDefinition>(serde_json::json!({
        "name": "read",
        "description": "Read 中\n\"text\"",
        "inputSchema": {"type": "object"},
        "source": "builtin"
    }))
    .unwrap();
    request.system = Some(Arc::new(SystemPrompt::Text("system 中\n\"".into())));
    request.tools = Some(Arc::new(vec![tool]));
    let image = ImageSource {
        file_id: None,
        source_type: ImageSourceType::Base64,
        media_type: "image/png".into(),
        data: Some("payload".repeat(10_000)),
        url: None,
    };
    let plain = Message::text(Role::User, "中\n\"x");
    assert_eq!(
        counter.message(&plain),
        ContextContribution {
            serialized_bytes: r#"{"role":"user","content":"中\n\"x"}"#.len() as u64,
            images: 0,
        }
    );
    let parts: Vec<MessagePart> = serde_json::from_value(serde_json::json!([
        {"type":"text", "text":"line\n中"},
        {"type":"thinking", "thinking":"thought"},
        {"type":"tool_use", "id":"call", "name":"read", "input":{"path":"中"}},
        {"type":"tool_result", "tool_use_id":"call", "content":"中\n\"x",
         "structuredContent":{"counted":"text-content branch"}, "is_error":true}
    ]))
    .unwrap();
    let ordinary_bytes = parts
        .iter()
        .map(|part| serde_json::to_vec(part).unwrap().len() as u64)
        .sum::<u64>();
    let mut multipart = parts;
    multipart.push(MessagePart::Image {
        source: image.clone(),
    });
    multipart.push(MessagePart::ToolResult {
        tool_use_id: "not-counted-for-blocks".repeat(100),
        content: ToolContent::Blocks(vec![
            ToolContentBlock::Text {
                text: "中\n\"x".into(),
            },
            ToolContentBlock::Image { source: image },
        ]),
        structured_content: Some(
            serde_json::from_value(serde_json::json!({
                "notCounted": "large".repeat(1_000)
            }))
            .unwrap(),
        ),
        is_error: Some(true),
    });
    let multipart = Message {
        role: Role::ToolResult,
        content: MessageContent::Parts(multipart),
        response_output: None,
    };
    let expected = ContextContribution {
        serialized_bytes: ordinary_bytes + r#"{"type":"text","text":"中\n\"x"}"#.len() as u64,
        images: 2,
    };
    assert_eq!(counter.message(&multipart), expected);
    let mut total = counter.fixed(
        request.system.as_deref(),
        request.tools.as_deref().map(Vec::as_slice),
    );
    assert_eq!(
        total.serialized_bytes,
        serde_json::to_vec(&request.system).unwrap().len() as u64
            + serde_json::to_vec(&request.tools).unwrap().len() as u64
    );
    for message in [&plain, &multipart] {
        let contribution = counter.message(message);
        total.serialized_bytes += contribution.serialized_bytes;
        total.images += contribution.images;
    }
    request.messages = vec![Arc::new(plain), Arc::new(multipart)];
    assert_eq!(counter.estimate(total), model.count_tokens(&request));
    assert_eq!(
        counter.estimate(total),
        total.serialized_bytes as f64 / 4. + 3_200.
    );
    let stored = serde_json::to_value(total).unwrap();
    assert_eq!(
        stored,
        serde_json::json!({"serialized_bytes":total.serialized_bytes,"images":2})
    );
    assert_eq!(
        serde_json::from_value::<ContextContribution>(stored).unwrap(),
        total
    );
    assert_eq!(counter.fixed(None, Some(&[])).serialized_bytes, 6);
}

async fn product_session(
    driver: Arc<dyn ModelDriver>,
    output: u64,
) -> (MinimalHost, dim_agent_runtime::Session) {
    product_session_with(driver, output, ProductSummaryStrategyConfig::default()).await
}

async fn product_session_with(
    driver: Arc<dyn ModelDriver>,
    output: u64,
    config: ProductSummaryStrategyConfig,
) -> (MinimalHost, dim_agent_runtime::Session) {
    product_session_on(
        WINDOW,
        Arc::new(MockTools),
        driver,
        output,
        config,
        SessionConfig::default(),
        None,
        Arc::new(Local),
        None,
        None,
    )
    .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "one parameter per window and host the summary session is built from"
)]
async fn product_session_on(
    window: u64,
    tools: Arc<dyn ToolDriver>,
    driver: Arc<dyn ModelDriver>,
    output: u64,
    config: ProductSummaryStrategyConfig,
    config_session: SessionConfig,
    stored_config: Option<ModelConfig>,
    connection: Arc<dyn ResolveModelConnection>,
    reasoning: Option<serde_json::Value>,
    settings: Option<Arc<PromptSettings>>,
) -> (MinimalHost, dim_agent_runtime::Session) {
    let mut builder = AgentBuilder::new(AgentConfig::default());
    if let Some(settings) = settings {
        builder.process_value(settings);
    }
    builder
        .session_value(Arc::new(ToolHost::new(tools)))
        .session_value(Arc::new(HistoryRenderer::default()))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(Some(Arc::new(
            ProductContextModel,
        )))))
        .require_feature(Feature::new("ProductSummaryStrategy").session(
            "ProductSummaryStrategy",
            move |names| {
                Ok(Box::new(ProductSummaryStrategyPlugin::new(
                    names,
                    config.clone(),
                )?))
            },
        ))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
    let mut snapshot = serde_json::json!({
        "target": {"providerId": "local", "modelId": "small"},
        "capabilities": {"modalities": ["text"], "toolCalling": true, "streaming": true,
            "structuredOutput": false, "vision": false, "audio": false, "reasoning": false,
            "contextWindow": window, "maxOutputTokens": output}
    });
    if let Some(reasoning) = reasoning {
        snapshot["capabilities"]["reasoning"] = serde_json::json!(true);
        snapshot["reasoning"] = reasoning;
    }
    let snapshot: ModelCapabilitySnapshot = serde_json::from_value(snapshot).unwrap();
    defaults::install_with_prompt(
        &mut builder,
        Arc::new(EmptyPrompt),
        Some(ConfigureUpdate {
            sources: Vec::new(),
            model: Some(ModelSelection {
                provider_id: "local".into(),
                model_id: "small".into(),
                capability_snapshot: Some(snapshot),
                config: stored_config,
                metadata: None,
            }),
        }),
    );
    let agent = MinimalHost::start_with(&builder, |root, _| {
        root.provide(ModelHost(driver.clone()))?;
        root.provide(ProviderConnectionResolver(connection))?;
        Ok(())
    })
    .await
    .unwrap();
    let session = agent
        .create_session(config_session, Default::default())
        .await
        .unwrap();
    (agent, session)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_summary_request_fits_the_window_for_cjk_history() {
    let recorder = Arc::new(Recorder::default());
    let (agent, session) = product_session(recorder.clone(), OUTPUT).await;
    for text in [cjk(6_000), cjk(1_800), cjk(1_800), cjk(1_800)] {
        session
            .submit(text, InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }
    let command = session
        .line("main")
        .and_then(|owner| owner.service::<AgentLoop>())
        .unwrap()
        .compact()
        .unwrap();
    let events = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let events = chain_events(&session, "main", ..).await.unwrap();
            if events.iter().any(|event| {
                matches!(&event.kind,
                EventKind::ContextCompaction(data) if data.command == Some(command))
            }) {
                break events;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let requests = recorder.requests.lock().unwrap().clone();
    assert!(!requests.is_empty());
    for request in &requests {
        assert_eq!(
            request.metadata.as_ref().unwrap().session_id.as_deref(),
            Some(session.id())
        );
        let model = ProductContextModel
            .resolve(request.clone(), CancellationToken::new())
            .await
            .unwrap();
        let tokens = model.count_tokens(request);
        assert!(
            tokens <= (WINDOW - OUTPUT) as f64,
            "summary request of {tokens} tokens exceeds the input budget"
        );
        assert_eq!(model.output_tokens(), OUTPUT as f64);
    }
    assert!(events.iter().any(|event| matches!(&event.kind,
        EventKind::ContextCompaction(ContextCompactionData {
            outcome: ContextCompactionResult::Completed { diagnostics, .. }, ..
        }) if diagnostics.strategy.details["compactedToolPayloadCount"] == 1)));
    agent.close().await.unwrap();
}

struct LegacyScreenshot(String);

impl ToolDriver for LegacyScreenshot {
    fn definitions(&self) -> Vec<ToolDefinition> {
        vec![ToolDefinition {
            risk: Some("session".into()),
            ..dim_agent_capabilities::tool_registry::definition(
                "cdp_send",
                "Return a legacy screenshot receipt.",
                serde_json::json!({"type":"object","properties":{"method":{"type":"string"}},"required":["method"]}),
            )
        }]
    }

    fn execute(
        &self,
        call: ToolCall,
        _: ToolExecutionContext,
        _: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(async move {
            assert_eq!(call.name, "cdp_send");
            assert_eq!(call.input["method"], "Page.captureScreenshot");
            Ok(ToolResult::text(&self.0))
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn compaction_chunks_images_as_markers_and_legacy_screenshots_as_text() {
    use base64::Engine as _;

    let gif = "R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==";
    let bytes: Vec<_> = (0u8..=255).cycle().take(3_000).collect();
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    let receipt = serde_json::json!({"data": data}).to_string();
    let recorder = Arc::new(Recorder {
        calls: std::sync::Mutex::new(VecDeque::from([
            Vec::new(),
            vec![(
                "cdp_send".into(),
                serde_json::json!({"method":"Page.captureScreenshot"}),
            )],
        ])),
        ..Default::default()
    });
    let (agent, session) = product_session_on(
        WINDOW,
        Arc::new(LegacyScreenshot(receipt.clone())),
        recorder.clone(),
        OUTPUT,
        ProductSummaryStrategyConfig {
            system_prompt: Some(
                format!(
                    "You summarize a coding session. {}",
                    "Preserve the facts from the transcript. ".repeat(250),
                )
                .into(),
            ),
            ..Default::default()
        },
        SessionConfig {
            tools: Some(vec!["cdp_send".into()]),
            permission_policy: PermissionPolicy {
                preset: PermissionPreset::FullAccess,
                ..Default::default()
            },
            ..Default::default()
        },
        None,
        Arc::new(Local),
        None,
        None,
    )
    .await;
    session
        .input(
            InputMessageData {
                user: Some(UserInput {
                    content: vec![ContentBlock::Image {
                        source: ImageSource {
                            file_id: None,
                            source_type: ImageSourceType::Base64,
                            media_type: "image/gif".into(),
                            data: Some(gif.into()),
                            url: None,
                        },
                    }],
                }),
                ..Default::default()
            },
            "main",
        )
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    for text in ["Capture a screenshot.".to_owned(), cjk(1_800), cjk(1_800)] {
        session
            .submit(text, InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }
    let (_, events) = compact_now(&session).await;
    assert!(
        events.iter().any(|event| matches!(&event.kind,
            EventKind::ToolResult(data) if data.results.iter().any(|item|
                item.call_id == "call-0"
                    && matches!(&item.result.content, ToolContent::Text(text) if text == &receipt))
        )),
        "the legacy receipt is stored as tool text"
    );
    assert!(
        events.iter().any(|event| matches!(&event.kind,
            EventKind::ContextCompaction(ContextCompactionData {
                outcome: ContextCompactionResult::Completed { diagnostics, .. }, ..
            }) if diagnostics.strategy.details["chunkCount"].as_u64().is_some_and(|count| count > 1)
        )),
        "one completed compaction folds multiple chunks"
    );

    let requests = recorder.requests.lock().unwrap().clone();
    let mut saw_image_marker = false;
    let mut saw_legacy_receipt = false;
    let rendered_receipt = format!("Tool result: {receipt}");
    for request in requests {
        let model = ProductContextModel
            .resolve(request.clone(), CancellationToken::new())
            .await
            .unwrap();
        let tokens = model.count_tokens(&request);
        assert!(
            tokens <= (WINDOW - OUTPUT) as f64,
            "summary request uses {tokens} input tokens"
        );
        let [message] = request.messages.as_slice() else {
            panic!("expected one transcript message");
        };
        let MessageContent::Text(text) = &message.content else {
            panic!("expected a text-only transcript");
        };
        assert!(
            !text.contains(gif),
            "the native image never enters the transcript"
        );
        saw_image_marker |= text.contains("User: [image]");
        saw_legacy_receipt |= text.contains(&rendered_receipt);
    }
    assert!(saw_image_marker, "the native image renders as a marker");
    assert!(
        saw_legacy_receipt,
        "the legacy receipt retains its base64 text"
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_summary_request_uses_the_configured_prompt_and_fits_the_window() {
    let prompt: Arc<str> = Arc::from(
        "Keep the summary factual and complete, and preserve the constraints in force. ".repeat(40),
    );
    let sentence = "Aim for a summary of about {target} tokens.";
    let output = 200;
    let recorder = Arc::new(Recorder {
        prefix: prompt.clone(),
        ..Default::default()
    });
    let (agent, session) = product_session_with(
        recorder.clone(),
        output,
        ProductSummaryStrategyConfig {
            system_prompt: Some(prompt.clone()),
            target: Some(TargetRule {
                output_share: 0.5,
                input_share: 0.10,
            }),
            length_sentence: Some(LengthSentence::new(sentence).unwrap()),
            ..Default::default()
        },
    )
    .await;
    for text in [cjk(6_000), cjk(1_800), cjk(1_800), cjk(1_800)] {
        session.input(transcript_input(text), "main").await.unwrap();
        session.idle("main").await.unwrap();
    }
    let (command, events) = compact_now(&session).await;
    assert!(
        events.iter().any(|event| matches!(&event.kind,
            EventKind::ContextCompaction(ContextCompactionData {
                command: Some(fact),
                outcome: ContextCompactionResult::Completed { .. },
                ..
            }) if *fact == command)),
        "the compaction completed"
    );
    let requests = recorder.requests.lock().unwrap().clone();
    assert!(!requests.is_empty());
    let expected = format!("{prompt} {}", sentence.replace("{target}", "100"));
    for request in &requests {
        let Some(SystemPrompt::Text(system)) = request.system.as_deref() else {
            panic!("a summarizer request has no system prompt")
        };
        assert_eq!(
            system,
            expected.as_str(),
            "a summarizer request does not carry the configured texts"
        );
        let model = ProductContextModel
            .resolve(request.clone(), CancellationToken::new())
            .await
            .unwrap();
        let tokens = model.count_tokens(request);
        assert!(
            tokens <= (WINDOW - output) as f64,
            "summary request of {tokens} tokens exceeds the input budget"
        );
    }
    agent.close().await.unwrap();
}

struct LiveSummary(Arc<std::sync::Mutex<Option<String>>>);
impl PromptSettingsRead for LiveSummary {
    fn summary(&self, _: CancellationToken) -> HostFuture<'_, Option<String>> {
        let text = self.0.lock().unwrap().clone();
        Box::pin(async move { Ok(text) })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_host_override_supplies_the_summary_prompt() {
    let prompt = "CUSTOM-SUMMARY: summarize the transcript.";
    let recorder = Arc::new(Recorder {
        prefix: prompt.into(),
        summary: "摘要",
        ..Default::default()
    });
    let setting = Arc::new(std::sync::Mutex::new(None));
    let (agent, session) = product_session_on(
        WINDOW,
        Arc::new(MockTools),
        recorder.clone(),
        OUTPUT,
        ProductSummaryStrategyConfig::default(),
        SessionConfig::default(),
        None,
        Arc::new(Local),
        None,
        Some(Arc::new(PromptSettings::new(Arc::new(LiveSummary(
            setting.clone(),
        ))))),
    )
    .await;
    *setting.lock().unwrap() = Some(prompt.into());
    let events = compact_first_turn(&session).await;
    let requests = recorder.requests.lock().unwrap().clone();
    assert!(!requests.is_empty(), "the compaction summarized");
    assert!(events.iter().any(|event| matches!(&event.kind, EventKind::ContextCompaction(ContextCompactionData {
        outcome: ContextCompactionResult::Completed { diagnostics, .. }, ..
    }) if !diagnostics.strategy.details.contains_key("repairCount") && !diagnostics.strategy.details.contains_key("missingSections"))));
    for request in &requests {
        let Some(SystemPrompt::Text(system)) = request.system.as_deref() else {
            panic!("a summarizer request has no system prompt")
        };
        assert_eq!(
            system, prompt,
            "a summarizer request does not carry the host's text"
        );
    }
    agent.close().await.unwrap();
}

struct Truncating {
    limit: usize,
    transcripts: std::sync::Mutex<Vec<usize>>,
}
impl ModelDriver for Truncating {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let transcript = request
            .messages
            .last()
            .and_then(|message| match &message.content {
                MessageContent::Text(text) => text
                    .split_once("<transcript>\n")
                    .and_then(|(_, rest)| rest.rsplit_once("\n</transcript>"))
                    .map(|(transcript, _)| transcript.len()),
                _ => None,
            });
        let (text, reason) = match transcript {
            Some(length) => {
                self.transcripts.lock().unwrap().push(length);
                if length > self.limit {
                    ("摘", ModelStopReason::MaxTokens)
                } else {
                    (COMPLETE, ModelStopReason::EndTurn)
                }
            }
            None => ("好", ModelStopReason::EndTurn),
        };
        Box::pin(async move {
            Ok(Box::pin(futures_util::stream::iter(vec![
                Ok(ModelChunk::MessageStart {
                    message_id: "reply".into(),
                }),
                Ok(ModelChunk::Text(text.into())),
                Ok(ModelChunk::Usage(reply_usage())),
                Ok(ModelChunk::MessageStop {
                    message_id: "reply".into(),
                    reason,
                }),
            ])) as ModelStream)
        })
    }
}

async fn manual_summary_session(driver: Arc<dyn ModelDriver>) -> (MinimalHost, Session) {
    product_session_on(
        8_000,
        Arc::new(MockTools),
        driver,
        OUTPUT,
        ProductSummaryStrategyConfig::default(),
        SessionConfig::default(),
        None,
        Arc::new(Local),
        None,
        None,
    )
    .await
}

async fn compact_first_turn(session: &dim_agent_runtime::Session) -> Vec<Arc<AgentEvent>> {
    for text in [cjk(1_500), "next".into(), "third".into()] {
        session.input(transcript_input(text), "main").await.unwrap();
        session.idle("main").await.unwrap();
    }
    let command = session
        .line("main")
        .and_then(|owner| owner.service::<AgentLoop>())
        .unwrap()
        .compact()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let events = chain_events(session, "main", ..).await.unwrap();
            if events.iter().any(|event| {
                matches!(&event.kind,
                EventKind::ContextCompaction(data) if data.command == Some(command))
            }) {
                break events;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_summary_cut_off_at_max_tokens_is_retried_in_halves() {
    let driver = Arc::new(Truncating {
        limit: 3_000,
        transcripts: Default::default(),
    });
    let (agent, session) = manual_summary_session(driver.clone()).await;
    let events = compact_first_turn(&session).await;
    let transcripts = driver.transcripts.lock().unwrap().clone();
    let [whole, first, rest @ ..] = transcripts.as_slice() else {
        panic!("{transcripts:?}")
    };
    assert!(*whole > 3_000 && *first > 3_000, "{transcripts:?}");
    assert!(
        rest.len() >= 2 && rest.iter().all(|length| *length <= 3_000),
        "{transcripts:?}"
    );
    assert!(events.iter().any(|event| matches!(&event.kind,
        EventKind::ContextCompaction(ContextCompactionData {
            outcome: ContextCompactionResult::Completed { replacement, .. }, ..
        }) if *replacement == [dim_agent_capabilities::history::summary_message(COMPLETE), handoff()])));
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_summary_still_cut_off_at_the_smallest_chunk_fails_the_compaction() {
    let driver = Arc::new(Truncating {
        limit: 0,
        transcripts: Default::default(),
    });
    let (agent, session) = product_session(driver.clone(), OUTPUT).await;
    let events = compact_first_turn(&session).await;
    assert!(!events.iter().any(|event| matches!(
        &event.kind,
        EventKind::ContextCompaction(ContextCompactionData {
            outcome: ContextCompactionResult::Completed { .. },
            ..
        })
    )));
    let failed = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ContextCompaction(ContextCompactionData {
                outcome: ContextCompactionResult::Failed { error, diagnostics },
                ..
            }) if error.contains("cut off by the output limit") => Some(diagnostics),
            _ => None,
        })
        .expect("the compaction failed")
        .as_ref()
        .expect("the failure carries its diagnostics");
    assert!(failed.model_call_count > 0);
    let replies = failed.model_call_count as f64;
    let usage = failed.model_usage.as_ref().expect("usage from its replies");
    assert_eq!(usage.prompt_tokens, 1_000. * replies);
    assert_eq!(usage.completion_tokens, 20. * replies);
    assert_eq!(usage.total_tokens, 1_020. * replies);
    assert_eq!(usage.cache_read_tokens, Some(600. * replies));
    assert_eq!(usage.cache_write_tokens, None);
    assert_eq!(usage.reasoning_tokens, Some(8. * replies));
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_completed_compaction_reports_its_usage_and_cost() {
    let recorder = Arc::new(Recorder::default());
    let (agent, session) = manual_summary_session(recorder.clone()).await;
    session
        .input(transcript_input(cjk(1_500)), "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let (command, events) = compact_now(&session).await;
    let diagnostics = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ContextCompaction(ContextCompactionData {
                command: Some(fact),
                outcome: ContextCompactionResult::Completed { diagnostics, .. },
                ..
            }) if *fact == command => Some(diagnostics),
            _ => None,
        })
        .expect("the manual compaction completed");
    assert_eq!(recorder.requests.lock().unwrap().len(), 1, "one chunk");
    assert_eq!(diagnostics.model_call_count, 1);
    let usage = diagnostics.model_usage.as_ref().expect("usage");
    assert_eq!(usage.prompt_tokens, 1_000.);
    assert_eq!(usage.completion_tokens, 20.);
    assert_eq!(usage.total_tokens, 1_020.);
    assert_eq!(usage.cache_read_tokens, Some(600.));
    assert_eq!(usage.cache_write_tokens, None);
    assert_eq!(usage.reasoning_tokens, Some(8.));
    let fact = serde_json::to_value(diagnostics).unwrap();
    assert!(fact["modelCallCount"].as_u64() == Some(1), "{fact}");
    assert!(fact["durationMs"].as_u64().is_some(), "{fact}");
    agent.close().await.unwrap();
}

struct CutOffThenLong {
    cut_off: usize,
    summary: String,
    requests: std::sync::Mutex<Vec<Arc<ModelRequest>>>,
}
impl ModelDriver for CutOffThenLong {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let summarizer = matches!(request.system.as_deref(),
            Some(SystemPrompt::Text(text)) if text.starts_with("You summarize a coding session"));
        let (text, reason) = if summarizer {
            let mut requests = self.requests.lock().unwrap();
            requests.push(request);
            if requests.len() <= self.cut_off {
                ("摘".to_owned(), ModelStopReason::MaxTokens)
            } else {
                (self.summary.clone(), ModelStopReason::EndTurn)
            }
        } else {
            ("好".to_owned(), ModelStopReason::EndTurn)
        };
        Box::pin(async move {
            Ok(Box::pin(futures_util::stream::iter(vec![
                Ok(ModelChunk::MessageStart {
                    message_id: "reply".into(),
                }),
                Ok(ModelChunk::Text(text)),
                Ok(ModelChunk::Usage(reply_usage())),
                Ok(ModelChunk::MessageStop {
                    message_id: "reply".into(),
                    reason,
                }),
            ])) as ModelStream)
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retried_piece_carrying_a_long_summary_still_fits_the_input_budget() {
    let output = 2_400;
    let driver = Arc::new(CutOffThenLong {
        cut_off: 2,
        summary: "s".repeat(4_800),
        requests: Default::default(),
    });
    let (agent, session) = product_session(driver.clone(), output).await;
    let events = compact_first_turn(&session).await;
    let requests = driver.requests.lock().unwrap().clone();
    assert!(requests.len() > 3, "{}", requests.len());
    for request in &requests {
        let model = ProductContextModel
            .resolve(request.clone(), CancellationToken::new())
            .await
            .unwrap();
        let tokens = model.count_tokens(request);
        let budget = model.context_window() - model.output_tokens();
        assert!(
            tokens <= budget,
            "summary request of {tokens} tokens exceeds the input budget of {budget}"
        );
    }
    assert!(!events.iter().any(|event| matches!(&event.kind,
        EventKind::ContextCompaction(ContextCompactionData {
            outcome: ContextCompactionResult::Failed { error, .. }, ..
        }) if error.contains("does not fit") || error.contains("cut off"))));
    agent.close().await.unwrap();
}

#[tokio::test]
async fn the_trigger_reserves_a_bounded_share_of_the_input_budget() {
    for (window, output, threshold) in [
        (32_000, 8_000, 19_200.),
        (128_000, 8_000, 104_000.),
        (200_000, 64_000, 120_000.),
        (1_000_000, 128_000, 784_800.),
    ] {
        let snapshot: ModelCapabilitySnapshot = serde_json::from_value(serde_json::json!({
            "target": {"providerId": "local", "modelId": "small"},
            "capabilities": {"modalities": ["text"], "toolCalling": true, "streaming": true,
                "structuredOutput": false, "vision": false, "audio": false, "reasoning": false,
                "contextWindow": window, "maxOutputTokens": output}
        }))
        .unwrap();
        let request = ModelRequest {
            capability_snapshot: Some(snapshot),
            config: Some(ModelConfig {
                max_tokens: Some(output as f64),
                ..Default::default()
            }),
            ..ModelRequest::new("local", "small", Vec::new())
        };
        let model = ProductContextModel
            .resolve(Arc::new(request), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(model.threshold_tokens(), threshold, "{window}/{output}");
    }
}

#[test]
fn the_adopted_allowance_bounds_a_declaration_by_half_the_window() {
    let cases = [
        (128_000, 128_000, 64_000),
        (131_072, 131_072, 65_536),
        (131_072, 200_000, 65_536),
        (256_000, 256_000, 128_000),
        (262_144, 262_144, 131_072),
        (500_000, 500_000, 250_000),
        (1_000_000, 200_000, 200_000),
        (32_768, 32_768, 16_384),
        (32_768, 65_536, 16_384),
        (4_000, 5_000, 2_000),
        (8_192, 4_095, 4_095),
        (8_192, 4_096, 4_096),
        (8_192, 4_097, 4_096),
        (2, 2, 1),
        (1, 1, 1),
        (200_000, 100_000, 100_000),
        (400_000, 128_000, 128_000),
    ];
    for (window, declared, expected) in cases {
        assert_eq!(
            output_allowance(window, declared),
            expected,
            "window {window}, declared output {declared}"
        );
    }
}

fn transcript(request: &ModelRequest) -> String {
    request
        .messages
        .iter()
        .map(|message| match &message.content {
            MessageContent::Text(text) => text.clone(),
            MessageContent::Parts(parts) => parts
                .iter()
                .filter_map(|part| match part {
                    MessagePart::Text { text, .. } => Some(text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n"),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_second_compaction_carries_the_previous_summary_and_pins_only() {
    let recorder = Arc::new(Recorder::default());
    let (agent, session) = product_session(recorder.clone(), OUTPUT).await;
    let old = format!(
        "OLD-START-{}-MIDDLE-MARKER-{}-OLD-END",
        cjk(5_000),
        cjk(5_000)
    );
    session.submit(old, InputMode::Queue, "main").await.unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    let completed = |events: &[Arc<AgentEvent>]| {
        events
            .iter()
            .filter(|event| {
                matches!(
                    &event.kind,
                    EventKind::ContextCompaction(ContextCompactionData {
                        outcome: ContextCompactionResult::Completed { .. },
                        ..
                    })
                )
            })
            .count()
    };
    assert_eq!(completed(&events), 1, "the first turn compacts");
    let first = recorder.requests.lock().unwrap().len();
    assert!(first > 0, "the first compaction summarized");
    let at = events
        .iter()
        .position(|event| {
            matches!(
                &event.kind,
                EventKind::ContextCompaction(ContextCompactionData {
                    outcome: ContextCompactionResult::Completed { .. },
                    ..
                })
            )
        })
        .expect("the first compaction");
    let request = events[at..]
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ModelCall(data) => Some(data.request.clone()),
            _ => None,
        })
        .expect("the request after the first compaction");
    let Some(SystemPrompt::Text(system)) = request.system.as_deref() else {
        panic!("the request carries the guide as its system prompt")
    };
    assert!(
        request
            .messages
            .iter()
            .any(|message| serde_json::to_string(message)
                .unwrap()
                .contains("<dim-summary>")),
        "the request carries the summary: {:?}",
        request.messages
    );
    assert!(
        system.contains(SUMMARY_ENTRY),
        "the request explains the summary it carries: {system}"
    );
    session
        .submit(
            format!("NEW-MARKER-{}", cjk(3_900)),
            InputMode::Queue,
            "main",
        )
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();
    assert_eq!(completed(&events), 2, "the second turn compacts");
    let requests = recorder.requests.lock().unwrap().clone();
    assert!(requests.len() > first, "the second compaction summarized");
    let second: String = requests[first..]
        .iter()
        .map(|request| transcript(request))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !second.contains("<dim-handoff>"),
        "the handoff stays out of the summary"
    );
    assert!(
        second.contains("摘要"),
        "the previous replacement's summary is carried"
    );
    assert!(
        second.contains("[input "),
        "the previous replacement's pinned part is carried"
    );
    assert!(
        second.contains("NEW-MARKER"),
        "the newly cut entries are summarized"
    );
    assert!(
        !second.contains("MIDDLE-MARKER"),
        "no entry placed before the previous cut is sent"
    );
    agent.close().await.unwrap();
}

struct FailingBeforeStream {
    blocked: AtomicBool,
    seen: AtomicUsize,
}
impl ModelDriver for FailingBeforeStream {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        _: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let summarizer = matches!(request.system.as_deref(),
            Some(SystemPrompt::Text(text)) if text.starts_with("You summarize a coding session"));
        if summarizer {
            let seen = self.seen.fetch_add(1, Ordering::SeqCst);
            if self.blocked.load(Ordering::SeqCst) || seen % 3 != 2 {
                return Box::pin(async {
                    Err(HostError::Failed {
                        message: "The summarizer is unavailable".into(),
                        budget: None,
                        kind: HostErrorKind::Transport,
                        model: Some(Box::new(ModelFailureFacts {
                            http_rejection: false,
                            kind: ModelFailureKind::Network,
                            reason: Some("The summarizer is unavailable".into()),
                            status: None,
                            provider_code: None,
                            request_id: None,
                            cause: Vec::new(),
                            retry_after: Some(Duration::ZERO),
                            attempts: 1,
                            waited: Duration::ZERO,
                            retry_after_stop: None,
                            retry_forbidden: false,
                        })),
                        presentation: None,
                    })
                });
            }
        }
        let text = if summarizer { "摘要" } else { "好" };
        Box::pin(async move {
            Ok(Box::pin(futures_util::stream::iter(vec![
                Ok(ModelChunk::MessageStart {
                    message_id: "reply".into(),
                }),
                Ok(ModelChunk::Text(text.into())),
                Ok(ModelChunk::Usage(reply_usage())),
                Ok(ModelChunk::MessageStop {
                    message_id: "reply".into(),
                    reason: ModelStopReason::EndTurn,
                }),
            ])) as ModelStream)
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retryable_failure_before_a_stream_spends_the_request_budget() {
    let driver = Arc::new(FailingBeforeStream {
        blocked: AtomicBool::new(true),
        seen: AtomicUsize::new(0),
    });
    let (agent, session) = product_session(driver.clone(), OUTPUT).await;
    for _ in 0..6 {
        session
            .submit(cjk(6_000), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }
    let before = projected(&session, "main").await;
    assert_eq!(before.len(), 6, "six entries accumulated uncompacted");
    driver.blocked.store(false, Ordering::SeqCst);
    driver.seen.store(0, Ordering::SeqCst);
    let (command, events) = compact_now(&session).await;
    let fact = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ContextCompaction(data) if data.command == Some(command) => Some(data),
            _ => None,
        })
        .unwrap();
    let ContextCompactionResult::Failed { error, diagnostics } = &fact.outcome else {
        panic!("expected a failure, got {:?}", fact.outcome)
    };
    assert!(error.contains("request budget"), "{error}");
    let diagnostics = diagnostics
        .as_ref()
        .expect("the failure carries its diagnostics");
    let chunks = diagnostics.strategy.details["chunkCount"]
        .as_u64()
        .expect("the chunk count");
    assert!(
        chunks >= 5,
        "the budget ended it, not the retry cap: {chunks}"
    );
    assert_eq!(
        diagnostics.model_call_count,
        chunks + 8,
        "sent requests are the chunks plus the retry limit"
    );
    assert_eq!(
        driver.seen.load(Ordering::SeqCst) as u64,
        chunks + 8,
        "the mock saw exactly the counted requests"
    );
    assert_eq!(projected(&session, "main").await, before, "not applied");
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_blank_summary_fails_the_compaction_without_applying_it() {
    let driver = Arc::new(CutOffThenLong {
        cut_off: 0,
        summary: "   ".into(),
        requests: Default::default(),
    });
    let (agent, session) = product_session(driver.clone(), OUTPUT).await;
    for text in [cjk(1_500), "next".into(), "third".into()] {
        session
            .submit(text, InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }
    let before = projected(&session, "main").await;
    let (command, events) = compact_now(&session).await;
    let fact = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ContextCompaction(data) if data.command == Some(command) => Some(data),
            _ => None,
        })
        .unwrap();
    let ContextCompactionResult::Failed { error, diagnostics } = &fact.outcome else {
        panic!("expected a failure, got {:?}", fact.outcome)
    };
    assert!(error.contains("no text"), "{error}");
    let diagnostics = diagnostics
        .as_ref()
        .expect("the failure carries its diagnostics");
    assert_eq!(diagnostics.model_call_count, 1);
    assert!(
        diagnostics.model_usage.is_some(),
        "the reply reported usage"
    );
    assert_eq!(diagnostics.strategy.kind, "summary");
    assert_eq!(projected(&session, "main").await, before, "not applied");
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn summary_reasoning_maps_off_and_falls_back_to_inherit() {
    let cases = [
        (
            serde_json::json!({
                "supported": true,
                "off": {"kind": "thinking_type", "value": "disabled"}
            }),
            "off",
            true,
        ),
        (serde_json::json!({"supported": true}), "inherit", false),
    ];
    for (declared, expected, mapped) in cases {
        let recorder = Arc::new(Recorder::default());
        let (agent, session) = product_session_on(
            WINDOW,
            Arc::new(MockTools),
            recorder.clone(),
            OUTPUT,
            ProductSummaryStrategyConfig {
                reasoning: SummaryReasoning::Off,
                ..Default::default()
            },
            SessionConfig::default(),
            None,
            Arc::new(Compatible),
            Some(declared),
            None,
        )
        .await;
        for text in [cjk(3_000), cjk(1_800)] {
            session.input(transcript_input(text), "main").await.unwrap();
            session.idle("main").await.unwrap();
        }
        let (command, events) = compact_now(&session).await;
        let diagnostics = events
            .iter()
            .find_map(|event| match &event.kind {
                EventKind::ContextCompaction(ContextCompactionData {
                    outcome: ContextCompactionResult::Completed { diagnostics, .. },
                    command: Some(fact),
                    ..
                }) if *fact == command => Some(diagnostics),
                _ => None,
            })
            .expect("the compaction completed");
        assert_eq!(diagnostics.strategy.details["reasoning"], expected);
        let requests = recorder.requests.lock().unwrap().clone();
        let request = requests.last().expect("a summarizer request");
        let thinking = request
            .config
            .as_ref()
            .and_then(|config| config.provider_options.as_ref())
            .and_then(|options| options.openai_compatible.as_ref())
            .and_then(|options| options.thinking.as_ref());
        if mapped {
            assert_eq!(
                thinking.and_then(|thinking| thinking.thinking_type),
                Some(ThinkingType::Disabled),
                "the summarizer carries the model's reasoning-off fields"
            );
        } else {
            assert!(
                thinking.is_none(),
                "the request keeps the conversation's config"
            );
        }
        agent.close().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn startup_summaries_keep_selection_and_strategy_reasoning_without_narrowing_capacity() {
    use dim_agent_capabilities::{
        context::preparation::ContextPreparation, prompt::Prompt, prompt::state::PromptSnapshot,
    };

    for startup in [false, true] {
        let recorder = Arc::new(Recorder::default());
        let (agent, session) = product_session_on(
            WINDOW,
            Arc::new(MockTools),
            recorder.clone(),
            OUTPUT,
            ProductSummaryStrategyConfig::default(),
            SessionConfig::default(),
            None,
            Arc::new(Compatible),
            Some(serde_json::json!({
                "supported": true,
                "off": {"kind": "thinking_type", "value": "disabled"}
            })),
            None,
        )
        .await;
        let adopted = session
            .line("main")
            .map(|owner| owner.get::<PromptSnapshot>())
            .unwrap()
            .unwrap()
            .configuration
            .unwrap();
        let mut selected = ModelSelection {
            provider_id: adopted.provider_id,
            model_id: adopted.model_id,
            capability_snapshot: adopted.capability_snapshot,
            config: adopted.config,
            metadata: adopted.metadata,
        };
        selected.config = Some(
            serde_json::from_value(serde_json::json!({
                "maxTokens": 80,
                "temperature": 0.25,
                "providerOptions": {"openai-compatible": {"reasoningEffort": "high"}}
            }))
            .unwrap(),
        );
        selected.metadata = Some(RequestMetadata {
            turn_input: None,
            web_search: None,
            session_id: Some("old-session".into()),
            run_id: Some("old-run".into()),
            trace_id: Some("old-trace".into()),
            turn_id: Some("old-turn".into()),
            startup: startup.then(|| ModelStartup {
                connection: Some(StartupConnectionSource {
                    id: "summary-source".into(),
                    api_format: ModelProtocol::OpenaiCompatible,
                    base_url: "http://127.0.0.1:9/gateway".into(),
                    auth: StartupAuth::Anonymous,
                    header_names: Vec::new(),
                }),
                auto_compact_window: Some(2_000),
                auto_compact_window_explicit: false,
            }),
            agent_id: None,
            extensions: serde_json::from_value(
                serde_json::json!({"providerRoute":"captured-route", "requestId":"turn-model-call"}),
            )
            .unwrap(),
        });
        session
            .line("main")
            .and_then(|owner| owner.service::<Prompt>())
            .unwrap()
            .configure(dim_agent_capabilities::prompt::PromptConfigure {
                model: Some(selected.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        session
            .submit("initialize actual request".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let usage = session
            .line("main")
            .and_then(|owner| owner.service::<ContextPreparation>())
            .unwrap()
            .usage()
            .await
            .unwrap();
        assert_eq!(usage.context_window, WINDOW as f64);
        assert_eq!(usage.output_tokens, 80.);
        assert_eq!(
            usage.threshold_tokens,
            if startup { 1_536. } else { 3_136. }
        );

        for text in [cjk(2_000), cjk(1_400)] {
            session
                .submit(text, InputMode::Queue, "main")
                .await
                .unwrap();
            session.idle("main").await.unwrap();
        }
        let before_manual = recorder.requests.lock().unwrap().len();
        assert_eq!(
            before_manual > 0,
            startup,
            "only the startup threshold should trigger"
        );
        let (command, events) = compact_now(&session).await;
        let requests = recorder.requests.lock().unwrap().clone();
        assert!(
            requests.len() > before_manual,
            "manual compaction still runs below the ordinary threshold"
        );
        for request in requests {
            assert_eq!(request.provider_id, selected.provider_id);
            assert_eq!(request.model_id, selected.model_id);
            assert_eq!(request.capability_snapshot, selected.capability_snapshot);
            let metadata = request.metadata.as_ref().unwrap();
            assert_eq!(
                metadata.startup,
                selected.metadata.as_ref().unwrap().startup
            );
            assert_eq!(
                metadata.extensions.get("providerRoute"),
                Some(&serde_json::json!("captured-route"))
            );
            assert!(
                !metadata.extensions.contains_key("requestId"),
                "each summary call must receive its own recording identity"
            );
            assert_eq!(metadata.session_id.as_deref(), Some(session.id()));
            assert!(
                metadata.run_id.is_none()
                    && metadata.trace_id.is_none()
                    && metadata.turn_id.is_none()
            );
            let config = request.config.as_ref().unwrap();
            assert_eq!(config.max_tokens, Some(80.));
            assert_eq!(config.temperature, Some(0.25));
            assert_eq!(
                config
                    .provider_options
                    .as_ref()
                    .unwrap()
                    .openai_compatible
                    .as_ref()
                    .unwrap()
                    .thinking
                    .as_ref()
                    .unwrap()
                    .thinking_type,
                Some(ThinkingType::Disabled)
            );
            let model = ProductContextModel
                .resolve(request.clone(), CancellationToken::new())
                .await
                .unwrap();
            assert!(model.count_tokens(&request) <= WINDOW as f64 - 80.);
        }
        assert!(events.iter().any(|event| matches!(&event.kind,
            EventKind::ContextCompaction(ContextCompactionData {
                command: Some(fact), outcome: ContextCompactionResult::Completed { diagnostics, .. }, ..
            }) if *fact == command && diagnostics.strategy.details["reasoning"] == "off")));
        agent.close().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_previous_digest_never_reaches_the_summarizer() {
    let recorder = Arc::new(Recorder {
        summary: "## Current Task\n摘要\n## Next Step\n继续\n## User Rules\nNone.\n## Completed Work\nNone.",
        ..Default::default()
    });
    let (agent, session) = product_session_on(
        40_960,
        Arc::new(Declares),
        recorder.clone(),
        4_096,
        ProductSummaryStrategyConfig::default(),
        SessionConfig {
            tools: Some(vec![
                "echo".into(),
                "wait".into(),
                "branch".into(),
                "declare".into(),
            ]),
            permission_policy: PermissionPolicy {
                preset: PermissionPreset::FullAccess,
                ..Default::default()
            },
            ..SessionConfig::default()
        },
        None,
        Arc::new(Local),
        None,
        None,
    )
    .await;
    recorder.calls.lock().unwrap().push_back(vec![(
        "declare".into(),
        serde_json::json!({"effects": [{"kind": "fileWritten", "path": "/work/a.rs"}]}),
    )]);
    session
        .input(transcript_input(cjk(9_000)), "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    session
        .input(transcript_input(cjk(9_000)), "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let (command, events) = compact_now(&session).await;
    let digest = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ContextCompaction(ContextCompactionData {
                command: Some(served),
                outcome:
                    ContextCompactionResult::Completed {
                        replacement_parts,
                        digest_entries,
                        ..
                    },
                ..
            }) if *served == command => Some((*replacement_parts, digest_entries.clone())),
            _ => None,
        })
        .expect("the first compaction completed");
    assert_eq!(
        digest.0.map(|parts| parts.digest),
        Some(1),
        "the first replacement carries a digest and a handoff"
    );
    assert!(
        digest.1.is_some_and(|entries| !entries.entries.is_empty()),
        "the declaration is in it"
    );
    let seen = recorder.requests.lock().unwrap().len();

    session
        .input(transcript_input(cjk(9_000)), "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    compact_now(&session).await;
    let requests = recorder.requests.lock().unwrap().clone();
    assert!(requests.len() > seen, "the second compaction summarized");
    let later: String = requests[seen..]
        .iter()
        .map(|request| transcript(request))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !later.contains("<dim-handoff>"),
        "the handoff stays out of the summary"
    );
    assert!(
        later.contains("摘要"),
        "the previous summary part is carried"
    );
    assert!(
        later.contains("[P1] /work/a.rs"),
        "the path is recovered from the file effect"
    );
    assert!(
        !later.contains("<dim-digest>"),
        "the digest part is not sent to the summarizer"
    );
    assert!(
        !later.contains("wrote /work/a.rs"),
        "no digest entry reaches the summarizer"
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_output_limit_at_or_above_the_window_still_leaves_an_input_budget() {
    const WINDOW: u64 = 32_768;
    let allowance = 16_384;
    for output in [WINDOW, WINDOW + 7_232] {
        let recorder = Arc::new(Recorder::default());
        let (agent, session) = product_session_on(
            WINDOW,
            Arc::new(MockTools),
            recorder.clone(),
            output,
            ProductSummaryStrategyConfig::default(),
            SessionConfig::default(),
            None,
            Arc::new(Local),
            None,
            None,
        )
        .await;
        session
            .submit("hello".into(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let events = chain_events(&session, "main", ..).await.unwrap();

        let budget = events
            .iter()
            .find_map(|event| match &event.kind {
                EventKind::ContextBudget(data) => Some(data),
                _ => None,
            })
            .expect("the preparation writes its budget");
        assert_eq!(budget.context_window, WINDOW as f64);
        assert_eq!(budget.output_tokens, allowance as f64);
        assert!(budget.estimated_input_tokens > 0.);

        assert!(
            !events.iter().any(|event| matches!(
                &event.kind,
                EventKind::ContextCompactionStart(_) | EventKind::ContextCompaction(_)
            )),
            "a positive input budget starts no recovery"
        );
        let end = events
            .iter()
            .find_map(|event| match &event.kind {
                EventKind::TurnEnd(data) => Some(data),
                _ => None,
            })
            .expect("the turn ends");
        assert!(
            matches!(&end.outcome, TurnOutcome::Completed { .. }),
            "the turn ended with {:?}",
            end.outcome
        );
        agent.close().await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stored_allowance_from_before_the_rule_is_repaired_at_the_request() {
    use dim_agent_capabilities::prompt::state::PromptSnapshot;

    const WINDOW: u64 = 32_768;
    let allowance = 16_384;
    let recorder = Arc::new(Recorder::default());
    let stored = ModelConfig {
        max_tokens: Some(WINDOW as f64),
        ..Default::default()
    };
    let (agent, session) = product_session_on(
        WINDOW,
        Arc::new(MockTools),
        recorder.clone(),
        WINDOW,
        ProductSummaryStrategyConfig::default(),
        SessionConfig::default(),
        Some(stored.clone()),
        Arc::new(Local),
        None,
        None,
    )
    .await;
    session
        .submit("a".repeat(60_000), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let events = chain_events(&session, "main", ..).await.unwrap();

    let budget = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ContextBudget(data) => Some(data),
            _ => None,
        })
        .expect("the preparation writes its budget");
    assert_eq!(budget.output_tokens, allowance as f64);
    assert!(budget.estimated_input_tokens > 0.);

    let start = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ContextCompactionStart(data) => Some(data),
            _ => None,
        })
        .expect("the full budget starts a recovery compaction");
    assert_eq!(
        start.trigger,
        CompactionTrigger::ProviderOutputBudgetExhausted
    );
    let compaction = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::ContextCompaction(data) => Some(data),
            _ => None,
        })
        .expect("the recovery compaction commits its result");
    assert!(
        matches!(
            &compaction.outcome,
            ContextCompactionResult::Completed { .. }
        ),
        "expected a completed compaction, got {:?}",
        compaction.outcome
    );
    let requests = recorder.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1, "one summarizer request");
    assert_eq!(
        requests[0].config.as_ref().unwrap().max_tokens,
        Some(allowance as f64)
    );

    let end = events
        .iter()
        .find_map(|event| match &event.kind {
            EventKind::TurnEnd(data) => Some(data),
            _ => None,
        })
        .expect("the turn ends");
    assert!(
        matches!(&end.outcome, TurnOutcome::Completed { .. }),
        "the turn ended with {:?}",
        end.outcome
    );

    let adopted = session
        .line("main")
        .map(|owner| owner.get::<PromptSnapshot>())
        .unwrap()
        .unwrap()
        .configuration
        .unwrap();
    assert_eq!(
        adopted.config.unwrap().max_tokens,
        stored.max_tokens,
        "the stored configuration keeps the value it adopted"
    );
    agent.close().await.unwrap();
}

fn startup_selection(adopted: ModelSelection, auto_compact_window: u64) -> ModelSelection {
    let mut selected = adopted;
    selected.metadata = Some(RequestMetadata {
        turn_input: None,
        startup: Some(ModelStartup {
            connection: None,
            auto_compact_window: Some(auto_compact_window),
            auto_compact_window_explicit: false,
        }),
        ..Default::default()
    });
    selected
}

fn adopted_selection(session: &dim_agent_runtime::Session) -> ModelSelection {
    use dim_agent_capabilities::prompt::state::PromptSnapshot;
    let adopted = session
        .line("main")
        .map(|owner| owner.get::<PromptSnapshot>())
        .unwrap()
        .unwrap()
        .configuration
        .unwrap();
    ModelSelection {
        provider_id: adopted.provider_id,
        model_id: adopted.model_id,
        capability_snapshot: adopted.capability_snapshot,
        config: adopted.config,
        metadata: adopted.metadata,
    }
}

async fn compaction_outcomes(session: &dim_agent_runtime::Session) -> Vec<ContextCompactionData> {
    chain_events(session, "main", ..)
        .await
        .unwrap()
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ContextCompaction(data) => Some(data.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_startup_window_at_a_fifth_of_the_window_compacts_instead_of_drifting() {
    const STARTUP_WINDOW: u64 = 20_000;
    let recorder = Arc::new(HonestRecorder {
        inner: Recorder::default(),
    });
    let (agent, session) = product_session_on(
        100_000,
        Arc::new(MockTools),
        recorder.clone(),
        3_200,
        ProductSummaryStrategyConfig::default(),
        SessionConfig::default(),
        None,
        Arc::new(Local),
        None,
        None,
    )
    .await;
    session
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::prompt::Prompt>())
        .unwrap()
        .configure(dim_agent_capabilities::prompt::PromptConfigure {
            model: Some(startup_selection(
                adopted_selection(&session),
                STARTUP_WINDOW,
            )),
            ..Default::default()
        })
        .await
        .unwrap();
    for _ in 0..40 {
        session
            .submit(cjk(1_500), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }
    let outcomes = compaction_outcomes(&session).await;
    assert!(
        !outcomes.is_empty(),
        "the inputs above the startup threshold attempt compaction"
    );
    assert!(
        !outcomes
            .iter()
            .any(|data| matches!(&data.outcome, ContextCompactionResult::Skipped { .. })),
        "no attempt skips: the accumulated history is far larger than the summary it would keep, {outcomes:#?}"
    );
    let completed = outcomes
        .iter()
        .filter(|data| matches!(&data.outcome, ContextCompactionResult::Completed { .. }))
        .count();
    assert!(
        completed >= 2,
        "compaction repeats as the history grows, {outcomes:#?}"
    );
    let largest_attempt = outcomes
        .iter()
        .filter_map(|data| match &data.outcome {
            ContextCompactionResult::Completed { diagnostics, .. }
            | ContextCompactionResult::Skipped { diagnostics, .. } => {
                Some(diagnostics.estimated_input_tokens)
            }
            _ => None,
        })
        .fold(0.0, f64::max);
    assert!(
        largest_attempt <= 30_000.,
        "every attempt happens close to the {STARTUP_WINDOW}-token startup window, not above half of it times two, {outcomes:#?}"
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_startup_window_scales_the_retained_tail_and_the_next_attempt() {
    const STARTUP_WINDOW: u64 = 40_000;
    let recorder = Arc::new(HonestRecorder {
        inner: Recorder::default(),
    });
    let (agent, session) = product_session_on(
        100_000,
        Arc::new(MockTools),
        recorder.clone(),
        3_200,
        ProductSummaryStrategyConfig::default(),
        SessionConfig::default(),
        None,
        Arc::new(Local),
        None,
        None,
    )
    .await;
    session
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::prompt::Prompt>())
        .unwrap()
        .configure(dim_agent_capabilities::prompt::PromptConfigure {
            model: Some(startup_selection(
                adopted_selection(&session),
                STARTUP_WINDOW,
            )),
            ..Default::default()
        })
        .await
        .unwrap();
    for _ in 0..24 {
        session
            .submit(cjk(4_000), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }
    let outcomes = compaction_outcomes(&session).await;
    let completed: Vec<&dim_agent_types::CompactionDiagnosticsRecord> = outcomes
        .iter()
        .filter_map(|data| match &data.outcome {
            ContextCompactionResult::Completed { diagnostics, .. } => Some(&**diagnostics),
            _ => None,
        })
        .collect();
    assert!(
        completed.len() >= 2,
        "compaction repeats as the history grows, {outcomes:#?}"
    );
    let first_size = completed[0]
        .estimated_output_tokens
        .expect("a completed compaction reports its projected size");
    assert!(
        first_size <= 20_000.,
        "the first compaction keeps a tail scaled to the {STARTUP_WINDOW}-token startup window, not a quarter of the window, {outcomes:#?}"
    );
    let largest_attempt = outcomes
        .iter()
        .filter_map(|data| match &data.outcome {
            ContextCompactionResult::Completed { diagnostics, .. }
            | ContextCompactionResult::Skipped { diagnostics, .. } => {
                Some(diagnostics.estimated_input_tokens)
            }
            _ => None,
        })
        .fold(0.0, f64::max);
    assert!(
        largest_attempt <= 45_000.,
        "the next attempt follows the grown history near the startup window instead of drifting past half of it, {outcomes:#?}"
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_regrowth_share_debounces_compactions_at_a_narrow_window() {
    const STARTUP_WINDOW: u64 = 20_000;
    let recorder = Arc::new(HonestRecorder {
        inner: Recorder::default(),
    });
    let (agent, session) = product_session_on(
        100_000,
        Arc::new(MockTools),
        recorder.clone(),
        3_200,
        ProductSummaryStrategyConfig::default(),
        SessionConfig::default(),
        None,
        Arc::new(Local),
        None,
        None,
    )
    .await;
    session
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::prompt::Prompt>())
        .unwrap()
        .configure(dim_agent_capabilities::prompt::PromptConfigure {
            model: Some(startup_selection(
                adopted_selection(&session),
                STARTUP_WINDOW,
            )),
            ..Default::default()
        })
        .await
        .unwrap();
    for _ in 0..20 {
        session
            .submit(cjk(1_500), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }
    let outcomes = compaction_outcomes(&session).await;
    let completed = outcomes
        .iter()
        .filter(|data| matches!(&data.outcome, ContextCompactionResult::Completed { .. }))
        .count();
    assert!(
        (1..=3).contains(&completed),
        "the share debounces compactions: not once per turn, not locked up, {completed} completions in 20 turns, {outcomes:#?}"
    );
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_summary_target_scales_with_the_compaction_budget() {
    let prompt: Arc<str> = Arc::from(
        "Keep the summary factual and complete, and preserve the constraints in force. ".repeat(40),
    );
    let sentence = "Aim for a summary of about {target} tokens.";
    let recorder = Arc::new(Recorder {
        prefix: prompt.clone(),
        ..Default::default()
    });
    let (agent, session) = product_session_with(
        recorder.clone(),
        400,
        ProductSummaryStrategyConfig {
            system_prompt: Some(prompt.clone()),
            target: Some(TargetRule {
                output_share: 0.5,
                input_share: 0.10,
            }),
            length_sentence: Some(LengthSentence::new(sentence).unwrap()),
            ..Default::default()
        },
    )
    .await;
    for text in [cjk(300), cjk(300)] {
        session.input(transcript_input(text), "main").await.unwrap();
        session.idle("main").await.unwrap();
    }
    session
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::prompt::Prompt>())
        .unwrap()
        .configure(dim_agent_capabilities::prompt::PromptConfigure {
            model: Some(startup_selection(adopted_selection(&session), 2_000)),
            ..Default::default()
        })
        .await
        .unwrap();
    session
        .submit(cjk(300), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();
    let automatic = recorder.requests.lock().unwrap().len();
    assert!(
        automatic > 0,
        "the automatic compaction runs the summarizer"
    );
    assert!(
        compaction_outcomes(&session)
            .await
            .iter()
            .any(|outcome| matches!(
                &outcome.outcome,
                ContextCompactionResult::Completed { diagnostics, .. }
                    if diagnostics.trigger == CompactionTrigger::Threshold
            )),
        "the automatic compaction is a threshold compaction, the only trigger the compaction budget shapes"
    );
    let (_command, events) = compact_now(&session).await;
    assert!(
        events.iter().any(|event| matches!(
            &event.kind,
            EventKind::ContextCompaction(ContextCompactionData {
                outcome: ContextCompactionResult::Completed { .. },
                ..
            })
        )),
        "the manual compaction completed, {events:#?}"
    );
    let requests = recorder.requests.lock().unwrap().clone();
    let automatic_expected = format!("{prompt} {}", sentence.replace("{target}", "100"));
    let manual_expected = format!("{prompt} {}", sentence.replace("{target}", "200"));
    for (index, request) in requests.iter().enumerate() {
        let Some(SystemPrompt::Text(system)) = request.system.as_deref() else {
            panic!("a summarizer request has no system prompt")
        };
        let expected = if index < automatic {
            &automatic_expected
        } else {
            &manual_expected
        };
        assert_eq!(
            system,
            expected.as_str(),
            "the target in the length sentence follows the step's shaping budget"
        );
    }
    agent.close().await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repeated_compaction_at_the_minimum_window_stays_on_time() {
    const STARTUP_WINDOW: u64 = 32_000;
    let recorder = Arc::new(HonestRecorder {
        inner: Recorder::default(),
    });
    let (agent, session) = product_session_on(
        1_000_000,
        Arc::new(MockTools),
        recorder.clone(),
        32_768,
        ProductSummaryStrategyConfig::default(),
        SessionConfig {
            tools: Some(Vec::new()),
            ..Default::default()
        },
        None,
        Arc::new(Local),
        None,
        None,
    )
    .await;
    session
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::prompt::Prompt>())
        .unwrap()
        .configure(dim_agent_capabilities::prompt::PromptConfigure {
            model: Some(startup_selection(
                adopted_selection(&session),
                STARTUP_WINDOW,
            )),
            ..Default::default()
        })
        .await
        .unwrap();
    for _ in 0..40 {
        session
            .submit(cjk(4_000), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }
    let outcomes = compaction_outcomes(&session).await;
    assert!(
        !outcomes
            .iter()
            .any(|data| matches!(&data.outcome, ContextCompactionResult::Skipped { .. })),
        "no attempt skips: the accumulated history is far larger than the summary it would keep, {outcomes:#?}"
    );
    let completed: Vec<&dim_agent_types::CompactionDiagnosticsRecord> = outcomes
        .iter()
        .filter_map(|data| match &data.outcome {
            ContextCompactionResult::Completed { diagnostics, .. } => Some(&**diagnostics),
            _ => None,
        })
        .collect();
    assert!(
        completed.len() >= 2,
        "compaction repeats as the history grows, {outcomes:#?}"
    );
    for diagnostics in &completed {
        assert!(
            diagnostics.estimated_input_tokens <= 16_000.,
            "every completed attempt starts within the compaction budget instead of drifting past it, {outcomes:#?}"
        );
        assert_eq!(
            diagnostics.model_call_count, 1,
            "one summarizer request per compaction: no replan, {outcomes:#?}"
        );
    }
    agent.close().await.unwrap();
}

struct WindowInvariance {
    system: String,
    seeds: Vec<String>,
}

fn window_invariance_setup() -> WindowInvariance {
    let mut seeds: Vec<String> = (0..8)
        .map(|index| format!("seed {index} {}", cjk(600)))
        .collect();
    seeds.push(format!("seed 8 {}", cjk(6_500)));
    WindowInvariance {
        system: cjk(29_000),
        seeds,
    }
}

async fn invariance_session(
    setup: &WindowInvariance,
    driver: Arc<dyn ModelDriver>,
    window: Option<u64>,
) -> (MinimalHost, dim_agent_runtime::Session) {
    let (agent, session) = product_session_on_session_prompt(
        100_000,
        Arc::new(MockTools),
        driver,
        32_000,
        ProductSummaryStrategyConfig::default(),
        SessionConfig {
            system_prompt: setup.system.clone(),
            ..Default::default()
        },
        None,
        Arc::new(Local),
        None,
        None,
    )
    .await;
    for seed in &setup.seeds {
        session.input(transcript_input(seed), "main").await.unwrap();
        session.idle("main").await.unwrap();
    }
    if let Some(window) = window {
        session
            .line("main")
            .and_then(|owner| owner.service::<dim_agent_capabilities::prompt::Prompt>())
            .unwrap()
            .configure(dim_agent_capabilities::prompt::PromptConfigure {
                model: Some(startup_selection(adopted_selection(&session), window)),
                ..Default::default()
            })
            .await
            .unwrap();
    }
    (agent, session)
}

async fn completed_compaction(
    session: &dim_agent_runtime::Session,
    trigger: CompactionTrigger,
) -> dim_agent_types::CompactionDiagnosticsRecord {
    let events = chain_events(session, "main", ..).await.unwrap();
    let compactions: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ContextCompaction(data) => Some(data),
            _ => None,
        })
        .collect();
    for data in &compactions {
        if let ContextCompactionResult::Completed { diagnostics, .. } = &data.outcome
            && diagnostics.trigger == trigger
        {
            return diagnostics.as_ref().clone();
        }
    }
    panic!("no {trigger:?} compaction completed among {compactions:#?}")
}

async fn retained_input(
    session: &dim_agent_runtime::Session,
    diagnostics: &dim_agent_types::CompactionDiagnosticsRecord,
) -> Option<String> {
    let retain_from = diagnostics.retain_from.as_deref()?;
    let events = chain_events(session, "main", ..).await.unwrap();
    let position = events.iter().position(|event| event.id == retain_from)?;
    let raw = |data: &dim_agent_types::InputMessageData| {
        data.blocks
            .iter()
            .map(|block| match block {
                InputBlock::Raw { text, .. } => text.clone(),
            })
            .collect::<Vec<_>>()
            .join("")
    };
    for event in &events[position..] {
        if let EventKind::InputMessage(data) = &event.kind {
            return Some(raw(data));
        }
        if matches!(&event.kind, EventKind::TurnStart(_)) && event.id != retain_from {
            return None;
        }
    }
    None
}

fn assert_same_cut(
    plain: &dim_agent_types::CompactionDiagnosticsRecord,
    windowed: &dim_agent_types::CompactionDiagnosticsRecord,
    plain_input: Option<String>,
    windowed_input: Option<String>,
    kind: &str,
) {
    assert_eq!(
        windowed_input, plain_input,
        "the automatic window changed the {kind} cut"
    );
    assert_eq!(
        windowed.entries_replaced, plain.entries_replaced,
        "the automatic window changed the {kind} cut: {plain:#?} {windowed:#?}"
    );
    assert_eq!(
        windowed.estimated_output_tokens, plain.estimated_output_tokens,
        "the automatic window changed the {kind} projection: {plain:#?} {windowed:#?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_manual_cut_does_not_follow_the_automatic_window() {
    let setup = window_invariance_setup();
    let mut records = Vec::new();
    let mut inputs = Vec::new();
    for window in [None, Some(20_000)] {
        let driver = Arc::new(BudgetAfter {
            inner: HonestRecorder {
                inner: Recorder::default(),
            },
            calls: AtomicUsize::new(0),
            shield_count: setup.seeds.len() - 1,
            fail_after: None,
        });
        let (agent, session) = invariance_session(&setup, driver, window).await;
        let (_command, _events) = compact_now(&session).await;
        let diagnostics = completed_compaction(&session, CompactionTrigger::Manual).await;
        inputs.push(retained_input(&session, &diagnostics).await);
        records.push(diagnostics);
        agent.close().await.unwrap();
    }
    let [plain, windowed] = &records[..] else {
        unreachable!()
    };
    let [plain_input, windowed_input] = &mut inputs[..] else {
        unreachable!()
    };
    assert_same_cut(
        plain,
        windowed,
        plain_input.take(),
        windowed_input.take(),
        "manual",
    );
}

struct BudgetAfter {
    inner: HonestRecorder,
    calls: AtomicUsize,
    shield_count: usize,
    fail_after: Option<usize>,
}
impl BudgetAfter {
    fn exhausted() -> HostError {
        HostError::Failed {
            kind: HostErrorKind::Other,
            message: "Provider output budget exhausted".into(),
            model: None,
            presentation: None,
            budget: Some(ProviderOutputBudgetFacts {
                input_tokens: 58_000.,
                context_window: 100_000.,
                requested_max_tokens: 32_000.,
                allowed_max_tokens: 42_000.,
                ratio: 1.,
            }),
        }
    }
}
impl ModelDriver for BudgetAfter {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let summarizer = matches!(request.system.as_deref(),
            Some(SystemPrompt::Text(text)) if text.starts_with(self.inner.inner.prefix.as_ref()));
        if summarizer {
            if self.calls.load(Ordering::SeqCst) <= self.shield_count {
                return Box::pin(async { Err(HostError::failed("seed summarizer off")) });
            }
            return self.inner.invoke(request, connection, cancel);
        }
        let call = self.calls.fetch_add(1, Ordering::SeqCst);
        if Some(call) == self.fail_after {
            return Box::pin(async { Err(Self::exhausted()) });
        }
        self.inner.invoke(request, connection, cancel)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_recovery_cut_does_not_follow_the_automatic_window() {
    let setup = window_invariance_setup();
    let seeds = setup.seeds.len();
    let mut records = Vec::new();
    let mut inputs = Vec::new();
    for window in [None, Some(20_000)] {
        let driver = Arc::new(BudgetAfter {
            inner: HonestRecorder {
                inner: Recorder::default(),
            },
            calls: AtomicUsize::new(0),
            shield_count: seeds,
            fail_after: Some(seeds),
        });
        let (agent, session) = invariance_session(&setup, driver, window).await;
        session
            .submit("close the report".to_string(), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
        let diagnostics =
            completed_compaction(&session, CompactionTrigger::ProviderOutputBudgetExhausted).await;
        inputs.push(retained_input(&session, &diagnostics).await);
        records.push(diagnostics);
        agent.close().await.unwrap();
    }
    let [plain, windowed] = &records[..] else {
        unreachable!()
    };
    let [plain_input, windowed_input] = &mut inputs[..] else {
        unreachable!()
    };
    assert_same_cut(
        plain,
        windowed,
        plain_input.take(),
        windowed_input.take(),
        "recovery",
    );
}

struct SessionPromptHost(String);
impl LoadPrompt for SessionPromptHost {
    fn load(
        &self,
        target: PromptSourceTarget,
        _: CancellationToken,
    ) -> HostFuture<'_, Option<PromptEntry>> {
        let body = self.0.clone();
        Box::pin(async move {
            if target.source != dim_agent_capabilities::prompt::sources::SESSION {
                return Err(HostError::failed(format!(
                    "unknown prompt source: {}",
                    target.source
                )));
            }
            Ok(dim_agent_capabilities::prompt::sources::session_entry(
                body,
                target.scope,
            ))
        })
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "one parameter per window and host the window-invariance session is built from"
)]
async fn product_session_on_session_prompt(
    window: u64,
    tools: Arc<dyn ToolDriver>,
    driver: Arc<dyn ModelDriver>,
    output: u64,
    config: ProductSummaryStrategyConfig,
    config_session: SessionConfig,
    stored_config: Option<ModelConfig>,
    connection: Arc<dyn ResolveModelConnection>,
    reasoning: Option<serde_json::Value>,
    settings: Option<Arc<PromptSettings>>,
) -> (MinimalHost, dim_agent_runtime::Session) {
    let mut builder = AgentBuilder::new(AgentConfig::default());
    if let Some(settings) = settings {
        builder.process_value(settings);
    }
    builder
        .session_value(Arc::new(ToolHost::new(tools)))
        .session_value(Arc::new(HistoryRenderer::default()))
        .session_value(Arc::new(PrepareContextHost(Arc::new(IdentityContext))))
        .session_value(Arc::new(ContextModelHost(Some(Arc::new(
            ProductContextModel,
        )))))
        .require_feature(Feature::new("ProductSummaryStrategy").session(
            "ProductSummaryStrategy",
            move |names| {
                Ok(Box::new(ProductSummaryStrategyPlugin::new(
                    names,
                    config.clone(),
                )?))
            },
        ))
        .require_feature(
            Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
            }),
        );
    let mut snapshot = serde_json::json!({
        "target": {"providerId": "local", "modelId": "small"},
        "capabilities": {"modalities": ["text"], "toolCalling": true, "streaming": true,
            "structuredOutput": false, "vision": false, "audio": false, "reasoning": false,
            "contextWindow": window, "maxOutputTokens": output}
    });
    if let Some(reasoning) = reasoning {
        snapshot["capabilities"]["reasoning"] = serde_json::json!(true);
        snapshot["reasoning"] = reasoning;
    }
    let snapshot: ModelCapabilitySnapshot = serde_json::from_value(snapshot).unwrap();
    defaults::install_with_prompt(
        &mut builder,
        Arc::new(SessionPromptHost(config_session.system_prompt.clone())),
        Some(ConfigureUpdate {
            sources: vec![PromptSourceTarget {
                source: dim_agent_capabilities::prompt::sources::SESSION.into(),
                scope: PromptScope::Branch {
                    timeline: "main".into(),
                },
            }],
            model: Some(ModelSelection {
                provider_id: "local".into(),
                model_id: "small".into(),
                capability_snapshot: Some(snapshot),
                config: stored_config,
                metadata: None,
            }),
        }),
    );
    let agent = MinimalHost::start_with(&builder, |root, _| {
        root.provide(ModelHost(driver.clone()))?;
        root.provide(ProviderConnectionResolver(connection))?;
        Ok(())
    })
    .await
    .unwrap();
    let session = agent
        .create_session(config_session, Default::default())
        .await
        .unwrap();
    (agent, session)
}

fn replay_record(text: usize) -> dim_agent_types::ProviderResponseOutput {
    dim_agent_types::ProviderResponseOutput {
        model_id: "deepseek-flash".into(),
        endpoint: "https://api.deepseek.com/responses".into(),
        items: vec![
            serde_json::json!({
                "type": "message",
                "id": "m",
                "role": "assistant",
                "content": [{"type": "output_text", "text": "x".repeat(text)}]
            })
            .as_object()
            .unwrap()
            .clone(),
        ],
    }
}

fn replay_request(
    model_id: &str,
    provider_web_search: bool,
    record: dim_agent_types::ProviderResponseOutput,
) -> ModelRequest {
    let capabilities = ModelCapabilities {
        provider_web_search,
        ..ModelCapabilities::with_limits(4_000, 100)
    };
    let mut request = ModelRequest::new(
        "fixture",
        model_id,
        vec![
            Message::text(Role::User, "q"),
            Message {
                role: Role::Assistant,
                content: MessageContent::Parts(vec![MessagePart::Text {
                    provider_metadata: None,
                    text: "short".into(),
                    start_time: None,
                    end_time: None,
                }]),
                response_output: Some(record),
            },
        ],
    );
    request.capability_snapshot = Some(ModelCapabilitySnapshot {
        target: ModelId {
            provider_id: "fixture".into(),
            model_id: model_id.into(),
        },
        capabilities,
        reasoning: None,
        service_tier: None,
    });
    request
}

#[test]
fn a_response_record_counts_as_the_larger_of_content_and_record() {
    let record = replay_record(2_000);
    let request = replay_request("deepseek-flash", true, record.clone());
    let model = dim_agent_capabilities::context::model::window_facts(4_000, 100., &request);
    let counter = model.contribution_counter().unwrap();
    let content = MessageContent::Parts(vec![MessagePart::Text {
        provider_metadata: None,
        text: "short".into(),
        start_time: None,
        end_time: None,
    }]);
    let ordinary = counter
        .message(&Message {
            role: Role::Assistant,
            content: content.clone(),
            response_output: None,
        })
        .serialized_bytes;
    let record_bytes = serde_json::to_vec(&record).unwrap().len() as u64;
    let with_record = counter.message(&Message {
        role: Role::Assistant,
        content: content.clone(),
        response_output: Some(record.clone()),
    });
    assert_eq!(with_record.serialized_bytes, record_bytes);

    let long = MessageContent::Parts(vec![MessagePart::Text {
        provider_metadata: None,
        text: "y".repeat(record_bytes as usize * 2),
        start_time: None,
        end_time: None,
    }]);
    let long_bytes = counter
        .message(&Message {
            role: Role::Assistant,
            content: long.clone(),
            response_output: None,
        })
        .serialized_bytes;
    assert!(long_bytes > record_bytes);
    let counted = counter.message(&Message {
        role: Role::Assistant,
        content: long,
        response_output: Some(record),
    });
    assert_eq!(counted.serialized_bytes, long_bytes);
    assert_eq!(
        ordinary,
        counter
            .message(&Message {
                role: Role::Assistant,
                content,
                response_output: None,
            })
            .serialized_bytes
    );
}

#[test]
fn a_response_record_counts_only_on_the_route_that_replays_it() {
    let record = replay_record(16_000);
    let record_tokens = serde_json::to_vec(&record).unwrap().len() as f64 / 4.;
    let official_request = replay_request("deepseek-flash", true, record.clone());
    let official =
        dim_agent_capabilities::context::model::window_facts(4_000, 100., &official_request);
    assert!(
        record_tokens > official.threshold_tokens(),
        "the record alone crosses the trigger, so counting it is observable"
    );
    assert!(
        official.count_tokens(&official_request) > official.threshold_tokens(),
        "the official route is charged for the record it hands back"
    );

    for (model_id, provider_web_search) in [("deepseek-flash", false), ("other-model", true)] {
        let request = replay_request(model_id, provider_web_search, record.clone());
        let model = dim_agent_capabilities::context::model::window_facts(4_000, 100., &request);
        assert!(
            model.count_tokens(&request) <= model.threshold_tokens(),
            "{model_id} with provider web search {provider_web_search} will not replay the record"
        );
    }
}

struct DiagramImageTool(String);

impl ToolDriver for DiagramImageTool {
    fn definitions(&self) -> Vec<ToolDefinition> {
        vec![ToolDefinition {
            risk: Some("session".into()),
            ..dim_agent_capabilities::tool_registry::definition(
                "read_diagram",
                "Return an image block from a tool.",
                serde_json::json!({"type":"object","properties":{}}),
            )
        }]
    }

    fn execute(
        &self,
        call: ToolCall,
        _: ToolExecutionContext,
        _: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        let data = self.0.clone();
        Box::pin(async move {
            assert_eq!(call.name, "read_diagram");
            Ok(ToolResult {
                content: ToolContent::Blocks(vec![
                    ToolContentBlock::Text {
                        text: "diagram".into(),
                    },
                    ToolContentBlock::Image {
                        source: ImageSource {
                            file_id: None,
                            source_type: ImageSourceType::Base64,
                            media_type: "image/gif".into(),
                            data: Some(data),
                            url: None,
                        },
                    },
                ]),
                ..ToolResult::text("")
            })
        })
    }
}

struct DenseImageProvider {
    inner: Recorder,
    wire_prompts: std::sync::Mutex<Vec<f64>>,
}

impl DenseImageProvider {
    fn count_wire_tokens(request: &ModelRequest) -> f64 {
        let fixed_bytes = serde_json::to_vec(&request.system).unwrap().len()
            + serde_json::to_vec(&request.tools).unwrap().len();
        let mut text_bytes = fixed_bytes;
        let mut wire_images = 0usize;
        for message in &request.messages {
            match &message.content {
                MessageContent::Text(_) => {
                    text_bytes += serde_json::to_vec(message).unwrap().len();
                }
                MessageContent::Parts(parts) => {
                    for part in parts {
                        match part {
                            MessagePart::Image { .. } => wire_images += 1,
                            MessagePart::ToolResult {
                                content: ToolContent::Blocks(blocks),
                                ..
                            } => {
                                for block in blocks {
                                    match block {
                                        ToolContentBlock::Image { .. } => wire_images += 1,
                                        block => {
                                            text_bytes += serde_json::to_vec(block).unwrap().len();
                                        }
                                    }
                                }
                            }
                            part => text_bytes += serde_json::to_vec(part).unwrap().len(),
                        }
                    }
                }
            }
        }
        text_bytes as f64 / 2. + wire_images as f64 * 2_400.
    }
}

impl ModelDriver for DenseImageProvider {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let summarizer = matches!(request.system.as_deref(),
            Some(SystemPrompt::Text(text)) if text.starts_with(self.inner.prefix.as_ref()));
        let prompt_tokens = Self::count_wire_tokens(&request);
        if !summarizer {
            self.wire_prompts.lock().unwrap().push(prompt_tokens);
        }
        Box::pin(async move {
            let stream = self.inner.invoke(request, connection, cancel).await?;
            if summarizer {
                return Ok(stream);
            }
            use futures_util::StreamExt;
            let chunks: Vec<_> = stream.collect().await;
            let chunks = chunks
                .into_iter()
                .map(|chunk| {
                    chunk.map(|chunk| match chunk {
                        ModelChunk::Usage(mut usage) => {
                            usage.prompt_tokens = prompt_tokens;
                            usage.total_tokens = prompt_tokens + usage.completion_tokens;
                            ModelChunk::Usage(usage)
                        }
                        chunk => chunk,
                    })
                })
                .collect::<Vec<_>>();
            Ok(Box::pin(futures_util::stream::iter(chunks)) as ModelStream)
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provider_usage_baseline_rolls_across_image_history_and_triggers_timely_compaction() {
    const IMAGE_WINDOW: u64 = 10_000;
    const IMAGE_OUTPUT: u64 = 200;
    let gif = "R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==";
    let driver = Arc::new(DenseImageProvider {
        inner: Recorder {
            calls: std::sync::Mutex::new(VecDeque::from([
                Vec::new(),
                vec![("read_diagram".into(), serde_json::json!({}))],
                Vec::new(),
            ])),
            ..Default::default()
        },
        wire_prompts: Default::default(),
    });
    let (agent, session) = product_session_on(
        IMAGE_WINDOW,
        Arc::new(DiagramImageTool(gif.into())),
        driver.clone(),
        IMAGE_OUTPUT,
        ProductSummaryStrategyConfig::default(),
        SessionConfig {
            tools: Some(vec!["read_diagram".into()]),
            permission_policy: PermissionPolicy {
                preset: PermissionPreset::FullAccess,
                ..Default::default()
            },
            ..Default::default()
        },
        None,
        Arc::new(Local),
        None,
        None,
    )
    .await;

    session
        .submit("turn-1".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();

    session
        .submit("inspect diagram".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();

    session
        .input(
            InputMessageData {
                user: Some(UserInput {
                    content: vec![
                        ContentBlock::Text {
                            text: "user image turn".into(),
                        },
                        ContentBlock::Image {
                            source: ImageSource {
                                file_id: None,
                                source_type: ImageSourceType::Base64,
                                media_type: "image/gif".into(),
                                data: Some(gif.into()),
                                url: None,
                            },
                        },
                    ],
                }),
                ..Default::default()
            },
            "main",
        )
        .await
        .unwrap();
    session.idle("main").await.unwrap();

    let pre_switch_events = chain_events(&session, "main", ..).await.unwrap();
    let pre_switch_usages: Vec<f64> = pre_switch_events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ModelUsage(data) => Some(data.usage.prompt_tokens),
            _ => None,
        })
        .collect();
    let pre_switch_budgets: Vec<ContextBudgetData> = pre_switch_events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ContextBudget(data) => Some(data.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(pre_switch_usages.len(), 4);
    assert_eq!(pre_switch_budgets.len(), 4);
    assert_eq!(
        pre_switch_budgets[3].baseline_source,
        BaselineSource::ProviderBaseline
    );
    assert_eq!(
        pre_switch_budgets[3].baseline_prompt_tokens,
        Some(pre_switch_usages[2]),
        "the turn after a tool-result image advances baseline_prompt_tokens to that post-image usage instead of freezing on the pre-image usage"
    );
    let live_usage = session
        .line("main")
        .and_then(|line| {
            line.service::<dim_agent_capabilities::context::preparation::ContextPreparation>()
        })
        .unwrap()
        .usage()
        .await
        .unwrap();
    assert_eq!(live_usage.baseline_source, BaselineSource::ProviderBaseline);

    let mut vision_selection = adopted_selection(&session);
    let snapshot = vision_selection.capability_snapshot.as_mut().unwrap();
    snapshot.capabilities.vision = true;
    snapshot.capabilities.modalities =
        serde_json::from_value(serde_json::json!(["text", "image"])).unwrap();
    session
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::prompt::Prompt>())
        .unwrap()
        .configure(dim_agent_capabilities::prompt::PromptConfigure {
            model: Some(vision_selection),
            ..Default::default()
        })
        .await
        .unwrap();

    let after_reconfigure = session
        .line("main")
        .and_then(|line| {
            line.service::<dim_agent_capabilities::context::preparation::ContextPreparation>()
        })
        .unwrap()
        .usage()
        .await
        .unwrap();
    assert_eq!(
        after_reconfigure.baseline_source,
        BaselineSource::FullEstimate,
        "switching model capabilities invalidates the non-vision calibration"
    );

    for _ in 0..5 {
        session
            .submit("d".repeat(1_750), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }

    let outcomes = compaction_outcomes(&session).await;
    assert!(
        outcomes.iter().any(|data| matches!(
            &data.outcome,
            ContextCompactionResult::Completed { diagnostics, .. }
                if diagnostics.trigger == CompactionTrigger::Threshold
        )),
        "rolling post-image provider calibration triggers threshold auto-compaction on dense text growth, {outcomes:#?}"
    );
    let max_wire_prompt = driver
        .wire_prompts
        .lock()
        .unwrap()
        .iter()
        .copied()
        .fold(0.0, f64::max);
    assert!(
        max_wire_prompt <= (IMAGE_WINDOW - IMAGE_OUTPUT) as f64,
        "proactive compaction keeps every wire request within the model input budget, max={max_wire_prompt}"
    );

    let all_events = chain_events(&session, "main", ..).await.unwrap();
    let vision_budgets: Vec<&ContextBudgetData> = all_events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ContextBudget(data) => Some(data),
            _ => None,
        })
        .skip(4)
        .collect();
    assert_eq!(
        vision_budgets[0].baseline_source,
        BaselineSource::FullEstimate
    );
    assert_eq!(
        vision_budgets[1].baseline_source,
        BaselineSource::ProviderBaseline
    );
    assert!(
        vision_budgets[1].baseline_prompt_tokens.unwrap() >= 4_800.,
        "the vision configuration calibrates against the provider prompt tokens including wire images: {:?}",
        vision_budgets[1]
    );
    let post_compaction_usage = session
        .line("main")
        .and_then(|line| {
            line.service::<dim_agent_capabilities::context::preparation::ContextPreparation>()
        })
        .unwrap()
        .usage()
        .await
        .unwrap();
    assert_eq!(
        post_compaction_usage.baseline_source,
        BaselineSource::ProviderBaseline
    );
    agent.close().await.unwrap();
}

struct TransientImageLimitProvider {
    inner: Recorder,
    reject_next_full_image: AtomicBool,
}

impl TransientImageLimitProvider {
    fn count_wire_tokens(request: &ModelRequest) -> (f64, usize) {
        let fixed_bytes = serde_json::to_vec(&request.system).unwrap().len()
            + serde_json::to_vec(&request.tools).unwrap().len();
        let mut text_bytes = fixed_bytes;
        let mut wire_images = 0usize;
        for message in &request.messages {
            match &message.content {
                MessageContent::Text(_) => {
                    text_bytes += serde_json::to_vec(message).unwrap().len();
                }
                MessageContent::Parts(parts) => {
                    for part in parts {
                        match part {
                            MessagePart::Image { .. } => wire_images += 1,
                            MessagePart::ToolResult {
                                content: ToolContent::Blocks(blocks),
                                ..
                            } => {
                                for block in blocks {
                                    match block {
                                        ToolContentBlock::Image { .. } => wire_images += 1,
                                        block => {
                                            text_bytes += serde_json::to_vec(block).unwrap().len();
                                        }
                                    }
                                }
                            }
                            part => text_bytes += serde_json::to_vec(part).unwrap().len(),
                        }
                    }
                }
            }
        }
        (
            text_bytes as f64 / 4. + wire_images as f64 * 10_000.,
            wire_images,
        )
    }

    fn payload_too_large() -> HostError {
        HostError::Failed {
            kind: HostErrorKind::Http {
                status: Some(413),
                code: None,
            },
            message: "payload too large".into(),
            budget: None,
            model: Some(Box::new(ModelFailureFacts {
                http_rejection: true,
                kind: ModelFailureKind::InvalidRequest,
                reason: Some("payload too large".into()),
                status: Some(413),
                provider_code: None,
                request_id: None,
                cause: Vec::new(),
                retry_after: None,
                attempts: 1,
                waited: Duration::ZERO,
                retry_after_stop: None,
                retry_forbidden: false,
            })),
            presentation: None,
        }
    }
}

impl ModelDriver for TransientImageLimitProvider {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let summarizer = matches!(request.system.as_deref(),
            Some(SystemPrompt::Text(text)) if text.starts_with(self.inner.prefix.as_ref()));
        if !summarizer {
            let (prompt_tokens, wire_images) = Self::count_wire_tokens(&request);
            if wire_images > 0 && self.reject_next_full_image.swap(false, Ordering::SeqCst) {
                return Box::pin(async { Err(Self::payload_too_large()) });
            }
            return Box::pin(async move {
                let stream = self.inner.invoke(request, connection, cancel).await?;
                use futures_util::StreamExt;
                let chunks: Vec<_> = stream.collect().await;
                let chunks = chunks
                    .into_iter()
                    .map(|chunk| {
                        chunk.map(|chunk| match chunk {
                            ModelChunk::Usage(mut usage) => {
                                usage.prompt_tokens = prompt_tokens;
                                usage.total_tokens = prompt_tokens + usage.completion_tokens;
                                ModelChunk::Usage(usage)
                            }
                            chunk => chunk,
                        })
                    })
                    .collect::<Vec<_>>();
                Ok(Box::pin(futures_util::stream::iter(chunks)) as ModelStream)
            });
        }
        self.inner.invoke(request, connection, cancel)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reduced_image_retries_do_not_replace_the_full_image_baseline() {
    const RETRY_WINDOW: u64 = 20_000;
    const RETRY_OUTPUT: u64 = 400;
    let gif = "R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==";
    let driver = Arc::new(TransientImageLimitProvider {
        inner: Recorder::default(),
        reject_next_full_image: AtomicBool::new(false),
    });
    let (agent, session) = product_session_on(
        RETRY_WINDOW,
        Arc::new(MockTools),
        driver.clone(),
        RETRY_OUTPUT,
        ProductSummaryStrategyConfig::default(),
        SessionConfig::default(),
        None,
        Arc::new(Local),
        None,
        None,
    )
    .await;

    let mut vision_selection = adopted_selection(&session);
    let snapshot = vision_selection.capability_snapshot.as_mut().unwrap();
    snapshot.capabilities.vision = true;
    snapshot.capabilities.modalities =
        serde_json::from_value(serde_json::json!(["text", "image"])).unwrap();
    session
        .line("main")
        .and_then(|owner| owner.service::<dim_agent_capabilities::prompt::Prompt>())
        .unwrap()
        .configure(dim_agent_capabilities::prompt::PromptConfigure {
            model: Some(vision_selection),
            ..Default::default()
        })
        .await
        .unwrap();

    session
        .input(
            InputMessageData {
                user: Some(UserInput {
                    content: vec![
                        ContentBlock::Text {
                            text: "first".repeat(400),
                        },
                        ContentBlock::Image {
                            source: ImageSource {
                                file_id: None,
                                source_type: ImageSourceType::Base64,
                                media_type: "image/gif".into(),
                                data: Some(gif.into()),
                                url: None,
                            },
                        },
                    ],
                }),
                ..Default::default()
            },
            "main",
        )
        .await
        .unwrap();
    session.idle("main").await.unwrap();

    let after_full_image = session
        .line("main")
        .and_then(|line| {
            line.service::<dim_agent_capabilities::context::preparation::ContextPreparation>()
        })
        .unwrap()
        .usage()
        .await
        .unwrap();
    assert_eq!(
        after_full_image.baseline_source,
        BaselineSource::ProviderBaseline
    );
    assert!(
        after_full_image.estimated_input_tokens > 10_000.,
        "the full-pixel turn calibrates against the full provider image cost: {after_full_image:?}"
    );

    driver.reject_next_full_image.store(true, Ordering::SeqCst);
    session
        .submit("second".into(), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();

    session
        .submit("x".repeat(22_000), InputMode::Queue, "main")
        .await
        .unwrap();
    session.idle("main").await.unwrap();

    let events = chain_events(&session, "main", ..).await.unwrap();
    let usages: Vec<f64> = events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ModelUsage(data) => Some(data.usage.prompt_tokens),
            _ => None,
        })
        .collect();
    let budgets: Vec<ContextBudgetData> = events
        .iter()
        .filter_map(|event| match &event.kind {
            EventKind::ContextBudget(data) => Some(data.clone()),
            _ => None,
        })
        .collect();
    assert!(
        usages[0] > 10_000. && usages[1] < 3_000.,
        "turn one reported full image tokens while turn two's 413 retry reported reduced tokens: {usages:?}"
    );
    assert_eq!(budgets[2].baseline_source, BaselineSource::ProviderBaseline);
    assert_eq!(
        budgets[2].baseline_prompt_tokens,
        Some(usages[0]),
        "turn three keeps turn one's full-image baseline instead of turn two's reduced retry usage"
    );
    assert!(
        budgets[2].estimated_input_tokens > 15_680.,
        "turn three budgets the full image plus new text above the compaction threshold: {:?}",
        budgets[2]
    );
    let outcomes = compaction_outcomes(&session).await;
    assert!(
        outcomes.iter().any(|data| matches!(
            &data.outcome,
            ContextCompactionResult::Completed { diagnostics, .. }
                if diagnostics.trigger == CompactionTrigger::Threshold
        )),
        "preserving the full-image baseline across a reduced retry triggers threshold compaction on time, {outcomes:#?}"
    );
    agent.close().await.unwrap();
}

#[path = "summary_overflow.rs"]
mod summary_overflow;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn repeated_compaction_leaves_room_for_tools_at_the_minimum_window() {
    let (agent, session) = product_session_on(
        32_000,
        Arc::new(MockTools),
        Arc::new(HonestRecorder {
            inner: Recorder::default(),
        }),
        16_000,
        ProductSummaryStrategyConfig::default(),
        SessionConfig {
            tools: Some(vec!["echo".into()]),
            ..Default::default()
        },
        None,
        Arc::new(Local),
        None,
        None,
    )
    .await;
    for _ in 0..20 {
        session
            .submit(cjk(2_500), InputMode::Queue, "main")
            .await
            .unwrap();
        session.idle("main").await.unwrap();
    }
    let outcomes = compaction_outcomes(&session).await;
    assert!(outcomes.len() >= 2);
    for data in outcomes {
        let ContextCompactionResult::Completed { diagnostics, .. } = data.outcome else {
            panic!("unexpected result: {:?}", data.outcome)
        };
        assert!(diagnostics.estimated_input_tokens <= 16_000.);
        assert_eq!(diagnostics.model_call_count, 1);
    }
    let events = chain_events(&session, "main", ..).await.unwrap();
    let calls = events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::ModelCall(data) => Some(&data.request),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 20);
    for request in calls {
        assert!(
            request
                .tools
                .as_ref()
                .is_some_and(|tools| !tools.is_empty())
        );
        assert!(honest_prompt_tokens(request) <= 16_000.);
    }
    agent.close().await.unwrap();
}
