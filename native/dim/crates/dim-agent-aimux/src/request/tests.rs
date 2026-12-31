use super::*;
use aimux_provider::{
    LanguageModel, language_model_message::LanguageModelMessage, stream_part::StreamPart,
};
use aimux_provider_utils::Resolvable;
use aimux_providers::{
    anthropic::{AnthropicProviderSettings, create_anthropic},
    bedrock::{AmazonBedrockProviderSettings, create_amazon_bedrock},
    google::{GoogleProviderSettings, create_google},
    openai_compatible::{OpenAICompatibleProviderSettings, create_openai_compatible},
    xai::{XAIProviderSettings, create_xai},
};
use futures_util::StreamExt;
use serde_json::json;
use std::sync::Arc;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

async fn read_request(socket: &mut tokio::net::TcpStream) -> (String, Value) {
    let mut bytes = Vec::new();
    let header_end = loop {
        let mut chunk = [0; 4096];
        let count = socket.read(&mut chunk).await.unwrap();
        assert_ne!(count, 0);
        bytes.extend_from_slice(&chunk[..count]);
        if let Some(index) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            break index + 4;
        }
    };
    let headers = std::str::from_utf8(&bytes[..header_end]).unwrap();
    let request_line = headers.lines().next().unwrap_or_default().to_string();
    let length: usize = headers
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().unwrap())
        })
        .unwrap();
    while bytes.len() < header_end + length {
        let mut chunk = [0; 4096];
        let count = socket.read(&mut chunk).await.unwrap();
        assert_ne!(count, 0);
        bytes.extend_from_slice(&chunk[..count]);
    }
    (
        request_line,
        serde_json::from_slice(&bytes[header_end..header_end + length]).unwrap(),
    )
}

async fn send(options: CallOptions, provider: &str) -> Value {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let (line, request) = read_request(&mut socket).await;
        assert_eq!(line, "POST /v1/chat/completions HTTP/1.1");
        let response = concat!(
            "data: {\"id\":\"completion\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"ok\"},\"finish_reason\":null}]}\n\n",
            "data: {\"id\":\"completion\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).as_bytes()).await.unwrap();
        request
    });
    let model = create_openai_compatible(OpenAICompatibleProviderSettings {
        name: provider.into(),
        base_url: format!("http://{address}/v1"),
        api_key: Some("test-key".into()),
        include_usage: Some(true),
        ..OpenAICompatibleProviderSettings::default()
    })
    .unwrap()
    .chat("gpt-4o");
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let mut stream = model.do_stream(&options).await.unwrap().stream;
        let mut finished = false;
        while let Some(part) = stream.next().await {
            match part.unwrap() {
                StreamPart::Finish { .. } => finished = true,
                StreamPart::Error { error } => panic!("unexpected provider error: {error}"),
                _ => {}
            }
        }
        assert!(finished);
        server.await.unwrap()
    })
    .await
    .unwrap()
}

async fn send_chat(options: CallOptions, model_id: &str) -> Value {
    capture(
        |url| {
            Arc::new(
                aimux_providers::openai::create_openai(
                    aimux_providers::openai::OpenAIProviderSettings {
                        base_url: Some(url),
                        api_key: Some(String::new()),
                        ..Default::default()
                    },
                )
                .unwrap()
                .chat(model_id),
            )
        },
        options,
    )
    .await
}

async fn capture<F>(build: F, options: CallOptions) -> Value
where
    F: FnOnce(String) -> Arc<dyn LanguageModel>,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let model = build(format!("http://{address}/v1"));
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let (_line, request) = read_request(&mut socket).await;
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        request
    });
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let _ = model.do_stream(&options).await;
        server.await.unwrap()
    })
    .await
    .unwrap()
}

async fn capture_warnings<F>(build: F, options: CallOptions) -> (Value, Vec<String>)
where
    F: FnOnce(String) -> Arc<dyn LanguageModel>,
{
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let model = build(format!("http://{address}/v1"));
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let (_line, request) = read_request(&mut socket).await;
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        request
    });
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let mut stream = model.do_stream(&options).await.unwrap().stream;
        let mut warnings = Vec::new();
        if let Some(Ok(StreamPart::StreamStart { warnings: raised })) = stream.next().await {
            warnings = raised
                .iter()
                .map(|warning| format!("{warning:?}"))
                .collect();
        }
        (server.await.unwrap(), warnings)
    })
    .await
    .unwrap()
}

fn request(config: Value) -> ModelRequest {
    let mut request = ModelRequest::new(
        "application-alias",
        "gpt-4o",
        vec![dim_agent_types::Message::text(Role::User, "hello")],
    );
    if !config.is_null() {
        request.config = Some(serde_json::from_value(config).unwrap());
    }
    request
}

fn request_declaring(config: Value, model: &str, budget: Option<Value>) -> ModelRequest {
    request_declaring_mode(config, model, budget, Some("budget"), Some(false))
}

fn request_declaring_mode(
    config: Value,
    model: &str,
    budget: Option<Value>,
    mode: Option<&str>,
    default_enabled: Option<bool>,
) -> ModelRequest {
    let mut request = request(config);
    request.model_id = model.into();
    let mut declaration = json!({"supported": true, "budget": budget});
    if let Some(mode) = mode {
        declaration["mode"] = json!(mode);
    }
    if let Some(default_enabled) = default_enabled {
        declaration["defaultEnabled"] = json!(default_enabled);
    }
    request.capability_snapshot = Some(
        serde_json::from_value(json!({
            "target": {"providerId": "application-alias", "modelId": model},
            "capabilities": {
                "modalities": ["text"], "toolCalling": true, "streaming": true,
                "structuredOutput": true, "vision": false, "audio": false,
                "reasoning": true, "contextWindow": 1_000_000, "maxOutputTokens": 131_072
            },
            "reasoning": declaration
        }))
        .unwrap(),
    );
    request
}

fn tool(name: &str) -> dim_agent_types::ToolDefinition {
    serde_json::from_value(json!({
        "name": name, "description": "", "source": "dynamic",
        "inputSchema": {"type": "object", "properties": {"query": {"type": "string"}}, "required": ["query"], "additionalProperties": false}
    })).unwrap()
}

#[tokio::test]
async fn a_configured_top_k_reaches_the_compatible_chat_body() {
    let body = send(
        convert(
            &request(json!({"maxTokens": 4096, "topK": 1})),
            &ProviderKind::OpenaiCompatible,
            None,
        )
        .unwrap()
        .options,
        "openai",
    )
    .await;
    assert_eq!(body["top_k"], 1.0);
}

#[tokio::test]
async fn final_request_replays_multimodal_tool_history_and_only_model_readable_results() {
    let name = "plugin:notion/notion__notion-list-recent-pages";
    let request: ModelRequest = serde_json::from_value(json!({
        "providerId": "my-openai", "modelId": "gpt-4o",
        "system": [{"type": "text", "text": ""}, {"type": "text", "text": "system\n"}],
        "messages": [
            {"role": "user", "content": [
                {"type": "text", "text": " hello\n"},
                {"type": "image", "source": {"type": "base64", "mediaType": "image/png", "data": "aGVsbG8="}},
                {"type": "image", "source": {"type": "url", "mediaType": "image/jpeg", "url": "https://example.test/image.jpg"}}
            ]},
            {"role": "assistant", "content": [
                {"type": "thinking", "thinking": "plan", "startTime": "2026-09-21T00:00:00.000Z"},
                {"type": "text", "text": "searching"},
                {"type": "tool_use", "id": "call-1", "name": name, "input": {"query": "recent"}}
            ]},
            {"role": "tool_result", "content": [{"type": "tool_result", "tool_use_id": "call-1", "content": [{"type": "text", "text": "part 1\n"}, {"type": "text", "text": "part 2"}], "is_error": false, "structuredContent": {"private": "structured-only-sentinel"}}]},
            {"role": "user", "content": "continue"}
        ],
        "tools": [tool(name)],
        "config": {"maxTokens": 4096, "temperature": 0, "topP": 0, "stopSequences": []},
        "metadata": {"sessionId": "session-local", "runId": "run-local", "requestId": "request-local"}
    })).unwrap();
    let prepared = convert(&request, &ProviderKind::OpenaiChat, None).unwrap();
    assert_eq!(
        prepared
            .tool_names
            .original("dim_tool_plugin_notio_ion_notion-list-recent-pages_27e3aae889c3"),
        name
    );
    let LanguageModelMessage::Tool { content, .. } = &prepared.options.prompt[4] else {
        panic!("missing tool message")
    };
    let ToolPart::ToolResult(result) = &content[0] else {
        panic!("missing tool result")
    };
    assert_eq!(
        *result,
        ToolResultPart {
            tool_call_id: "call-1".into(),
            tool_name: "notion-list-recent-pages_27e3aae889c3".into(),
            output: ToolResultOutput::Text {
                value: "part 1\npart 2".into(),
                provider_options: None,
            },
            provider_options: None,
        }
    );
    let body = send_chat(prepared.options, "gpt-4o").await;
    assert_eq!(
        body["messages"],
        json!([
            {"role": "system", "content": ""}, {"role": "system", "content": "system\n"},
            {"role": "user", "content": [
                {"type": "text", "text": " hello\n"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,aGVsbG8="}},
                {"type": "image_url", "image_url": {"url": "https://example.test/image.jpg"}}
            ]},
            {"role": "assistant", "content": "searching", "reasoning_content": "plan", "tool_calls": [{"id": "call-1", "type": "function", "function": {"name": "notion-list-recent-pages_27e3aae889c3", "arguments": "{\"query\":\"recent\"}"}}]},
            {"role": "tool", "tool_call_id": "call-1", "content": "part 1\npart 2"},
            {"role": "user", "content": "continue"}
        ])
    );
    assert_eq!(
        body["tools"][0]["function"]["name"],
        "notion-list-recent-pages_27e3aae889c3"
    );
    assert_eq!(
        body["tools"][0]["function"]["parameters"],
        serde_json::to_value(&request.tools.as_ref().unwrap()[0].input_schema).unwrap()
    );
    assert_eq!(body["tools"][0]["function"]["description"], "");
    assert_eq!(body["tool_choice"], "auto");
    assert_eq!(body["max_tokens"], 4096);
    assert_eq!(body["temperature"], 0.0);
    assert_eq!(body["top_p"], 0.0);
    assert_eq!(body["stop"], json!([]));
    let compatible = convert(&request, &ProviderKind::OpenaiCompatible, None).unwrap();
    let body = send(compatible.options, "openai").await;
    assert_eq!(body["messages"][3]["reasoning_content"], "plan");
    let body = send_chat(
        convert(&request, &ProviderKind::OpenaiChat, None)
            .unwrap()
            .options,
        "gpt-4o",
    )
    .await;
    assert_eq!(body["messages"][3]["reasoning_content"], "plan");
    assert!(!body.to_string().contains("structured-only-sentinel"));
    for local in [
        "metadata",
        "session_id",
        "run_id",
        "requestId",
        "structuredContent",
        "startTime",
    ] {
        assert!(!body.to_string().contains(local));
    }
}

#[tokio::test]
async fn omitted_settings_and_empty_values_keep_their_request_meaning() {
    for tools in [None, Some(vec![])] {
        let mut request = request(Value::Null);
        request.tools = tools.map(std::sync::Arc::new);
        request.system = Some(Arc::new(SystemPrompt::Parts(vec![])));
        request.messages.clear();
        let prepared = convert(&request, &ProviderKind::OpenaiChat, None).unwrap();
        let body = send_chat(prepared.options, "gpt-4o").await;
        assert_eq!(body["messages"], json!([]));
        for key in [
            "tools",
            "tool_choice",
            "max_tokens",
            "temperature",
            "top_p",
            "top_k",
            "stop",
            "reasoning_effort",
            "service_tier",
        ] {
            assert!(body.get(key).is_none(), "unexpected {key}: {body}");
        }
    }
    let mut request = request(json!({"maxTokens": 4294967295.0, "stopSequences": ["", " \n"]}));
    request.system = Some(Arc::new(SystemPrompt::Text(String::new())));
    request.messages = vec![std::sync::Arc::new(dim_agent_types::Message::text(
        Role::User,
        "",
    ))];
    let body = send_chat(
        convert(&request, &ProviderKind::OpenaiChat, None)
            .unwrap()
            .options,
        "gpt-4o",
    )
    .await;
    assert_eq!(
        body["messages"],
        json!([{"role": "system", "content": ""}, {"role": "user", "content": ""}])
    );
    assert_eq!(body["max_tokens"], u32::MAX);
    assert_eq!(body["stop"], json!(["", " \n"]));
}

#[tokio::test]
async fn reasoning_uses_selected_provider_fields_and_intent_precedence_on_the_wire() {
    let cases = [
        (
            Some("deepseek"),
            json!({"providerOptions": {"deepseek": {"reasoningEffort": "high"}, "openai-compatible": {"thinking": {"type": "disabled"}}}}),
            json!({"reasoning_effort": "high"}),
        ),
        (
            Some("deepseek"),
            json!({"providerOptions": {"deepseek": {"reasoningEffort": "none"}, "openai-compatible": {"thinking": {"type": "enabled"}}}}),
            json!({"reasoning_effort": "none"}),
        ),
        (
            None,
            json!({"reasoning": {"effort": "none"}, "providerOptions": {"openai-compatible": {"thinking": {"type": "enabled"}}}}),
            json!({"thinking": {"type": "enabled"}}),
        ),
        (
            None,
            json!({"reasoning": {"effort": "high"}, "providerOptions": {"openai-compatible": {"reasoningEffort": "provider-default"}}}),
            json!({}),
        ),
        (
            None,
            json!({"reasoning": {"enabled": true}, "providerOptions": {"openai-compatible": {"enable_thinking": false, "serviceTier": "auto"}}}),
            json!({"enable_thinking": false, "service_tier": "auto"}),
        ),
        (
            Some("moonshotai"),
            json!({"reasoning": {"enabled": true, "effort": "low"}, "providerOptions": {"moonshotai": {"reasoningEffort": "high"}, "deepseek": {"interleavedThinking": false}, "openai": {"summary": "auto"}, "openai-compatible": {"thinking": {"type": "enabled"}, "enable_thinking": true}}}),
            json!({"reasoning_effort": "high", "thinking": {"type": "enabled"}, "enable_thinking": true}),
        ),
    ];
    for (preset, config, expected) in cases {
        let prepared = convert(&request(config), &ProviderKind::OpenaiCompatible, preset).unwrap();
        assert!(prepared.options.reasoning.is_none());
        let body = send(prepared.options, preset.unwrap_or("openai")).await;
        for key in [
            "reasoning_effort",
            "thinking",
            "enable_thinking",
            "service_tier",
        ] {
            assert_eq!(body.get(key), expected.get(key), "key={key}; body={body}");
        }
    }
    let request = request(
        json!({"reasoning": {"effort": "low"}, "providerOptions": {"openai": {"reasoningEffort": "high", "serviceTier": "default"}, "openai-compatible": {"interleavedThinking": true}}}),
    );
    let body = send_chat(
        convert(&request, &ProviderKind::OpenaiChat, Some("deepseek"))
            .unwrap()
            .options,
        "gpt-4o",
    )
    .await;
    assert_eq!(body["reasoning_effort"], "high");
    assert_eq!(body["service_tier"], "default");
}

#[test]
fn unsupported_request_values_fail_with_model_and_field_before_http() {
    for (config, path) in [
        (json!({"maxTokens": 4294967296.0}), "config.maxTokens"),
        (json!({"maxTokens": 0.5}), "config.maxTokens"),
        (
            json!({"providerOptions": {"openai-compatible": {"reasoningEffort": "high", "enable_thinking": false}}}),
            "config.providerOptions.openai-compatible",
        ),
        (
            json!({"reasoning": {"enabled": true, "effort": "high"}, "providerOptions": {"openai-compatible": {"reasoningEffort": "provider-default"}}}),
            "config.reasoning.enabled",
        ),
        (
            json!({"reasoning": {"budgetTokens": 0}}),
            "config.reasoning.budgetTokens",
        ),
        (
            json!({"reasoning": {"includeThoughts": false}}),
            "config.reasoning.includeThoughts",
        ),
        (
            json!({"reasoning": {"interleavedThinking": false}}),
            "config.reasoning.interleavedThinking",
        ),
        (
            json!({"providerOptions": {"openai-compatible": {"thinking": {}}}}),
            "config.providerOptions.openai-compatible.thinking.type",
        ),
        (
            json!({"providerOptions": {"openai-compatible": {"reasoningEffort": ""}}}),
            "config.providerOptions.openai-compatible",
        ),
        (
            json!({"providerOptions": {"openai-compatible": {"serviceTier": ""}}}),
            "config.providerOptions.openai-compatible.serviceTier",
        ),
    ] {
        let Err(error) = convert(&request(config), &ProviderKind::OpenaiCompatible, None) else {
            panic!("expected error at {path}");
        };
        let message = error.to_string();
        assert!(message.contains("application-alias/gpt-4o"), "{message}");
        assert!(message.contains(path), "{message}");
    }
    for message in [
        json!({"role": "tool_result", "content": "no ID"}),
        json!({"role": "tool_result", "content": [{"type": "tool_result", "tool_use_id": "missing", "content": ""}]}),
        json!({"role": "user", "content": [{"type": "thinking", "thinking": "wrong role"}]}),
    ] {
        let mut request = request(Value::Null);
        request.messages = vec![serde_json::from_value(message).unwrap()];
        assert!(convert(&request, &ProviderKind::OpenaiChat, None).is_err());
    }
    let mut request = request(Value::Null);
    request.system = Some(Arc::new(
        serde_json::from_value(
            json!([{"type": "text", "text": "system", "cache_control": {"type": "ephemeral"}}]),
        )
        .unwrap(),
    ));
    assert!(convert(&request, &ProviderKind::OpenaiChat, None).is_err());
}

#[tokio::test]
async fn tool_name_compatibility_preserves_hash_recovery_and_rejects_wire_collisions() {
    let original = "plugin:nowledge-mem/nowledge-mem__trigger_memory_catchup";
    let mut request = request(Value::Null);
    request.tools = Some(vec![
        tool(original),
        tool("other_045e29d516c3"),
        tool("read"),
        tool(&format!("插件:{}工具", "very-long-server/".repeat(8))),
    ])
    .map(std::sync::Arc::new);
    let prepared = convert(&request, &ProviderKind::OpenaiChat, None).unwrap();
    assert_eq!(
        prepared
            .tool_names
            .original("trigger_memory_catchup_045e29d516c3"),
        original
    );
    assert_eq!(
        prepared.tool_names.original("other_045e29d516c3"),
        "other_045e29d516c3"
    );
    assert_eq!(
        prepared.tool_names.original("alias_045e29d516c3"),
        "alias_045e29d516c3"
    );
    assert_eq!(prepared.tool_names.original("unknown_tool"), "unknown_tool");
    let body = send_chat(prepared.options, "gpt-4o").await;
    assert_eq!(
        body["tools"][0]["function"]["name"],
        "trigger_memory_catchup_045e29d516c3"
    );
    assert_eq!(body["tools"][2]["function"]["name"], "read");
    assert_eq!(
        body["tools"][3]["function"]["name"].as_str().unwrap().len(),
        64
    );

    request.tools = Some(vec![
        tool(original),
        tool("trigger_memory_catchup_045e29d516c3"),
    ])
    .map(std::sync::Arc::new);
    let Err(error) = convert(&request, &ProviderKind::OpenaiChat, None) else {
        panic!("expected name collision");
    };
    assert!(error.to_string().contains("tools[1].name"));
}

fn mcp_shaped_tool() -> Value {
    json!({
        "name": "spaces", "description": "", "source": "dynamic",
        "inputSchema": {
            "type": "object",
            "properties": {"space_id": {"type": ["string", "null"]}},
            "required": ["space_id"]
        }
    })
}

fn canonical_shaped_schema() -> Value {
    json!({
        "type": "object",
        "properties": {"space_id": {"anyOf": [{"type": "string"}, {"type": "null"}]}},
        "required": ["space_id"]
    })
}

fn tool_request(tools: Vec<Value>) -> ModelRequest {
    serde_json::from_value(json!({
        "providerId": "application-alias", "modelId": "gpt-4o",
        "messages": [{"role": "user", "content": "hello"}],
        "tools": tools
    }))
    .unwrap()
}

fn options(kind: ProviderKind) -> CallOptions {
    options_with(mcp_shaped_tool(), kind, None)
}

fn options_with(tool: Value, kind: ProviderKind, preset: Option<&str>) -> CallOptions {
    convert(&tool_request(vec![tool]), &kind, preset)
        .unwrap()
        .options
}

fn mcp_shaped_tool_closed() -> Value {
    let mut tool = mcp_shaped_tool();
    tool["inputSchema"]["additionalProperties"] = json!(false);
    tool
}

#[tokio::test]
async fn the_openai_chat_and_compatible_bodies_carry_the_canonical_tool_schema() {
    for preset in [None, Some("deepseek")] {
        let name = preset.unwrap_or("openai");
        let options = options_with(mcp_shaped_tool(), ProviderKind::OpenaiCompatible, preset);
        let body = capture(
            move |url| {
                Arc::new(
                    create_openai_compatible(OpenAICompatibleProviderSettings {
                        name: name.into(),
                        base_url: url,
                        api_key: Some("test-key".into()),
                        ..OpenAICompatibleProviderSettings::default()
                    })
                    .unwrap()
                    .chat("gpt-4o"),
                )
            },
            options,
        )
        .await;
        assert_eq!(
            body["tools"][0]["function"]["parameters"],
            canonical_shaped_schema(),
            "{preset:?}"
        );
    }
    let options = options(ProviderKind::OpenaiChat);
    let body = capture(
        |url| {
            Arc::new(
                create_openai_compatible(OpenAICompatibleProviderSettings {
                    name: "openai".into(),
                    base_url: url,
                    api_key: Some("test-key".into()),
                    ..OpenAICompatibleProviderSettings::default()
                })
                .unwrap()
                .chat("gpt-4o"),
            )
        },
        options,
    )
    .await;
    assert_eq!(
        body["tools"][0]["function"]["parameters"],
        canonical_shaped_schema()
    );
}

#[tokio::test]
async fn a_zenmux_chat_request_carries_max_completion_tokens() {
    let mut options = options(ProviderKind::OpenaiCompatible);
    options.max_output_tokens = Some(1234);
    let body = capture(
        |url| {
            aimux_providers::create_provider(
                "zenmux",
                aimux_providers::PresetSettings {
                    api_key: Some(Resolvable::Value(String::new())),
                    base_url: Some(url),
                    ..aimux_providers::PresetSettings::default()
                },
            )
            .unwrap()
            .language_model("some-model")
            .unwrap()
        },
        options,
    )
    .await;
    assert_eq!(body["max_completion_tokens"], 1234);
    assert!(body.get("max_tokens").is_none());
}

#[test]
fn the_openai_responses_body_carries_the_canonical_tool_schema() {
    let body = aimux_providers::openai::responses::build_responses_request_body(
        "gpt-5",
        &options(ProviderKind::OpenaiResponses),
        false,
    )
    .unwrap()
    .body;
    assert_eq!(body["tools"][0]["parameters"], canonical_shaped_schema());
}

#[tokio::test]
async fn the_anthropic_body_carries_the_canonical_tool_schema() {
    let options = options(ProviderKind::Anthropic);
    let body = capture(
        |url| {
            Arc::new(
                create_anthropic(AnthropicProviderSettings {
                    base_url: Some(url),
                    api_key: Some("test-key".into()),
                    ..AnthropicProviderSettings::default()
                })
                .unwrap()
                .chat("claude-sonnet-4-5"),
            )
        },
        options,
    )
    .await;
    assert_eq!(body["tools"][0]["input_schema"], canonical_shaped_schema());
}

#[tokio::test]
async fn the_xai_body_carries_the_canonical_tool_schema() {
    let options = options_with(
        mcp_shaped_tool_closed(),
        ProviderKind::OpenaiCompatible,
        Some("xai"),
    );
    let body = capture(
        |url| {
            Arc::new(
                create_openai_compatible(OpenAICompatibleProviderSettings {
                    name: "xai".into(),
                    base_url: url,
                    api_key: Some("test-key".into()),
                    ..OpenAICompatibleProviderSettings::default()
                })
                .unwrap()
                .chat("grok-4"),
            )
        },
        options,
    )
    .await;
    let parameters = &body["tools"][0]["function"]["parameters"];
    let mut expected = canonical_shaped_schema();
    expected["additionalProperties"] = json!(false);
    assert_eq!(parameters, &expected);
}

#[test]
fn the_xai_responses_body_carries_the_canonical_tool_schema_as_stored() {
    let body = aimux_providers::xai::responses::build_responses_request_body(
        "grok-4",
        &options_with(mcp_shaped_tool_closed(), ProviderKind::XaiResponses, None),
        false,
    )
    .unwrap()
    .body;
    let parameters = &body["tools"][0]["parameters"];
    let mut expected = canonical_shaped_schema();
    expected["additionalProperties"] = json!(false);
    assert_eq!(parameters, &expected);
}

#[tokio::test]
async fn the_bedrock_body_carries_the_canonical_tool_schema() {
    let options = options(ProviderKind::Bedrock);
    let body = capture(
        |url| {
            Arc::new(
                create_amazon_bedrock(AmazonBedrockProviderSettings {
                    region: Some("us-east-1".into()),
                    api_key: Some(Resolvable::Value(String::new())),
                    access_key_id: Some("access-key".into()),
                    secret_access_key: Some("secret-key".into()),
                    base_url: Some(url),
                    ..AmazonBedrockProviderSettings::default()
                })
                .unwrap()
                .chat("anthropic.claude-sonnet-4-5-20250929-v1:0"),
            )
        },
        options,
    )
    .await;
    assert_eq!(
        body["toolConfig"]["tools"][0]["toolSpec"]["inputSchema"]["json"],
        canonical_shaped_schema()
    );
}

#[tokio::test]
async fn the_gemini_body_carries_the_stored_nullable_type_verbatim() {
    let options = options(ProviderKind::Gemini);
    let body = capture(
        |url| {
            Arc::new(
                create_google(GoogleProviderSettings {
                    base_url: Some(url),
                    api_key: Some("test-key".into()),
                    ..GoogleProviderSettings::default()
                })
                .unwrap()
                .chat("gemini-2.5-pro"),
            )
        },
        options,
    )
    .await;
    let parameters = &body["tools"][0]["functionDeclarations"][0]["parametersJsonSchema"];
    assert_eq!(parameters, &canonical_shaped_schema());
    assert_eq!(parameters["required"], json!(["space_id"]));
}

const GIF: &str = "R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==";
const WEBP: &str = "UklGRhoAAABXRUJQVlA4TA0AAAAvAAAAEAcQERGIiP4HAA==";

#[tokio::test]
async fn a_gif_image_reaches_gemini_as_its_reference() {
    let request: ModelRequest = serde_json::from_value(json!({
        "providerId": "application-alias", "modelId": "gemini-2.5-pro",
        "messages": [{"role": "user", "content": [
            {"type": "image", "source": {"type": "base64", "mediaType": "image/png", "data": "aGVsbG8="}},
            {"type": "image", "source": {"type": "base64", "mediaType": "image/gif", "data": GIF}}
        ]}]
    }))
    .unwrap();
    let prepared = convert(&request, &ProviderKind::Gemini, None).unwrap();
    let LanguageModelMessage::User { content, .. } = &prepared.options.prompt[0] else {
        panic!("missing user message")
    };
    assert_eq!(content.len(), 2, "{content:?}");
    assert!(matches!(&content[0], UserPart::File(file) if file.media_type == "image/png"));
    assert!(
        matches!(&content[1], UserPart::Text(part) if part.text.starts_with("img:")),
        "the GIF is not a Gemini image format: {content:?}"
    );
    let (body, _) = gemini_capture(request, "gemini-2.5-pro").await;
    let parts = body["contents"][0]["parts"].as_array().unwrap();
    assert_eq!(parts[0]["inlineData"]["mimeType"], "image/png");
    assert!(
        parts[1]["text"].as_str().unwrap().starts_with("img:"),
        "the GIF reaches the wire as its reference: {body}"
    );
    assert!(
        parts
            .iter()
            .all(|part| part["inlineData"]["mimeType"] != "image/gif"),
        "no GIF reaches the wire: {body}"
    );
}

async fn native_xai_capture(
    request: ModelRequest,
    kind: ProviderKind,
    model: &'static str,
) -> Value {
    capture(
        move |url| match kind {
            ProviderKind::Xai => Arc::new(
                create_openai_compatible(OpenAICompatibleProviderSettings {
                    name: "xai".into(),
                    base_url: url,
                    ..OpenAICompatibleProviderSettings::default()
                })
                .unwrap()
                .chat(model),
            ),
            _ => Arc::new(
                create_xai(XAIProviderSettings {
                    base_url: Some(url),
                    api_key: Some("test-key".into()),
                    ..XAIProviderSettings::default()
                })
                .unwrap()
                .responses(model),
            ),
        },
        convert(&request, &kind, None).unwrap().options,
    )
    .await
}

#[tokio::test]
async fn an_unsupported_image_reaches_native_xai_as_its_reference() {
    for kind in [ProviderKind::Xai, ProviderKind::XaiResponses] {
        let request: ModelRequest = serde_json::from_value(json!({
            "providerId": "application-alias", "modelId": "grok-4",
            "messages": [
                {"role": "user", "content": [
                    {"type": "image", "source": {"type": "base64", "mediaType": "image/png", "data": "aGVsbG8="}},
                    {"type": "image", "source": {"type": "base64", "mediaType": "image/webp", "data": WEBP}}
                ]},
                {"role": "assistant", "content": [
                    {"type": "tool_use", "id": "call-1", "name": "read", "input": {}}
                ]},
                {"role": "tool_result", "content": [
                    {"type": "tool_result", "tool_use_id": "call-1", "is_error": false,
                     "content": [
                        {"type": "text", "text": "caption"},
                        {"type": "image", "source": {"type": "base64", "mediaType": "image/gif", "data": GIF}}
                     ]}
                ]},
                {"role": "user", "content": "continue"}
            ],
            "tools": [tool("read")]
        }))
        .unwrap();
        let body = native_xai_capture(request, kind, "grok-4").await;
        let wire = body.to_string();
        assert!(wire.contains("image/png"), "{kind:?}: {body}");
        assert!(
            !wire.contains("image/webp"),
            "no WebP reaches the {kind:?} wire: {body}"
        );
        assert!(
            !wire.contains("image/gif"),
            "no GIF reaches the {kind:?} wire: {body}"
        );
        assert_eq!(
            wire.matches("img:").count(),
            2,
            "both unsupported images reach the {kind:?} wire as references: {body}"
        );
    }
}

async fn compatible_xai_capture(request: ModelRequest, preset: Option<&str>) -> Value {
    capture(
        |url| {
            Arc::new(
                create_openai_compatible(OpenAICompatibleProviderSettings {
                    name: "xai".into(),
                    base_url: url,
                    ..OpenAICompatibleProviderSettings::default()
                })
                .unwrap()
                .chat("grok-4"),
            )
        },
        convert(&request, &ProviderKind::OpenaiCompatible, preset)
            .unwrap()
            .options,
    )
    .await
}

fn compatible_image_request() -> ModelRequest {
    serde_json::from_value(json!({
        "providerId": "application-alias", "modelId": "grok-4",
        "messages": [
            {"role": "user", "content": [
                {"type": "image", "source": {"type": "base64", "mediaType": "image/png", "data": "aGVsbG8="}},
                {"type": "image", "source": {"type": "base64", "mediaType": "image/webp", "data": WEBP}}
            ]},
            {"role": "assistant", "content": [
                {"type": "tool_use", "id": "call-1", "name": "read", "input": {}}
            ]},
            {"role": "tool_result", "content": [
                {"type": "tool_result", "tool_use_id": "call-1", "is_error": false,
                 "content": [
                    {"type": "text", "text": "caption"},
                    {"type": "image", "source": {"type": "base64", "mediaType": "image/gif", "data": GIF}}
                 ]}
            ]},
            {"role": "user", "content": "continue"}
        ],
        "tools": [tool("read")]
    }))
    .unwrap()
}

#[tokio::test]
async fn a_compatible_xai_request_turns_an_unsupported_image_into_its_reference() {
    let body = compatible_xai_capture(compatible_image_request(), Some("xai")).await;
    let wire = body.to_string();
    assert!(wire.contains("image/png"), "{body}");
    assert!(
        !wire.contains("image/webp"),
        "no WebP reaches the wire: {body}"
    );
    assert!(
        !wire.contains("image/gif"),
        "no GIF reaches the wire: {body}"
    );
    assert_eq!(
        wire.matches("img:").count(),
        2,
        "both unsupported images reach the wire as references: {body}"
    );
}

#[tokio::test]
async fn a_compatible_xai_preset_changes_no_request_without_images() {
    let text: ModelRequest = serde_json::from_value(json!({
        "providerId": "application-alias", "modelId": "grok-4",
        "system": "be brief",
        "messages": [
            {"role": "user", "content": "look"},
            {"role": "assistant", "content": [
                {"type": "tool_use", "id": "call-1", "name": "read", "input": {"path": "notes.txt"}}
            ]},
            {"role": "tool_result", "content": [
                {"type": "tool_result", "tool_use_id": "call-1", "is_error": false,
                 "content": [{"type": "text", "text": "caption"}]}
            ]},
            {"role": "user", "content": "continue"}
        ],
        "tools": [tool("read")],
        "config": {"maxTokens": 64, "temperature": 0.25}
    }))
    .unwrap();
    let without = compatible_xai_capture(text.clone(), None).await;
    let with = compatible_xai_capture(text, Some("xai")).await;
    assert_eq!(
        with, without,
        "the preset changes no request without images"
    );

    let images = compatible_xai_capture(compatible_image_request(), None).await;
    let wire = images.to_string();
    assert!(
        wire.contains("image/webp") && wire.contains("image/gif"),
        "a compatible destination without the preset still takes both: {images}"
    );
}

const TOOL_ERROR_MARKER_TEXT: &str = "[Error: this tool result reports a failed tool call.]";

fn bedrock_tool_image_request(model: &str, is_error: bool) -> ModelRequest {
    serde_json::from_value(json!({
        "providerId": "application-alias", "modelId": model,
        "messages": [
            {"role": "user", "content": "look"},
            {"role": "assistant", "content": [
                {"type": "tool_use", "id": "call-1", "name": "read", "input": {}}
            ]},
            {"role": "tool_result", "content": [
                {"type": "tool_result", "tool_use_id": "call-1", "is_error": is_error,
                 "content": [
                    {"type": "text", "text": "caption"},
                    {"type": "image", "source": {"type": "base64", "mediaType": "image/png", "data": "aGVsbG8="}}
                 ]}
            ]}
        ],
        "tools": [tool("read")]
    }))
    .unwrap()
}

async fn bedrock_capture(request: ModelRequest, model: &'static str) -> Value {
    let transform = super::tool_result_status_rewrite(&ProviderKind::Bedrock, model);
    capture(
        move |url| {
            Arc::new(
                create_amazon_bedrock(AmazonBedrockProviderSettings {
                    region: Some("us-east-1".into()),
                    api_key: Some(Resolvable::Value(String::new())),
                    access_key_id: Some("access-key".into()),
                    secret_access_key: Some("secret-key".into()),
                    base_url: Some(url),
                    transform_request_body: transform,
                    ..AmazonBedrockProviderSettings::default()
                })
                .unwrap()
                .chat(model),
            )
        },
        convert(&request, &ProviderKind::Bedrock, None)
            .unwrap()
            .options,
    )
    .await
}

fn bedrock_tool_result_part(body: &Value) -> &Value {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| message["content"].as_array().unwrap())
        .find_map(|part| part.get("toolResult"))
        .expect("the request carries a tool result")
}

fn bedrock_tool_result(body: &Value) -> &Value {
    &bedrock_tool_result_part(body)["content"]
}

#[tokio::test]
async fn a_bedrock_tool_image_uses_a_placement_the_model_supports() {
    for model in [
        "us.amazon.nova-pro-v1:0",
        "global.anthropic.claude-haiku-4-5-20251001-v1:0",
    ] {
        let body = bedrock_capture(bedrock_tool_image_request(model, false), model).await;
        let result = bedrock_tool_result(&body);
        assert!(
            result
                .as_array()
                .unwrap()
                .iter()
                .any(|part| part.get("image").is_some()),
            "{model} takes the image inside toolResult: {body}"
        );
    }
    for model in [
        "us.meta.llama4-maverick-17b-instruct-v1:0",
        "global.anthropic.claude-opus-5",
    ] {
        let body = bedrock_capture(bedrock_tool_image_request(model, false), model).await;
        let result = bedrock_tool_result(&body);
        assert!(
            result
                .as_array()
                .unwrap()
                .iter()
                .all(|part| part.get("image").is_none()),
            "{model} takes no image inside toolResult: {body}"
        );
        assert!(
            body["messages"].as_array().unwrap().iter().any(|message| {
                message["content"]
                    .as_array()
                    .is_some_and(|parts| parts.iter().any(|part| part.get("image").is_some()))
            }),
            "the image takes a supported placement instead: {body}"
        );
    }
}

#[tokio::test]
async fn a_bedrock_tool_status_reaches_only_the_models_that_support_it() {
    for (model, supports_status) in [
        ("us.amazon.nova-pro-v1:0", true),
        ("us.meta.llama4-maverick-17b-instruct-v1:0", false),
    ] {
        for is_error in [false, true] {
            let body = bedrock_capture(bedrock_tool_image_request(model, is_error), model).await;
            let messages = body["messages"].as_array().unwrap();
            let index = messages
                .iter()
                .position(|message| {
                    message["content"].as_array().is_some_and(|parts| {
                        parts.iter().any(|part| part.get("toolResult").is_some())
                    })
                })
                .expect("the request carries a tool result");
            let content = messages[index]["content"].as_array().unwrap();
            let tool = content
                .iter()
                .position(|part| part.get("toolResult").is_some())
                .unwrap();
            let result = &content[tool]["toolResult"];
            if supports_status {
                let status = if is_error { "error" } else { "success" };
                assert_eq!(
                    result["status"],
                    json!(status),
                    "{model} {is_error}: {body}"
                );
                assert!(
                    !body.to_string().contains(TOOL_ERROR_MARKER_TEXT),
                    "{model} reports the outcome in the field: {body}"
                );
            } else {
                assert!(
                    result.get("status").is_none(),
                    "{model} does not support the status field: {body}"
                );
                let caption = if is_error {
                    format!("{TOOL_ERROR_MARKER_TEXT}\ncaption{TOOL_IMAGE_MARKER}")
                } else {
                    format!("caption{TOOL_IMAGE_MARKER}")
                };
                assert_eq!(
                    result["content"],
                    json!([{"text": caption}]),
                    "the image leaves the result and a failure stays in its text: {body}"
                );
                assert!(
                    content[tool + 1..]
                        .iter()
                        .any(|part| part.get("image").is_some()),
                    "the image follows the result in a user message: {body}"
                );
            }
        }
    }
}

fn bedrock_text_tool_result_request(model: &str, is_error: bool, blocks: bool) -> ModelRequest {
    let content = if blocks {
        json!([{"type": "text", "text": "result text"}])
    } else {
        json!("result text")
    };
    serde_json::from_value(json!({
        "providerId": "application-alias", "modelId": model,
        "messages": [
            {"role": "user", "content": "look"},
            {"role": "assistant", "content": [
                {"type": "tool_use", "id": "call-1", "name": "read", "input": {}}
            ]},
            {"role": "tool_result", "content": [
                {"type": "tool_result", "tool_use_id": "call-1", "is_error": is_error,
                 "content": content}
            ]}
        ],
        "tools": [tool("read")]
    }))
    .unwrap()
}

#[tokio::test]
async fn a_bedrock_result_without_an_image_names_its_failure_in_the_text() {
    let model = "us.meta.llama4-maverick-17b-instruct-v1:0";
    for blocks in [false, true] {
        for is_error in [false, true] {
            let request = bedrock_text_tool_result_request(model, is_error, blocks);
            let body = bedrock_capture(request, model).await;
            let result = bedrock_tool_result_part(&body);
            assert!(
                result.get("status").is_none(),
                "blocks={blocks} {is_error}: the status field is unsupported: {body}"
            );
            let text = if is_error {
                format!("{TOOL_ERROR_MARKER_TEXT}\nresult text")
            } else {
                "result text".into()
            };
            assert_eq!(
                result["content"],
                json!([{"text": text}]),
                "blocks={blocks} {is_error}: the text reports the outcome: {body}"
            );
        }
    }
}

#[tokio::test]
async fn a_bedrock_error_tool_image_keeps_the_error_text_and_moves_the_image() {
    let model = "test-model";
    let request = bedrock_tool_image_request(model, true);
    let prepared = convert(&request, &ProviderKind::Bedrock, None).unwrap();
    let LanguageModelMessage::Tool { content, .. } = &prepared.options.prompt[2] else {
        panic!("the third message is the tool result")
    };
    let [ToolPart::ToolResult(result)] = content.as_slice() else {
        panic!("one tool result")
    };
    let Some(LanguageModelMessage::User { content, .. }) = prepared.options.prompt.get(3) else {
        panic!("the image follows in a user message")
    };
    assert!(
        content.iter().any(|part| matches!(part, UserPart::File(_))),
        "the image follows in a user message: {content:?}"
    );
    assert!(
        matches!(&result.output, ToolResultOutput::ErrorText { .. }),
        "the result keeps its error text: {:?}",
        result.output
    );
    assert!(
        super::tool_result_status_rewrite(&ProviderKind::Bedrock, model).is_some(),
        "the unsupported model rewrites its serialized body"
    );
}

fn switch_request(assistant: Value, config: Value) -> ModelRequest {
    let mut request: ModelRequest = serde_json::from_value(json!({
        "providerId": "p",
        "modelId": "other",
        "messages": [
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": assistant},
            {"role": "user", "content": "again"}
        ]
    }))
    .unwrap();
    if !config.is_null() {
        request.config = Some(serde_json::from_value(config).unwrap());
    }
    request
}

fn anthropic_thinking_reply() -> Value {
    json!([
        {"type": "thinking", "thinking": "why",
         "providerMetadata": {"protocol": "anthropic", "signature": "signature-from-claude"}},
        {"type": "text", "text": "earlier answer"}
    ])
}

fn thinking_on() -> Value {
    json!({"providerOptions": {"anthropic": {"thinking": {"type": "enabled", "budgetTokens": 2048}}}})
}

fn replied(prepared: &PreparedRequest) -> &[AssistantPart] {
    prepared
        .options
        .prompt
        .iter()
        .find_map(|message| match message {
            LanguageModelMessage::Assistant { content, .. } => Some(content.as_slice()),
            _ => None,
        })
        .expect("the assistant message is present")
}

fn continuation_options(part: &AssistantPart) -> Option<&SharedProviderOptions> {
    match part {
        AssistantPart::Text(part) => part.provider_options.as_ref(),
        AssistantPart::Reasoning(part) => part.provider_options.as_ref(),
        AssistantPart::ToolCall(part) => part.provider_options.as_ref(),
        _ => None,
    }
}

fn assert_no_continuation_data(content: &[AssistantPart]) {
    for part in content {
        assert!(
            continuation_options(part).is_none(),
            "continuation data reached the request: {part:?}"
        );
    }
}

fn text_of(content: &[AssistantPart]) -> Vec<&str> {
    content
        .iter()
        .filter_map(|part| match part {
            AssistantPart::Text(part) => Some(part.text.as_str()),
            _ => None,
        })
        .collect()
}

fn is_reasoning(part: &AssistantPart) -> bool {
    matches!(part, AssistantPart::Reasoning(_))
}

#[test]
fn stored_foreign_continuation_data_builds_as_if_absent() {
    for kind in [
        ProviderKind::OpenaiCompatible,
        ProviderKind::OpenaiChat,
        ProviderKind::Gemini,
    ] {
        let prepared = convert(
            &switch_request(anthropic_thinking_reply(), Value::Null),
            &kind,
            None,
        )
        .unwrap_or_else(|error| panic!("{kind:?}: {error}"));
        let content = replied(&prepared);
        assert_no_continuation_data(content);
        assert!(
            content.iter().any(is_reasoning),
            "{kind:?} keeps unsigned thinking: {content:?}"
        );
        assert_eq!(text_of(content), ["earlier answer"], "{kind:?}");
    }
    let prepared = convert(
        &switch_request(anthropic_thinking_reply(), Value::Null),
        &ProviderKind::OpenaiResponses,
        None,
    )
    .unwrap();
    let content = replied(&prepared);
    assert_no_continuation_data(content);
    assert!(!content.iter().any(is_reasoning), "{content:?}");
    assert_eq!(text_of(content), ["earlier answer"]);

    let prepared = convert(
        &switch_request(
            json!([
                {"type": "thinking", "thinking": "why",
                 "providerMetadata": {"protocol": "openai-responses", "itemId": "rs_1", "encryptedContent": "encrypted"}},
                {"type": "text", "text": "earlier answer"}
            ]),
            thinking_on(),
        ),
        &ProviderKind::Anthropic,
        None,
    )
    .unwrap();
    let content = replied(&prepared);
    assert_no_continuation_data(content);
    assert!(!content.iter().any(is_reasoning), "{content:?}");
    assert_eq!(text_of(content), ["earlier answer"]);

    for (assistant, kind) in [
        (
            json!([{"type": "text", "text": "earlier answer",
                    "providerMetadata": {"protocol": "openai-responses", "itemId": "msg_1"}}]),
            ProviderKind::OpenaiCompatible,
        ),
        (
            json!([{"type": "text", "text": "earlier answer",
                    "providerMetadata": {"protocol": "gemini", "thoughtSignature": "gemini-signature"}}]),
            ProviderKind::OpenaiChat,
        ),
    ] {
        let prepared = convert(&switch_request(assistant, Value::Null), &kind, None).unwrap();
        let content = replied(&prepared);
        assert_no_continuation_data(content);
        assert_eq!(text_of(content), ["earlier answer"], "{kind:?}");
    }

    for (assistant, kind) in [
        (
            json!([{"type": "text", "text": "answer",
                    "providerMetadata": {"protocol": "anthropic", "signature": "signature"}}]),
            ProviderKind::Anthropic,
        ),
        (
            json!([{"type": "text", "text": "answer",
                    "providerMetadata": {"protocol": "bedrock", "signature": "signature"}}]),
            ProviderKind::Bedrock,
        ),
    ] {
        let Err(error) = convert(&switch_request(assistant, Value::Null), &kind, None) else {
            panic!("{kind:?}: a same-protocol wrong-kind part must fail");
        };
        assert!(
            error.to_string().contains("does not fit this content kind"),
            "{error}"
        );
    }
}

#[test]
fn anthropic_replays_stored_thinking_only_with_thinking_on() {
    let prepared = convert(
        &switch_request(anthropic_thinking_reply(), Value::Null),
        &ProviderKind::Anthropic,
        None,
    )
    .unwrap_or_else(|error| panic!("thinking off must build: {error}"));
    let content = replied(&prepared);
    assert_no_continuation_data(content);
    assert!(!content.iter().any(is_reasoning), "{content:?}");
    assert_eq!(text_of(content), ["earlier answer"]);

    let prepared = convert(
        &switch_request(anthropic_thinking_reply(), thinking_on()),
        &ProviderKind::Anthropic,
        None,
    )
    .unwrap();
    let content = replied(&prepared);
    let reasoning = content
        .iter()
        .find_map(|part| match part {
            AssistantPart::Reasoning(part) => Some(&part.provider_options),
            _ => None,
        })
        .expect("thinking is replayed");
    assert_eq!(
        reasoning.as_ref().unwrap()["anthropic"]["signature"],
        json!("signature-from-claude")
    );
    assert_eq!(text_of(content), ["earlier answer"]);
}

#[test]
fn bedrock_leaves_stored_thinking_without_its_data_out() {
    for assistant in [
        anthropic_thinking_reply(),
        json!([
            {"type": "thinking", "thinking": "why"},
            {"type": "text", "text": "earlier answer"}
        ]),
    ] {
        let prepared = convert(
            &switch_request(assistant, Value::Null),
            &ProviderKind::Bedrock,
            None,
        )
        .unwrap_or_else(|error| panic!("{error}"));
        let content = replied(&prepared);
        assert_no_continuation_data(content);
        assert!(!content.iter().any(is_reasoning), "{content:?}");
        assert_eq!(text_of(content), ["earlier answer"]);
    }
}

#[tokio::test]
async fn gemini_emits_stored_boolean_subschemas_as_object_schemas() {
    let request = tool_request(vec![json!({
        "name": "flags", "description": "", "source": "dynamic",
        "inputSchema": {"type": "object", "properties": {"x": true, "y": false}}
    })]);
    let options = convert(&request, &ProviderKind::Gemini, None)
        .unwrap()
        .options;
    let body = capture(
        |url| {
            Arc::new(
                create_google(GoogleProviderSettings {
                    base_url: Some(url),
                    api_key: Some("test-key".into()),
                    ..GoogleProviderSettings::default()
                })
                .unwrap()
                .chat("gemini-2.5-pro"),
            )
        },
        options,
    )
    .await;
    let properties =
        &body["tools"][0]["functionDeclarations"][0]["parametersJsonSchema"]["properties"];
    assert_eq!(properties["x"], json!({}));
    assert_eq!(properties["y"], json!({"not": {}}));
}

#[test]
fn the_thinking_budget_keeps_the_answer_room_of_the_allowance() {
    use dim_agent_capabilities::context::model::{answer_tokens, thinking_tokens};
    for (allowance, answer, thinking) in [
        (1_u64, 1_u64, 0_u64),
        (2_000, 1_000, 1_000),
        (8_192, 4_096, 4_096),
        (16_384, 4_096, 12_288),
        (64_000, 16_000, 48_000),
        (131_072, 32_768, 98_304),
    ] {
        assert_eq!(answer_tokens(allowance), answer, "answer of {allowance}");
        assert_eq!(
            thinking_tokens(allowance),
            thinking,
            "thinking of {allowance}"
        );
        assert_eq!(
            answer_tokens(allowance) + thinking_tokens(allowance),
            allowance
        );
    }
}

#[tokio::test]
async fn a_budget_above_the_thinking_room_keeps_the_allowance_and_the_answer() {
    for (model, allowance, thinking) in [
        ("claude-sonnet-4-5", 64_000.0, 48_000),
        ("claude-opus-4-5-20251101", 64_000.0, 48_000),
        ("claude-sonnet-4-6", 128_000.0, 96_000),
    ] {
        let (body, warnings) = anthropic_body(model, allowance, allowance - 4_000.).await;
        assert_eq!(
            body["thinking"]["budget_tokens"],
            json!(thinking),
            "{model}: {body}"
        );
        assert_eq!(
            body["max_tokens"],
            json!(allowance as u64),
            "{model}: the adapter adds the budget back, so the wire cap is the allowance (#1466): {body}"
        );
        assert!(
            !warnings
                .iter()
                .any(|warning| warning.contains("Unsupported")),
            "{model}: with the budget inside the room the adapter clamps nothing, so the request is not failed before output: {warnings:?}"
        );
    }
}

#[tokio::test]
async fn a_budget_below_the_thinking_room_is_kept() {
    let (body, _) = anthropic_body("claude-sonnet-4-5", 64_000., 8_192.).await;
    assert_eq!(body["thinking"]["budget_tokens"], json!(8192), "{body}");
    assert_eq!(
        body["max_tokens"],
        json!(64_000u64),
        "the adapter adds the budget back, so the wire cap is the allowance (#1466): {body}"
    );
}

#[tokio::test]
async fn no_model_starts_thinking_because_of_the_split() {
    let (body, _) = anthropic_body("claude-sonnet-4-5", 64_000., 0.).await;
    assert_eq!(body["max_tokens"], json!(64_000), "{body}");
    assert!(body.get("thinking").is_none(), "{body}");
    let (body, _) = anthropic_effort("claude-sonnet-4-5", 64_000.).await;
    assert_eq!(body["output_config"], json!({"effort": "high"}), "{body}");
    assert!(body.get("thinking").is_none(), "{body}");
    assert_eq!(body["max_tokens"], json!(64_000), "{body}");
    let (body, _) = anthropic_effort("claude-sonnet-4-6", 128_000.).await;
    assert!(body.get("thinking").is_none(), "{body}");
    assert_eq!(body["max_tokens"], json!(128_000), "{body}");
}

#[tokio::test]
async fn a_bedrock_budget_keeps_the_answer_room() {
    let (body, _) = bedrock_body("claude-sonnet-4-5", 64_000., 60_000.).await;
    assert_eq!(
        body["additionalModelRequestFields"]["thinking"]["budget_tokens"],
        json!(48_000),
        "{body}"
    );
    assert_eq!(
        body["inferenceConfig"]["maxTokens"],
        json!(64_000),
        "{body}"
    );
}

#[tokio::test]
async fn a_gemini_budget_is_the_room_never_above_the_model_maximum() {
    let (body, _) = gemini_body("gemini-2.5-flash", 64_000., 60_000.).await;
    assert_eq!(
        body["generationConfig"]["thinkingConfig"]["thinkingBudget"],
        json!(24_576),
        "{body}"
    );
    assert_eq!(
        body["generationConfig"]["maxOutputTokens"],
        json!(64_000),
        "{body}"
    );
    let (body, _) = gemini_effort("gemini-2.5-flash", 64_000., "none").await;
    assert_eq!(
        body["generationConfig"]["thinkingConfig"]["thinkingBudget"],
        json!(0),
        "{body}"
    );
}

#[tokio::test]
async fn an_effort_only_protocol_carries_no_budget_at_any_allowance() {
    for allowance in [8192.0, 64000.0] {
        let request = request(json!({"maxTokens": allowance, "reasoning": {"effort": "high"}}));
        let prepared = convert(&request, &ProviderKind::OpenaiCompatible, None).unwrap();
        let body = send(prepared.options, "openai").await;
        assert_eq!(body["max_tokens"], json!(allowance as u64), "{body}");
        assert_eq!(body["reasoning_effort"], json!("high"), "{body}");
        for field in ["thinking", "budget_tokens", "thinkingBudget"] {
            assert!(body.get(field).is_none(), "{field}: {body}");
        }
    }
}

#[test]
fn thinking_below_the_protocol_floor_fails_before_http() {
    for (field, config) in [
        (
            "config.reasoning.enabled",
            json!({"maxTokens": 2000, "reasoning": {"enabled": true}}),
        ),
        (
            "config.reasoning.budgetTokens",
            json!({"maxTokens": 2000, "reasoning": {"budgetTokens": 1500}}),
        ),
    ] {
        let Err(error) = convert(&request(config), &ProviderKind::Anthropic, None) else {
            panic!("expected a failure at {field}");
        };
        let message = error.to_string();
        assert!(message.contains(field), "{field}: {message}");
        assert!(
            message.contains("2000"),
            "the allowance is named: {message}"
        );
    }
}

async fn anthropic_body(model: &'static str, allowance: f64, budget: f64) -> (Value, Vec<String>) {
    let config = if budget == 0.0 {
        json!({"maxTokens": allowance})
    } else {
        json!({"maxTokens": allowance, "reasoning": {"budgetTokens": budget}})
    };
    capture_warnings(
        move |url| {
            Arc::new(
                create_anthropic(AnthropicProviderSettings {
                    base_url: Some(url),
                    api_key: Some("test-key".into()),
                    ..AnthropicProviderSettings::default()
                })
                .unwrap()
                .chat(model),
            )
        },
        convert(
            &request_declaring(config, model, Some(json!({"min": 1024}))),
            &ProviderKind::Anthropic,
            None,
        )
        .unwrap()
        .options,
    )
    .await
}

async fn anthropic_effort(model: &'static str, allowance: f64) -> (Value, Vec<String>) {
    capture_warnings(
        move |url| {
            Arc::new(
                create_anthropic(AnthropicProviderSettings {
                    base_url: Some(url),
                    api_key: Some("test-key".into()),
                    ..AnthropicProviderSettings::default()
                })
                .unwrap()
                .chat(model),
            )
        },
        convert(
            &request_declaring(
                json!({"maxTokens": allowance, "reasoning": {"effort": "high"}}),
                model,
                Some(json!({"min": 1024})),
            ),
            &ProviderKind::Anthropic,
            None,
        )
        .unwrap()
        .options,
    )
    .await
}

async fn bedrock_body(model: &'static str, allowance: f64, budget: f64) -> (Value, Vec<String>) {
    let id = format!("anthropic.{model}-20250929-v1:0");
    capture_warnings(
        move |url| {
            Arc::new(
                create_amazon_bedrock(AmazonBedrockProviderSettings {
                    region: Some("us-east-1".into()),
                    api_key: Some(Resolvable::Value(String::new())),
                    access_key_id: Some("access-key".into()),
                    secret_access_key: Some("secret-key".into()),
                    base_url: Some(url),
                    ..AmazonBedrockProviderSettings::default()
                })
                .unwrap()
                .chat(&id),
            )
        },
        convert(
            &request_declaring(
                json!({"maxTokens": allowance, "reasoning": {"budgetTokens": budget}}),
                model,
                Some(json!({"min": 1024})),
            ),
            &ProviderKind::Bedrock,
            None,
        )
        .unwrap()
        .options,
    )
    .await
}

async fn gemini_body(model: &'static str, allowance: f64, budget: f64) -> (Value, Vec<String>) {
    capture_warnings(
        move |url| {
            Arc::new(
                create_google(GoogleProviderSettings {
                    base_url: Some(url),
                    api_key: Some("test-key".into()),
                    ..GoogleProviderSettings::default()
                })
                .unwrap()
                .chat(model),
            )
        },
        convert(
            &request_declaring(
                json!({"maxTokens": allowance, "reasoning": {"budgetTokens": budget}}),
                model,
                Some(json!({"min": 0, "max": 24576})),
            ),
            &ProviderKind::Gemini,
            None,
        )
        .unwrap()
        .options,
    )
    .await
}

async fn gemini_effort(model: &'static str, allowance: f64, effort: &str) -> (Value, Vec<String>) {
    capture_warnings(
        move |url| {
            Arc::new(
                create_google(GoogleProviderSettings {
                    base_url: Some(url),
                    api_key: Some("test-key".into()),
                    ..GoogleProviderSettings::default()
                })
                .unwrap()
                .chat(model),
            )
        },
        convert(
            &request_declaring(
                json!({"maxTokens": allowance, "reasoning": {"effort": effort}}),
                model,
                Some(json!({"min": 0, "max": 24576})),
            ),
            &ProviderKind::Gemini,
            None,
        )
        .unwrap()
        .options,
    )
    .await
}

#[test]
fn a_request_without_an_allowance_keeps_the_budget_it_states() {
    let prepared = convert(
        &request_declaring(
            json!({"reasoning": {"budgetTokens": 8192}}),
            "claude-sonnet-4-5",
            Some(json!({"min": 1024})),
        ),
        &ProviderKind::Anthropic,
        None,
    )
    .unwrap();
    assert!(
        prepared.options.max_output_tokens.is_none(),
        "no allowance was stated, so none is sent"
    );
    let Err(error) = convert(
        &request_declaring_mode(
            json!({"reasoning": {"enabled": true}}),
            "claude-sonnet-4-5",
            Some(json!({"min": 1024})),
            Some("budget"),
            Some(false),
        ),
        &ProviderKind::Bedrock,
        None,
    ) else {
        panic!("expected Bedrock to refuse an enable without a budget");
    };
    assert!(
        error
            .to_string()
            .contains("requires a reasoning budget for Bedrock"),
        "{error}"
    );
}

#[test]
fn a_configured_budget_keeps_todays_validation_text() {
    for (budget, expected) in [
        (json!(500), "invalid integer reasoning budget"),
        (json!(2048.5), "invalid integer reasoning budget"),
    ] {
        let Err(error) = convert(
            &request_declaring(
                json!({"maxTokens": 64000, "reasoning": {"budgetTokens": budget}}),
                "claude-sonnet-4-5",
                Some(json!({"min": 1024})),
            ),
            &ProviderKind::Anthropic,
            None,
        ) else {
            panic!("expected {budget} to be refused");
        };
        let message = error.to_string();
        assert!(message.contains(expected), "{budget}: {message}");
        assert!(
            message.contains("config.reasoning.budgetTokens"),
            "{budget}: {message}"
        );
        assert!(!message.contains("an allowance of"), "{budget}: {message}");
    }
}

#[tokio::test]
async fn a_level_mode_model_is_not_given_a_budget() {
    let request = request_declaring_mode(
        json!({"maxTokens": 64000}),
        "gemini-3-flash-preview",
        Some(json!({"min": 0, "max": 24576})),
        Some("level"),
        Some(true),
    );
    let (body, _) = gemini_capture(request, "gemini-3-flash-preview").await;
    assert!(
        body["generationConfig"].get("thinkingConfig").is_none(),
        "a level-mode model states no budget: {body}"
    );
    assert_eq!(
        body["generationConfig"]["maxOutputTokens"],
        json!(64000),
        "{body}"
    );

    let request = request_declaring_mode(
        json!({"maxTokens": 64000, "reasoning": {"enabled": true, "effort": "high"}}),
        "gemini-3-flash-preview",
        Some(json!({"min": 0, "max": 24576})),
        Some("level"),
        Some(true),
    );
    let (body, _) = gemini_capture(request, "gemini-3-flash-preview").await;
    assert_eq!(
        body["generationConfig"]["thinkingConfig"],
        json!({"thinkingLevel": "high"}),
        "{body}"
    );
    assert_eq!(
        body["generationConfig"]["maxOutputTokens"],
        json!(64000),
        "{body}"
    );
}

#[tokio::test]
async fn a_budget_mode_model_that_thinks_sends_the_room() {
    let request = request_declaring_mode(
        json!({"maxTokens": 64000}),
        "gemini-2.5-flash",
        Some(json!({"min": 0, "max": 24576})),
        Some("budget"),
        Some(true),
    );
    let (body, _) = gemini_capture(request, "gemini-2.5-flash").await;
    assert_eq!(
        body["generationConfig"]["thinkingConfig"]["thinkingBudget"],
        json!(24576),
        "the room is 48,000, lowered to the declared maximum: {body}"
    );
    assert_eq!(
        body["generationConfig"]["maxOutputTokens"],
        json!(64000),
        "{body}"
    );

    let request = request_declaring_mode(
        json!({"maxTokens": 64000, "reasoning": {"effort": "high"}}),
        "gemini-2.5-flash",
        Some(json!({"min": 0, "max": 24576})),
        Some("budget"),
        Some(true),
    );
    let (body, _) = gemini_capture(request, "gemini-2.5-flash").await;
    assert_eq!(
        body["generationConfig"]["thinkingConfig"],
        json!({"thinkingLevel": "high"}),
        "{body}"
    );

    let request = request_declaring_mode(
        json!({"maxTokens": 64000}),
        "gemini-2.5-flash",
        Some(json!({"min": 0, "max": 24576})),
        Some("budget"),
        Some(false),
    );
    let (body, _) = gemini_capture(request, "gemini-2.5-flash").await;
    assert!(
        body["generationConfig"].get("thinkingConfig").is_none(),
        "{body}"
    );
}

async fn gemini_capture(request: ModelRequest, model: &'static str) -> (Value, Vec<String>) {
    capture_warnings(
        move |url| {
            Arc::new(
                create_google(GoogleProviderSettings {
                    base_url: Some(url),
                    api_key: Some("test-key".into()),
                    ..GoogleProviderSettings::default()
                })
                .unwrap()
                .chat(model),
            )
        },
        convert(&request, &ProviderKind::Gemini, None)
            .unwrap()
            .options,
    )
    .await
}

#[tokio::test]
async fn a_derived_gemini_room_below_the_floor_sends_no_budget() {
    let request = request_declaring_mode(
        json!({"maxTokens": 200}),
        "gemini-2.5-pro",
        Some(json!({"min": 128, "max": 32768})),
        Some("budget"),
        Some(true),
    );
    let (body, _) = gemini_capture(request, "gemini-2.5-pro").await;
    assert!(
        body["generationConfig"].get("thinkingConfig").is_none(),
        "the room is 100, below the floor of 128: {body}"
    );

    let request = request_declaring_mode(
        json!({"maxTokens": 1}),
        "gemini-2.5-flash",
        Some(json!({"min": 0, "max": 24576})),
        Some("budget"),
        Some(true),
    );
    let (body, _) = gemini_capture(request, "gemini-2.5-flash").await;
    assert!(
        body["generationConfig"].get("thinkingConfig").is_none(),
        "a room of 0 is not a budget: {body}"
    );

    let request = request_declaring_mode(
        json!({"maxTokens": 2}),
        "gemini-2.5-flash",
        Some(json!({"min": 0, "max": 24576})),
        Some("budget"),
        Some(true),
    );
    let (body, _) = gemini_capture(request, "gemini-2.5-flash").await;
    assert!(
        body["generationConfig"].get("thinkingConfig").is_none()
            || body["generationConfig"]["thinkingConfig"]["thinkingBudget"] != json!(0),
        "thinking is never turned off here: {body}"
    );
}

#[tokio::test]
async fn a_capped_gemini_budget_below_the_floor_is_refused() {
    let request = request_declaring_mode(
        json!({"maxTokens": 200, "reasoning": {"budgetTokens": 4096}}),
        "gemini-2.5-pro",
        Some(json!({"min": 128, "max": 32768})),
        Some("budget"),
        Some(true),
    );
    let prepared = convert(&request, &ProviderKind::Gemini, None);
    let Err(error) = prepared else {
        panic!("expected the capped budget to be refused");
    };
    let message = error.to_string();
    assert!(
        message.contains("config.reasoning.budgetTokens"),
        "the field is named: {message}"
    );
    assert!(message.contains("200"), "the allowance is named: {message}");
    assert!(message.contains("128"), "the floor is named: {message}");

    let request = request_declaring_mode(
        json!({"maxTokens": 64, "reasoning": {"budgetTokens": 64}}),
        "gemini-2.5-pro",
        Some(json!({"min": 128, "max": 32768})),
        Some("budget"),
        Some(true),
    );
    let prepared = convert(&request, &ProviderKind::Gemini, None);
    let Err(error) = prepared else {
        panic!("expected the capped budget to be refused");
    };
    let message = error.to_string();
    assert!(
        message.contains("config.reasoning.budgetTokens"),
        "the field is named: {message}"
    );
    assert!(message.contains("64"), "the allowance is named: {message}");
    assert!(message.contains("32"), "the room is named: {message}");
    assert!(message.contains("128"), "the floor is named: {message}");

    let request = request_declaring_mode(
        json!({"maxTokens": 64000, "reasoning": {"budgetTokens": 64}}),
        "gemini-2.5-pro",
        Some(json!({"min": 128, "max": 32768})),
        Some("budget"),
        Some(true),
    );
    let (body, failure) = gemini_capture_or_error(request, "gemini-2.5-pro").await;
    assert!(
        failure.is_none(),
        "a compact budget keeps its own path: {failure:?}"
    );
    assert_eq!(
        body.map(|body| body["generationConfig"]["thinkingConfig"].clone()),
        Some(json!({"thinkingBudget": 64})),
        "a configured value below the floor is sent as it is"
    );
}

#[tokio::test]
async fn gemini_off_and_dynamic_budgets_are_sent_as_configured() {
    for (configured, sent) in [(-1.0, -1), (0.0, 0)] {
        let request = request_declaring_mode(
            json!({"maxTokens": 64000, "reasoning": {"budgetTokens": configured}}),
            "gemini-2.5-flash",
            Some(json!({"min": 0, "max": 24576})),
            Some("budget"),
            Some(true),
        );
        let (body, _) = gemini_capture(request, "gemini-2.5-flash").await;
        assert_eq!(
            body["generationConfig"]["thinkingConfig"]["thinkingBudget"],
            json!(sent),
            "{configured}: {body}"
        );
    }
}

#[tokio::test]
async fn a_native_gemini_budget_is_not_capped() {
    let request = request_declaring_mode(
        json!({"maxTokens": 64000, "providerOptions": {"gemini": {"thinkingConfig": {"thinkingBudget": 30000}}}}),
        "gemini-2.5-flash",
        Some(json!({"min": 0, "max": 24576})),
        Some("budget"),
        Some(true),
    );
    let (body, _) = gemini_capture(request, "gemini-2.5-flash").await;
    assert_eq!(
        body["generationConfig"]["thinkingConfig"]["thinkingBudget"],
        json!(30000),
        "the native value stands above both the room and the declared maximum: {body}"
    );
}

async fn gemini_capture_or_error(
    request: ModelRequest,
    model: &'static str,
) -> (Option<Value>, Option<String>) {
    let prepared = convert(&request, &ProviderKind::Gemini, None);
    match prepared {
        Ok(prepared) => {
            let (body, _) = capture_warnings(
                move |url| {
                    Arc::new(
                        create_google(GoogleProviderSettings {
                            base_url: Some(url),
                            api_key: Some("test-key".into()),
                            ..GoogleProviderSettings::default()
                        })
                        .unwrap()
                        .chat(model),
                    )
                },
                prepared.options,
            )
            .await;
            (Some(body), None)
        }
        Err(error) => (None, Some(error.to_string())),
    }
}

#[test]
fn the_chatgpt_effort_offer_survives_responses_serialization() {
    let prepared = |model: &str, effort: &str| {
        let mut request = request(json!({"reasoning": {"effort": effort}}));
        request.model_id = model.into();
        convert(
            &request,
            &ProviderKind::OpenaiResponses,
            Some("openai-chatgpt"),
        )
        .unwrap()
        .options
    };
    for model in ["gpt-6.3-astra", "gpt-6.2-sol", "gpt-6-sol"] {
        let accepted = crate::accepted_reasoning_efforts(model)
            .expect("the fixture slugs are constrained by the acceptance table");
        assert!(
            !accepted.is_empty(),
            "the fixture slugs must accept some effort for this test to mean anything"
        );
        for effort in accepted {
            let result = aimux_providers::openai::responses::build_responses_request_body(
                model,
                &prepared(model, effort),
                false,
            )
            .unwrap();
            assert_eq!(result.body["model"], model);
            assert_eq!(
                result.body["reasoning"]["effort"],
                json!(effort),
                "an effort the table accepts must reach the wire unchanged"
            );
            assert!(
                result.warnings.iter().all(|warning| !matches!(
                    warning,
                    aimux_provider::types::Warning::Unsupported { .. }
                )),
                "an effort the table accepts must not fail the turn: {:?}",
                result.warnings
            );
        }
        let rejected = [
            "none", "minimal", "low", "medium", "high", "xhigh", "max", "ultra",
        ]
        .into_iter()
        .find(|effort| !accepted.contains(effort))
        .expect("the acceptance table never covers every candidate");
        let result = aimux_providers::openai::responses::build_responses_request_body(
            model,
            &prepared(model, rejected),
            false,
        )
        .unwrap();
        assert!(
            result.warnings.iter().any(|warning| matches!(
                warning,
                aimux_provider::types::Warning::Unsupported { feature, .. } if feature == "reasoningEffort"
            )),
            "the control effort outside the table must be dropped with a warning: {:?}",
            result.warnings
        );
        assert!(
            result.body["reasoning"]["effort"].is_null(),
            "a rejected effort must not be serialized"
        );
    }
}

#[test]
fn a_response_record_replays_only_on_its_endpoint_and_model() {
    use dim_agent_types::{
        Message, MessageContent, MessagePart, ProviderResponseOutput, RequestMetadata,
    };
    let record = ProviderResponseOutput {
        model_id: "deepseek-flash".into(),
        endpoint: "https://api.deepseek.com/responses".into(),
        items: vec![
            json!({
                "type": "reasoning",
                "id": "r1",
                "summary": [],
                "content": [{"type": "reasoning_text", "text": "分析"}],
                "signature": "sig-中文"
            })
            .as_object()
            .unwrap()
            .clone(),
        ],
    };
    let assistant = Message {
        role: Role::Assistant,
        content: MessageContent::Parts(vec![MessagePart::Text {
            provider_metadata: None,
            text: "答案".into(),
            start_time: None,
            end_time: None,
        }]),
        response_output: Some(record.clone()),
    };
    let mut request = ModelRequest::new(
        "deepseek",
        "deepseek-flash",
        vec![Message::text(Role::User, "q"), assistant.clone()],
    );
    let last_options = |request: &ModelRequest, kind, official| {
        let prepared = convert_on_route(
            request,
            &kind,
            None,
            super::ResponseRoute {
                official_deepseek: official,
            },
        )
        .unwrap();
        prepared
            .options
            .prompt
            .last()
            .and_then(|message| match message {
                LanguageModelMessage::Assistant {
                    provider_options, ..
                } => provider_options.clone(),
                _ => None,
            })
    };

    request.metadata = Some(RequestMetadata {
        web_search: Some(true),
        ..Default::default()
    });
    let declared = last_options(&request, ProviderKind::OpenaiResponses, true)
        .expect("the matching assistant message carries the record");
    assert_eq!(
        declared["deepseek"]["responseOutput"]["items"][0]["signature"],
        "sig-中文"
    );

    request.metadata = Some(RequestMetadata::default());
    for (kind, official) in [
        (ProviderKind::OpenaiResponses, false),
        (ProviderKind::OpenaiChat, false),
    ] {
        let options = last_options(&request, kind, official);
        assert!(
            options.is_none(),
            "{kind:?} off the official route must not replay the record"
        );
    }
    let mut elsewhere = assistant.clone();
    elsewhere.response_output = Some(ProviderResponseOutput {
        endpoint: "https://other.test/responses".into(),
        ..record.clone()
    });
    let mut other_request = request.clone();
    other_request.messages = vec![
        Arc::new(Message::text(Role::User, "q")),
        Arc::new(elsewhere),
    ];
    assert!(
        last_options(&other_request, ProviderKind::OpenaiResponses, true).is_none(),
        "a record that names another endpoint is never replayed"
    );
    request.model_id = "deepseek-chat".into();
    assert!(
        last_options(&request, ProviderKind::OpenaiResponses, true).is_none(),
        "a different model does not replay the record"
    );
}
