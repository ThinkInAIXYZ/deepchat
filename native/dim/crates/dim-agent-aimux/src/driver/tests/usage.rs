use super::*;
use aimux_providers::bedrock::event_stream_decoder::encode_message;
use dim_agent_types::Usage;

async fn streamed_usage(connection: ModelConnection, payload: impl Into<Bytes>) -> Option<Usage> {
    let (fetch, send) = scripted();
    let body = ScriptedBody::default();
    body.push(payload);
    body.close();
    send.send(ScriptedReply {
        status: http::StatusCode::OK,
        headers: headers(if matches!(connection, ModelConnection::Bedrock(_)) {
            "application/vnd.amazon.eventstream"
        } else {
            "text/event-stream"
        }),
        body,
    })
    .unwrap();
    let driver = driver(fetch);
    let stream = driver
        .invoke(Arc::new(request()), connection, CancellationToken::new())
        .await
        .unwrap();
    let mut result = None;
    for chunk in chunks(stream).await {
        if let ModelChunk::Usage(usage) = chunk.unwrap() {
            assert!(result.replace(usage).is_none(), "duplicate usage");
        }
    }
    result
}

fn chat(usage: Value) -> String {
    sse(&[
        json!({"choices":[{"index":0,"delta":{"role":"assistant","content":"hi"}}]}),
        json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
        json!({"choices":[],"usage":usage}),
    ]) + "data: [DONE]\n\n"
}

fn responses(usage: Value) -> String {
    let item = json!({
        "type":"message", "id":"msg_1", "status":"completed", "role":"assistant",
        "content":[{"type":"output_text","text":"hi","annotations":[]}]
    });
    sse(&[
        json!({"type":"response.created","sequence_number":0,"response":{
            "id":"resp_1","object":"response","created_at":1,"model":"test-model",
            "status":"in_progress","output":[]
        }}),
        json!({"type":"response.output_item.added","sequence_number":1,"output_index":0,
            "item":{"type":"message","id":"msg_1","status":"in_progress",
                "role":"assistant","content":[]}}),
        json!({"type":"response.output_text.delta","sequence_number":2,"item_id":"msg_1",
            "output_index":0,"content_index":0,"delta":"hi"}),
        json!({"type":"response.output_item.done","sequence_number":3,"output_index":0,
            "item":item}),
        json!({"type":"response.completed","sequence_number":4,"response":{
            "id":"resp_1","object":"response","created_at":1,"model":"test-model",
            "status":"completed","output":[item],"usage":usage
        }}),
    ])
}

#[tokio::test]
async fn chat_adds_reasoning_only_when_the_reported_total_counts_it_separately() {
    let ModelConnection::Http(mut preset) = connection(ModelProtocol::OpenaiCompatible) else {
        unreachable!()
    };
    preset.preset = Some("xai".into());
    for route in [
        connection(ModelProtocol::Xai),
        ModelConnection::Http(preset),
        connection(ModelProtocol::OpenaiCompatible),
        connection(ModelProtocol::OpenaiChat),
    ] {
        for (total, output) in [
            (Some(135), 103.0),
            (Some(41), 9.0),
            (Some(150), 9.0),
            (None, 9.0),
        ] {
            let mut raw = json!({
                "prompt_tokens":32, "completion_tokens":9,
                "prompt_tokens_details":{"cached_tokens":6},
                "completion_tokens_details":{"reasoning_tokens":94}
            });
            if let Some(total) = total {
                raw["total_tokens"] = json!(total);
            }
            let usage = streamed_usage(route.clone(), chat(raw)).await.unwrap();
            assert_eq!(usage.prompt_tokens, 32.0);
            assert_eq!(usage.completion_tokens, output);
            assert_eq!(usage.total_tokens, 32.0 + output);
            assert_eq!(usage.cache_read_tokens, Some(6.0));
            assert_eq!(usage.reasoning_tokens, Some(94.0));
        }
    }
}

#[tokio::test]
async fn xai_responses_counts_reasoning_once() {
    for (input, output, cached, reasoning, total) in [
        (131, 624, 128, 246, 755),
        (32, 119, 8, 110, 261),
        (32, 9, 8, 110, 151),
    ] {
        let payload = responses(json!({
            "input_tokens":input, "input_tokens_details":{"cached_tokens":cached},
            "output_tokens":output, "output_tokens_details":{"reasoning_tokens":reasoning},
            "total_tokens":total,
        }));
        let usage = streamed_usage(connection(ModelProtocol::XaiResponses), payload)
            .await
            .unwrap();
        assert_eq!(usage.prompt_tokens, f64::from(input));
        assert_eq!(usage.completion_tokens, f64::from(total - input));
        assert_eq!(usage.total_tokens, f64::from(total));
        assert_eq!(usage.cache_read_tokens, Some(f64::from(cached)));
        assert_eq!(usage.reasoning_tokens, Some(f64::from(reasoning)));
    }
}

#[tokio::test]
async fn chat_and_responses_distinguish_missing_details_from_zero() {
    for protocol in [
        ModelProtocol::Xai,
        ModelProtocol::XaiResponses,
        ModelProtocol::OpenaiResponses,
    ] {
        let is_chat = protocol == ModelProtocol::Xai;
        let frames = if is_chat { chat } else { responses };
        assert_eq!(
            streamed_usage(connection(protocol), frames(Value::Null)).await,
            None
        );
        for detail in [None, Some(0.0)] {
            let mut usage = if is_chat {
                json!({"prompt_tokens":32,"completion_tokens":9,"total_tokens":41})
            } else {
                json!({"input_tokens":32,"output_tokens":9,"total_tokens":41})
            };
            if detail.is_some() {
                let (input, output) = if is_chat {
                    ("prompt_tokens_details", "completion_tokens_details")
                } else {
                    ("input_tokens_details", "output_tokens_details")
                };
                usage[input] = json!({"cached_tokens":0});
                usage[output] = json!({"reasoning_tokens":0});
            }
            assert_eq!(
                streamed_usage(connection(protocol), frames(usage)).await,
                Some(Usage::from_token_counts(32.0, 9.0, detail, None, detail)),
                "{protocol:?}",
            );
        }
    }
}

#[tokio::test]
async fn openai_responses_includes_cache_reads_writes_and_reasoning() {
    let payload = responses(json!({
        "input_tokens":15000,
        "input_tokens_details":{"cached_tokens":12000,"cache_write_tokens":3000},
        "output_tokens":45, "output_tokens_details":{"reasoning_tokens":5}, "total_tokens":15045
    }));
    let usage = streamed_usage(connection(ModelProtocol::OpenaiResponses), payload)
        .await
        .unwrap();
    assert_eq!(usage.cache_read_tokens, Some(12000.0));
    assert_eq!(usage.cache_write_tokens, Some(3000.0));
    assert_eq!(usage.reasoning_tokens, Some(5.0));
    assert_eq!(usage.prompt_tokens, 15000.0);
    assert_eq!(usage.completion_tokens, 45.0);
    assert_eq!(usage.total_tokens, 15045.0);
}

#[tokio::test]
async fn alibaba_chat_preserves_only_reported_cache_writes() {
    let ModelConnection::Http(mut preset) = connection(ModelProtocol::OpenaiCompatible) else {
        unreachable!()
    };
    preset.preset = Some("alibaba".into());
    let route = ModelConnection::Http(preset);
    for (details, expected) in [
        (json!({"cached_tokens":2048}), None),
        (json!({"cache_creation_input_tokens":null}), None),
        (json!({"cache_creation_input_tokens":0}), Some(0.0)),
        (
            json!({"cache_creation_input_tokens":null, "cache_write_tokens":0}),
            Some(0.0),
        ),
        (json!({"cache_write_tokens":8}), Some(8.0)),
    ] {
        let payload = chat(json!({
            "prompt_tokens":3019, "completion_tokens":104, "total_tokens":3123,
            "prompt_tokens_details":details,
        }));
        let usage = streamed_usage(route.clone(), payload).await.unwrap();
        assert_eq!(usage.cache_write_tokens, expected, "{details}");
        assert_eq!(usage.total_tokens, 3123.0);
    }
}

fn messages(start: Value, end: Value) -> String {
    sse(&[
        json!({"type":"message_start","message":{"id":"msg_1","type":"message",
                "role":"assistant","content":[],"model":"test-model","usage":start}}),
        json!({"type":"content_block_start","index":0,
                "content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,
                "delta":{"type":"text_delta","text":"hi"}}),
        json!({"type":"content_block_stop","index":0}),
        json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},
                "usage":end}),
        json!({"type":"message_stop"}),
    ])
}

#[tokio::test]
async fn messages_null_cache_updates_preserve_reported_counts() {
    for (first, expected) in [(json!(0), 0), (json!(4), 4), (Value::Null, 0)] {
        let payload = messages(
            json!({"input_tokens":1000,"output_tokens":1,
                "cache_read_input_tokens":first,"cache_creation_input_tokens":first}),
            json!({"output_tokens":45,
                "cache_read_input_tokens":null,"cache_creation_input_tokens":null}),
        );
        let usage = streamed_usage(connection(ModelProtocol::Anthropic), payload)
            .await
            .unwrap();
        assert_cache_counts(&usage, Some((expected, expected)));
    }
}

#[tokio::test]
async fn messages_adds_cache_counts_once_and_preserves_missing_details() {
    for (present, cache, thinking) in [
        (false, None, None),
        (true, None, Some(5)),
        (true, Some((0, 0)), None),
        (true, Some((0, 0)), Some(5)),
        (true, Some((200, 30)), Some(5)),
    ] {
        let mut start = json!({"input_tokens":1000,"output_tokens":1});
        if let Some((read, write)) = cache {
            start["cache_read_input_tokens"] = json!(read);
            start["cache_creation_input_tokens"] = json!(write);
        }
        let mut end = json!({"output_tokens":45});
        if let Some(tokens) = thinking {
            end["output_tokens_details"] = json!({"thinking_tokens":tokens});
        }
        if !present {
            start = Value::Null;
            end = Value::Null;
        }
        let frames = messages(start, end);
        let usage = streamed_usage(connection(ModelProtocol::Anthropic), frames).await;
        if !present {
            assert_eq!(usage, None);
            continue;
        }
        let usage = usage.unwrap();
        assert_cache_counts(&usage, cache);
        assert_eq!(usage.reasoning_tokens, thinking.map(f64::from));
    }
}

fn assert_cache_counts(usage: &Usage, cache: Option<(u32, u32)>) {
    let (read, write) = cache.unwrap_or_default();
    assert_eq!(usage.cache_read_tokens, cache.map(|(r, _)| f64::from(r)));
    assert_eq!(usage.cache_write_tokens, cache.map(|(_, w)| f64::from(w)));
    assert_eq!(usage.prompt_tokens, f64::from(1000 + read + write));
    assert_eq!(usage.completion_tokens, 45.0);
    assert_eq!(usage.total_tokens, f64::from(1000 + read + write + 45));
}

#[tokio::test]
async fn bedrock_adds_cache_counts_once_and_preserves_missing_details() {
    for (present, cache) in [
        (false, None),
        (true, None),
        (true, Some((0, 0))),
        (true, Some((200, 30))),
    ] {
        let mut usage = json!({"inputTokens":1000,"outputTokens":45,"totalTokens":1045});
        if let Some((read, write)) = cache {
            usage["cacheReadInputTokens"] = json!(read);
            usage["cacheWriteInputTokens"] = json!(write);
            usage["totalTokens"] = json!(1045 + read + write);
        }
        let mut metadata = json!({"metrics":{"latencyMs":11}});
        if present {
            metadata["usage"] = usage;
        }
        let frames: Vec<u8> = [
            ("messageStart", json!({"role":"assistant"})),
            (
                "contentBlockDelta",
                json!({"contentBlockIndex":0,"delta":{"text":"hi"}}),
            ),
            ("contentBlockStop", json!({"contentBlockIndex":0})),
            ("messageStop", json!({"stopReason":"end_turn"})),
            ("metadata", metadata),
        ]
        .into_iter()
        .flat_map(|(name, data)| encode_message("event", name, &data.to_string()))
        .collect();
        let route = ModelConnection::Bedrock(BedrockModelConnection {
            base_url: "http://aimux.test".into(),
            network: Default::default(),
            headers: Default::default(),
            auth: BedrockAuth::Bearer("fixture".into()),
        });
        let usage = streamed_usage(route, frames).await;
        if !present {
            assert_eq!(usage, None);
            continue;
        }
        let usage = usage.unwrap();
        assert_cache_counts(&usage, cache);
        assert_eq!(usage.reasoning_tokens, None);
    }
}

#[tokio::test]
async fn generate_content_counts_tool_input_and_treats_omitted_details_as_zero() {
    for details in [None, Some((0, 0)), Some((200, 5))] {
        let mut usage = json!({"promptTokenCount":1200,"toolUsePromptTokenCount":17,
            "candidatesTokenCount":40,"totalTokenCount":1257});
        if let Some((cached, thoughts)) = details {
            usage["cachedContentTokenCount"] = json!(cached);
            usage["thoughtsTokenCount"] = json!(thoughts);
            usage["totalTokenCount"] = json!(1257 + thoughts);
        }
        let payload = sse(&[json!({"candidates":[{"index":0,"content":{
            "role":"model","parts":[{"text":"hi"}]},"finishReason":"STOP"}],
            "usageMetadata":usage})]);
        let usage = streamed_usage(connection(ModelProtocol::Gemini), payload)
            .await
            .unwrap();
        let (cached, thoughts) = details.unwrap_or_default();
        assert_eq!(usage.cache_read_tokens, Some(f64::from(cached)));
        assert_eq!(usage.reasoning_tokens, Some(f64::from(thoughts)));
        assert_eq!(usage.prompt_tokens, 1217.0);
        assert_eq!(usage.completion_tokens, f64::from(40 + thoughts));
        assert_eq!(usage.total_tokens, f64::from(1257 + thoughts));
    }
}

#[tokio::test]
async fn relay_chat_can_recompute_a_consistent_total_without_the_cache() {
    for (prompt, read, omitted_write, total, actual_input) in [
        (4000, 0, 0, 4045, 4000),
        (500, 0, 0, 545, 500),
        (500, 4000, 0, 545, 4500),
        (9000, 4500, 0, 9045, 13500),
        (1024, 1024, 0, 1069, 2048),
        (500, 0, 4000, 545, 4500),
        (9000, 4500, 0, 13545, 13500),
    ] {
        let frames = chat(json!({
            "prompt_tokens":prompt,"completion_tokens":45,"total_tokens":total,
            "prompt_tokens_details":{"cached_tokens":read}
        }));
        let usage = streamed_usage(connection(ModelProtocol::OpenaiCompatible), frames)
            .await
            .unwrap();
        assert_eq!(usage.cache_read_tokens, Some(f64::from(read)));
        assert_eq!(usage.cache_write_tokens, None);
        assert_eq!(usage.total_tokens, f64::from(prompt + 45));
        assert_eq!(
            f64::from(actual_input) - usage.prompt_tokens,
            f64::from(read + omitted_write)
        );
    }
}

#[tokio::test]
async fn relay_chat_preserves_inclusive_totals_but_loses_write_breakdowns() {
    for details in [
        json!({"cached_tokens":200,"cache_write_tokens":30}),
        json!({"cached_tokens":200,"cache_creation_tokens":30}),
        json!({"cached_tokens":200,"cached_creation_tokens":30}),
        json!({"cached_tokens":200,"cache_creation_input_tokens":30}),
        json!({"cached_tokens":200,"cached_creation_tokens":30,"cache_write_tokens":30}),
    ] {
        let frames = chat(json!({
            "prompt_tokens":1230,"completion_tokens":45,"total_tokens":1275,
            "prompt_tokens_details":details,"completion_tokens_details":{"reasoning_tokens":5}
        }));
        let usage = streamed_usage(connection(ModelProtocol::OpenaiCompatible), frames)
            .await
            .unwrap();
        assert_eq!(
            usage,
            Usage::from_token_counts(1230.0, 45.0, Some(200.0), None, Some(5.0))
        );
    }
}

#[tokio::test]
async fn relay_messages_cannot_distinguish_inclusive_input_from_a_large_uncached_suffix() {
    for (input, read, write, normalized) in [
        (500, 4000, 0, 4500),
        (4500, 4000, 0, 8500),
        (9000, 4500, 0, 13500),
        (1024, 1024, 0, 2048),
        (530, 4000, 30, 4560),
        (0, 4500, 0, 4500),
        (4500, 0, 0, 4500),
    ] {
        let frames = messages(
            json!({"input_tokens":input,"output_tokens":1,
                "cache_read_input_tokens":read,"cache_creation_input_tokens":write}),
            json!({"output_tokens":45}),
        );
        let usage = streamed_usage(connection(ModelProtocol::Anthropic), frames)
            .await
            .unwrap();
        assert_eq!(usage.prompt_tokens, f64::from(normalized));
        assert_eq!(usage.cache_read_tokens, Some(f64::from(read)));
        assert_eq!(usage.cache_write_tokens, Some(f64::from(write)));
    }
}

#[tokio::test]
async fn relay_responses_rebuilds_the_total_from_the_visible_counts() {
    for (details, read, total) in [
        (json!({}), None, 196),
        (json!({"cached_tokens":0}), Some(0.0), 196),
        (json!({"cached_tokens":94}), Some(94.0), 213),
    ] {
        let frames = responses(json!({
            "input_tokens":194,"output_tokens":2,"total_tokens":total,
            "input_tokens_details":details,"output_tokens_details":{"reasoning_tokens":1}
        }));
        let usage = streamed_usage(connection(ModelProtocol::OpenaiResponses), frames)
            .await
            .unwrap();
        assert_eq!(usage.cache_read_tokens, read);
        assert_eq!(usage.total_tokens, 196.0);
    }
}

#[tokio::test]
async fn relay_messages_replaces_initial_placeholders_from_the_usage_delta() {
    let frames = messages(
        json!({"input_tokens":0,"output_tokens":0,
            "cache_read_input_tokens":0,"cache_creation_input_tokens":0}),
        json!({"input_tokens":500,"output_tokens":45,
            "cache_read_input_tokens":4000,"cache_creation_input_tokens":30}),
    );
    let usage = streamed_usage(connection(ModelProtocol::Anthropic), frames)
        .await
        .unwrap();
    assert_eq!(
        usage,
        Usage::from_token_counts(4530.0, 45.0, Some(4000.0), Some(30.0), None)
    );
}

#[tokio::test]
async fn relay_chat_write_only_details_do_not_prove_zero_reads() {
    let frames = chat(json!({
        "prompt_tokens":309,"completion_tokens":101,"total_tokens":410,
        "completion_tokens_details":{"reasoning_tokens":71},
        "prompt_tokens_details":{"cache_write_tokens":256}
    }));
    for (protocol, write) in [
        (ModelProtocol::OpenaiChat, Some(256.0)),
        (ModelProtocol::OpenaiCompatible, None),
        (ModelProtocol::Xai, None),
    ] {
        let usage = streamed_usage(connection(protocol), frames.clone())
            .await
            .unwrap();
        assert_eq!(
            usage,
            Usage::from_token_counts(309.0, 101.0, None, write, Some(71.0))
        );
    }
}
