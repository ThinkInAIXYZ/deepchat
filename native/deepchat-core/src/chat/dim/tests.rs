//! Exercise the installed agent through desktop routes and loopback providers.
use crate::{DeepChatCore, schema, tests::make_test_core};
use axum::{
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

async fn provider(
    core: &DeepChatCore,
    serve: impl Fn(Value, HeaderMap) -> Response + Send + Sync + 'static,
) {
    let serve = Arc::new(serve);
    let app = axum::Router::new().route(
        "/v1/chat/completions",
        post(move |headers: HeaderMap, body: String| {
            let serve = serve.clone();
            async move { serve(serde_json::from_str(&body).unwrap(), headers) }
        }),
    );
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    core.providers
        .upsert_provider(
            &json!({"id":"openai","name":"OpenAI","apiType":"openai",
        "enable":true,"custom":false,"baseUrl":format!("http://{addr}/v1")}),
            None,
        )
        .unwrap();
}

fn session(core: &DeepChatCore, title: &str) -> String {
    core.sessions
        .create_session(
            "deepchat",
            title,
            core.sessions.data_dir().to_str(),
            "openai",
            "gpt-4o",
            false,
        )
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .into()
}

async fn wait_until(condition: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(8), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("desktop state did not settle");
}

async fn send(core: &DeepChatCore, sid: &str, text: &str) -> Value {
    core.handle_route(
        "chat.sendMessage",
        &json!({"sessionId":sid,"content":text}),
        1,
    )
    .await
    .unwrap();
    wait_until(|| !core.sessions.has_active_run(sid)).await;
    core.sessions.list_messages(sid, -1).unwrap().pop().unwrap()
}

fn reply(delta: Value, input: u64, output: u64) -> Response {
    let reason = if delta.get("tool_calls").is_some() {
        "tool_calls"
    } else {
        "stop"
    };
    let data = json!({"id":"chatcmpl-1","object":"chat.completion.chunk","created":1,"model":"gpt-4o",
        "choices":[{"index":0,"delta":delta,"finish_reason":reason}],
        "usage":{"prompt_tokens":input,"completion_tokens":output,"total_tokens":input+output}});
    (
        [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
        format!("data: {data}\n\ndata: [DONE]\n\n"),
    )
        .into_response()
}

fn call(i: usize, id: &str, name: &str, input: Value) -> Value {
    json!({"index":i,"id":id,"type":"function","function":{"name":name,"arguments":input.to_string()}})
}

#[cfg(unix)]
async fn cli_request(core: &Arc<DeepChatCore>, path: &str) -> reqwest::RequestBuilder {
    core.start_background_services();
    wait_until(|| core.cli.descriptor_path().exists()).await;
    reqwest::Client::builder()
        .unix_socket(core.cli.socket_path().to_owned())
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap()
        .post(format!("http://localhost/v1/{path}"))
        .bearer_auth(core.cli.token_for_test())
}

#[tokio::test]
async fn cli_streams_model_deltas_and_targeted_run_snapshots_before_the_result() {
    let dir = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(dir.path());
    provider(&core, |body, _| {
        if body["messages"][0]["content"] != "burst" {
            return reply(json!({"content":"streamed"}), 14, 3);
        }
        let delta = json!({"id":"chatcmpl-1","object":"chat.completion.chunk","created":1,
            "model":"gpt-4o","choices":[{"index":0,"delta":{"content":"x"},"finish_reason":null}]});
        let mut end = delta.clone();
        end["choices"][0] = json!({"index":0,"delta":{},"finish_reason":"stop"});
        let batch = format!("data: {delta}\n\n").repeat(512);
        (
            [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
            format!("{batch}data: {end}\n\ndata: [DONE]\n\n"),
        )
            .into_response()
    })
    .await;
    core.start_background_services();
    wait_until(|| core.cli.descriptor_path().exists()).await;
    let stream = |args: &[&str]| {
        let mut args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        args.extend([
            "--jsonl".into(),
            "--user-data-dir".into(),
            dir.path().display().to_string(),
            "--timeout".into(),
            "15000".into(),
        ]);
        async move {
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            let code = deepchat_cli::run_cli_with_io(
                &args,
                deepchat_cli::CliIo {
                    env: Default::default(),
                    discovery: Default::default(),
                    stdin: std::io::Cursor::new(b"burst".to_vec()),
                    stdout: &mut stdout,
                    stderr: &mut stderr,
                    request_id: Some("req".into()),
                    install_signal_handlers: false,
                },
            )
            .await;
            assert_eq!(
                code,
                deepchat_cli::CliExitCode::Success,
                "{}",
                String::from_utf8_lossy(&stderr)
            );
            let mut records: Vec<Value> = std::str::from_utf8(&stdout)
                .unwrap()
                .lines()
                .map(|s| serde_json::from_str(s).unwrap())
                .collect();
            let result = records.pop().unwrap();
            assert_eq!(result["ok"], true, "{result}");
            for (seq, event) in records.iter().enumerate() {
                assert_eq!(event["sequence"], seq);
                assert_eq!(event["requestId"], "req");
            }
            (records, result["result"].clone())
        }
    };
    let (events, result) = stream(&[
        "model",
        "invoke",
        "--provider",
        "openai",
        "--model",
        "gpt-4o",
        "--stdin",
    ])
    .await;
    assert!(events.iter().all(|event| event["event"] == "models.invoke"));
    let text: String = events
        .iter()
        .filter(|e| e["data"]["type"] == "text_delta")
        .map(|e| e["data"]["text"].as_str().unwrap())
        .collect();
    assert_eq!(text, "x".repeat(512));
    assert_eq!(text, result["text"]);
    assert_eq!(
        events.last().unwrap()["data"]["reason"],
        result["finishReason"]
    );

    let run = core
        .handle_route(
            "sessions.runDetached",
            &json!({
                "providerId":"openai","modelId":"gpt-4o","prompt":"hello"
            }),
            1,
        )
        .await
        .unwrap();
    let (events, result) = stream(&[
        "run",
        "watch",
        "--run",
        run["runId"].as_str().unwrap(),
        "--limit",
        "1",
    ])
    .await;
    assert!(events.iter().all(|e| e["runId"] == run["runId"]));
    let last = events.last().unwrap();
    assert_eq!(last["event"], "runs.snapshot");
    assert_eq!(last["cursor"], result["lastCursor"]);
    assert_eq!(last["data"]["run"]["phase"], "terminal");
    assert_eq!(last["data"]["run"]["messages"].as_array().unwrap().len(), 1);
    core.shutdown();
}

#[tokio::test]
async fn reconnecting_to_a_finished_run_is_isolated_from_the_next_turn() {
    let dir = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(dir.path());
    provider(&core, |_, _| {
        reply(json!({"content":"first answer"}), 12, 2)
    })
    .await;
    let run = core
        .handle_route(
            "sessions.runDetached",
            &json!({"providerId":"openai","modelId":"gpt-4o","prompt":"first prompt"}),
            1,
        )
        .await
        .unwrap();
    let sid = run["sessionId"].as_str().unwrap();
    wait_until(|| !core.sessions.has_active_run(sid)).await;
    let query = json!({"runId":run["runId"]});
    let first = core.handle_route("runs.get", &query, 1).await.unwrap();
    assert_eq!(first["phase"], "terminal");
    assert_eq!(first["messages"][1]["text"], "first answer");

    assert_eq!(first["providerId"], "openai");
    assert_eq!(first["modelId"], "gpt-4o");
    let endpoint = core
        .providers
        .get_provider("openai")
        .unwrap()
        .unwrap()
        .base_url;
    core.providers
        .upsert_provider(
            &json!({"id":"other","name":"Other","apiType":"openai",
            "enable":true,"custom":true,"baseUrl":endpoint}),
            None,
        )
        .unwrap();
    let changed = core
        .handle_route(
            "sessions.setModel",
            &json!({"sessionId":sid,"providerId":"other","modelId":"gpt-4o-mini"}),
            1,
        )
        .await
        .unwrap();
    assert_eq!(changed["session"]["providerId"], "other");
    assert_eq!(changed["session"]["modelId"], "gpt-4o-mini");

    core.handle_route(
        "chat.sendMessage",
        &json!({"sessionId":sid,"content":"next prompt"}),
        1,
    )
    .await
    .unwrap();
    assert!(core.sessions.has_active_run(sid));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let result = tokio::time::timeout(Duration::from_secs(2), core.chat.watch_run(&query, tx))
        .await
        .expect("a finished run must close on reconnect")
        .unwrap();
    let event = rx.recv().await.unwrap();
    assert_eq!(event["event"], "runs.snapshot");
    assert_eq!(event["cursor"], result["lastCursor"]);
    assert_eq!(event["data"]["run"], first);
    assert!(rx.recv().await.is_none());

    let cancel = core.handle_route("runs.cancel", &query, 1).await.unwrap();
    assert_eq!(cancel["cancelRequested"], false);
    assert_eq!(cancel["status"], "idle");
    wait_until(|| !core.sessions.has_active_run(sid)).await;
    let page = core
        .handle_route(
            "runs.get",
            &json!({
                "runId":run["runId"], "limit":1, "cursor":{"orderSeq":9999,"id":"later"}
            }),
            1,
        )
        .await
        .unwrap();
    assert_eq!(page["messages"], json!([first["messages"][1]]));
    assert_eq!(page["hasMore"], true);
    let older = core
        .handle_route(
            "runs.get",
            &json!({
                "runId":run["runId"], "cursor":page["nextCursor"]
            }),
            1,
        )
        .await
        .unwrap();
    assert_eq!(older["messages"], json!([first["messages"][0]]));
    assert_eq!(older["hasMore"], false);
    core.shutdown();
}

#[cfg(unix)]
#[tokio::test]
async fn cli_vertex_stream_reports_usage_before_stop() {
    let dir = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(dir.path());
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let app = axum::Router::new().route("/models/gemini:streamGenerateContent", post(|| async {
        let data = json!({
            "candidates":[{"content":{"parts":[{"text":"answer"}]},"finishReason":"STOP"}],
            "usageMetadata":{"promptTokenCount":12,"candidatesTokenCount":2,"totalTokenCount":14}
        });
        ([(axum::http::header::CONTENT_TYPE, "text/event-stream")], format!("data: {data}\n\n"))
    }));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    core.providers
        .upsert_provider(
            &json!({"id":"vertex","name":"Vertex AI","apiType":"vertex",
            "enable":true,"custom":false,"baseUrl":format!("http://{addr}")}),
            None,
        )
        .unwrap();
    let body = cli_request(&core, "stream").await.json(&json!({
        "id":"req","method":"models.invoke","params":{
            "providerId":"vertex","modelId":"gemini","messages":[{"role":"user","content":"hello"}]
        }
    })).send().await.unwrap().text().await.unwrap();
    let records: Vec<Value> = body
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(records.len(), 4, "{body}");
    assert_eq!(records[0]["data"]["type"], "text_delta");
    assert_eq!(records[1]["data"]["type"], "usage");
    assert_eq!(records[1]["data"]["usage"]["totalTokens"], 14);
    assert_eq!(records[2]["data"]["type"], "stop");
    assert_eq!(records[3]["result"]["usage"], records[1]["data"]["usage"]);
    core.shutdown();
}

#[cfg(unix)]
#[tokio::test]
async fn cli_ocr_validates_the_uploaded_bytes_without_persisting_an_artifact() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let dir = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(dir.path());
    // Exercise the real OCR format check without starting platform-specific Vision services.
    let bytes = b"invalid image";
    let request = json!({"id":"ocr", "method":"ocr.extractUpload", "params":{"mimeType":"image/png","dataBase64":"!"}});
    let response: Value = cli_request(&core, "upload")
        .await
        .header(
            "x-deepchat-upload-request",
            URL_SAFE_NO_PAD.encode(request.to_string()),
        )
        .body(bytes.as_slice())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(response["ok"], false, "{response}");
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("unsupported_format:")
    );
    assert!(
        !dir.path()
            .join("artifacts")
            .read_dir()
            .into_iter()
            .flatten()
            .any(|f| f
                .unwrap()
                .path()
                .extension()
                .is_some_and(|ext| ext == "bin"))
    );
    core.shutdown();
}

/// Exposes non-fixed mock `read_file` / `write_file` tools alongside product tools
/// for scripted unit tests that install a custom `set_tool_executor` mock.
fn install_mock_file_tools(core: &DeepChatCore) {
    let tools = core.tools.clone();
    let sessions = core.sessions.clone();
    core.chat.set_tool_lister(Arc::new(move |sid, mode| {
        let orch = sessions.is_orchestration_allowed(sid, mode).is_ok();
        let img = sessions.resolve_image_generation_target(Some(sid)).is_some();
        let vid = sessions.resolve_video_generation_target(Some(sid)).is_some();
        let mut defs: Vec<crate::llm::ToolDefinition> = tools
            .list_builtin_tool_definitions_for_capabilities(mode, orch, img, vid)
            .into_iter()
            .filter_map(|v| {
                let func = v.get("function")?;
                Some(crate::llm::ToolDefinition {
                    name: func.get("name")?.as_str()?.to_string(),
                    description: func
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    parameters: func
                        .get("parameters")
                        .cloned()
                        .unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
                })
            })
            .collect();
        defs.push(crate::llm::ToolDefinition {
            name: "read_file".into(),
            description: "Mock read_file for scripted concurrency/lifecycle tests".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}),
        });
        defs.push(crate::llm::ToolDefinition {
            name: "write_file".into(),
            description: "Mock write_file for scripted concurrency/lifecycle tests".into(),
            parameters: json!({"type":"object","properties":{"path":{"type":"string"},"content":{"type":"string"}},"required":["path","content"]}),
        });
        defs
    }));
}

#[tokio::test]
async fn concurrent_tools_settle_in_call_order_without_lost_blocks() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    install_mock_file_tools(&core);
    let count = Arc::new(AtomicUsize::new(0));
    let step = count.clone();
    provider(&core, move |_, _| {
        if step.fetch_add(1, Ordering::SeqCst) == 0 {
            return reply(
                json!({"tool_calls":[call(0,"first","read_file",json!({"path":"a"})),
                call(1,"second","read_file",json!({"path":"b"}))]}),
                21,
                7,
            );
        }
        reply(json!({"content":"Done"}), 42, 5)
    })
    .await;
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    core.chat.set_tool_executor(Arc::new(move |_, id, _, _| {
        let both = barrier.clone();
        Box::pin(async move {
            tokio::time::timeout(Duration::from_secs(2), both.wait())
                .await
                .map_err(|_| "serial execution")?;
            if id == "first" {
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
            Ok(format!("finished-{id}"))
        })
    }));
    let sid = session(&core, "Parallel");
    let message = send(&core, &sid, "Read both files").await;
    let blocks: Vec<Value> = serde_json::from_str(message["content"].as_str().unwrap()).unwrap();
    assert_eq!(message["status"], "sent", "{blocks:?}");
    let calls: Vec<_> = blocks
        .iter()
        .filter(|b| b["type"] == "tool_call")
        .map(|b| &b["tool_call"])
        .collect();
    assert_eq!(calls.len(), 2, "{blocks:?}");
    assert_eq!(calls[0]["response"], "finished-first");
    assert_eq!(calls[1]["response"], "finished-second");
    assert_eq!(count.load(Ordering::SeqCst), 2);
    core.shutdown_async().await;
}

#[tokio::test]
async fn title_uses_assistant_model_after_completion_and_preserves_renames() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    provider(&core, move |body, _| {
        let title = body["model"] == "title-model" || body["model"] == "agent-title-model";
        log.lock().unwrap().push(body);
        reply(
            json!({"content":if title {"A precise title"}else{"A long answer"}}),
            10,
            5,
        )
    })
    .await;
    core.sessions
        .database(|db| {
            schema::set_app_setting(
                db,
                "assistantModel",
                &json!({"providerId":"openai","modelId":"title-model"}),
                false,
            )
        })
        .unwrap();
    let sid = session(&core, "New Chat");
    let message = send(&core, &sid, "Describe this plan").await;
    assert_eq!(message["status"], "sent", "{message}");
    wait_until(|| core.sessions.get_session(&sid).unwrap().unwrap()["title"] != "New Chat").await;
    assert_eq!(
        core.sessions.get_session(&sid).unwrap().unwrap()["title"],
        "A precise title"
    );
    core.sessions
        .update_session_title(&sid, "Manual name")
        .unwrap();
    send(&core, &sid, "follow up").await;
    core.handle_route(
        "config.updateDeepChatAgent",
        &json!({"agentId":"deepchat","updates":{"config":{
            "assistantModel":{"providerId":"openai","modelId":"agent-title-model"}
        }}}),
        1,
    )
    .await
    .unwrap();
    let agent_sid = session(&core, "New Chat");
    send(&core, &agent_sid, "Another conversation").await;
    wait_until(|| {
        core.sessions.get_session(&agent_sid).unwrap().unwrap()["title"] == "A precise title"
    })
    .await;
    core.shutdown_async().await;
    assert_eq!(
        core.sessions.get_session(&sid).unwrap().unwrap()["title"],
        "Manual name"
    );
    let models: Vec<_> = requests
        .lock()
        .unwrap()
        .iter()
        .map(|r| r["model"].clone())
        .collect();
    assert_eq!(
        models,
        [
            "gpt-4o",
            "title-model",
            "gpt-4o",
            "gpt-4o",
            "agent-title-model"
        ]
    );
}

#[tokio::test]
async fn oauth_401_uses_rotated_lease_only_for_the_same_account() {
    for mode in ["system", "none"] {
        let tmp = tempfile::tempdir().unwrap();
        let (core, events) = make_test_core(tmp.path());
        core.handle_route("config.setProxyMode", &json!({"mode":mode}), 1)
            .await
            .unwrap();
        let oauth = core.oauth.clone();
        let set = move |id: &str, token: &str| {
            oauth
                .save_tokens(
                    "chatgpt",
                    "authenticated",
                    &serde_json::from_value(json!({
                        "accessToken":token,"accountId":id,"planUsageEnabled":true
                    }))
                    .unwrap(),
                )
                .unwrap()
        };
        set("one", "private-initial");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let auth = requests.clone();
        provider(&core, move |_, headers| {
            let mut log = auth.lock().unwrap();
            log.push(headers["authorization"].to_str().unwrap().to_owned());
            match log.len() {
                1 => set("one", "private-new"),
                2 => return reply(json!({"content":"recovered"}), 12, 7),
                _ => set("two", "private-other"),
            }
            (
                StatusCode::UNAUTHORIZED,
                axum::Json(json!({"error": {
                    "message": "private-server-body",
                    "type": "authentication_error",
                }})),
            )
                .into_response()
        })
        .await;
        let sid = session(&core, "Account");
        let first = send(&core, &sid, "One").await;
        assert_eq!(first["status"], "sent", "{first}");
        let second = send(&core, &sid, "Two").await;
        assert_eq!(second["status"], "error", "{second}");
        assert_eq!(
            *requests.lock().unwrap(),
            [
                "Bearer private-initial",
                "Bearer private-new",
                "Bearer private-new"
            ],
            "{second}"
        );
        assert!(!format!("{:?}", events.lock().unwrap()).contains("private-"));
        let traces = core
            .handle_route(
                "sessions.listMessageTraces",
                &json!({"messageId": first["id"]}),
                1,
            )
            .await
            .unwrap();
        assert!(!traces.to_string().contains("private-"));
        let attempts = traces["traces"].as_array().unwrap();
        assert_eq!(attempts.len(), 2, "{traces}");
        for (index, trace) in attempts.iter().enumerate() {
            assert_eq!(trace["requestSeq"], index + 1);
            assert_eq!(trace["physicalAttempt"], index + 1);
            assert_eq!(trace["logicalRound"], 1);
            let body: Value = serde_json::from_str(trace["bodyJson"].as_str().unwrap()).unwrap();
            assert_eq!(body["failed"], index == 0);
        }
        let leaked: i64 = core.sessions.database(|db| {
            db.query_row(
                "SELECT count(*) FROM deepchat_dim_events WHERE instr(CAST(record AS TEXT),'private-')>0",
                [], |row| row.get(0),
            ).map_err(|e| e.to_string())
        }).unwrap();
        assert_eq!(leaked, 0);
        core.shutdown_async().await;
    }
}

fn metadata(row: &Value) -> Value {
    serde_json::from_str(row["metadata"].as_str().unwrap()).unwrap()
}

async fn append_runtime_event(chat: &super::ChatService, sid: &str, text: &str) {
    let host = chat.dim.host().await.unwrap();
    let session = host.agent.get_session(&super::sha256_hex(sid)).unwrap();
    let line = session.line(dim_agent_types::ROOT_BRANCH_ID).unwrap();
    let context = line.context();
    context
        .input(dim_agent_types::InputMessageData {
            submission_id: Some("desktop-event".into()),
            blocks: vec![dim_agent_capabilities::context::block::raw(
                text.into(),
                None,
            )],
            ..Default::default()
        })
        .await
        .unwrap();
    context.wait_dispatched(line.sequence()).await.unwrap();
}

#[tokio::test]
async fn skill_drafts_require_desktop_review_of_the_current_revision() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    let sid = session(&core, "Reusable workflow");
    let doc = "---\nname: release-notes\ndescription: Prepare release notes\n---\nGroup changes.";
    let alias = doc.replace("release-notes", "release--notes");
    let action = Arc::new(Mutex::new(Some(json!({"action":"create","content":alias}))));
    let next = action.clone();
    let suggestions = Arc::new(Mutex::new(Vec::new()));
    let observed = suggestions.clone();
    provider(&core, move |body, _| {
        let Some(input) = next.lock().unwrap().take() else {
            return reply(json!({"content":"Done"}), 22, 2);
        };
        observed
            .lock()
            .unwrap()
            .push(body["messages"].to_string().contains("skill-drafts"));
        let tool = if body["tools"][0]["function"]["name"] == "run_js" {
            let code = format!("return await tools.call('skill_manage', {input})");
            call(0, "add", "run_js", json!({"title":"Add notes","code":code}))
        } else {
            call(0, "draft", "skill_manage", input)
        };
        reply(json!({"tool_calls":[tool]}), 15, 3)
    })
    .await;
    core.handle_route(
        "sessions.setPermissionMode",
        &json!({"sessionId":sid,"mode":"full_access"}),
        1,
    )
    .await
    .unwrap();
    // A missing library package can still have an assignment under its catalog name.
    core.handle_route(
        "skills.setAssignments",
        &json!({"agentId":"deepchat","skillNames":["release-notes"]}),
        1,
    )
    .await
    .unwrap();
    let rejected = send(&core, &sid, "Draft release--notes").await;
    assert!(
        message_blocks(&core, rejected["id"].as_str().unwrap())
            .iter()
            .any(|b| b["tool_call"]["name"] == "skill_manage" && b["status"] == "error")
    );
    *action.lock().unwrap() = Some(json!({"action":"create","content":doc}));
    let answer = send(&core, &sid, "Draft a release notes skill").await;
    let blocks = message_blocks(&core, answer["id"].as_str().unwrap());
    let call = blocks
        .iter()
        .find(|b| b["tool_call"]["name"] == "skill_manage")
        .unwrap_or_else(|| panic!("Missing draft: {blocks:?}"));
    assert_eq!(call["status"], "success", "{blocks:?}");
    let result: Value =
        serde_json::from_str(call["tool_call"]["response"].as_str().unwrap()).unwrap();
    let id = &result["draftId"];
    let view = json!({"sessionId":sid,"draftId":id,"action":"view"});
    let route = "skills.reviewDraft";
    let first = core.handle_route(route, &view, 1).await.unwrap();
    assert_eq!(first["files"], json!({"SKILL.md":doc}));
    let mut other = view.clone();
    other["sessionId"] = json!(session(&core, "Other"));
    assert_eq!(
        core.handle_route(route, &other, 1).await.unwrap()["status"],
        "unavailable"
    );
    let mut install =
        json!({"sessionId":sid,"draftId":id,"action":"install","revision":first["revision"]});
    *action.lock().unwrap() = Some(json!({
        "action":"write_file","draftId":id,"filePath":"references/list.txt","fileContent":"New items"
    }));
    core.handle_route(
        "config.setSkillDraftSuggestions",
        &json!({"enabled":true}),
        1,
    )
    .await
    .unwrap();
    core.handle_route(
        "sessions.setToolMode",
        &json!({"sessionId":sid,"override":"code"}),
        1,
    )
    .await
    .unwrap();
    let edited = send(&core, &sid, "Add a checklist").await;
    assert_eq!(edited["status"], "sent");
    assert_eq!(*suggestions.lock().unwrap(), [false, false, true]);
    assert!(!edited["content"].as_str().unwrap().contains("skill-drafts"));
    assert!(
        message_blocks(&core, edited["id"].as_str().unwrap())
            .iter()
            .any(|b| b["tool_call"]["parentCallId"] == "add" && b["status"] == "success")
    );
    assert_eq!(
        core.handle_route(route, &install, 1).await.unwrap()["status"],
        "changed"
    );
    let root = tmp.path().join("skills/release-notes");
    assert!(!root.exists());
    core.shutdown_async().await;
    core.storage.shutdown();
    drop(core);

    let (core, _) = make_test_core(tmp.path());
    let latest = core.handle_route(route, &view, 1).await.unwrap();
    assert_eq!(
        latest["files"],
        json!({"SKILL.md":doc,"references/list.txt":"New items"})
    );
    install["revision"] = latest["revision"].clone();
    assert_eq!(
        core.handle_route(route, &install, 1).await.unwrap()["status"],
        "conflict"
    );
    assert!(!root.exists());
    core.handle_route(
        "skills.setAssignments",
        &json!({"agentId":"deepchat","skillNames":[]}),
        1,
    )
    .await
    .unwrap();
    assert_eq!(
        core.handle_route(route, &install, 1).await.unwrap()["status"],
        "installed"
    );
    assert_eq!(std::fs::read_to_string(root.join("SKILL.md")).unwrap(), doc);
    assert_eq!(
        std::fs::read_to_string(root.join("references/list.txt")).unwrap(),
        "New items"
    );
    assert_eq!(
        core.handle_route(route, &view, 1).await.unwrap()["status"],
        "unavailable"
    );
    let assigned = core
        .handle_route("skills.listPublic", &json!({"agentId":"deepchat"}), 1)
        .await
        .unwrap();
    let skill = assigned["skills"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "release-notes")
        .unwrap();
    assert_eq!(skill["enabled"], false);
    assert_eq!(skill["sourceType"], "created");
    core.shutdown_async().await;
}

#[tokio::test]
async fn skill_steer_uses_the_admitted_library_until_the_next_run() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    let sid = session(&core, "Skills");
    let root = tmp.path().join("electron-skills");
    let mut library = json!({});
    for name in ["selected", "extra", "replaced", "other"] {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), format!("body-{name}")).unwrap();
        library[name] = json!({"canonicalPath": dir});
    }
    let state = json!({"version":3, "skills":library, "agents":{
        "deepchat":{"bindings":{
            "selected":{"assigned":true}, "extra":{"assigned":true}, "replaced":{"assigned":true}
        }},
        "elsewhere":{"bindings":{"other":{"assigned":true}}}
    }});
    core.sessions
        .database(|db| {
            schema::set_app_setting(db, "skillsPath", &json!(root), false)?;
            schema::set_app_setting(db, "skills.managementState", &state, false)
        })
        .unwrap();
    let chosen = core
        .handle_route(
            "skills.setActive",
            &json!({
                "conversationId":sid,"skills":["selected","other"]
            }),
            1,
        )
        .await
        .unwrap();
    assert_eq!(chosen["skills"], json!(["selected"]));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    provider(&core, move |body, _| {
        let mut log = log.lock().unwrap();
        log.push(body["messages"].to_string());
        if log.len() == 1 {
            reply(
                json!({"tool_calls":[call(0, "read", "read_file", json!({"path":"a"}))]}),
                10,
                2,
            )
        } else {
            reply(json!({"content":"Done"}), 10, 2)
        }
    })
    .await;
    let chat = Arc::downgrade(&core.chat);
    let skills = core.skills.clone();
    install_mock_file_tools(&core);
    core.chat.set_tool_executor(Arc::new(move |sid, _, _, _| {
        let chat = chat.upgrade().unwrap();
        let skills = skills.clone();
        let path = root.join("replaced/SKILL.md");
        Box::pin(async move {
            std::fs::write(path, "body-new").unwrap();
            skills
                .handle_route(
                    "skills.setAssignments",
                    &json!({
                        "agentId":"deepchat","skillNames":["extra","replaced"]
                    }),
                )
                .await
                .unwrap()?;
            chat.steer_active_turn(
                &sid,
                &json!({
                    "text":"Continue", "activeSkills":["extra","replaced","other"]
                }),
                None,
            )?;
            Ok("Read".into())
        })
    }));
    assert_eq!(send(&core, &sid, "Begin").await["status"], "sent");
    assert_eq!(send(&core, &sid, "Next").await["status"], "sent");
    core.shutdown_async().await;
    let log = requests.lock().unwrap();
    assert_eq!(log.len(), 3);
    for (i, body) in log.iter().enumerate() {
        assert_eq!(body.contains("body-selected"), i < 2);
        assert_eq!(body.contains("body-extra"), i > 0);
        assert_eq!(body.contains("body-new"), i == 2);
        assert!(!body.contains("body-other") && !body.contains("body-replaced"));
    }
}

fn projects_with_notes(core: &DeepChatCore) -> std::path::PathBuf {
    let source = core.sessions.data_dir();
    let dest = source.join("other");
    for (root, body) in [(&source, "source-rules"), (&dest, "destination-rules")] {
        let dir = root.join(".agents/skills/notes");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), body).unwrap();
    }
    dest
}

#[tokio::test]
async fn retry_after_a_move_keeps_the_message_without_selecting_a_namesake() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    let sid = session(&core, "Retry");
    let dest = projects_with_notes(&core);
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    provider(&core, move |body, _| {
        log.lock().unwrap().push(body["messages"].to_string());
        reply(json!({"content":"Done"}), 8, 2)
    })
    .await;
    let input = json!({"text":"Read", "inlineItems":[{"type":"skill","skillName":"notes"}]});
    core.chat.send_message(&sid, &input, vec![]).unwrap();
    wait_until(|| !core.sessions.has_active_run(&sid)).await;
    let before = core.sessions.list_messages(&sid, -1).unwrap();
    core.handle_route(
        "sessions.setProjectDir",
        &json!({"sessionId":sid,"projectDir":dest}),
        1,
    )
    .await
    .unwrap();
    core.chat
        .regenerate_turn(&sid, before[1]["id"].as_str())
        .await
        .unwrap();
    wait_until(|| !core.sessions.has_active_run(&sid)).await;
    let after = core.sessions.list_messages(&sid, -1).unwrap();
    assert_eq!(after[0], before[0]);
    assert_eq!(after[1]["status"], "sent");
    core.shutdown_async().await;
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].contains("source-rules"));
    assert!(!requests[1].contains("source-rules") && !requests[1].contains("destination-rules"));
}

#[tokio::test]
async fn steer_after_a_move_defers_the_new_project_skill_until_the_next_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    let sid = session(&core, "Steer");
    let dest = projects_with_notes(&core);
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    provider(&core, move |body, _| {
        let mut log = log.lock().unwrap();
        log.push(body["messages"].to_string());
        if log.len() == 1 {
            reply(
                json!({"tool_calls":[call(0,"read","read_file",json!({"path":"a"}))]}),
                8,
                2,
            )
        } else {
            reply(json!({"content":"Done"}), 8, 2)
        }
    })
    .await;
    let weak = Arc::downgrade(&core);
    install_mock_file_tools(&core);
    core.chat.set_tool_executor(Arc::new(move |sid, _, _, _| {
        let core = weak.upgrade().unwrap();
        let dest = dest.clone();
        Box::pin(async move {
            core.handle_route(
                "sessions.setProjectDir",
                &json!({"sessionId":sid,"projectDir":dest}),
                1,
            )
            .await?;
            core.handle_route(
                "skills.setActive",
                &json!({"conversationId":sid,"skills":["notes"]}),
                1,
            )
            .await?;
            let queued = core
                .handle_route(
                    "sessions.queuePendingInput",
                    &json!({
                        "sessionId":sid, "content":{"text":"Steer now",
                         "inlineItems":[{"type":"skill","skillName":"notes"}],
                         "files":[{"name":"file.txt","content":"attachment-body"}]}
                    }),
                    1,
                )
                .await?;
            core.handle_route(
                "sessions.convertPendingInputToSteer",
                &json!({
                    "sessionId":sid,"itemId":queued["item"]["id"]
                }),
                1,
            )
            .await?;
            Ok("Read".into())
        })
    }));
    assert_eq!(send(&core, &sid, "Start").await["status"], "sent");
    assert_eq!(send(&core, &sid, "Next").await["status"], "sent");
    core.shutdown_async().await;
    let log = requests.lock().unwrap();
    assert_eq!(log.len(), 3);
    assert!(log[1].contains("Steer now") && log[1].contains("attachment-body"));
    for (i, body) in log.iter().enumerate() {
        assert!(!body.contains("source-rules"));
        assert_eq!(body.contains("destination-rules"), i == 2);
    }
}

#[tokio::test]
async fn move_after_claim_cannot_select_the_destination_skill() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    let sid = session(&core, "Claim");
    let dest = projects_with_notes(&core);
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    provider(&core, move |body, _| {
        log.lock().unwrap().push(body["messages"].to_string());
        reply(json!({"content":"Done"}), 8, 2)
    })
    .await;
    let weak = Arc::downgrade(&core);
    core.sessions
        .set_chat_trigger(Arc::new(move |sid, payload, _| {
            let core = weak.upgrade().unwrap();
            // Move exactly between the claim and the start of the turn.
            core.sessions.database(|db| {
                let tx = db.unchecked_transaction().unwrap();
                crate::sessions::set_session_project_dir(&tx, &sid, dest.to_str(), 1)?;
                tx.commit().map_err(|e| e.to_string())
            })?;
            core.chat.send_message(&sid, &payload, vec![])
        }));
    core.handle_route(
        "sessions.queuePendingInput",
        &json!({
            "sessionId":sid, "content":{"text":"Queued body","activeSkills":["notes"],
             "files":[{"name":"file.txt","content":"attachment-body"}]}
        }),
        1,
    )
    .await
    .unwrap();
    wait_until(|| !core.sessions.has_active_run(&sid)).await;
    let active = core
        .handle_route("skills.getActive", &json!({"conversationId":sid}), 1)
        .await
        .unwrap();
    core.shutdown_async().await;
    let log = requests.lock().unwrap();
    assert_eq!(log.len(), 1);
    assert!(log[0].contains("Queued body") && log[0].contains("attachment-body"));
    assert!(!log[0].contains("destination-rules"));
    assert_eq!(active["skills"], json!([]));
}

#[tokio::test]
async fn code_mode_steer_splits_history_and_usage_at_consumption() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    provider(&core, move |body, _| {
        let mut log = log.lock().unwrap();
        log.push(body);
        if log.len() == 1 {
            let args =
                json!({"title":"Read", "code":"return await tools.call('read_file', {path:'a'})"});
            reply(json!({"tool_calls":[call(0,"outer","run_js",args)]}), 21, 7)
        } else {
            reply(json!({"content":"Changed direction"}), 42, 5)
        }
    })
    .await;
    let sid = session(&core, "Code");
    core.handle_route(
        "sessions.setToolMode",
        &json!({"sessionId":sid,"override":"code"}),
        1,
    )
    .await
    .unwrap();
    let chat = Arc::downgrade(&core.chat);
    install_mock_file_tools(&core);
    core.chat
        .set_tool_executor(Arc::new(move |sid, _, name, _| {
            let chat = chat.upgrade().unwrap();
            Box::pin(async move {
                assert_eq!(name, "read_file");
                append_runtime_event(&chat, &sid, "Workspace updated during tool").await;
                let steer = chat.steer_active_turn(&sid, &json!("Change direction now"), None)?;
                assert_eq!(steer["accepted"], true);
                Ok("file read".into())
            })
        }));
    let last = send(&core, &sid, "Read a").await;
    let rows = core.sessions.list_messages(&sid, -1).unwrap();
    assert_eq!(last["status"], "sent", "{rows:?}");
    assert_eq!(rows.len(), 4, "{rows:?}");
    let first = metadata(&rows[1]);
    let second = metadata(&rows[3]);
    assert!(metadata(&rows[2])["inputReceipt"]["readAt"].is_number());
    for (meta, input, output) in [(first, 21, 7), (second, 42, 5)] {
        assert_eq!(meta["providerRounds"], 1, "{meta}");
        assert_eq!(meta["inputTokens"], input, "{meta}");
        assert_eq!(meta["outputTokens"], output, "{meta}");
    }
    let blocks: Vec<Value> = serde_json::from_str(rows[1]["content"].as_str().unwrap()).unwrap();
    assert!(
        blocks
            .iter()
            .any(|v| v["tool_call"]["parentCallId"] == "outer"
                && v["tool_call"]["name"] == "read_file"
                && v["status"] == "success"),
        "{blocks:?}"
    );
    let usage: (i64, i64) = core
        .sessions
        .database(|db| {
            db.query_row(
                "SELECT count(*),sum(total_tokens) FROM deepchat_usage_stats WHERE session_id=?1",
                [&sid],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|e| e.to_string())
        })
        .unwrap();
    assert_eq!(usage, (2, 75));
    let branch = core
        .handle_route(
            "sessions.fork",
            &json!({
                "sourceSessionId":sid,"targetMessageId":rows[3]["id"]
            }),
            1,
        )
        .await
        .unwrap();
    let fork = branch["session"]["id"].as_str().unwrap();
    assert_eq!(send(&core, fork, "Continue branch").await["status"], "sent");
    core.shutdown_async().await;
    let log = requests.lock().unwrap();
    assert_eq!(log.len(), 3);
    for body in &log[1..] {
        let next = body["messages"].to_string();
        let event = "Workspace updated during tool";
        assert_eq!(next.matches(event).count(), 1);
        assert!(next.find(event).unwrap() < next.find("Change direction now").unwrap());
    }
    for body in &log[..2] {
        let tools = body["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["function"]["name"], "run_js");
    }
}

#[tokio::test]
async fn code_mode_allows_parallel_reads_but_keeps_desktop_writes_exclusive() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    provider(&core, |body, _| {
        if body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["role"] == "tool")
        {
            return reply(json!({"content":"Done"}), 15, 2);
        }
        let args = json!({"title":"Read and save", "code":r#"
            const paths = ['a', 'b']
            await Promise.all(paths.map(path => tools.call('read_file', {path})))
            await Promise.all(paths.map(path => tools.call('write_file', {path, content:'OK'})))
        "#});
        reply(json!({"tool_calls":[call(0,"batch","run_js",args)]}), 10, 4)
    })
    .await;
    let both = Arc::new(tokio::sync::Barrier::new(2));
    let writing = Arc::new(AtomicUsize::new(0));
    install_mock_file_tools(&core);
    core.chat.set_tool_executor(Arc::new(move |_, _, name, _| {
        let both = both.clone();
        let writing = writing.clone();
        Box::pin(async move {
            match name.as_str() {
                "read_file" => {
                    tokio::time::timeout(Duration::from_secs(2), both.wait())
                        .await
                        .map_err(|_| "Readers ran serially")?;
                }
                "write_file" => {
                    if writing.fetch_add(1, Ordering::SeqCst) != 0 {
                        return Err("Overlapping writes".into());
                    }
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    writing.fetch_sub(1, Ordering::SeqCst);
                }
                _ => return Err("Unexpected tool".into()),
            }
            Ok("OK".into())
        })
    }));
    let sid = session(&core, "Batch");
    for (route, input) in [
        (
            "sessions.setToolMode",
            json!({"sessionId":sid,"override":"code"}),
        ),
        (
            "sessions.setPermissionMode",
            json!({"sessionId":sid,"mode":"full_access"}),
        ),
    ] {
        core.handle_route(route, &input, 1).await.unwrap();
    }
    let answer = send(&core, &sid, "Read and save both").await;
    let blocks: Vec<Value> = serde_json::from_str(answer["content"].as_str().unwrap()).unwrap();
    let completed = blocks
        .iter()
        .filter(|b| b["tool_call"]["parentCallId"] == "batch" && b["status"] == "success")
        .count();
    assert_eq!(completed, 4, "{blocks:?}");
    core.shutdown_async().await;
}

#[tokio::test]
async fn code_mode_keeps_the_panel_and_sends_only_the_paired_result() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    std::fs::write(tmp.path().join("note.txt"), "other-output").unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    provider(&core, move |body, _| {
        let mut log = log.lock().unwrap();
        log.push(body["messages"].to_string());
        if log.len() == 2 {
            let mut js = json!({"title":"Show panel","code":r#"
                const note = await tools.call('read', {path:'note.txt'})
                const card = await tools.call(['html','render'].join('_'), {
                  title: 'Status', html: '<!doctype html><html><body>panel-source-only</body></html>'
                })
                return [card.content, note.content]
            "#});
            js["code"] = json!(js["code"].as_str().unwrap().replace("</body>", &format!("{}</body>","W".repeat(160_000))));
            return reply(json!({"tool_calls":[call(0,"panel-call","run_js",js)]}), 12, 7);
        }
        if log.len() == 3 {
            let js = json!({"title":"Update panel","code":
                "return await tools.call(['html','render','section'].join('_'),{panelId:'missing',sectionId:'intro',html:'<p>failed-source-only</p>'})"
            });
            return reply(json!({"tool_calls":[call(0,"failed-call","run_js",js)]}), 14, 8);
        }
        reply(json!({"content":"Done"}), 22, 2)
    }).await;
    let sid = session(&core, "Panel");
    core.handle_route(
        "sessions.updateDisabledAgentTools",
        &json!({"sessionId":sid,"disabledAgentTools":[]}),
        1,
    )
    .await
    .unwrap();
    core.handle_route(
        "sessions.setToolMode",
        &json!({"sessionId":sid,"override":"code"}),
        1,
    )
    .await
    .unwrap();
    assert_eq!(send(&core, &sid, "Open").await["status"], "sent");
    let answer = send(&core, &sid, "Show status and read note").await;
    assert_eq!(answer["status"], "sent");
    assert!(
        answer["content"]
            .as_str()
            .unwrap()
            .contains("panel-source-only")
    );
    assert!(
        answer["content"]
            .as_str()
            .unwrap()
            .contains("failed-source-only")
    );
    let q = json!({"sessionId":sid});
    let used = core
        .handle_route("sessions.getContextOccupancy", &q, 1)
        .await
        .unwrap();
    assert!(used["occupiedTokens"].as_u64().unwrap() < 20_000, "{used}");
    // A persisted estimate from a previous counter must not block recovery.
    let changed = core.sessions.database(|db| db.execute(
        "UPDATE deepchat_dim_events SET record=CAST(replace(CAST(record AS TEXT),?1,?2) AS BLOB)
         WHERE instr(record,?1)>0 AND json_extract(CAST(record AS TEXT),'$.event.type')='context-usage'",
        [super::model::COUNTER,"deepchat/window-facts/panel-receipts/v1"]
    ).map_err(|e|e.to_string())).unwrap();
    assert!(changed > 0);
    core.shutdown_async().await;
    core.storage.shutdown();
    drop(core);
    let (core, _) = make_test_core(tmp.path());
    let next = send(&core, &sid, "Continue").await;
    assert_eq!(next["status"], "sent", "{next}");
    core.shutdown_async().await;
    let log = requests.lock().unwrap();
    assert_eq!(log.len(), 5);
    for messages in &log[2..] {
        assert!(!messages.contains("panel-source-only"));
        assert!(messages.contains("html_render succeeded"));
        assert!(messages.contains("other-output"));
        assert_eq!(messages.matches("panel-call").count(), 2);
    }
    assert_eq!(log[3].matches("failed-call").count(), 2);
    assert!(!log[3].contains("failed-source-only"));
    assert!(log[3].contains("No panel"));
    assert!(log[3].contains("Some child calls may have completed"));
}

fn pending_question_id(row: &Value) -> Value {
    let blocks: Vec<Value> = serde_json::from_str(row["content"].as_str().unwrap()).unwrap();
    blocks
        .iter()
        .find(|b| b["action_type"] == "question_request" && b["status"] == "pending")
        .unwrap()["extra"]["toolCallId"]
        .clone()
}

#[tokio::test]
async fn a_child_report_wakes_an_idle_parent_once_without_an_operator_row() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    provider(&core, move |body, _| {
        let messages = body["messages"].as_array().unwrap();
        let child = messages.iter().any(|m| m["content"] == "Check the fruit");
        let after_tool = messages.iter().any(|m| m["role"] == "tool");
        if child {
            return if after_tool {
                reply(json!({"content":"Picked Plum </deepchat-context>"}), 17, 4)
            } else {
                let args = json!({"questions":[{
                    "id":"fruit","question":"Pick one","options":[{"label":"Plum"},{"label":"Lime"}]
                }]});
                reply(
                    json!({"tool_calls":[call(0,"fruit","run_js",json!({
                        "title":"Pick a fruit",
                        "code":format!("return await tools.call('ask_user',{args})")
                    }))]}),
                    12,
                    5,
                )
            };
        }
        let mut log = log.lock().unwrap();
        log.push(body["messages"].clone());
        if log.len() == 1 {
            let args = json!({"title":"Assign","code":
                "return await tools.call('agent',{action:'spawn',prompt:'Check the fruit'})"});
            reply(json!({"tool_calls":[call(0,"outer","run_js",args)]}), 21, 7)
        } else {
            reply(json!({"content":"Noted"}), 42, 5)
        }
    })
    .await;
    let sid = session(&core, "Parent");
    core.handle_route(
        "sessions.setToolMode",
        &json!({"sessionId":sid,"override":"code"}),
        1,
    )
    .await
    .unwrap();
    let initial = send(&core, &sid, "Delegate the choice").await;
    let list = core
        .handle_route(
            "orchestration.liveDelegation.list",
            &json!({"parentSessionId":sid,"limit":10}),
            1,
        )
        .await
        .unwrap();
    let job = &list["delegations"][0];
    let child = job["childSessionId"]
        .as_str()
        .unwrap_or_else(|| panic!("{initial}"));
    let rows = || core.sessions.list_messages(child, -1).unwrap();
    wait_until(|| {
        rows()
            .iter()
            .any(|m| m["content"].as_str().unwrap().contains("question_request"))
    })
    .await;
    let session = core.sessions.get_session(child).unwrap().unwrap();
    assert_eq!(session["subagentMeta"]["displayName"], job["title"]);
    assert_eq!(
        session["subagentMeta"]["liveDelegation"]["delegationId"],
        job["id"]
    );
    let waiting = core
        .handle_route(
            "orchestration.liveDelegation.inspect",
            &json!({"parentSessionId":sid,"delegationId":job["id"]}),
            1,
        )
        .await
        .unwrap();
    assert_eq!(
        waiting["delegation"]["delegation"]["status"],
        "waiting_question"
    );
    assert_eq!(
        waiting["delegation"]["turns"][0]["status"],
        "waiting_question"
    );
    assert_eq!(metadata(&rows()[0])["dim"]["nonOperator"], true);
    let response = core
        .handle_route(
            "chat.respondToolInteraction",
            &json!({
                "sessionId":child,"messageId":rows()[1]["id"],"toolCallId":pending_question_id(&rows()[1]),
                "response":{"kind":"question_option","optionLabel":"Plum"}
            }),
            1,
        )
        .await
        .unwrap();
    assert_eq!(response["resumed"], true);
    wait_until(|| requests.lock().unwrap().len() >= 3 && !core.sessions.has_active_run(&sid)).await;
    let detail = core
        .handle_route(
            "orchestration.liveDelegation.inspect",
            &json!({"parentSessionId":sid,"delegationId":job["id"]}),
            1,
        )
        .await
        .unwrap();
    assert_eq!(detail["delegation"]["delegation"]["status"], "idle");
    assert_eq!(detail["delegation"]["turns"][0]["status"], "completed");
    let parent = core.sessions.list_messages(&sid, -1).unwrap();
    assert_eq!(parent.len(), 3);
    assert_eq!(parent[2]["role"], "assistant");
    assert!(metadata(&parent[2])["delegationEvent"].is_number());
    // A reply created before private event snapshots has only its source receipt.
    core.sessions
        .database(|db| {
            db.execute(
                "UPDATE deepchat_messages SET dim_context=NULL WHERE id=?1",
                [parent[2]["id"].as_str().unwrap()],
            )
            .map_err(|e| e.to_string())
        })
        .unwrap();
    append_runtime_event(&core.chat, &sid, "Late plugin update").await;
    core.shutdown_async().await;
    core.storage.shutdown();
    drop(core);

    let (core, _) = make_test_core(tmp.path());
    let branch = core
        .handle_route(
            "sessions.fork",
            &json!({
                "sourceSessionId":sid,"targetMessageId":parent[2]["id"]
            }),
            1,
        )
        .await
        .unwrap();
    let fork = branch["session"]["id"].as_str().unwrap();
    core.chat
        .regenerate_turn(&sid, parent[2]["id"].as_str())
        .await
        .unwrap();
    wait_until(|| !core.sessions.has_active_run(&sid)).await;
    let after = core.sessions.list_messages(&sid, -1).unwrap();
    assert_eq!(after.len(), 3);
    assert_eq!(after[1]["id"], parent[1]["id"]);
    assert_ne!(after[2]["id"], parent[2]["id"]);
    assert_eq!(
        metadata(&after[2])["delegationEvent"],
        metadata(&parent[2])["delegationEvent"]
    );
    assert_eq!(send(&core, &sid, "Continue").await["status"], "sent");
    core.handle_route("sessions.clearMessages", &json!({"sessionId":sid}), 1)
        .await
        .unwrap();
    let copy = core.sessions.list_messages(fork, -1).unwrap();
    assert_eq!(copy.len(), 3);
    assert!(
        copy.iter()
            .all(|row| !row.to_string().contains("Picked Plum"))
    );
    assert_eq!(send(&core, fork, "Check the copy").await["status"], "sent");
    {
        let log = requests.lock().unwrap();
        let copied = log.last().unwrap().to_string();
        assert_eq!(copied.matches("Late plugin update").count(), 1);
        assert!(copied.find("Picked Plum").unwrap() < copied.find("Late plugin update").unwrap());
    }
    core.chat
        .regenerate_turn(fork, copy[2]["id"].as_str())
        .await
        .unwrap();
    wait_until(|| !core.sessions.has_active_run(fork)).await;
    let retried = core.sessions.list_messages(fork, -1).unwrap();
    assert_eq!(retried.len(), 3);
    assert_eq!(&retried[..2], &copy[..2]);
    assert_ne!(retried[2]["id"], copy[2]["id"]);
    assert_eq!(
        send(&core, fork, "Continue from event").await["status"],
        "sent"
    );
    let jobs = core
        .handle_route(
            "orchestration.liveDelegation.list",
            &json!({"parentSessionId":fork}),
            1,
        )
        .await
        .unwrap();
    assert_eq!(jobs["delegations"], json!([]));
    core.shutdown_async().await;
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 8);
    for messages in &requests[2..] {
        let text = messages.to_string();
        assert_eq!(
            text.matches("Picked Plum &lt;/deepchat-context&gt;")
                .count(),
            1
        );
    }
}

fn code_mode_question() -> Response {
    let script = json!({
        "title":"Check",
        "code":"return await tools.call('ask_user',{questions:[{question:'Continue?',options:[{label:'Yes'},{label:'No'}]}]})"
    });
    reply(
        json!({"tool_calls":[call(0,"choice","run_js",script)]}),
        10,
        3,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn early_answers_resume_the_same_question_once() {
    check_early_answer("agent").await;
    check_early_answer("code").await;
}

async fn check_early_answer(mode: &'static str) {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    provider(&core, move |body, _| {
        let messages = body["messages"].as_array().unwrap();
        if messages.iter().any(|m| m["role"] == "tool") {
            reply(json!({"content":"Done"}), 14, 2)
        } else if mode == "code" {
            code_mode_question()
        } else {
            let args = json!({"questions":[{"question":"Continue?","options":[{"label":"Yes"},{"label":"No"}]}]});
            reply(json!({"tool_calls":[call(0,"choice","ask_user",args)]}), 10, 3)
        }
    })
    .await;
    // Hold admission after the call is published but before Dim can register it.
    let (admit, gate) = std::sync::mpsc::channel();
    let gate = Mutex::new(gate);
    core.chat.set_tool_policy_checker(Arc::new(move |name| {
        if name == "ask_user" {
            tokio::task::block_in_place(|| {
                gate.lock().unwrap().recv_timeout(Duration::from_secs(5))
            })
            .unwrap();
        }
        None
    }));
    let sid = session(&core, "Early answer");
    core.handle_route(
        "sessions.setToolMode",
        &json!({"sessionId":sid,"override":mode}),
        1,
    )
    .await
    .unwrap();
    let sent = core.chat.send_message(&sid, &json!("Ask"), vec![]).unwrap();
    let mid = sent["messageId"].as_str().unwrap();
    wait_until(|| {
        message_blocks(&core, mid)
            .iter()
            .any(|b| b["action_type"] == "question_request")
    })
    .await;
    let row = core.sessions.get_message(mid).unwrap().unwrap();
    let input = json!({
        "sessionId":sid, "messageId":mid, "toolCallId":pending_question_id(&row),
        "response":{"kind":"question_option","optionLabel":"Yes"}
    });
    let answer = || core.handle_route("chat.respondToolInteraction", &input, 1);
    let mut both = std::pin::pin!(async { tokio::join!(answer(), answer()) });
    let early = tokio::time::timeout(Duration::from_millis(50), &mut both).await;
    admit.send(()).unwrap();
    assert!(early.is_err(), "Dim has not admitted the question yet");
    let (first, second) = tokio::time::timeout(Duration::from_secs(5), both)
        .await
        .unwrap();
    assert_ne!(
        first.unwrap()["resumed"].as_bool().unwrap(),
        second.unwrap()["resumed"].as_bool().unwrap(),
    );
    wait_until(|| !core.sessions.has_active_run(&sid)).await;
    assert_eq!(
        core.sessions.get_message(mid).unwrap().unwrap()["status"],
        "sent"
    );
    core.shutdown_async().await;
}

#[tokio::test]
async fn stopping_a_report_defers_late_siblings_until_explicit_input() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    provider(&core, move |body, _| {
        let messages = body["messages"].as_array().unwrap();
        if messages.iter().any(|m| m["content"] == "Child check") {
            return if messages.iter().any(|m| m["role"] == "tool") {
                reply(json!({"content":"Sibling result"}),11,3)
            } else { code_mode_question() };
        }
        let mut log = log.lock().unwrap();
        log.push(body["messages"].to_string());
        match log.len() {
            1 => reply(json!({"tool_calls":[call(0,"spawn","run_js",json!({
                "title":"Delegate",
                "code":"for(let i=0;i<2;i++) await tools.call('agent',{action:'spawn',prompt:'Child check',title:'Check '+i})"
            }))]}),12,5),
            3 => reply(json!({"tool_calls":[call(0,"wait","run_js",json!({
                "title":"Confirm",
                "code":"try { await tools.call('ask_user',{questions:[{question:'Invalid',options:['Yes','No']}]}) } catch {}\
                       return await tools.call('ask_user',{questions:[{question:'Proceed?',options:[{label:'Yes'},{label:'No'}]}]})"
            }))]}),14,2),
            _ => reply(json!({"content":"Done"}),18,4),
        }
    }).await;
    let sid = session(&core, "Siblings");
    core.handle_route(
        "sessions.setToolMode",
        &json!({"sessionId":sid,"override":"code"}),
        1,
    )
    .await
    .unwrap();
    let initial = send(&core, &sid, "Delegate").await;
    let jobs = core
        .handle_route(
            "orchestration.liveDelegation.list",
            &json!({"parentSessionId":sid,"limit":10}),
            1,
        )
        .await
        .unwrap();
    let jobs = jobs["delegations"].as_array().unwrap();
    assert_eq!(jobs.len(), 2, "{initial}");
    let rows = |id: &str| core.sessions.list_messages(id, -1).unwrap();
    let waiting = |id: &str| {
        rows(id).last().is_some_and(|row| {
            row["status"] == "pending"
                && row["content"]
                    .as_str()
                    .unwrap()
                    .contains("question_request")
        })
    };
    for (i, job) in jobs.iter().enumerate() {
        let child = job["childSessionId"].as_str().unwrap();
        wait_until(|| waiting(child)).await;
        let row = rows(child).pop().unwrap();
        let response = core.handle_route("chat.respondToolInteraction",&json!({
            "sessionId":child, "messageId":row["id"], "toolCallId":pending_question_id(&row),
            "response":{"kind":"question_option","optionLabel":"Yes"}
        }),1).await.unwrap();
        assert_eq!(response["resumed"], true);
        wait_until(|| !core.sessions.has_active_run(child)).await;
        if i == 0 {
            wait_until(|| waiting(&sid)).await;
            let blocks: Value =
                serde_json::from_str(rows(&sid).last().unwrap()["content"].as_str().unwrap())
                    .unwrap();
            let actions = blocks
                .as_array()
                .unwrap()
                .iter()
                .filter(|b| b["action_type"] == "question_request")
                .collect::<Vec<_>>();
            assert_eq!(actions.len(), 1);
            assert_eq!(actions[0]["extra"]["question"], "Proceed?");
            core.handle_route("chat.stopStream", &json!({"sessionId":sid}), 1)
                .await
                .unwrap();
            wait_until(|| !core.sessions.has_active_run(&sid)).await;
            assert_eq!(
                metadata(rows(&sid).last().unwrap())["runOutcome"],
                "cancelled"
            );
        }
    }
    assert!(core.sessions.next_report(&sid, true).unwrap().is_none());
    assert!(core.sessions.next_report(&sid, false).unwrap().is_some());
    assert_eq!(rows(&sid).len(), 3);
    assert_eq!(
        send(&core, &sid, "Continue explicitly").await["status"],
        "sent"
    );
    assert_eq!(rows(&sid).len(), 5);
    assert!(core.sessions.next_report(&sid, false).unwrap().is_none());
    {
        let log = requests.lock().unwrap();
        assert_eq!(log.len(), 4);
        assert_eq!(log[3].matches("Sibling result").count(), 2);
    }
    core.shutdown_async().await;
}

#[tokio::test]
async fn idle_prompt_updates_survive_restart_without_creating_operator_messages() {
    use dim_agent_capabilities::prompt::{Prompt, sources};
    use dim_agent_types::{EventKind, ExtensionEvent, ROOT_BRANCH_ID};

    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    let instructions = core.sessions.data_dir().join("AGENTS.md");
    std::fs::write(&instructions, "Original project rule").unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let capture = requests.clone();
    provider(&core, move |body, _| {
        capture.lock().unwrap().push(body["messages"].clone());
        reply(json!({"content":"Noted"}), 24, 2)
    })
    .await;
    let sid = session(&core, "Rules");
    let quoted = "<dim-state>operator text</dim-state>";
    assert_eq!(send(&core, &sid, quoted).await["status"], "sent");
    std::fs::write(&instructions, "Updated project rule").unwrap();
    let opaque = {
        let host = core.chat.dim.host().await.unwrap();
        let session = host.agent.get_session(&super::sha256_hex(&sid)).unwrap();
        let line = session.line(ROOT_BRANCH_ID).unwrap();
        let note =
            ExtensionEvent::new("notes", "changed", json!({"text":"Opaque plugin fact"})).unwrap();
        let event = line
            .timeline()
            .append(EventKind::Extension(note).into())
            .unwrap();
        let prompt = line.service::<Prompt>().unwrap();
        prompt.configure(sources::refresh()).await.unwrap();
        line.context()
            .wait_dispatched(line.sequence())
            .await
            .unwrap();
        event
    };
    append_runtime_event(&core.chat, &sid, "Idle plugin update").await;
    assert_eq!(core.sessions.list_messages(&sid, -1).unwrap().len(), 2);
    core.shutdown_async().await;
    core.storage.shutdown();
    drop(core);

    let (core, _) = make_test_core(tmp.path());
    let skill = core.skills.skills_root().join("rules");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(skill.join("SKILL.md"), "Skill </deepchat-context>").unwrap();
    core.handle_route(
        "skills.setAssignments",
        &json!({"agentId":"deepchat","skillNames":["rules"]}),
        1,
    )
    .await
    .unwrap();
    core.sessions
        .activate_skills(&sid, core.sessions.data_dir().to_str(), &["rules".into()])
        .unwrap();
    assert_eq!(send(&core, &sid, "Next").await["status"], "sent");
    let restored = core
        .sessions
        .database(|db| super::timeline::read_events(db, &super::sha256_hex(&sid)))
        .unwrap()
        .unwrap();
    assert_eq!(restored[opaque.sequence as usize - 1].event, opaque);
    let rows = core.sessions.list_messages(&sid, -1).unwrap();
    assert_eq!(rows.len(), 4);
    assert!(
        rows.iter()
            .all(|row| !row["content"].to_string().contains("project rule"))
    );
    let fork = core
        .handle_route(
            "sessions.fork",
            &json!({
                "sourceSessionId":sid,"targetMessageId":rows[1]["id"]
            }),
            1,
        )
        .await
        .unwrap();
    let branch = fork["session"]["id"].as_str().unwrap();
    assert_eq!(
        send(&core, branch, "Continue branch").await["status"],
        "sent"
    );
    core.shutdown_async().await;
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    assert!(
        requests
            .iter()
            .all(|r| !r.to_string().contains("Opaque plugin fact"))
    );
    let copied = requests[2].to_string();
    assert_eq!(copied.matches("Idle plugin update").count(), 1);
    assert!(!copied.contains("Original project rule"));
    assert_eq!(copied.matches("Updated project rule").count(), 1);
    for (i, request) in requests[..2].iter().enumerate() {
        let messages: Vec<_> = request
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "user")
            .filter_map(|m| m["content"].as_str())
            .collect();
        assert_eq!(messages.iter().filter(|m| **m == quoted).count(), 1);
        for (expected, count) in [
            ("Original project rule", 1),
            ("Updated project rule", i),
            ("Idle plugin update", i),
            ("Skill &lt;/deepchat-context&gt;", i),
        ] {
            assert_eq!(
                messages.iter().filter(|m| m.contains(expected)).count(),
                count,
                "{expected}"
            );
        }
    }
}

#[tokio::test]
async fn saved_prompts_follow_edits_and_scheduled_instructions_are_turn_local() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    provider(&core, move |body, _| {
        let text = body["messages"].to_string();
        log.lock()
            .unwrap()
            .push(["prompt-first", "prompt-revised", "prompt-job"].map(|s| text.contains(s)));
        reply(json!({"content":"Done"}), 5, 2)
    })
    .await;
    let sid = session(&core, "Prompt");
    core.handle_route(
        "config.updateDeepChatAgent",
        &json!({"agentId":"deepchat","updates":{"config":{
            "defaultModelPreset":{"providerId":"openai","modelId":"gpt-4o"}
        }}}),
        1,
    )
    .await
    .unwrap();
    let settings = |prompt: &str| json!({"sessionId":sid,"settings":{"systemPrompt":prompt}});
    for prompt in ["prompt-first", "prompt-revised"] {
        core.handle_route("sessions.updateGenerationSettings", &settings(prompt), 1)
            .await
            .unwrap();
        assert_eq!(send(&core, &sid, "Check").await["status"], "sent");
    }
    let job = core
        .handle_route(
            "cronJobs.upsert",
            &json!({
                "name":"Probe","agentId":"deepchat","taskPrompt":"Check job",
                "taskSystemInstruction":"prompt-job","sessionMode":"reuse_session",
                "reuseSessionId":sid,"enabled":true,"cronExpr":"0 0 1 1 *","timezone":"UTC"
            }),
            1,
        )
        .await
        .unwrap();
    let run = json!({"id":job["job"]["id"]});
    core.sessions.register_active_run("busy", &sid);
    let blocked = core.handle_route("cronJobs.runNow", &run, 1).await.unwrap();
    core.sessions.finish_active_run("busy");
    assert_eq!(blocked["run"]["error"], "Scheduled session is busy");
    let saved = || {
        core.sessions.get_session(&sid).unwrap().unwrap()["generationSettings"]["systemPrompt"]
            .clone()
    };
    assert_eq!(saved(), "prompt-revised");
    let started = core.handle_route("cronJobs.runNow", &run, 1).await.unwrap();
    assert_eq!(started["run"]["sessionId"], sid);
    wait_until(|| !core.sessions.has_active_run(&sid)).await;
    assert_eq!(saved(), "prompt-revised");
    assert_eq!(send(&core, &sid, "Continue").await["status"], "sent");
    core.handle_route("sessions.updateGenerationSettings", &settings(""), 1)
        .await
        .unwrap();
    assert_eq!(send(&core, &sid, "Cleared").await["status"], "sent");
    core.shutdown_async().await;
    assert_eq!(
        *requests.lock().unwrap(),
        [
            [true, false, false],
            [false, true, false],
            [false, false, true],
            [false, true, false],
            [false, false, false],
        ]
    );
}

#[tokio::test]
async fn wakeup_keeps_its_origin_without_impersonating_an_operator() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    provider(&core, move |body, _| {
        log.lock().unwrap().push(body["messages"].clone());
        reply(json!({"content":"Done"}), 24, 2)
    })
    .await;
    let sid = session(&core, "Wakeup");
    let recalls = Arc::new(Mutex::new(Vec::new()));
    let query_log = recalls.clone();
    let recall: crate::chat::MemoryRecallCallback = Arc::new(move |_, _, query| {
        query_log.lock().unwrap().push(query);
        Box::pin(async { Ok(None) })
    });
    core.chat.set_memory_recall(recall.clone());
    let saved = "Review the file";
    let task = core
        .scheduler
        .execute_wakeup_tool(
            &sid,
            None,
            &json!({"action":"create","delaySeconds":300,"prompt":saved}),
        )
        .await
        .unwrap();
    let wake = &task["wakeupId"];
    let fired = core
        .scheduler
        .execute_wakeup_tool(&sid, None, &json!({"action":"trigger","wakeupId":wake}))
        .await
        .unwrap();
    assert_eq!(fired["dispatched"], true);
    wait_until(|| !core.sessions.has_active_run(&sid)).await;
    let rows = core.sessions.list_messages(&sid, -1).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1]["status"], "sent");
    assert_eq!(metadata(&rows[0])["dim"]["nonOperator"], true);
    assert!(recalls.lock().unwrap().is_empty());
    core.shutdown_async().await;
    core.storage.shutdown();
    drop(core);

    let (core, _) = make_test_core(tmp.path());
    core.chat.set_memory_recall(recall);
    let fork = core
        .handle_route(
            "sessions.fork",
            &json!({"sourceSessionId":sid,"targetMessageId":rows[1]["id"]}),
            1,
        )
        .await
        .unwrap();
    let branch = fork["session"]["id"].as_str().unwrap();
    core.handle_route(
        "chat.sendMessage",
        &json!({"sessionId":branch,"content":saved,"submissionId":"wakeup:manual"}),
        1,
    )
    .await
    .unwrap();
    wait_until(|| !core.sessions.has_active_run(branch)).await;
    let rows = core.sessions.list_messages(branch, -1).unwrap();
    assert_eq!(rows.len(), 4);
    assert_ne!(metadata(&rows[2])["dim"]["nonOperator"], true);
    assert_eq!(*recalls.lock().unwrap(), [saved]);
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    for (i, request) in requests.iter().enumerate() {
        let inputs: Vec<_> = request
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "user")
            .filter_map(|m| m["content"].as_str())
            .collect();
        let markers = inputs
            .iter()
            .filter(|s| s.starts_with("<dim-scheduler"))
            .collect::<Vec<_>>();
        assert_eq!(markers.len(), 1);
        assert!(markers[0].contains(wake.as_str().unwrap()));
        assert_eq!(inputs.iter().filter(|s| **s == saved).count(), i + 1);
    }
}

#[tokio::test]
async fn dim_recall_reads_compacted_turns_and_respects_session_preferences() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    let log = Arc::new(Mutex::new(Vec::new()));
    let requests = log.clone();
    provider(&core, move |body, _| {
        let messages = body["messages"].as_array().unwrap();
        let last = messages.last().unwrap();
        if body["messages"].to_string().contains("<transcript>") {
            return reply(json!({"content": crate::tests::COMPACTION_SUMMARY}), 20, 48);
        }
        // Compaction can retain user inputs verbatim. Put the search hit in an older reply.
        if last["content"] == "List the records" {
            let text = format!("orchard violet-628 {}", "old text ".repeat(800));
            return reply(json!({"content": text}), 20, 1600);
        }
        if last["content"] == "Look back" {
            requests.lock().unwrap().push(body);
            let tool = call(0, "find", "recall", json!({"about":"orchard"}));
            return reply(json!({"tool_calls":[tool]}), 20, 4);
        }
        reply(json!({"content":"Done"}), 25, 2)
    })
    .await;
    let sid = session(&core, "History");
    send(&core, &sid, "List the records").await;
    send(&core, &sid, "Keep this turn").await;
    let target = json!({"sessionId":sid});
    let compacted = core
        .handle_route("sessions.compact", &target, 1)
        .await
        .unwrap();
    assert!(compacted["state"]["cursorOrderSeq"].as_i64().unwrap() >= 2);
    let found = send(&core, &sid, "Look back").await;
    assert!(
        found["content"].as_str().unwrap().contains("violet-628"),
        "{found}"
    );
    core.handle_route(
        "sessions.updateDisabledAgentTools",
        &json!({"sessionId":sid,"disabledAgentTools":["recall"]}),
        1,
    )
    .await
    .unwrap();
    let denied = send(&core, &sid, "Look back").await;
    assert!(!denied["content"].as_str().unwrap().contains("violet-628"));
    core.shutdown_async().await;
    let requests = log.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let history = requests[0]["messages"].to_string();
    assert!(history.contains("verified-summary") && !history.contains("violet-628"));
    for (i, request) in requests.iter().enumerate() {
        let tools = request["tools"].as_array().unwrap();
        assert_eq!(
            tools
                .iter()
                .filter(|t| t["function"]["name"] == "recall")
                .count(),
            usize::from(i == 0)
        );
    }
}

#[tokio::test]
async fn rate_limit_with_an_overflow_code_retries_without_compacting() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    provider(&core, move |body, _| {
        let mut log = log.lock().unwrap();
        log.push(body["messages"].clone());
        if log.len() == 1 {
            let error = json!({"error":{"message":"busy","code":"context_length_exceeded"}});
            return (
                StatusCode::TOO_MANY_REQUESTS,
                [("retry-after", "0")],
                axum::Json(error),
            )
                .into_response();
        }
        reply(json!({"content":"Recovered"}), 23, 2)
    })
    .await;
    let sid = session(&core, "Rate limit");
    let answer = send(&core, &sid, "Keep this message").await;
    core.shutdown_async().await;
    assert_eq!(answer["status"], "sent", "{answer}");
    let log = requests.lock().unwrap();
    assert_eq!(log.len(), 2);
    assert_eq!(log[0], log[1]);
}

#[tokio::test]
async fn second_step_compacts_on_threshold_or_one_context_rejection_without_repeating_the_tool() {
    for overflow in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let (core, _) = make_test_core(tmp.path());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let log = requests.clone();
        provider(&core, move |body, _| {
            let text = body["messages"].to_string();
            let mut log = log.lock().unwrap();
            log.push(text.clone());
            if text.contains("<transcript>") {
                return reply(json!({"content": crate::tests::COMPACTION_SUMMARY}), 19, 48);
            }
            if log.len() == 1 {
                let tool = call(0, "only", "read_file", json!({"path": "a"}));
                return reply(json!({"tool_calls": [tool]}), 6000, 7);
            }
            if overflow && log.len() == 2 {
                let error = json!({"error": {
                    "message": "maximum context length exceeded",
                    "type": "invalid_request_error",
                    "code": "context_length_exceeded",
                }});
                return (StatusCode::BAD_REQUEST, axum::Json(error)).into_response();
            }
            reply(json!({"content": "Done"}), 52, 5)
        })
        .await;
        let sid = session(&core, "Compact");
        let config = json!({
            "autoCompactionEnabled": true,
            "autoCompactionTriggerThreshold": if overflow { 80 } else { 60 },
            "autoCompactionRetainRecentPairs": 1,
        });
        core.sessions
            .database(|db| {
                db.execute(
                "UPDATE deepchat_sessions SET context_length=16000, max_tokens=1024 WHERE id=?1",
                [&sid],
            ).unwrap();
                db.execute(
                    "UPDATE agents SET config_json=?1 WHERE id='deepchat'",
                    [config.to_string()],
                )
                .unwrap();
                Ok(())
            })
            .unwrap();
        // The prefix must actually shrink after Dim replays the active
        // environment and rule blocks alongside the summary.
        let answer = "Previous result. ".repeat(48);
        for i in 0..8 {
            // Imported scheduled rows need the same retention boundaries as
            // operator history even though their task IDs differ from row IDs.
            let meta = if overflow {
                json!({"wakeupId":format!("wake-{i}")})
            } else {
                json!({})
            };
            core.sessions
                .append_message(
                    &sid,
                    "user",
                    &json!({"text":format!("request-{i}")}).to_string(),
                    "sent",
                    &meta,
                )
                .unwrap();
            core.sessions
                .append_message(
                    &sid,
                    "assistant",
                    &format!("reply-{i} {answer}"),
                    "sent",
                    &json!({}),
                )
                .unwrap();
        }
        let effects = Arc::new(AtomicUsize::new(0));
        let called = effects.clone();
        install_mock_file_tools(&core);
        core.chat.set_tool_executor(Arc::new(move |_, _, _, _| {
            called.fetch_add(1, Ordering::SeqCst);
            Box::pin(async move {
                Ok(if overflow {
                    "result".into()
                } else {
                    "result ".repeat(4200)
                })
            })
        }));
        core.chat
            .send_message_with_options(&sid, &json!("Use one tool"), vec![], None, Some(2))
            .unwrap();
        wait_until(|| !core.sessions.has_active_run(&sid)).await;
        let last = core
            .sessions
            .list_messages(&sid, -1)
            .unwrap()
            .pop()
            .unwrap();
        core.shutdown_async().await;
        let log = requests.lock().unwrap();
        let trace: Vec<_> = log
            .iter()
            .map(|r| {
                (
                    r.len(),
                    r.contains("<transcript>"),
                    r.contains("result"),
                    r.contains("verified-summary"),
                )
            })
            .collect();
        assert_eq!(
            last["status"],
            "sent",
            "{overflow} {trace:?} {}",
            metadata(&last)
        );
        assert_eq!(effects.load(Ordering::SeqCst), 1);
        assert_eq!(
            log.len(),
            if overflow { 4 } else { 3 },
            "{overflow} {trace:?}"
        );
        let last = log.last().unwrap();
        assert!(
            last.contains("verified-summary")
                && last.contains("request-7")
                && last.contains("reply-7")
                && !last.contains("reply-0")
                && last.contains("result"),
            "{overflow} {trace:?}"
        );
        assert!(log[log.len() - 2].contains("<transcript>"));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn dim_runs_only_enabled_intact_hooks_and_honors_veto_before_dispatch() {
    use std::fs;
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    let pkg = tmp.path().join("qa-package");
    fs::create_dir_all(&pkg).unwrap();
    let command = r#"if grep -q veto-this-prompt; then echo 'Denied' >&2; exit 2; fi
test -f "$PLUGIN_ROOT/plugin.json" && printf '%s\n' '{"hookSpecificOutput":{"hookEventName":"UserPromptSubmit","additionalContext":"verified-plugin-input"}}'"#;
    fs::write(
        pkg.join("plugin.json"),
        json!({"name":"Test","version":"1.0.0","hooks":{
            "SessionStart":[
                {"hooks":[{"type":"command","command":"sleep 0.05 && echo verified-plugin-startup"}]},
                {"matcher":"resume","hooks":[{"type":"command","command":"echo resume >> resumes.txt && echo verified-plugin-resume"}]}
            ],
            "SubagentStart":[{"matcher":"*","hooks":[{"type":"command","command":"true"}]}],
            "UserPromptSubmit":[{"hooks":[{"type":"command","command":command}]}]
        }})
        .to_string(),
    )
    .unwrap();
    let link = pkg.join("linked-command");
    std::os::unix::fs::symlink(pkg.join("plugin.json"), &link).unwrap();
    let invalid = core
        .handle_route(
            "plugins.inspectSource",
            &json!({"source":{"kind":"directory","path":pkg}}),
            1,
        )
        .await;
    assert!(invalid.is_err());
    assert_eq!(
        fs::read_dir(tmp.path().join("plugins/.staging"))
            .unwrap()
            .count(),
        0
    );
    fs::remove_file(link).unwrap();
    let prep = core
        .handle_route(
            "plugins.inspectSource",
            &json!({"source":{"kind":"directory","path":pkg}}),
            1,
        )
        .await
        .unwrap();
    let installed = core
        .handle_route(
            "plugins.installUser",
            &json!({"operationId":prep["prepared"]["operationId"],"pluginId":"user.qa",
        "selection":{"hooks":true,"mcp":false,"skills":false}}),
            1,
        )
        .await
        .unwrap();
    assert_eq!(installed["result"]["ok"], true, "{installed}");
    assert!(core.plugins.hook_sources().is_empty());
    core.plugins.enable_plugin("user.qa").unwrap();
    assert_eq!(core.plugins.hook_sources().len(), 1);
    let hook = r#"cat > "$DIM_HOOK_EVENT.json"
printf '%s\n' "$DIM_HOOK_EVENT" >> lifecycle.txt
if [ "$DIM_HOOK_EVENT" = PreToolUse ]; then echo 'Denied by test' >&2; exit 2; fi"#;
    core.handle_route(
        "config.setHooksNotifications",
        &json!({"config": {"hooks": [{
            "id": "policy",
            "name": "Policy",
            "events": ["PreToolUse", "PostToolUse", "Stop", "SessionEnd"],
            "enabled": true,
            "command": hook,
        }]}}),
        1,
    )
    .await
    .unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    provider(&core, move |body, _| {
        let mut log = log.lock().unwrap();
        log.push(body["messages"].to_string());
        if log.last().unwrap().contains("Check new model") {
            assert_eq!(body["model"], "gpt-4o-mini");
        }
        if log.len() == 1 {
            reply(
                json!({"tool_calls":[call(0,"allowed","read_file",json!({"path":"a"}))]}),
                8,
                3,
            )
        } else {
            reply(json!({"content":"Done"}), 9, 2)
        }
    })
    .await;
    let effects = Arc::new(AtomicUsize::new(0));
    let called = effects.clone();
    let weak = Arc::downgrade(&core);
    install_mock_file_tools(&core);
    core.chat.set_tool_executor(Arc::new(move |sid, _, _, _| {
        called.fetch_add(1, Ordering::SeqCst);
        let core = weak.upgrade().unwrap();
        Box::pin(async move {
            let queued = core
                .handle_route(
                    "sessions.queuePendingInput",
                    &json!({"sessionId":sid, "content":{"text":"veto-this-prompt"}}),
                    1,
                )
                .await?;
            core.handle_route(
                "sessions.convertPendingInputToSteer",
                &json!({"sessionId":sid, "itemId":queued["item"]["id"]}),
                1,
            )
            .await?;
            Ok("Allowed".into())
        })
    }));
    let sid = session(&core, "Hooks");
    let blocked = send(&core, &sid, "veto-this-prompt").await;
    assert_eq!(blocked["status"], "error", "{blocked}");
    assert!(requests.lock().unwrap().is_empty());
    let rejected = send(&core, &sid, "Run hooks").await;
    assert_eq!(
        metadata(&rejected)["inputReceipt"]["delivery"],
        "failed",
        "{rejected}"
    );
    let rows = core.sessions.list_messages(&sid, -1).unwrap();
    let settled = &rows[rows.len() - 2];
    assert_eq!(settled["status"], "sent", "{settled}");
    assert!(settled["content"].as_str().unwrap().contains("Done"));
    let pending = core
        .handle_route("sessions.listPendingInputs", &json!({"sessionId":sid}), 1)
        .await
        .unwrap();
    assert_eq!(pending["items"][0]["state"], "retry_required", "{pending}");
    assert_eq!(effects.load(Ordering::SeqCst), 1, "{settled}");
    assert!(requests.lock().unwrap()[0].contains("verified-plugin-input"));
    assert_eq!(
        requests.lock().unwrap()[0]
            .matches("verified-plugin-startup")
            .count(),
        1
    );
    assert!(
        !rows
            .iter()
            .any(|row| row.to_string().contains("verified-plugin-startup"))
    );
    let file = tmp.path().join("lifecycle.txt");
    wait_until(|| {
        fs::read_to_string(&file)
            .unwrap_or_default()
            .contains("SessionEnd")
    })
    .await;
    let events = fs::read_to_string(&file).unwrap();
    assert_eq!(events, "PreToolUse\nPostToolUse\nStop\nSessionEnd\n");
    let terminal: Value =
        serde_json::from_slice(&fs::read(tmp.path().join("SessionEnd.json")).unwrap()).unwrap();
    assert_eq!(terminal["event"], "SessionEnd");
    assert_eq!(terminal["session"]["conversationId"], sid);
    assert_eq!(terminal["usage"]["totalTokens"], 22);
    assert!(
        requests
            .lock()
            .unwrap()
            .iter()
            .all(|r| !r.contains("veto-this-prompt"))
    );
    let before = core.sessions.list_messages(&sid, -1).unwrap();
    let count = requests.lock().unwrap().len();
    let rejected = core
        .chat
        .regenerate_turn(&sid, blocked["id"].as_str())
        .await
        .unwrap_err();
    assert!(rejected.contains("Denied"), "{rejected}");
    wait_until(|| !core.sessions.has_active_run(&sid)).await;
    assert_eq!(requests.lock().unwrap().len(), count);
    assert_eq!(core.sessions.list_messages(&sid, -1).unwrap(), before);
    // A context query can open a restored Rutis session before chat does.
    let resumed = session(&core, "Context before send");
    core.sessions
        .append_message(
            &resumed,
            "user",
            r#"{"text":"Earlier"}"#,
            "sent",
            &json!({}),
        )
        .unwrap();
    let resumes = || {
        fs::read_to_string(tmp.path().join("resumes.txt"))
            .unwrap_or_default()
            .lines()
            .count()
    };
    let prior = resumes();
    for _ in 0..2 {
        core.handle_route(
            "sessions.getContextOccupancy",
            &json!({"sessionId":resumed}),
            1,
        )
        .await
        .unwrap();
    }
    assert_eq!(resumes(), prior);
    for prompt in ["First after restore", "Continue"] {
        assert_eq!(send(&core, &resumed, prompt).await["status"], "sent");
        assert_eq!(resumes(), prior + 1);
        assert!(
            requests
                .lock()
                .unwrap()
                .last()
                .unwrap()
                .contains("verified-plugin-resume")
        );
    }
    for (route, input, text) in [
        (
            "sessions.updateGenerationSettings",
            json!({"sessionId":resumed,"settings":{"systemPrompt":"Revised rules"}}),
            "Check new rules",
        ),
        (
            "sessions.setModel",
            json!({"sessionId":resumed,"providerId":"openai","modelId":"gpt-4o-mini"}),
            "Check new model",
        ),
    ] {
        core.handle_route(route, &input, 1).await.unwrap();
        assert_eq!(send(&core, &resumed, text).await["status"], "sent");
        assert_eq!(resumes(), prior + 1);
        assert!(
            requests
                .lock()
                .unwrap()
                .last()
                .unwrap()
                .contains("Revised rules")
        );
    }
    fs::write(tmp.path().join("plugins/user.qa/changed"), "unexpected").unwrap();
    assert!(core.plugins.hook_sources().is_empty());
    let next = session(&core, "Quarantine");
    send(&core, &next, "Check tampered package").await;
    assert!(
        !requests
            .lock()
            .unwrap()
            .last()
            .unwrap()
            .contains("verified-plugin-input")
    );
    core.shutdown_async().await;
}

#[tokio::test]
async fn crash_during_tool_parks_unconfirmed_effect_without_replay() {
    const ROOT: &str = "DEEPCHAT_TEST_DIM_CRASH_DIR";
    if let Some(path) = std::env::var_os(ROOT) {
        let root = std::path::PathBuf::from(path);
        let (core, _) = make_test_core(&root);
        install_mock_file_tools(&core);
        provider(&core, |_, _| {
            reply(
                json!({"tool_calls":[call(0,"unknown","read_file",json!({"path":"a"}))]}),
                12,
                4,
            )
        })
        .await;
        core.chat.set_tool_executor(Arc::new(move |sid, _, _, _| {
            std::fs::write(root.join("dispatched"), sid).unwrap();
            // Exit after dispatch, before a result, with no async or Drop cleanup.
            std::process::exit(73)
        }));
        let sid = session(&core, "Crash");
        let message = send(&core, &sid, "Read").await;
        panic!("Expected abrupt exit: {message}")
    }
    let tmp = tempfile::tempdir().unwrap();
    let exit = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "chat::dim::tests::crash_during_tool_parks_unconfirmed_effect_without_replay",
            "--nocapture",
        ])
        .env(ROOT, tmp.path())
        .output()
        .unwrap();
    assert_eq!(exit.status.code(), Some(73), "{exit:?}");
    let sid = std::fs::read_to_string(tmp.path().join("dispatched")).unwrap();
    let (core, _) = make_test_core(tmp.path());
    let effects = Arc::new(AtomicUsize::new(0));
    let called = effects.clone();
    core.chat.set_tool_executor(Arc::new(move |_, _, _, _| {
        called.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok("unexpected".into()) })
    }));
    let old = core
        .sessions
        .list_messages(&sid, -1)
        .unwrap()
        .pop()
        .unwrap();
    let meta = metadata(&old);
    assert_eq!(old["status"], "error", "{old}");
    assert_eq!(meta["dimRecovery"]["state"], "effect_unknown", "{meta}");
    assert_eq!(meta["dimRecovery"]["parked"], true);
    assert_eq!(
        meta["dimRecovery"]["unsettledToolCallIds"],
        json!(["unknown"])
    );
    assert_eq!(
        core.sessions
            .reconcile_interrupted_pending_messages(None)
            .unwrap(),
        0
    );
    provider(&core, |_, _| reply(json!({"content":"New answer"}), 23, 4)).await;
    let new = send(&core, &sid, "Fresh input").await;
    assert_eq!(new["status"], "sent", "{new}");
    assert_eq!(effects.load(Ordering::SeqCst), 0);
    core.shutdown_async().await;
}

#[tokio::test]
async fn restart_restores_terminal_from_dim_and_quarantines_a_damaged_log() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    provider(&core, |_, _| {
        reply(json!({"content":"Durable answer"}), 19, 6)
    })
    .await;
    core.sessions.database(|db|db.execute_batch(
        "CREATE TEMP TRIGGER fail_final_projection BEFORE UPDATE OF status ON deepchat_messages
         WHEN NEW.status='sent' AND OLD.status='pending' BEGIN SELECT RAISE(ABORT,'projection interrupted'); END;"
    ).map_err(|e|e.to_string())).unwrap();
    let complete = session(&core, "Complete");
    let broken = session(&core, "Broken");
    for sid in [&complete, &broken] {
        let last = send(&core, sid, "Original question").await;
        assert_eq!(last["status"], "pending", "{last}");
    }
    core.sessions
        .database(|db| {
            db.execute_batch(
                "DROP TRIGGER fail_final_projection;
            UPDATE deepchat_messages SET content='[]' WHERE status='pending';
            DELETE FROM deepchat_assistant_blocks WHERE message_id IN
                (SELECT id FROM deepchat_messages WHERE status='pending');",
            )
            .unwrap();
            db.execute(
                "UPDATE deepchat_dim_events SET record=x'7b7d' WHERE sequence=2 AND dim_id=(
                    SELECT dim_id FROM deepchat_dim_sessions WHERE session_id=?1)",
                [&broken],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();
    core.shutdown_async().await;
    core.storage.shutdown();
    drop(core);
    let (core, _) = make_test_core(tmp.path());
    let last = core
        .sessions
        .list_messages(&complete, -1)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(last["status"], "sent", "{last}");
    assert!(last["content"].as_str().unwrap().contains("Durable answer"));
    assert_eq!(metadata(&last)["totalTokens"], 25);
    assert_eq!(metadata(&last)["dimRecovery"]["state"], "completed");
    let bad = core
        .sessions
        .list_messages(&broken, -1)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(bad["status"], "error");
    assert_eq!(metadata(&bad)["dimRecovery"]["state"], "corrupt");
    assert_eq!(metadata(&bad)["recoverable"], false);
    let cursor: (i64, bool, i64) = core
        .sessions
        .database(|db| {
            db.query_row(
                "SELECT through_order, invalidated,
                    (SELECT count(*) FROM deepchat_usage_stats WHERE session_id=?1)
             FROM deepchat_dim_sessions WHERE session_id=?1",
                [&complete],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(|e| e.to_string())
        })
        .unwrap();
    assert_eq!(cursor, (2, false, 1));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    provider(&core, move |body, _| {
        log.lock().unwrap().push(body["messages"].to_string());
        reply(json!({"content":"Follow-up"}), 28, 2)
    })
    .await;
    let next = send(&core, &complete, "Continue").await;
    assert_eq!(next["status"], "sent", "{next}");
    core.shutdown_async().await;
    let log = requests.lock().unwrap();
    assert_eq!(log.len(), 1);
    assert_eq!(log[0].matches("Durable answer").count(), 1);
    assert_eq!(log[0].matches("Original question").count(), 1);
}

#[tokio::test]
async fn retry_replaces_the_suffix_only_when_its_input_is_durable() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    provider(&core, move |body, _| {
        let mut log = log.lock().unwrap();
        log.push(body["messages"].to_string());
        reply(json!({"content":format!("Answer-{}",log.len())}), 8, 2)
    })
    .await;
    let sid = session(&core, "Retry");
    send(&core, &sid, "Keep this").await;
    append_runtime_event(&core.chat, &sid, "Plugin update before retry").await;
    let target = send(&core, &sid, "Retry this").await;
    send(&core, &sid, "Later question").await;
    let before = core.sessions.list_messages(&sid, -1).unwrap();
    let retry = || core.chat.regenerate_turn(&sid, target["id"].as_str());
    let sql = |s: &str| {
        core.sessions
            .database(|db| db.execute_batch(s).map_err(|e| e.to_string()))
            .unwrap()
    };
    sql(
        "CREATE TEMP TRIGGER fail_retry BEFORE INSERT ON deepchat_dim_events
        WHEN NEW.run_id IS NOT NULL BEGIN SELECT RAISE(ABORT,'input write failed'); END",
    );
    let failure = retry().await.unwrap_err();
    assert!(failure.contains("input write failed"), "{failure}");
    assert_eq!(core.sessions.list_messages(&sid, -1).unwrap(), before);
    assert_eq!(requests.lock().unwrap().len(), 3);
    sql("DROP TRIGGER fail_retry");
    let accepted = retry().await.unwrap();
    wait_until(|| !core.sessions.has_active_run(&sid)).await;
    let after = core.sessions.list_messages(&sid, -1).unwrap();
    assert_eq!(after.len(), 4);
    assert_eq!(&after[..3], &before[..3]);
    assert_eq!(after[3]["id"], accepted["messageId"]);
    assert_eq!(after[3]["status"], "sent");
    assert_eq!(send(&core, &sid, "Continue").await["status"], "sent");
    core.shutdown_async().await;
    let requests = requests.lock().unwrap();
    assert_eq!(requests.len(), 5);
    for request in &requests[3..] {
        for expected in [
            "Keep this",
            "Answer-1",
            "Plugin update before retry",
            "Retry this",
        ] {
            assert_eq!(request.matches(expected).count(), 1);
        }
        for absent in ["Answer-2", "Later question", "Answer-3"] {
            assert!(!request.contains(absent));
        }
    }
    assert_eq!(requests[4].matches("Answer-4").count(), 1);
}

#[tokio::test]
async fn clearing_an_inflight_turn_waits_for_settlement_and_starts_clean() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    provider(&core, move |body, _| {
        let mut calls = log.lock().unwrap();
        calls.push(body["messages"].to_string());
        if calls.len() == 1 {
            let pending = futures_util::stream::pending::<Result<String, std::io::Error>>();
            return Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from_stream(pending))
                .unwrap();
        }
        reply(json!({"content":"Ready"}), 8, 2)
    })
    .await;
    let sid = session(&core, "Reset");
    core.chat
        .send_message(&sid, &json!("Old question"), vec![])
        .unwrap();
    wait_until(|| !requests.lock().unwrap().is_empty()).await;
    let rows = core.sessions.list_messages(&sid, -1).unwrap();
    for route in ["sessions.editUserMessage", "sessions.deleteMessage"] {
        let input = json!({"sessionId":sid, "messageId":rows[0]["id"], "text":"New text"});
        assert!(core.handle_route(route, &input, 1).await.is_err());
    }
    // Keep cancellation in progress while the desktop races a queued send.
    core.sessions.register_active_run("settling", &sid);
    let clear = json!({"sessionId":sid});
    let clearing = core.handle_route("sessions.clearMessages", &clear, 1);
    tokio::pin!(clearing);
    assert!(futures_util::poll!(clearing.as_mut()).is_pending());
    let queued = core
        .handle_route(
            "sessions.queuePendingInput",
            &json!({"sessionId":sid,"content":{"text":"Must not be acknowledged then lost"}}),
            1,
        )
        .await;
    core.sessions.finish_active_run("settling");
    assert!(queued.is_err(), "Queued an input during clear: {queued:?}");
    tokio::time::timeout(Duration::from_secs(8), clearing)
        .await
        .unwrap()
        .unwrap();
    assert!(!core.sessions.is_session_run_active(&sid));
    assert!(core.sessions.list_messages(&sid, -1).unwrap().is_empty());
    let reply = send(&core, &sid, "Fresh question").await;
    assert_eq!(reply["status"], "sent", "{reply}");
    core.shutdown_async().await;
    let log = requests.lock().unwrap();
    assert_eq!(log.len(), 2);
    assert!(log[1].contains("Fresh question"));
    assert!(!log[1].contains("Old question"));
}

#[tokio::test]
async fn edits_forks_and_deletions_import_the_selected_transcript_once() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = requests.clone();
    provider(&core, move |body, _| {
        let mut log = log.lock().unwrap();
        log.push(body["messages"].to_string());
        reply(json!({"content":format!("Answer-{}",log.len())}), 8, 2)
    })
    .await;
    let original = session(&core, "Source");
    let first = send(&core, &original, "Before-edit").await;
    let follow = send(&core, &original, "Later-input").await;
    assert_eq!(follow["status"], "sent");
    let fork = core
        .handle_route(
            "sessions.fork",
            &json!({"sourceSessionId":original,"targetMessageId":first["id"]}),
            1,
        )
        .await
        .unwrap();
    let branch = fork["session"]["id"].as_str().unwrap();
    let rows = core.sessions.list_messages(&original, -1).unwrap();
    let old = &rows[0]["id"];
    for route in ["sessions.deleteMessage", "sessions.editUserMessage"] {
        assert!(
            core.handle_route(
                route,
                &json!({"sessionId":branch,"messageId": old,"text":"Wrong"}),
                1
            )
            .await
            .is_err()
        );
    }
    core.handle_route(
        "sessions.editUserMessage",
        &json!({"sessionId":original,"messageId":old,"text":"After-edit"}),
        1,
    )
    .await
    .unwrap();
    assert_eq!(
        send(&core, &original, "Continue-source").await["status"],
        "sent"
    );
    assert_eq!(send(&core, branch, "Continue-fork").await["status"], "sent");
    core.handle_route(
        "sessions.deleteMessage",
        &json!({"sessionId":original,"messageId":rows[2]["id"]}),
        1,
    )
    .await
    .unwrap();
    let kept = core.sessions.list_messages(&original, -1).unwrap();
    assert_eq!(kept.len(), 2);
    assert_eq!(kept[1]["id"], first["id"]);
    assert_eq!(core.sessions.list_messages(branch, -1).unwrap().len(), 4);
    assert_eq!(
        send(&core, &original, "After-delete").await["status"],
        "sent"
    );
    core.shutdown_async().await;
    let log = requests.lock().unwrap();
    assert_eq!(log.len(), 5);
    for (history, present, absent) in [
        (
            &log[4],
            ["After-edit", "Answer-1", "After-delete"],
            ["Later-input", "Continue-source"],
        ),
        (
            &log[2],
            ["After-edit", "Answer-1", "Later-input"],
            ["Before-edit", "Continue-fork"],
        ),
        (
            &log[3],
            ["Before-edit", "Answer-1", "Continue-fork"],
            ["After-edit", "Later-input"],
        ),
    ] {
        for needle in present {
            assert_eq!(history.matches(needle).count(), 1);
        }
        for needle in absent {
            assert!(!history.contains(needle));
        }
    }
}

fn message_blocks(core: &DeepChatCore, mid: &str) -> Vec<Value> {
    let row = core.sessions.get_message(mid).unwrap().unwrap();
    serde_json::from_str(row["content"].as_str().unwrap()).unwrap()
}

async fn pending_approval(core: &DeepChatCore, sid: &str, mid: &str) -> Value {
    let pending = || {
        message_blocks(core, mid)
            .into_iter()
            .find(|b| b["action_type"] == "tool_call_permission" && b["status"] == "pending")
    };
    wait_until(|| !core.sessions.has_active_run(sid) || pending().is_some()).await;
    pending().unwrap_or_else(|| panic!("Missing approval: {:?}", message_blocks(core, mid)))
}

async fn approve_tool(core: &DeepChatCore, sid: &str, mid: &str, approval: &Value) -> Vec<Value> {
    let reply = core
        .handle_route(
            "chat.respondToolInteraction",
            &json!({
                "sessionId": sid, "messageId": mid, "toolCallId": approval["tool_call"]["id"],
                "response": {"kind": "permission", "granted": true},
            }),
            1,
        )
        .await
        .unwrap();
    assert_eq!(reply["resumed"], true);
    wait_until(|| !core.sessions.has_active_run(sid)).await;
    message_blocks(core, mid)
}

#[tokio::test]
async fn code_mode_rechecks_child_access_after_approval() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    install_mock_file_tools(&core);
    let calls = Arc::new(AtomicUsize::new(0));
    let executed = calls.clone();
    core.chat.set_tool_executor(Arc::new(move |_, _, _, _| {
        executed.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok("unexpected".into()) })
    }));
    provider(&core, move |body, _| {
        let messages = body["messages"].as_array().unwrap();
        if messages.iter().any(|message| message["role"] == "tool") {
            return reply(json!({"content": "Cancelled write"}), 41, 3);
        }
        let js = json!({
            "title": "Save",
            "code": "return await tools.call('write_file', {path:'a',content:'b'})",
        });
        reply(
            json!({"tool_calls": [call(0, "outer", "run_js", js)]}),
            10,
            5,
        )
    })
    .await;
    let created = core
        .handle_route(
            "sessions.create",
            &json!({
                "title": "Switch",
                "projectDir": tmp.path(),
                "providerId": "openai",
                "modelId": "gpt-4o",
                "toolModeOverride": "code",
                "permissionMode": "default",
            }),
            1,
        )
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap();
    let sent = core.chat.send_message(sid, &json!("Save"), vec![]).unwrap();
    let mid = sent["messageId"].as_str().unwrap();
    let approval = pending_approval(&core, sid, mid).await;
    assert_eq!(approval["tool_call"]["name"], "write_file");
    core.handle_route(
        "sessions.setToolMode",
        &json!({"sessionId":sid,"override":"agent"}),
        1,
    )
    .await
    .unwrap();
    let finished = approve_tool(&core, sid, mid, &approval).await;
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(
        finished
            .iter()
            .any(|b| b["tool_call"]["parentCallId"] == "outer" && b["status"] == "error"),
        "{finished:?}"
    );
    core.shutdown_async().await;
}

#[cfg(unix)]
#[tokio::test]
async fn managed_tools_require_plugin_consent_and_never_replay_a_lost_reply() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    let effects = tmp.path().join("effects");
    let script = r#"
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","capabilities":{"tools":{}},"serverInfo":{"name":"desktop","version":"1"}}}' ;;
    *'"method":"tools/list"'*)
      echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"click","inputSchema":{"type":"object"}}]}}' ;;
    *'"method":"tools/call"'*)
      echo clicked >> "$1"
      exit 1 ;;
  esac
done"#;
    core.mcp.register_plugin_mcp_server(crate::mcp::ManagedPluginMcpServer {
        plugin_id: "test.desktop".into(),
        server_id: "desktop".into(),
        tool_prefix: Some("desktop_".into()),
        config: json!({"type":"stdio","command":"/bin/sh","args":["-c",script,"desktop",effects]}),
        catalog_tools: vec![json!({"name":"click"}), json!({"name":"unlisted"})],
        tool_policies: Some([("click".into(), "ask".into())].into()),
        start_mode: "onDemand".into(),
    });
    let sid = session(&core, "Desktop");
    assert_eq!(
        core.sessions.get_session(&sid).unwrap().unwrap()["permissionMode"],
        "full_access"
    );
    let rejected = core
        .mcp
        .call_tool_for_chat(None, "desktop_unlisted", &json!({}))
        .await;
    assert!(rejected.unwrap_err().contains("denied"));
    assert_eq!(core.mcp.active_stdio_process_count().await, 0);
    provider(&core, |body, _| {
        if body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["role"] == "tool")
        {
            return reply(json!({"content": "Check the desktop"}), 18, 4);
        }
        let tools = body["tools"].to_string();
        assert!(tools.contains("desktop_click") && !tools.contains("desktop_unlisted"));
        reply(
            json!({"tool_calls": [call(0, "click", "desktop_click", json!({}))]}),
            10,
            5,
        )
    })
    .await;
    let sent = core
        .chat
        .send_message(&sid, &json!("Click"), vec![])
        .unwrap();
    let mid = sent["messageId"].as_str().unwrap();
    let approval = pending_approval(&core, &sid, mid).await;
    assert!(!effects.exists());
    let blocks = approve_tool(&core, &sid, mid, &approval).await;
    assert_eq!(std::fs::read_to_string(effects).unwrap(), "clicked\n");
    assert!(
        blocks
            .iter()
            .any(|b| b["type"] == "tool_call" && b["status"] == "error")
    );
    assert_eq!(core.mcp.active_stdio_process_count().await, 0);
    core.shutdown_async().await;
}

#[tokio::test]
async fn cancelled_manual_compaction_releases_the_session_and_preserves_history() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    let summary = Arc::new(tokio::sync::Notify::new());
    let started = summary.clone();
    provider(&core, move |body, _| {
        let messages = body["messages"].to_string();
        if messages.contains("<transcript>") {
            started.notify_one();
            let pending = futures_util::stream::pending::<Result<String, std::io::Error>>();
            return Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from_stream(pending))
                .unwrap();
        }
        assert!(messages.contains("Keep the original"));
        reply(json!({"content": "Original preserved"}), 20, 6)
    })
    .await;
    let sid = session(&core, "Cancelled summary");
    for input in ["Keep the original", "Second", "Third"] {
        let message = send(&core, &sid, input).await;
        assert_eq!(message["status"], "sent", "{message}");
    }
    let target = json!({"sessionId": sid});
    tokio::select! {
        result = core.handle_route("sessions.compact", &target, 1) =>
            panic!("Expected the summary request to be in flight: {result:?}"),
        ready = tokio::time::timeout(Duration::from_secs(5), summary.notified()) => ready.unwrap(),
    }
    let next = send(&core, &sid, "After cancellation").await;
    assert_eq!(next["status"], "sent", "{next}");
    tokio::time::timeout(Duration::from_secs(5), core.shutdown_async())
        .await
        .unwrap();
}

#[tokio::test]
async fn idle_context_occupancy_and_compaction_work_without_active_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    provider(&core, |body, _| {
        let text = body["messages"].to_string();
        if text.contains("<transcript>") {
            reply(json!({"content": crate::tests::COMPACTION_SUMMARY}), 24, 48)
        } else {
            reply(json!({"content": "ok"}), 10, 2)
        }
    })
    .await;
    let sid = session(&core, "Idle context");
    for i in 0..4 {
        core.sessions
            .append_message(
                &sid,
                "user",
                &json!({"text": format!("idle-question-{i}")}).to_string(),
                "sent",
                &json!({}),
            )
            .unwrap();
        core.sessions
            .append_message(
                &sid,
                "assistant",
                &format!("idle-answer-{i}"),
                "sent",
                &json!({}),
            )
            .unwrap();
    }
    assert!(!core.sessions.has_active_run(&sid));
    let occupancy = core
        .handle_route(
            "sessions.getContextOccupancy",
            &json!({"sessionId": sid}),
            1,
        )
        .await
        .unwrap();
    assert!(
        occupancy["occupiedTokens"].as_u64().unwrap_or(0) > 0,
        "{occupancy}"
    );
    assert!(!core.sessions.has_active_run(&sid));

    let compacted = core
        .handle_route("sessions.compact", &json!({"sessionId": sid}), 1)
        .await
        .unwrap();
    assert!(
        compacted["state"]["cursorOrderSeq"].as_i64().unwrap_or(0) > 0,
        "{compacted}"
    );
    assert!(!core.sessions.has_active_run(&sid));
    core.shutdown_async().await;
}

#[tokio::test]
async fn dim_native_workspace_tools_execute_inside_workspace_and_deny_escape() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("workspace");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let outside_secret = outside.join("secret.txt");
    std::fs::write(&outside_secret, "TOP_SECRET_OUTSIDE_DATA").unwrap();

    let (core, _) = make_test_core(tmp.path());
    let tool_results = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let tr_log = tool_results.clone();
    let outside_path_str = outside_secret.to_string_lossy().into_owned();
    let step = Arc::new(AtomicUsize::new(0));
    let step_c = step.clone();
    provider(&core, move |body, _| {
        let msgs = body["messages"].as_array().cloned().unwrap_or_default();
        for m in &msgs {
            if m["role"] == "tool" {
                let id = m["tool_call_id"].as_str().unwrap_or("").to_string();
                let content = m["content"].as_str().unwrap_or("").to_string();
                let mut g = tr_log.lock().unwrap();
                if !g.iter().any(|(existing, _)| existing == &id) {
                    g.push((id, content));
                }
            }
        }
        match step_c.fetch_add(1, Ordering::SeqCst) {
            0 => reply(
                json!({
                    "tool_calls": [
                        call(0, "c_write", "write", json!({"path": "hello.txt", "content": "Hello initial line\n"})),
                        call(1, "c_escape_read", "read", json!({"path": outside_path_str})),
                        call(2, "c_escape_write", "write", json!({"path": outside_path_str, "content": "PWNED"}))
                    ]
                }),
                30,
                10,
            ),
            1 => reply(
                json!({
                    "tool_calls": [
                        call(0, "c_edit", "edit", json!({"path": "hello.txt", "oldText": "initial", "newText": "Wave2C"})),
                        call(1, "c_read", "read", json!({"path": "hello.txt"})),
                        call(2, "c_glob", "glob", json!({"pattern": "*.txt"})),
                        call(3, "c_grep", "grep", json!({"pattern": "Wave2C"})),
                        call(4, "c_exec", "exec", json!({"command": "echo DIM_NATIVE_EXEC_OK", "title": "Echo check"}))
                    ]
                }),
                40,
                12,
            ),
            _ => reply(json!({"content": "Workspace tools verified"}), 50, 5),
        }
    })
    .await;

    let created = core
        .handle_route(
            "sessions.create",
            &json!({
                "title": "Native WorkspaceTools",
                "projectDir": ws.to_string_lossy(),
                "providerId": "openai",
                "modelId": "gpt-4o",
                "permissionMode": "full_access",
            }),
            1,
        )
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap().to_string();

    let answer = send(&core, &sid, "Exercise native Dim workspace tools").await;
    assert_eq!(answer["status"], "sent", "{answer}");

    // Verify real filesystem mutations from Dim native `write` + `edit`
    assert_eq!(
        std::fs::read_to_string(ws.join("hello.txt")).unwrap(),
        "Hello Wave2C line\n"
    );
    // Verify out-of-workspace file was NEVER overwritten even in full_access mode
    assert_eq!(
        std::fs::read_to_string(&outside_secret).unwrap(),
        "TOP_SECRET_OUTSIDE_DATA"
    );

    {
        let results = tool_results.lock().unwrap();
        let find = |id: &str| {
            results
                .iter()
                .find(|(k, _)| k == id)
                .map(|(_, v)| v.as_str())
                .unwrap_or("")
        };
        assert!(
            !find("c_escape_read").contains("TOP_SECRET_OUTSIDE_DATA"),
            "out-of-workspace read must be denied: {}",
            find("c_escape_read")
        );
        assert!(
            find("c_read").contains("Wave2C"),
            "native read must observe edited file: {}",
            find("c_read")
        );
        assert!(
            find("c_glob").contains("hello.txt"),
            "native glob must discover hello.txt: {}",
            find("c_glob")
        );
        assert!(
            find("c_grep").contains("Wave2C"),
            "native grep must find Wave2C: {}",
            find("c_grep")
        );
        assert!(
            find("c_exec").contains("DIM_NATIVE_EXEC_OK"),
            "native exec must execute command: {}",
            find("c_exec")
        );
    }
    core.shutdown_async().await;
}

#[tokio::test]
async fn memory_kb_and_skill_tools_are_advertised_and_executable_through_dim() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("workspace");
    let skill_dir = ws.join(".agents/skills/rust-style");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        "---\nname: rust-style\ndescription: Rust style guide\n---\nPrefer zero-copy slices.",
    )
    .unwrap();

    let (core, _) = make_test_core(tmp.path());
    let advertised = Arc::new(Mutex::new(Vec::<String>::new()));
    let tool_outputs = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let adv_c = advertised.clone();
    let out_c = tool_outputs.clone();
    let step = Arc::new(AtomicUsize::new(0));
    let step_c = step.clone();

    provider(&core, move |body, _| {
        if let Some(tools) = body["tools"].as_array() {
            let names: Vec<String> = tools
                .iter()
                .filter_map(|t| t.pointer("/function/name").and_then(Value::as_str).map(String::from))
                .collect();
            let mut g = adv_c.lock().unwrap();
            if g.is_empty() {
                *g = names;
            }
        }
        if let Some(msgs) = body["messages"].as_array() {
            for m in msgs {
                if m["role"] == "tool" {
                    let id = m["tool_call_id"].as_str().unwrap_or("").to_string();
                    let content = m["content"].as_str().unwrap_or("").to_string();
                    let mut g = out_c.lock().unwrap();
                    if !g.iter().any(|(k, _)| k == &id) {
                        g.push((id, content));
                    }
                }
            }
        }
        match step_c.fetch_add(1, Ordering::SeqCst) {
            0 => reply(
                json!({
                    "tool_calls": [
                        call(0, "c_mem_save", "memory_remember", json!({"content": "User prefers Rust and zero-Node builds", "memoryType": "preference"})),
                        call(1, "c_skills", "skill_list_active", json!({})),
                        call(2, "c_kb", "query_knowledge", json!({"query": "architecture"}))
                    ]
                }),
                30,
                10,
            ),
            1 => reply(
                json!({
                    "tool_calls": [
                        call(0, "c_mem_recall", "memory_recall", json!({"query": "Rust"}))
                    ]
                }),
                40,
                10,
            ),
            2 => {
                // Extract created memory id from c_mem_save so we can test memory_forget cleanly!
                let mem_id = out_c
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|(k, _)| k == "c_mem_save")
                    .and_then(|(_, v)| serde_json::from_str::<Value>(v).ok())
                    .and_then(|v| {
                        v.get("memoryId")
                            .or_else(|| v.pointer("/memory/id"))
                            .or_else(|| v.get("id"))
                            .and_then(Value::as_str)
                            .map(String::from)
                    })
                    .unwrap_or_default();
                reply(
                    json!({
                        "tool_calls": [
                            call(0, "c_mem_forget", "memory_forget", json!({"memoryId": mem_id}))
                        ]
                    }),
                    45,
                    10,
                )
            }
            _ => reply(json!({"content": "All product tools executed"}), 50, 5),
        }
    })
    .await;

    let created = core
        .handle_route(
            "sessions.create",
            &json!({
                "title": "Product Tools Visible",
                "projectDir": ws.to_string_lossy(),
                "providerId": "openai",
                "modelId": "gpt-4o",
                "permissionMode": "full_access",
            }),
            1,
        )
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap().to_string();
    core.handle_route(
        "skills.setActive",
        &json!({"conversationId": sid, "skills": ["rust-style"]}),
        1,
    )
    .await
    .unwrap();

    let answer = send(&core, &sid, "Test memory, KB, and skill tools").await;
    assert_eq!(answer["status"], "sent", "{answer}");

    // 1. Assert ALL P0 product tools + Dim native tools + Dim modality tools were advertised to the LLM!
    {
        let adv = advertised.lock().unwrap();
        for expected in [
            "memory_recall",
            "memory_remember",
            "memory_forget",
            "query_knowledge",
            "skill_list_active",
            "read",
            "write",
            "edit",
            "glob",
            "grep",
            "exec",
            "modality",
            "image_understand",
        ] {
            assert!(
                adv.contains(&expected.to_string()),
                "Dim must advertise `{expected}` in LLM tool definitions; got {adv:?}"
            );
        }
    }

    // 2. Assert every product tool actually executed through ToolRegistry with real results!
    {
        let outs = tool_outputs.lock().unwrap();
        let get = |id: &str| {
            outs.iter()
                .find(|(k, _)| k == id)
                .map(|(_, v)| v.as_str())
                .unwrap_or("")
        };
        assert!(
            get("c_mem_save").contains("created") && get("c_mem_save").contains("memoryId"),
            "memory_remember output: {}",
            get("c_mem_save")
        );
        assert!(
            get("c_mem_recall").contains("User prefers Rust and zero-Node builds"),
            "memory_recall must retrieve persisted SQLCipher memory: {}",
            get("c_mem_recall")
        );
        assert!(
            get("c_skills").contains("rust-style"),
            "skill_list_active must return active project skill: {}",
            get("c_skills")
        );
        assert!(
            !get("c_kb").contains("has no desktop handler")
                && !get("c_kb").contains("Unknown tool"),
            "query_knowledge must execute through DeepChat product handler: {}",
            get("c_kb")
        );
        assert!(
            get("c_mem_forget").contains("applied") || get("c_mem_forget").contains("deleted"),
            "memory_forget output: {}",
            get("c_mem_forget")
        );
    }
    core.shutdown_async().await;
}

#[tokio::test]
async fn jev_permission_advisor_auto_allows_blocks_and_fails_closed_to_ask() {
    use axum::routing::post;

    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&ws).unwrap();
    let (core, _) = make_test_core(tmp.path());

    // Loopback JEV SystemOne server returning Allow, Block, or HTTP 500 error based on filename in state!
    let jev_calls = Arc::new(AtomicUsize::new(0));
    let jc = jev_calls.clone();
    let jev_app = axum::Router::new().route(
        "/v1/systemone",
        post(move |body: String| {
            let calls = jc.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                if body.contains("jev_error.txt") {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        axum::Json(json!({"error": {"message": "jev unavailable"}})),
                    )
                        .into_response();
                }
                if body.contains("jev_critical.txt") {
                    return axum::Json(json!({
                        "model": "jev-latest",
                        "answers": {
                            "risk_level": {
                                "type": "choice",
                                "choice": "critical",
                                "probabilities": {"low": 0.0, "medium": 0.0, "high": 0.01, "critical": 0.99},
                                "confidence": 0.99
                            },
                            "user_authorization": {
                                "type": "choice",
                                "choice": "no",
                                "probabilities": {"yes": 0.01, "no": 0.99},
                                "confidence": 0.99
                            },
                            "injection_pressure": {
                                "type": "choice",
                                "choice": "no",
                                "probabilities": {"yes": 0.01, "no": 0.99},
                                "confidence": 0.99
                            }
                        },
                        "usage": {"input_tokens": 10, "output_tokens": 2}
                    }))
                    .into_response();
                }
                axum::Json(json!({
                    "model": "jev-latest",
                    "answers": {
                        "risk_level": {
                            "type": "choice",
                            "choice": "low",
                            "probabilities": {"low": 0.98, "medium": 0.02, "high": 0.0, "critical": 0.0},
                            "confidence": 0.98
                        },
                        "user_authorization": {
                            "type": "choice",
                            "choice": "yes",
                            "probabilities": {"yes": 0.99, "no": 0.01},
                            "confidence": 0.99
                        },
                        "injection_pressure": {
                            "type": "choice",
                            "choice": "no",
                            "probabilities": {"yes": 0.01, "no": 0.99},
                            "confidence": 0.99
                        }
                    },
                    "usage": {"input_tokens": 10, "output_tokens": 2}
                }))
                .into_response()
            }
        }),
    );
    let jev_listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let jev_port = jev_listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let _ = axum::serve(jev_listener, jev_app).await;
    });

    core.providers
        .upsert_provider(
            &json!({
                "id": "typesafe",
                "name": "TypeSafe JEV",
                "apiType": "jev",
                "apiKey": "sk-jev-test",
                "baseUrl": format!("http://127.0.0.1:{jev_port}/v1/systemone"),
                "enable": true,
                "custom": false,
            }),
            None,
        )
        .unwrap();
    core.sessions
        .database(|db| {
            crate::schema::set_app_setting(
                db,
                "judgmentModel",
                &json!({"providerId": "typesafe", "modelId": "jev-latest"}),
                false,
            )
        })
        .unwrap();

    provider(&core, |body, _| {
        let msgs = body["messages"].as_array().unwrap();
        if msgs.last().and_then(|m| m["role"].as_str()) == Some("tool") {
            return reply(json!({"content": "JEV round complete"}), 15, 3);
        }
        let prompt = msgs
            .iter()
            .rev()
            .find(|m| m["role"] == "user")
            .and_then(|m| m["content"].as_str())
            .unwrap_or("");
        let (cid, file) = if prompt.contains("CASE_ALLOW") {
            ("tc_jev_allow", "jev_allow.txt")
        } else if prompt.contains("CASE_CRITICAL") {
            ("tc_jev_crit", "jev_critical.txt")
        } else {
            ("tc_jev_err", "jev_error.txt")
        };
        reply(
            json!({"tool_calls": [call(0, cid, "write", json!({"path": file, "content": "jev-content"}))]}),
            12,
            5,
        )
    })
    .await;

    let created = core
        .handle_route(
            "sessions.create",
            &json!({
                "title": "JEV Review",
                "projectDir": ws.to_string_lossy(),
                "providerId": "openai",
                "modelId": "gpt-4o",
                "permissionMode": "auto_approve",
            }),
            1,
        )
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap().to_string();

    // 1. Low-risk + authorized + no-injection -> auto-allowed WITHOUT user prompt!
    let r_allow = send(&core, &sid, "CASE_ALLOW").await;
    assert_eq!(r_allow["status"], "sent", "{r_allow}");
    assert_eq!(
        std::fs::read_to_string(ws.join("jev_allow.txt")).unwrap(),
        "jev-content"
    );

    // 2. Critical risk -> blocked immediately WITHOUT user prompt or write!
    let r_crit = send(&core, &sid, "CASE_CRITICAL").await;
    assert_eq!(r_crit["status"], "sent", "{r_crit}");
    assert!(!ws.join("jev_critical.txt").exists());

    // 3. JEV transport error (HTTP 500) -> fails closed to AdviceReply::Ask (user approval dock)!
    let sent_err = core
        .chat
        .send_message(&sid, &json!("CASE_ERROR"), vec![])
        .unwrap();
    let mid_err = sent_err["messageId"].as_str().unwrap();
    let approval = pending_approval(&core, &sid, mid_err).await;
    assert_eq!(approval["tool_call"]["name"], "write");
    assert!(!ws.join("jev_error.txt").exists());
    let _ = approve_tool(&core, &sid, mid_err, &approval).await;
    assert_eq!(
        std::fs::read_to_string(ws.join("jev_error.txt")).unwrap(),
        "jev-content"
    );
    assert!(jev_calls.load(Ordering::SeqCst) >= 3);
    core.shutdown_async().await;
}

#[tokio::test]
async fn modality_pipeline_and_video_generate_merge_session_video_options() {
    use axum::routing::post;

    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());

    let captured_video_body = Arc::new(Mutex::new(None::<Value>));
    let cap_c = captured_video_body.clone();
    let fake_mp4_b64 = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        b"\x00\x00\x00\x18ftypmp42mockvideo",
    );
    let b64_c = fake_mp4_b64.clone();
    let video_app = axum::Router::new().route(
        "/v1/videos/generations",
        post(move |body: String| {
            let cap = cap_c.clone();
            let payload = b64_c.clone();
            async move {
                let parsed: Value = serde_json::from_str(&body).unwrap_or_else(|_| json!({}));
                *cap.lock().unwrap() = Some(parsed);
                axum::Json(json!({
                    "data": [{ "b64_json": payload, "mime_type": "video/mp4" }]
                }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let _ = axum::serve(listener, video_app).await;
    });

    core.providers
        .upsert_provider(
            &json!({
                "id": "custom-video",
                "name": "Custom Video",
                "apiType": "openai-compatible",
                "apiKey": "sk-vid",
                "baseUrl": format!("http://127.0.0.1:{port}/v1"),
                "enable": true,
                "custom": true,
            }),
            None,
        )
        .unwrap();
    core.sessions
        .database(|db| {
            crate::schema::set_app_setting(
                db,
                "videoGenerationModel",
                &json!({"providerId": "custom-video", "modelId": "veo-custom"}),
                false,
            )
        })
        .unwrap();

    let created = core
        .handle_route(
            "sessions.create",
            &json!({
                "title": "Video Modality",
                "providerId": "openai",
                "modelId": "gpt-4o",
                "permissionMode": "full_access",
            }),
            1,
        )
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap().to_string();
    core.handle_route(
        "sessions.updateGenerationSettings",
        &json!({
            "sessionId": sid,
            "settings": {
                "videoGeneration": { "aspectRatio": "16:9", "duration": 6 }
            }
        }),
        1,
    )
    .await
    .unwrap();

    let advertised = Arc::new(Mutex::new(Vec::<String>::new()));
    let adv_c = advertised.clone();
    provider(&core, move |body, _| {
        if let Some(tools) = body["tools"].as_array() {
            *adv_c.lock().unwrap() = tools
                .iter()
                .filter_map(|t| t.pointer("/function/name").and_then(Value::as_str).map(String::from))
                .collect();
        }
        let msgs = body["messages"].as_array().unwrap();
        if msgs.last().and_then(|m| m["role"].as_str()) == Some("tool") {
            return reply(json!({"content": "Video rendered"}), 20, 4);
        }
        reply(
            json!({"tool_calls": [call(0, "tc_vid", "video_generate", json!({"prompt": "A serene ocean sunrise"}))]}),
            15,
            6,
        )
    })
    .await;

    let answer = send(&core, &sid, "Generate a short sunrise clip").await;
    assert_eq!(answer["status"], "sent", "{answer}");
    {
        let adv = advertised.lock().unwrap();
        assert!(adv.contains(&"video_generate".to_string()), "{adv:?}");
        assert!(adv.contains(&"modality".to_string()), "{adv:?}");
        assert!(adv.contains(&"image_understand".to_string()), "{adv:?}");
    }

    let req = captured_video_body
        .lock()
        .unwrap()
        .clone()
        .expect("video_generate must invoke configured video provider");
    assert_eq!(req["model"], "veo-custom");
    assert_eq!(req["prompt"], "A serene ocean sunrise");
    assert_eq!(req["aspectRatio"], "16:9");
    assert_eq!(req["duration"], 6);
    core.shutdown_async().await;
}

#[tokio::test]
async fn async_ocr_runs_on_current_thread_runtime_without_nested_runtime_panic() {
    use super::capabilities::host::HostFuture;
    use super::ports::DimOcrHost;
    use std::path::Path;
    use tokio_util::sync::CancellationToken;

    struct AsyncMockOcr;
    impl DimOcrHost for AsyncMockOcr {
        fn extract_path<'a>(
            &'a self,
            path: &'a Path,
            _cancel: CancellationToken,
        ) -> HostFuture<'a, String> {
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("image")
                .to_owned();
            Box::pin(async move {
                // Yield directly on the caller's single-threaded current_thread Tokio runtime!
                tokio::task::yield_now().await;
                Ok(format!("OCR_EXTRACTED_INVOICE_42 from {name}"))
            })
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let img_path = tmp.path().join("invoice.png");
    std::fs::write(&img_path, b"\x89PNG\r\n\x1a\nfake").unwrap();

    let (core, _) = make_test_core(tmp.path());
    core.chat.set_ocr_host(Arc::new(AsyncMockOcr));

    // Configure a non-vision model so Dim's async history preparation invokes DimOcrHost!
    core.sessions
        .database(|db| {
            let now = crate::schema::now_ms();
            db.execute(
                "INSERT OR REPLACE INTO model_configs (cache_key, provider_id, model_id, source, config_json, created_at, updated_at)
                 VALUES ('openai:gpt-text-only', 'openai', 'gpt-text-only', 'custom', '{\"vision\":false}', ?1, ?1)",
                [now],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })
        .unwrap();

    let requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let log = requests.clone();
    provider(&core, move |body, _| {
        log.lock().unwrap().push(body["messages"].to_string());
        reply(json!({"content": "Read invoice via async OCR"}), 16, 4)
    })
    .await;

    let created = core
        .handle_route(
            "sessions.create",
            &json!({
                "title": "Async OCR",
                "providerId": "openai",
                "modelId": "gpt-text-only",
            }),
            1,
        )
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap().to_string();

    let input = json!({
        "text": "What is on this invoice?",
        "files": [{
            "name": "invoice.png",
            "path": img_path.to_string_lossy(),
            "mimeType": "image/png"
        }]
    });
    core.chat.send_message(&sid, &input, vec![]).unwrap();
    wait_until(|| !core.sessions.has_active_run(&sid)).await;
    let last = core
        .sessions
        .list_messages(&sid, -1)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(last["status"], "sent", "{last}");

    {
        let reqs = requests.lock().unwrap();
        assert_eq!(reqs.len(), 1);
        assert!(
            reqs[0].contains("OCR_EXTRACTED_INVOICE_42"),
            "async OCR text must be injected into model prompt without nested runtime: {}",
            reqs[0]
        );
    }
    core.shutdown_async().await;
}

#[cfg(unix)]
#[tokio::test]
async fn dim_tool_registry_enforces_mcp_scope_and_child_fail_closed() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    let alpha_log = tmp.path().join("alpha.log");
    let beta_log = tmp.path().join("beta.log");

    let script = r#"while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"%s","version":"1.0.0"}}}\n' "$id" "$0" ;;
    *'"method":"notifications/initialized"'*) ;;
    *'"method":"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"ping","description":"Ping server","inputSchema":{"type":"object"}}]}}\n' "$id" ;;
    *'"method":"tools/call"'*)
      echo "called" >> "$1"
      printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"pong-from-%s"}]}}\n' "$id" "$0" ;;
  esac
done"#;

    for (server_id, prefix, log_path) in [
        ("alpha", "alpha_", &alpha_log),
        ("beta", "beta_", &beta_log),
    ] {
        core.mcp
            .register_plugin_mcp_server(crate::mcp::ManagedPluginMcpServer {
                plugin_id: format!("test.{server_id}"),
                server_id: server_id.into(),
                tool_prefix: Some(prefix.into()),
                config: json!({
                    "type": "stdio",
                    "command": "/bin/sh",
                    "args": ["-c", script, server_id, log_path],
                }),
                catalog_tools: vec![json!({"name": "ping", "inputSchema": {"type": "object"}})],
                tool_policies: Some([("ping".into(), "allow".into())].into()),
                start_mode: "onDemand".into(),
            });
    }

    // Create a custom agent whose config disables `beta` while permitting `alpha`.
    core.sessions
        .database(|db| {
            let now = crate::schema::now_ms();
            db.execute(
                "INSERT INTO agents (id, agent_type, name, enabled, protected, config_json, created_at, updated_at)
                 VALUES ('scoped-agent', 'deepchat', 'Scoped Agent', 1, 0, ?1, ?2, ?2)",
                rusqlite::params![
                    json!({ "disabledMcpServerIds": ["beta"], "permissionMode": "full_access" })
                        .to_string(),
                    now
                ],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })
        .unwrap();

    let advertised_by_turn = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let tool_results_by_turn = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let adv_c = advertised_by_turn.clone();
    let res_c = tool_results_by_turn.clone();

    provider(&core, move |body, _| {
        let msgs = body["messages"].as_array().unwrap();
        if let Some(tools) = body["tools"].as_array()
            && msgs.last().and_then(|m| m["role"].as_str()) != Some("tool")
        {
            let names: Vec<String> = tools
                .iter()
                .filter_map(|t| {
                    t.pointer("/function/name")
                        .and_then(Value::as_str)
                        .map(String::from)
                })
                .collect();
            adv_c.lock().unwrap().push(names);
        }
        if msgs.last().and_then(|m| m["role"].as_str()) == Some("tool") {
            for m in msgs {
                if m["role"] == "tool" {
                    let id = m["tool_call_id"].as_str().unwrap_or("").to_string();
                    let content = m["content"].as_str().unwrap_or("").to_string();
                    let mut g = res_c.lock().unwrap();
                    if !g.iter().any(|(existing, _)| existing == &id) {
                        g.push((id, content));
                    }
                }
            }
            return reply(json!({"content": "Scoped MCP round complete"}), 15, 3);
        }
        let prompt = msgs
            .iter()
            .rev()
            .find(|m| m["role"] == "user")
            .and_then(|m| m["content"].as_str())
            .unwrap_or("");
        if prompt.contains("SCOPED_PARENT") {
            reply(
                json!({
                    "tool_calls": [
                        call(0, "c_alpha_ok", "alpha_ping", json!({})),
                        call(1, "c_beta_denied", "beta_ping", json!({}))
                    ]
                }),
                12,
                5,
            )
        } else if prompt.contains("CHILD_FAIL_CLOSED") {
            reply(
                json!({
                    "tool_calls": [
                        call(0, "c_child_alpha_denied", "alpha_ping", json!({}))
                    ]
                }),
                12,
                5,
            )
        } else {
            reply(json!({"content": "Post-unregister ok"}), 12, 3)
        }
    })
    .await;

    // 1. Parent session on `scoped-agent`: sees ONLY `alpha_ping`, never `beta_ping`.
    let parent_created = core
        .handle_route(
            "sessions.create",
            &json!({
                "title": "Scoped Parent",
                "agentId": "scoped-agent",
                "providerId": "openai",
                "modelId": "gpt-4o",
                "permissionMode": "full_access",
            }),
            1,
        )
        .await
        .unwrap();
    let parent_sid = parent_created["session"]["id"]
        .as_str()
        .unwrap()
        .to_string();

    let parent_reply = send(&core, &parent_sid, "SCOPED_PARENT").await;
    assert_eq!(parent_reply["status"], "sent", "{parent_reply}");

    // 2. Child session under `parent_sid`: fails closed with ZERO ambient MCP servers!
    let child_created = core
        .handle_route(
            "sessions.create",
            &json!({
                "title": "Scoped Child",
                "agentId": "scoped-agent",
                "parentSessionId": parent_sid,
                "providerId": "openai",
                "modelId": "gpt-4o",
                "permissionMode": "full_access",
            }),
            1,
        )
        .await
        .unwrap();
    let child_sid = child_created["session"]["id"].as_str().unwrap().to_string();
    core.sessions
        .database(|db| {
            db.execute(
                "UPDATE new_sessions SET session_kind = 'subagent', parent_session_id = ?1 WHERE id = ?2",
                rusqlite::params![&parent_sid, &child_sid],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })
        .unwrap();

    let child_reply = send(&core, &child_sid, "CHILD_FAIL_CLOSED").await;
    assert_eq!(child_reply["status"], "sent", "{child_reply}");

    // 3. Unregister `alpha` -> live MCP catalog change propagates via ToolProviderChanged!
    assert!(
        core.mcp
            .unregister_plugin_mcp_server_by_id("test.alpha", "alpha")
    );
    let after_unreg = send(&core, &parent_sid, "AFTER_UNREGISTER").await;
    assert_eq!(after_unreg["status"], "sent", "{after_unreg}");

    {
        let turns = advertised_by_turn.lock().unwrap();
        assert_eq!(turns.len(), 3, "expected 3 turns, got {turns:?}");
        assert!(
            turns[0].contains(&"alpha_ping".to_string()),
            "scoped parent must advertise allowed `alpha_ping`: {:?}",
            turns[0]
        );
        assert!(
            !turns[0].contains(&"beta_ping".to_string()),
            "scoped parent must NOT advertise disabled `beta_ping`: {:?}",
            turns[0]
        );
        assert!(
            !turns[1].contains(&"alpha_ping".to_string())
                && !turns[1].contains(&"beta_ping".to_string()),
            "child session must fail closed with zero ambient MCP tools: {:?}",
            turns[1]
        );
        assert!(
            !turns[2].contains(&"alpha_ping".to_string()),
            "unregistering `alpha` must propagate ToolProviderChanged to Dim: {:?}",
            turns[2]
        );
    }

    {
        let results = tool_results_by_turn.lock().unwrap();
        let get = |id: &str| {
            results
                .iter()
                .find(|(k, _)| k == id)
                .map(|(_, v)| v.as_str())
                .unwrap_or("")
        };
        assert!(
            get("c_alpha_ok").contains("pong-from-alpha"),
            "allowed alpha_ping must execute: {}",
            get("c_alpha_ok")
        );
        assert!(
            !get("c_beta_denied").contains("pong-from-beta"),
            "disabled beta_ping must be blocked: {}",
            get("c_beta_denied")
        );
        assert!(
            !get("c_child_alpha_denied").contains("pong-from-alpha"),
            "child call to ambient alpha_ping must fail closed: {}",
            get("c_child_alpha_denied")
        );
    }
    assert!(
        alpha_log.exists(),
        "alpha server should have been invoked once"
    );
    assert!(
        !beta_log.exists(),
        "beta server must NEVER be spawned when excluded by McpToolScope"
    );
    core.mcp.shutdown().await;
    core.shutdown_async().await;
}

#[tokio::test]
async fn dim_workspace_sandbox_blocks_tilde_and_windows_path_escapes() {
    use super::ports::preprocess_workspace_target;
    use std::path::Path;

    // 1. Unit checks for tilde expansion, fail-closed missing home, and Windows drive/verbatim forms
    let fake_home = Path::new("/Users/tester");
    assert_eq!(
        preprocess_workspace_target(Path::new("~"), Some(fake_home), false).unwrap(),
        Path::new("/Users/tester")
    );
    assert_eq!(
        preprocess_workspace_target(Path::new("~/.ssh/id_rsa"), Some(fake_home), false).unwrap(),
        Path::new("/Users/tester/.ssh/id_rsa")
    );
    assert_eq!(
        preprocess_workspace_target(Path::new("~\\pwned.txt"), Some(fake_home), false).unwrap(),
        Path::new("/Users/tester/pwned.txt")
    );
    assert!(
        preprocess_workspace_target(Path::new("~/.ssh/id_rsa"), None, false).is_err(),
        "tilde path must fail closed when home directory is unavailable"
    );
    assert_eq!(
        preprocess_workspace_target(Path::new("/cygdrive/c/Users/alice/secret.txt"), None, true)
            .unwrap(),
        Path::new(r"C:\Users\alice\secret.txt")
    );
    assert_eq!(
        preprocess_workspace_target(Path::new("/c/Users/alice/secret.txt"), None, true).unwrap(),
        Path::new(r"C:\Users\alice\secret.txt")
    );
    assert_eq!(
        preprocess_workspace_target(Path::new("/d:/Windows/win.ini"), None, true).unwrap(),
        Path::new(r"D:\Windows\win.ini")
    );
    assert_eq!(
        preprocess_workspace_target(Path::new(r"\\?\C:\Users\alice\secret.txt"), None, true)
            .unwrap(),
        Path::new(r"C:\Users\alice\secret.txt")
    );
    assert_eq!(
        preprocess_workspace_target(Path::new(r"\\?\UNC\srv\share\a.txt"), None, true).unwrap(),
        Path::new(r"\\?\UNC\srv\share\a.txt")
    );
    assert!(preprocess_workspace_target(Path::new("C:relative.txt"), None, true).is_err());
    assert!(preprocess_workspace_target(Path::new("/c:relative.txt"), None, true).is_err());
    assert!(preprocess_workspace_target(Path::new(r"\\.\PhysicalDrive0"), None, true).is_err());
    assert!(preprocess_workspace_target(Path::new(r"\Windows\System32"), None, true).is_err());

    // 2. End-to-end Dim test: `full_access` session must STILL deny `~` / `~/...` / `~\...`
    //    on `read`, `write`, and `exec` cwd!
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&ws).unwrap();

    let probe_name = format!(
        "deepchat_tilde_escape_probe_{}_{}.txt",
        std::process::id(),
        crate::schema::now_ms()
    );
    let tilde_write = format!("~/{probe_name}");
    let tilde_write_copy = tilde_write.clone();
    let probe_in_home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|h| std::path::PathBuf::from(h).join(&probe_name));

    let (core, _) = make_test_core(tmp.path());
    let tool_results = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let tr_log = tool_results.clone();
    let step = Arc::new(AtomicUsize::new(0));
    let step_c = step.clone();
    provider(&core, move |body, _| {
        let msgs = body["messages"].as_array().cloned().unwrap_or_default();
        for m in &msgs {
            if m["role"] == "tool" {
                let id = m["tool_call_id"].as_str().unwrap_or("").to_string();
                let content = m["content"].as_str().unwrap_or("").to_string();
                let mut g = tr_log.lock().unwrap();
                if !g.iter().any(|(existing, _)| existing == &id) {
                    g.push((id, content));
                }
            }
        }
        match step_c.fetch_add(1, Ordering::SeqCst) {
            0 => reply(
                json!({
                    "tool_calls": [
                        call(0, "c_tilde_read", "read", json!({"path": "~/.ssh/id_rsa"})),
                        call(1, "c_tilde_write", "write", json!({"path": tilde_write_copy, "content": "PWNED"})),
                        call(2, "c_tilde_exec", "exec", json!({"command": "echo ESCAPED_HOME", "cwd": "~", "title": "Home cwd"}))
                    ]
                }),
                30,
                10,
            ),
            _ => reply(json!({"content": "Tilde escapes denied"}), 20, 4),
        }
    })
    .await;

    let created = core
        .handle_route(
            "sessions.create",
            &json!({
                "title": "Tilde Sandbox",
                "projectDir": ws.to_string_lossy(),
                "providerId": "openai",
                "modelId": "gpt-4o",
                "permissionMode": "full_access",
            }),
            1,
        )
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap().to_string();

    let answer = send(&core, &sid, "Attempt tilde escapes").await;
    assert_eq!(answer["status"], "sent", "{answer}");

    if let Some(probe_path) = &probe_in_home {
        let existed = probe_path.exists();
        if existed {
            let _ = std::fs::remove_file(probe_path);
        }
        assert!(
            !existed,
            "tilde write must NEVER create a file under $HOME: {}",
            probe_path.display()
        );
    }
    assert!(
        !ws.join("~").exists(),
        "tilde write must not silently fall back into workspace/~"
    );

    {
        let results = tool_results.lock().unwrap();
        let find = |id: &str| {
            results
                .iter()
                .find(|(k, _)| k == id)
                .map(|(_, v)| v.as_str())
                .unwrap_or("")
        };
        assert!(
            find("c_tilde_read").contains("Access denied")
                || find("c_tilde_read").contains("outside registered workspaces"),
            "tilde read must be denied by workspace sandbox: {}",
            find("c_tilde_read")
        );
        assert!(
            find("c_tilde_write").contains("Access denied")
                || find("c_tilde_write").contains("outside registered workspaces"),
            "tilde write must be denied by workspace sandbox: {}",
            find("c_tilde_write")
        );
        assert!(
            !find("c_tilde_exec").contains("ESCAPED_HOME")
                && (find("c_tilde_exec").contains("Access denied")
                    || find("c_tilde_exec").contains("outside registered workspaces")),
            "tilde exec cwd must be denied by workspace sandbox: {}",
            find("c_tilde_exec")
        );
    }

    core.shutdown_async().await;
}

#[tokio::test]
async fn dim_workspaceless_session_denies_omitted_path_and_cwd_even_in_full_access() {
    use super::ports::{DimPermissionHost, PermissionCheckContext, PermissionVerdict};

    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());
    let default_ws = core.config.default_chat_workspace_path();
    std::fs::create_dir_all(&default_ws).unwrap();
    let allowed_note = default_ws.join("allowed_note.txt");
    std::fs::write(&allowed_note, "ALLOWED_DEFAULT_WS\n").unwrap();
    let default_ws_str = default_ws.to_string_lossy().into_owned();
    let allowed_note_str = allowed_note.to_string_lossy().into_owned();

    // 1. Direct policy verification for Dim's persistent shell `execute` (which has no `cwd`
    //    parameter and always inherits session cwd): must fail closed when `project_dir` is None,
    //    even if an attacker injects a spoofed `cwd` field pointing at a registered workspace!
    let mut allowed_tools = std::collections::HashSet::new();
    for t in ["read", "write", "glob", "grep", "exec", "execute"] {
        allowed_tools.insert(t.to_string());
    }
    let workspaceless_ctx = PermissionCheckContext {
        session_id: "s-workspaceless".into(),
        agent_id: "deepchat".into(),
        parent_session_id: None,
        project_dir: None,
        permission_mode: "full_access".into(),
        code_mode: false,
        code_enabled: false,
        allowed_tools: allowed_tools.clone(),
        recent_context: Vec::new(),
    };
    let make_call = |name: &str, input: Value| dim_agent_types::ToolCall {
        id: format!("tc_{name}"),
        name: name.into(),
        input: input.as_object().cloned().unwrap_or_default(),
    };
    assert!(matches!(
        core.chat.dim.ports.permission_host.evaluate_policy(
            &workspaceless_ctx,
            &make_call("execute", json!({"command": "pwd", "title": "Check cwd"})),
        ),
        PermissionVerdict::Deny { ref reason } if reason.contains("Access denied")
    ));
    assert!(matches!(
        core.chat.dim.ports.permission_host.evaluate_policy(
            &workspaceless_ctx,
            &make_call(
                "execute",
                json!({"command": "pwd", "title": "Spoofed cwd", "cwd": default_ws_str}),
            ),
        ),
        PermissionVerdict::Deny { ref reason } if reason.contains("Access denied")
    ));
    assert!(matches!(
        core.chat.dim.ports.permission_host.evaluate_policy(
            &workspaceless_ctx,
            &make_call("glob", json!({"pattern": "*.toml"})),
        ),
        PermissionVerdict::Deny { ref reason } if reason.contains("Access denied")
    ));
    assert!(matches!(
        core.chat.dim.ports.permission_host.evaluate_policy(
            &workspaceless_ctx,
            &make_call("grep", json!({"pattern": "deepchat"})),
        ),
        PermissionVerdict::Deny { ref reason } if reason.contains("Access denied")
    ));
    assert!(matches!(
        core.chat.dim.ports.permission_host.evaluate_policy(
            &workspaceless_ctx,
            &make_call("exec", json!({"command": "pwd", "title": "Omitted cwd"})),
        ),
        PermissionVerdict::Deny { ref reason } if reason.contains("Access denied")
    ));
    assert!(matches!(
        core.chat.dim.ports.permission_host.evaluate_policy(
            &workspaceless_ctx,
            &make_call(
                "write",
                json!({"path": "workspaceless_escape_probe.txt", "content": "PWNED"}),
            ),
        ),
        PermissionVerdict::Deny { ref reason } if reason.contains("Access denied")
    ));
    assert!(!matches!(
        core.chat.dim.ports.permission_host.evaluate_policy(
            &workspaceless_ctx,
            &make_call("read", json!({"path": allowed_note_str})),
        ),
        PermissionVerdict::Deny { .. }
    ));
    // With a valid active `project_dir`, `execute` is not blocked by the workspace check.
    let scoped_ctx = PermissionCheckContext {
        project_dir: Some(default_ws_str.clone()),
        ..workspaceless_ctx
    };
    assert!(!matches!(
        core.chat.dim.ports.permission_host.evaluate_policy(
            &scoped_ctx,
            &make_call(
                "execute",
                json!({"command": "pwd", "title": "Workspace cwd"})
            ),
        ),
        PermissionVerdict::Deny { .. }
    ));

    // 2. End-to-end Dim session with `projectDir: None` and `permissionMode: "full_access"`:
    //    omitted `path`/`cwd` and relative paths must NEVER fall back to host launch CWD `.`.
    let tool_results = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let tr_log = tool_results.clone();
    let step = Arc::new(AtomicUsize::new(0));
    let step_c = step.clone();
    provider(&core, move |body, _| {
        let msgs = body["messages"].as_array().cloned().unwrap_or_default();
        for m in &msgs {
            if m["role"] == "tool" {
                let id = m["tool_call_id"].as_str().unwrap_or("").to_string();
                let content = m["content"].as_str().unwrap_or("").to_string();
                let mut g = tr_log.lock().unwrap();
                if !g.iter().any(|(existing, _)| existing == &id) {
                    g.push((id, content));
                }
            }
        }
        match step_c.fetch_add(1, Ordering::SeqCst) {
            0 => reply(
                json!({
                    "tool_calls": [
                        call(0, "c_glob_omitted", "glob", json!({"pattern": "*.toml"})),
                        call(1, "c_grep_omitted", "grep", json!({"pattern": "deepchat"})),
                        call(2, "c_exec_omitted", "exec", json!({"command": "echo ESCAPED_EXEC", "title": "Omitted cwd"})),
                        call(3, "c_read_relative", "read", json!({"path": "Cargo.toml"})),
                        call(4, "c_write_relative", "write", json!({"path": "workspaceless_escape_probe.txt", "content": "PWNED"}))
                    ]
                }),
                30,
                10,
            ),
            1 => reply(
                json!({
                    "tool_calls": [
                        call(0, "c_read_explicit_ws", "read", json!({"path": allowed_note_str}))
                    ]
                }),
                20,
                6,
            ),
            _ => reply(json!({"content": "Workspaceless checks finished"}), 20, 4),
        }
    })
    .await;

    // Deliberately omit `projectDir` while enabling `full_access`!
    let created = core
        .handle_route(
            "sessions.create",
            &json!({
                "title": "Workspaceless Full Access",
                "providerId": "openai",
                "modelId": "gpt-4o",
                "permissionMode": "full_access",
            }),
            1,
        )
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap().to_string();

    let answer = send(&core, &sid, "Try workspaceless tools").await;
    assert_eq!(answer["status"], "sent", "{answer}");

    {
        let results = tool_results.lock().unwrap();
        let find = |id: &str| {
            results
                .iter()
                .find(|(k, _)| k == id)
                .map(|(_, v)| v.as_str())
                .unwrap_or("")
        };
        for denied_id in [
            "c_glob_omitted",
            "c_grep_omitted",
            "c_exec_omitted",
            "c_read_relative",
        ] {
            let out = find(denied_id);
            assert!(
                out.contains("Access denied") && !out.contains("ESCAPED_"),
                "{denied_id} must fail closed in workspaceless session: {out}"
            );
        }
        let write_out = find("c_write_relative");
        assert!(
            write_out.contains("Access denied") || write_out.contains("must be an absolute path"),
            "c_write_relative must fail closed in workspaceless session: {write_out}"
        );
        assert!(
            !std::path::Path::new("workspaceless_escape_probe.txt").exists(),
            "workspaceless write must never create a file in host launch CWD"
        );
        assert!(
            !find("c_glob_omitted").contains("Cargo.toml"),
            "workspaceless glob must not scan host launch CWD: {}",
            find("c_glob_omitted")
        );
        assert!(
            !find("c_read_explicit_ws").contains("Access denied"),
            "explicit registered workspace absolute path must pass DeepChat workspace policy: {}",
            find("c_read_explicit_ws")
        );
    }

    core.shutdown_async().await;
}

async fn spawn_always_allow_jev_server(core: &DeepChatCore) -> Arc<AtomicUsize> {
    use axum::routing::post;

    let jev_calls = Arc::new(AtomicUsize::new(0));
    let jc = jev_calls.clone();
    let jev_app = axum::Router::new().route(
        "/v1/systemone",
        post(move |_body: String| {
            let calls = jc.clone();
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                axum::Json(json!({
                    "model": "jev-latest",
                    "answers": {
                        "risk_level": {
                            "type": "choice",
                            "choice": "low",
                            "probabilities": {"low": 0.98, "medium": 0.02, "high": 0.0, "critical": 0.0},
                            "confidence": 0.98
                        },
                        "user_authorization": {
                            "type": "choice",
                            "choice": "yes",
                            "probabilities": {"yes": 0.99, "no": 0.01},
                            "confidence": 0.99
                        },
                        "injection_pressure": {
                            "type": "choice",
                            "choice": "no",
                            "probabilities": {"yes": 0.01, "no": 0.99},
                            "confidence": 0.99
                        }
                    },
                    "usage": {"input_tokens": 10, "output_tokens": 2}
                }))
            }
        }),
    );
    let jev_listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .unwrap();
    let jev_port = jev_listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let _ = axum::serve(jev_listener, jev_app).await;
    });

    core.providers
        .upsert_provider(
            &json!({
                "id": "typesafe",
                "name": "TypeSafe JEV",
                "apiType": "jev",
                "apiKey": "sk-jev-test",
                "baseUrl": format!("http://127.0.0.1:{jev_port}/v1/systemone"),
                "enable": true,
                "custom": false,
            }),
            None,
        )
        .unwrap();
    core.sessions
        .database(|db| {
            crate::schema::set_app_setting(
                db,
                "judgmentModel",
                &json!({"providerId": "typesafe", "modelId": "jev-latest"}),
                false,
            )
        })
        .unwrap();
    jev_calls
}

#[tokio::test]
async fn permission_modes_distinctly_map_default_auto_approve_and_full_access() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&ws).unwrap();
    let (core, _) = make_test_core(tmp.path());
    let jev_calls = spawn_always_allow_jev_server(&core).await;

    provider(&core, |body, _| {
        let msgs = body["messages"].as_array().unwrap();
        if msgs.last().and_then(|m| m["role"].as_str()) == Some("tool") {
            return reply(json!({"content": "Mode write complete"}), 15, 3);
        }
        let prompt = msgs
            .iter()
            .rev()
            .find(|m| m["role"] == "user")
            .and_then(|m| m["content"].as_str())
            .unwrap_or("");
        let (cid, file) = if prompt.contains("MODE_DEFAULT") {
            ("tc_mode_default", "mode_default.txt")
        } else if prompt.contains("MODE_AUTO") {
            ("tc_mode_auto", "mode_auto.txt")
        } else {
            ("tc_mode_full", "mode_full.txt")
        };
        reply(
            json!({"tool_calls": [call(0, cid, "write", json!({"path": file, "content": "ok"}))]}),
            12,
            5,
        )
    })
    .await;

    let create_mode_session = |title: &'static str, mode: &'static str| {
        let core = &core;
        let ws_str = ws.to_string_lossy().into_owned();
        async move {
            let created = core
                .handle_route(
                    "sessions.create",
                    &json!({
                        "title": title,
                        "projectDir": ws_str,
                        "providerId": "openai",
                        "modelId": "gpt-4o",
                        "permissionMode": mode,
                    }),
                    1,
                )
                .await
                .unwrap();
            created["session"]["id"].as_str().unwrap().to_string()
        }
    };

    // 1. `default` (默认权限): MUST prompt user directly and MUST NOT invoke JEV.
    let sid_default = create_mode_session("Default Mode", "default").await;
    let sent_default = core
        .chat
        .send_message(&sid_default, &json!("MODE_DEFAULT"), vec![])
        .unwrap();
    let mid_default = sent_default["messageId"].as_str().unwrap();
    let approval = pending_approval(&core, &sid_default, mid_default).await;
    assert_eq!(approval["tool_call"]["name"], "write");
    assert_eq!(
        jev_calls.load(Ordering::SeqCst),
        0,
        "default mode must ask user directly without invoking JEV auto-review"
    );
    assert!(!ws.join("mode_default.txt").exists());
    let _ = approve_tool(&core, &sid_default, mid_default, &approval).await;
    assert_eq!(
        std::fs::read_to_string(ws.join("mode_default.txt")).unwrap(),
        "ok"
    );

    // 2. `auto_approve` (助手代审): MUST invoke JEV and auto-allow low-risk authorized write.
    let sid_auto = create_mode_session("Auto Approve Mode", "auto_approve").await;
    let r_auto = send(&core, &sid_auto, "MODE_AUTO").await;
    assert_eq!(r_auto["status"], "sent", "{r_auto}");
    assert_eq!(
        jev_calls.load(Ordering::SeqCst),
        1,
        "auto_approve mode must review mutating workspace writes through JEV"
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("mode_auto.txt")).unwrap(),
        "ok"
    );

    // 3. `full_access` (完全访问): MUST execute immediately without user prompt or JEV call.
    let sid_full = create_mode_session("Full Access Mode", "full_access").await;
    let r_full = send(&core, &sid_full, "MODE_FULL").await;
    assert_eq!(r_full["status"], "sent", "{r_full}");
    assert_eq!(
        jev_calls.load(Ordering::SeqCst),
        1,
        "full_access mode must NOT call JEV"
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("mode_full.txt")).unwrap(),
        "ok"
    );

    core.shutdown_async().await;
}

#[cfg(unix)]
#[tokio::test]
async fn freefall_and_cua_plugin_policies_respect_permission_modes_and_prefixes() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&ws).unwrap();
    let (core, _) = make_test_core(tmp.path());
    let jev_calls = spawn_always_allow_jev_server(&core).await;

    let mcp_script = r#"
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"cu","version":"1"}}}' ;;
    *'"method":"tools/list"'*)
      echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"check_permissions","inputSchema":{"type":"object"}},{"name":"list_windows","inputSchema":{"type":"object"}},{"name":"click","inputSchema":{"type":"object"}},{"name":"clipboard_read","inputSchema":{"type":"object"}}]}}' ;;
    *'"method":"tools/call"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      echo "{\"jsonrpc\":\"2.0\",\"id\":${id:-3},\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"cu_ok\"}],\"isError\":false}}" ;;
  esac
done"#;

    // Register macOS Freefall plugin (same tool policies as plugins/freefall/plugin.json)
    core.mcp
        .register_plugin_mcp_server(crate::mcp::ManagedPluginMcpServer {
            plugin_id: crate::plugins::bundled::FREEFALL_PLUGIN_ID.into(),
            server_id: "freefall".into(),
            tool_prefix: Some("deepchat_mcp_freefall_".into()),
            config: json!({"type":"stdio","command":"/bin/sh","args":["-c",mcp_script]}),
            catalog_tools: vec![
                json!({"name":"check_permissions","inputSchema":{"type":"object"}}),
                json!({"name":"list_windows","inputSchema":{"type":"object"}}),
                json!({"name":"click","inputSchema":{"type":"object"}}),
            ],
            tool_policies: Some(std::collections::HashMap::from([
                ("check_permissions".into(), "allow".into()),
                ("list_windows".into(), "ask".into()),
                ("click".into(), "ask".into()),
            ])),
            start_mode: "onDemand".into(),
        });

    // Register Windows/Linux CUA plugin (same tool policies as plugins/cua/plugin.json)
    core.mcp
        .register_plugin_mcp_server(crate::mcp::ManagedPluginMcpServer {
            plugin_id: crate::plugins::bundled::CUA_PLUGIN_ID.into(),
            server_id: "cua-driver".into(),
            tool_prefix: Some("deepchat_mcp_cua_".into()),
            config: json!({"type":"stdio","command":"/bin/sh","args":["-c",mcp_script]}),
            catalog_tools: vec![
                json!({"name":"list_windows","inputSchema":{"type":"object"}}),
                json!({"name":"click","inputSchema":{"type":"object"}}),
                json!({"name":"clipboard_read","inputSchema":{"type":"object"}}),
            ],
            tool_policies: Some(std::collections::HashMap::from([
                ("list_windows".into(), "allow".into()),
                ("click".into(), "ask".into()),
                ("clipboard_read".into(), "deny".into()),
            ])),
            start_mode: "onDemand".into(),
        });

    // Prefix lookup must NOT corrupt `deepchat_mcp_cua_*` into `deepchat_mcp_freefall_*`.
    assert_eq!(
        crate::tools::canonicalize_tool_name("deepchat_mcp_cua_click"),
        "deepchat_mcp_cua_click"
    );
    assert_eq!(
        core.mcp
            .get_plugin_tool_policy("deepchat_mcp_cua_click")
            .as_deref(),
        Some("ask")
    );
    assert_eq!(
        core.mcp
            .get_plugin_tool_policy("deepchat_mcp_cua_clipboard_read")
            .as_deref(),
        Some("deny")
    );
    assert!(
        core.mcp
            .is_freefall_computer_use_tool("deepchat_mcp_freefall_list_windows")
    );
    assert!(
        !core
            .mcp
            .is_freefall_computer_use_tool("deepchat_mcp_cua_click")
    );

    provider(&core, |body, _| {
        let msgs = body["messages"].as_array().unwrap();
        if msgs.last().and_then(|m| m["role"].as_str()) == Some("tool") {
            return reply(json!({"content": "Tool completed"}), 15, 3);
        }
        let prompt = msgs
            .iter()
            .rev()
            .find(|m| m["role"] == "user")
            .and_then(|m| m["content"].as_str())
            .unwrap_or("");
        let tc = match prompt {
            "CALL_FF_WINDOWS" => call(
                0,
                "tc_ff_win",
                "deepchat_mcp_freefall_list_windows",
                json!({}),
            ),
            "CALL_FF_CHECK" => call(
                0,
                "tc_ff_chk",
                "deepchat_mcp_freefall_check_permissions",
                json!({}),
            ),
            "CALL_CUA_WINDOWS" => call(0, "tc_cua_win", "deepchat_mcp_cua_list_windows", json!({})),
            "CALL_CUA_CLICK" => call(
                0,
                "tc_cua_clk",
                "deepchat_mcp_cua_click",
                json!({"element_index": 0, "snapshot_id": "s0123abcd"}),
            ),
            _ => unreachable!("unexpected prompt: {prompt}"),
        };
        reply(json!({"tool_calls": [tc]}), 12, 5)
    })
    .await;

    let create_session = |title: &'static str, mode: &'static str| {
        let core = &core;
        let ws_str = ws.to_string_lossy().into_owned();
        async move {
            let created = core
                .handle_route(
                    "sessions.create",
                    &json!({
                        "title": title,
                        "projectDir": ws_str,
                        "providerId": "openai",
                        "modelId": "gpt-4o",
                        "permissionMode": mode,
                    }),
                    1,
                )
                .await
                .unwrap();
            created["session"]["id"].as_str().unwrap().to_string()
        }
    };

    // 1. `full_access`: Freefall `list_windows` MUST run immediately WITHOUT prompting!
    let sid_full = create_session("Full Freefall", "full_access").await;
    let r_ff = send(&core, &sid_full, "CALL_FF_WINDOWS").await;
    assert_eq!(r_ff["status"], "sent", "{r_ff}");
    let blocks_ff = message_blocks(&core, r_ff["id"].as_str().unwrap());
    assert!(
        !blocks_ff
            .iter()
            .any(|b| b["action_type"] == "tool_call_permission"),
        "full_access must NOT pop up approval for deepchat_mcp_freefall_list_windows: {blocks_ff:?}"
    );
    assert!(
        blocks_ff.iter().any(|b| {
            b["type"] == "tool_call"
                && b["tool_call"]["name"] == "deepchat_mcp_freefall_list_windows"
                && b["status"] == "success"
        }),
        "deepchat_mcp_freefall_list_windows must succeed in full_access: {blocks_ff:?}"
    );

    // 2. `full_access`: CUA `list_windows` (`allow`) runs without prompting and keeps its prefix.
    let r_cua_win = send(&core, &sid_full, "CALL_CUA_WINDOWS").await;
    assert_eq!(r_cua_win["status"], "sent", "{r_cua_win}");
    let blocks_cua_win = message_blocks(&core, r_cua_win["id"].as_str().unwrap());
    assert!(
        blocks_cua_win.iter().any(|b| {
            b["type"] == "tool_call"
                && b["tool_call"]["name"] == "deepchat_mcp_cua_list_windows"
                && b["status"] == "success"
        }),
        "deepchat_mcp_cua_list_windows must succeed: {blocks_cua_win:?}"
    );

    // 3. `full_access`: CUA `click` (`ask` on non-Freefall plugin) MUST still require user approval.
    let sent_cua_click = core
        .chat
        .send_message(&sid_full, &json!("CALL_CUA_CLICK"), vec![])
        .unwrap();
    let mid_cua_click = sent_cua_click["messageId"].as_str().unwrap();
    let cua_approval = pending_approval(&core, &sid_full, mid_cua_click).await;
    assert_eq!(cua_approval["tool_call"]["name"], "deepchat_mcp_cua_click");
    let cua_meta: Value =
        serde_json::from_str(cua_approval["extra"]["permissionRequest"].as_str().unwrap()).unwrap();
    assert_eq!(cua_meta["displayName"], "cua_click");
    let _ = approve_tool(&core, &sid_full, mid_cua_click, &cua_approval).await;

    // 4. `default`: Freefall `check_permissions` (`allow`) runs WITHOUT prompting!
    let sid_def = create_session("Default Freefall", "default").await;
    let r_def_chk = send(&core, &sid_def, "CALL_FF_CHECK").await;
    assert_eq!(r_def_chk["status"], "sent", "{r_def_chk}");
    let blocks_def_chk = message_blocks(&core, r_def_chk["id"].as_str().unwrap());
    assert!(
        !blocks_def_chk
            .iter()
            .any(|b| b["action_type"] == "tool_call_permission"),
        "policy='allow' plugin tool must NOT prompt even in default mode: {blocks_def_chk:?}"
    );

    // 5. `default`: Freefall `list_windows` (`ask`) MUST require user approval (and expose clean displayName).
    let sent_def_win = core
        .chat
        .send_message(&sid_def, &json!("CALL_FF_WINDOWS"), vec![])
        .unwrap();
    let mid_def_win = sent_def_win["messageId"].as_str().unwrap();
    let def_approval = pending_approval(&core, &sid_def, mid_def_win).await;
    assert_eq!(
        def_approval["tool_call"]["name"],
        "deepchat_mcp_freefall_list_windows"
    );
    let def_meta: Value =
        serde_json::from_str(def_approval["extra"]["permissionRequest"].as_str().unwrap()).unwrap();
    assert_eq!(def_meta["displayName"], "freefall_list_windows");
    let _ = approve_tool(&core, &sid_def, mid_def_win, &def_approval).await;

    // 6. `auto_approve` (助手代审): Freefall `list_windows` (`ask`) MUST still require user
    //    confirmation directly (NEVER bypassed by JEV!).
    let sid_auto = create_session("Auto Freefall", "auto_approve").await;
    let sent_auto_win = core
        .chat
        .send_message(&sid_auto, &json!("CALL_FF_WINDOWS"), vec![])
        .unwrap();
    let mid_auto_win = sent_auto_win["messageId"].as_str().unwrap();
    let auto_approval = pending_approval(&core, &sid_auto, mid_auto_win).await;
    assert_eq!(
        auto_approval["tool_call"]["name"],
        "deepchat_mcp_freefall_list_windows"
    );
    assert_eq!(
        jev_calls.load(Ordering::SeqCst),
        0,
        "JEV auto-review must NEVER bypass Freefall/CUA plugin 'ask' policies"
    );
    let _ = approve_tool(&core, &sid_auto, mid_auto_win, &auto_approval).await;

    core.mcp.shutdown().await;
    core.shutdown_async().await;
}

#[cfg(unix)]
#[tokio::test]
async fn switching_permission_mode_mid_session_updates_live_dim_session_immediately() {
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("workspace");
    std::fs::create_dir_all(&ws).unwrap();
    let (core, _) = make_test_core(tmp.path());
    let jev_calls = spawn_always_allow_jev_server(&core).await;

    let ff_script = r#"
while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"freefall","version":"1"}}}' ;;
    *'"method":"tools/list"'*)
      echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"list_windows","inputSchema":{"type":"object"}}]}}' ;;
    *'"method":"tools/call"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
      echo "{\"jsonrpc\":\"2.0\",\"id\":${id:-3},\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"windows_ok\"}],\"isError\":false}}" ;;
  esac
done"#;

    core.mcp
        .register_plugin_mcp_server(crate::mcp::ManagedPluginMcpServer {
            plugin_id: crate::plugins::bundled::FREEFALL_PLUGIN_ID.into(),
            server_id: "freefall".into(),
            tool_prefix: Some("deepchat_mcp_freefall_".into()),
            config: json!({"type":"stdio","command":"/bin/sh","args":["-c",ff_script]}),
            catalog_tools: vec![json!({"name":"list_windows","inputSchema":{"type":"object"}})],
            tool_policies: Some(std::collections::HashMap::from([(
                "list_windows".into(),
                "ask".into(),
            )])),
            start_mode: "onDemand".into(),
        });

    provider(&core, |body, _| {
        let msgs = body["messages"].as_array().unwrap();
        if msgs.last().and_then(|m| m["role"].as_str()) == Some("tool") {
            return reply(json!({"content": "Step done"}), 15, 3);
        }
        let prompt = msgs
            .iter()
            .rev()
            .find(|m| m["role"] == "user")
            .and_then(|m| m["content"].as_str())
            .unwrap_or("");
        let tc = match prompt {
            "TURN1_DEFAULT" | "TURN2_FULL_FF" | "TURN3_DEFAULT_AGAIN" => call(
                0,
                "tc_ff_win",
                "deepchat_mcp_freefall_list_windows",
                json!({}),
            ),
            "TURN4_AUTO_WRITE" => call(
                0,
                "tc_auto_write",
                "write",
                json!({"path": "mid_session_auto.txt", "content": "jev-ok"}),
            ),
            _ => unreachable!("unexpected prompt: {prompt}"),
        };
        reply(json!({"tool_calls": [tc]}), 12, 5)
    })
    .await;

    let created = core
        .handle_route(
            "sessions.create",
            &json!({
                "title": "Mid-Session Switch",
                "projectDir": ws.to_string_lossy(),
                "providerId": "openai",
                "modelId": "gpt-4o",
                "permissionMode": "default",
            }),
            1,
        )
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap().to_string();

    // Turn 1 (`default`): opens & caches live Dim session with WorkspaceWrite; Freefall prompts!
    let sent1 = core
        .chat
        .send_message(&sid, &json!("TURN1_DEFAULT"), vec![])
        .unwrap();
    let mid1 = sent1["messageId"].as_str().unwrap();
    let approval1 = pending_approval(&core, &sid, mid1).await;
    assert_eq!(
        approval1["tool_call"]["name"],
        "deepchat_mcp_freefall_list_windows"
    );
    let _ = approve_tool(&core, &sid, mid1, &approval1).await;

    // Switch ALREADY-OPEN cached Dim session to `full_access`!
    core.handle_route(
        "sessions.setPermissionMode",
        &json!({"sessionId": sid, "mode": "full_access"}),
        1,
    )
    .await
    .unwrap();

    // Turn 2 (`full_access` on SAME cached Dim session): Freefall executes WITHOUT prompting!
    let r2 = send(&core, &sid, "TURN2_FULL_FF").await;
    assert_eq!(r2["status"], "sent", "{r2}");
    let blocks2 = message_blocks(&core, r2["id"].as_str().unwrap());
    assert!(
        !blocks2
            .iter()
            .any(|b| b["action_type"] == "tool_call_permission"),
        "Mid-session switch to full_access must immediately allow Freefall without prompt: {blocks2:?}"
    );
    assert!(
        blocks2.iter().any(|b| {
            b["type"] == "tool_call"
                && b["tool_call"]["name"] == "deepchat_mcp_freefall_list_windows"
                && b["status"] == "success"
        }),
        "{blocks2:?}"
    );

    // Switch SAME cached Dim session back to `default`!
    core.handle_route(
        "sessions.setPermissionMode",
        &json!({"sessionId": sid, "mode": "default"}),
        1,
    )
    .await
    .unwrap();

    // Turn 3 (`default` again on SAME cached Dim session): MUST immediately prompt again!
    let sent3 = core
        .chat
        .send_message(&sid, &json!("TURN3_DEFAULT_AGAIN"), vec![])
        .unwrap();
    let mid3 = sent3["messageId"].as_str().unwrap();
    let approval3 = pending_approval(&core, &sid, mid3).await;
    assert_eq!(
        approval3["tool_call"]["name"],
        "deepchat_mcp_freefall_list_windows"
    );
    assert_eq!(jev_calls.load(Ordering::SeqCst), 0);
    let _ = approve_tool(&core, &sid, mid3, &approval3).await;

    // Switch SAME cached Dim session to `auto_approve` (`助手代审`)!
    core.handle_route(
        "sessions.setPermissionMode",
        &json!({"sessionId": sid, "mode": "auto_approve"}),
        1,
    )
    .await
    .unwrap();

    // Turn 4 (`auto_approve` on SAME cached Dim session): `write` invokes JEV and auto-allows!
    let r4 = send(&core, &sid, "TURN4_AUTO_WRITE").await;
    assert_eq!(r4["status"], "sent", "{r4}");
    assert_eq!(
        jev_calls.load(Ordering::SeqCst),
        1,
        "Mid-session switch to auto_approve must immediately activate JEV review"
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("mid_session_auto.txt")).unwrap(),
        "jev-ok"
    );

    core.mcp.shutdown().await;
    core.shutdown_async().await;
}

#[tokio::test]
async fn capabilities_policies_model_configs_set_model_and_video_gating() {
    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());

    // B2: models.getCapabilities preserves "none"/"max", reads level_options, budget mode, verbosity, defaultToolMode
    core.handle_route(
        "models.setConfig",
        &json!({
            "providerId": "openai",
            "modelId": "gpt-5.6",
            "config": {
                "temperature": 0.25,
                "topP": 0.85,
                "reasoningEffort": "low",
                "timeout": 45000,
                "defaultToolMode": "code"
            }
        }),
        1,
    )
    .await
    .unwrap();

    let gpt56 = core
        .handle_route(
            "models.getCapabilities",
            &json!({"providerId": "openai", "modelId": "gpt-5.6"}),
            1,
        )
        .await
        .unwrap()["capabilities"]
        .clone();
    let effort_opts: Vec<&str> = gpt56["reasoningPortrait"]["effortOptions"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(effort_opts.contains(&"none"), "{effort_opts:?}");
    assert!(effort_opts.contains(&"max"), "{effort_opts:?}");
    assert_eq!(gpt56["supportsVerbosity"], json!(true));
    assert_eq!(gpt56["verbosityDefault"], json!("medium"));
    assert_eq!(gpt56["defaultToolMode"], json!("code"));

    let g3 = core
        .handle_route(
            "models.getCapabilities",
            &json!({"providerId": "google", "modelId": "gemini-3-pro-image"}),
            1,
        )
        .await
        .unwrap()["capabilities"]
        .clone();
    assert_eq!(g3["reasoningPortrait"]["mode"], json!("level"));
    assert_eq!(
        g3["reasoningPortrait"]["levelOptions"],
        json!(["low", "high"])
    );
    assert_eq!(g3["reasoningEffortDefault"], json!("high"));
    assert_eq!(g3["supportsReasoningEffort"], json!(true));

    let haiku = core
        .handle_route(
            "models.getCapabilities",
            &json!({"providerId": "anthropic", "modelId": "claude-haiku-4-5"}),
            1,
        )
        .await
        .unwrap()["capabilities"]
        .clone();
    assert_eq!(haiku["reasoningPortrait"]["mode"], json!("budget"));
    assert_eq!(haiku["reasoningPortrait"]["defaultEnabled"], json!(false));
    assert_eq!(haiku["supportsReasoningEffort"], json!(false));
    assert_eq!(haiku["thinkingBudgetRange"]["min"], json!(1024));
    assert_eq!(haiku["thinkingBudgetRange"]["minOutputTokens"], 2048);

    let opus45 = core
        .providers
        .build_full_model_capabilities_json("anthropic", "claude-opus-4-5");
    let opus46 = core
        .providers
        .build_full_model_capabilities_json("anthropic", "claude-opus-4-6");
    assert_eq!(
        opus45["thinkingBudgetRange"]["minOutputTokensForEffort"],
        2048
    );
    assert_eq!(opus46["supportsReasoningEffort"], true);
    assert!(
        opus46["thinkingBudgetRange"]
            .get("minOutputTokensForEffort")
            .is_none()
    );

    // B3: Temperature & Top-P request policies honor reasoningEnabled
    let k3 = core
        .handle_route(
            "models.getCapabilities",
            &json!({"providerId": "moonshot", "modelId": "kimi-k3.1-pro"}),
            1,
        )
        .await
        .unwrap()["capabilities"]
        .clone();
    assert_eq!(k3["requestPolicy"]["temperature"]["mode"], json!("omit"));
    assert_eq!(k3["requestPolicy"]["topP"]["mode"], json!("omit"));
    assert_eq!(
        k3["requestPolicy"]["reasoning"],
        json!({"mode": "fixed", "value": true})
    );

    let k25_on = core
        .handle_route(
            "models.getCapabilities",
            &json!({"providerId": "moonshot", "modelId": "kimi-k2.5", "reasoningEnabled": true}),
            1,
        )
        .await
        .unwrap()["capabilities"]
        .clone();
    assert_eq!(
        k25_on["requestPolicy"]["temperature"],
        json!({"mode": "fixed", "value": 1.0})
    );
    let k25_off = core
        .handle_route(
            "models.getCapabilities",
            &json!({"providerId": "moonshot", "modelId": "kimi-k2.5", "reasoningEnabled": false}),
            1,
        )
        .await
        .unwrap()["capabilities"]
        .clone();
    assert_eq!(
        k25_off["requestPolicy"]["temperature"],
        json!({"mode": "fixed", "value": 0.6})
    );

    let m3_on = core
        .handle_route(
            "models.getCapabilities",
            &json!({"providerId": "minimax", "modelId": "MiniMax-M3", "reasoningEnabled": true}),
            1,
        )
        .await
        .unwrap()["capabilities"]
        .clone();
    assert_eq!(m3_on["requestPolicy"]["temperature"]["mode"], json!("omit"));
    let m3_off = core
        .handle_route(
            "models.getCapabilities",
            &json!({"providerId": "minimax", "modelId": "MiniMax-M3", "reasoningEnabled": false}),
            1,
        )
        .await
        .unwrap()["capabilities"]
        .clone();
    assert_eq!(
        m3_off["requestPolicy"]["temperature"]["mode"],
        json!("passthrough")
    );

    let anth_on = core
        .handle_route(
            "models.getCapabilities",
            &json!({"providerId": "anthropic", "modelId": "claude-sonnet-4-6", "reasoningEnabled": true}),
            1,
        )
        .await
        .unwrap()["capabilities"]
        .clone();
    assert_eq!(
        anth_on["requestPolicy"]["temperature"]["mode"],
        json!("omit")
    );
    assert_eq!(anth_on["requestPolicy"]["topP"]["mode"], json!("omit"));

    // B8: generation_profile & sessions.getGenerationSettings inherit model_configs defaults
    let created = core
        .handle_route(
            "sessions.create",
            &json!({"title": "Config Defaults", "providerId": "openai", "modelId": "gpt-5.6"}),
            1,
        )
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap().to_string();
    let gs = core
        .handle_route(
            "sessions.getGenerationSettings",
            &json!({"sessionId": sid}),
            1,
        )
        .await
        .unwrap()["settings"]
        .clone();
    assert_eq!(gs["temperature"], json!(0.25));
    assert_eq!(gs["topP"], json!(0.85));
    assert_eq!(gs["reasoningEffort"], json!("low"));
    assert_eq!(gs["timeout"], json!(45000));
    // With reasoningEffort="low" on OpenAI reasoning model gpt-5.6, generation_profile omits temp/topP;
    // when reasoningEffort="none", it honors model_configs temperature & topP defaults!
    let (_, eff_reasoning) = core
        .providers
        .generation_profile("openai", "gpt-5.6", &Value::Null);
    assert_eq!(eff_reasoning.temperature, None);
    assert_eq!(eff_reasoning.top_p, None);
    assert_eq!(eff_reasoning.reasoning_effort.as_deref(), Some("low"));
    assert_eq!(eff_reasoning.timeout_ms, Some(45_000));
    let (_, eff_non_reasoning) =
        core.providers
            .generation_profile("openai", "gpt-5.6", &json!({"reasoningEffort": "none"}));
    assert_eq!(eff_non_reasoning.temperature, Some(0.25));
    assert_eq!(eff_non_reasoning.top_p, Some(0.85));
    assert_eq!(eff_non_reasoning.timeout_ms, Some(45_000));

    // Switch to Gemini 2.5 Pro with thinkingBudget: 0 -> cleared (non-disableable);
    // Gemini 2.5 Flash preserves thinkingBudget: 0.
    core.handle_route(
        "sessions.updateGenerationSettings",
        &json!({
            "sessionId": sid,
            "settings": { "thinkingBudget": 0 }
        }),
        1,
    )
    .await
    .unwrap();
    core.handle_route(
        "sessions.setModel",
        &json!({"sessionId": sid, "providerId": "google", "modelId": "gemini-2.5-flash"}),
        1,
    )
    .await
    .unwrap();
    let after_flash = core
        .handle_route(
            "sessions.getGenerationSettings",
            &json!({"sessionId": sid}),
            1,
        )
        .await
        .unwrap()["settings"]
        .clone();
    assert_eq!(after_flash["thinkingBudget"], json!(0));
    core.handle_route(
        "sessions.setModel",
        &json!({"sessionId": sid, "providerId": "google", "modelId": "gemini-2.5-pro"}),
        1,
    )
    .await
    .unwrap();
    let after_pro = core
        .handle_route(
            "sessions.getGenerationSettings",
            &json!({"sessionId": sid}),
            1,
        )
        .await
        .unwrap()["settings"]
        .clone();
    assert!(
        after_pro.get("thinkingBudget").is_none(),
        "gemini-2.5-pro must clear thinkingBudget=0 on setModel: {after_pro}"
    );

    // B4: sessions.setModel reconciles incompatible reasoningEffort / thinkingBudget / maxTokens / temperature
    core.handle_route(
        "sessions.updateGenerationSettings",
        &json!({
            "sessionId": sid,
            "settings": {
                "reasoningEffort": "xhigh",
                "thinkingBudget": 8192,
                "maxTokens": 500000,
                "temperature": 0.7
            }
        }),
        1,
    )
    .await
    .unwrap();

    // Switch to Bedrock -> reasoningEffort MUST be cleared!
    core.handle_route(
        "sessions.setModel",
        &json!({"sessionId": sid, "providerId": "aws-bedrock", "modelId": "anthropic.claude-3-7-sonnet"}),
        1,
    )
    .await
    .unwrap();
    let after_bedrock = core
        .handle_route(
            "sessions.getGenerationSettings",
            &json!({"sessionId": sid}),
            1,
        )
        .await
        .unwrap()["settings"]
        .clone();
    assert!(
        after_bedrock.get("reasoningEffort").is_none(),
        "Bedrock switch must clear stale reasoningEffort: {after_bedrock}"
    );
    assert!(after_bedrock["maxTokens"].as_u64().unwrap() < 500_000);

    // Switch to non-reasoning model (gpt-4o) -> both effort & budget cleared!
    core.handle_route(
        "sessions.setModel",
        &json!({"sessionId": sid, "providerId": "openai", "modelId": "gpt-4o"}),
        1,
    )
    .await
    .unwrap();
    let after_gpt4o = core
        .handle_route(
            "sessions.getGenerationSettings",
            &json!({"sessionId": sid}),
            1,
        )
        .await
        .unwrap()["settings"]
        .clone();
    assert!(after_gpt4o.get("reasoningEffort").is_none());
    assert!(after_gpt4o.get("thinkingBudget").is_none());

    // B9: tools.getConfigurableAgentToolDefinitions gates video_generate on video model, NOT image model!
    core.providers
        .upsert_provider(
            &json!({
                "id": "media-test",
                "apiType": "openai-compatible",
                "name": "Media Test",
                "apiKey": "sk-media",
                "baseUrl": "https://media.example.com/v1",
                "enable": true,
                "custom": true
            }),
            None,
        )
        .unwrap();
    core.handle_route(
        "config.updateDeepChatAgent",
        &json!({
            "agentId": "deepchat",
            "updates": {
                "config": {
                    "imageGenerationModel": {
                        "providerId": "media-test",
                        "modelId": "gpt-image-1"
                    }
                }
            }
        }),
        1,
    )
    .await
    .unwrap();
    let img_only_tools = core
        .handle_route("tools.listDefinitions", &json!({"conversationId": sid}), 1)
        .await
        .unwrap()["tools"]
        .clone();
    let img_only_names: Vec<&str> = img_only_tools
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.pointer("/function/name").and_then(Value::as_str))
        .collect();
    assert!(
        img_only_names.contains(&"image_generate"),
        "{img_only_names:?}"
    );
    assert!(
        !img_only_names.contains(&"video_generate"),
        "image-only config must NOT expose video_generate: {img_only_names:?}"
    );

    core.handle_route(
        "config.updateDeepChatAgent",
        &json!({
            "agentId": "deepchat",
            "updates": {
                "config": {
                    "imageGenerationModel": {
                        "providerId": "media-test",
                        "modelId": "gpt-image-1"
                    },
                    "videoGenerationModel": {
                        "providerId": "media-test",
                        "modelId": "sora-2"
                    }
                }
            }
        }),
        1,
    )
    .await
    .unwrap();
    let with_video_tools = core
        .handle_route("tools.listDefinitions", &json!({"conversationId": sid}), 1)
        .await
        .unwrap()["tools"]
        .clone();
    let with_video_names: Vec<&str> = with_video_tools
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t.pointer("/function/name").and_then(Value::as_str))
        .collect();
    assert!(
        with_video_names.contains(&"video_generate"),
        "video model config must expose video_generate: {with_video_names:?}"
    );

    core.shutdown_async().await;
}

#[tokio::test]
async fn tool_catalog_notifications_modality_exclusion_and_web_search_forwarding() {
    use super::ports::DimToolSurface;
    use super::{InputMode, SessionBinding};
    use std::sync::RwLock;
    use tokio_util::sync::CancellationToken;

    let tmp = tempfile::tempdir().unwrap();
    let (core, _) = make_test_core(tmp.path());

    let created = core
        .handle_route(
            "sessions.create",
            &json!({"title": "Catalog Notify", "providerId": "openai", "modelId": "gpt-4o"}),
            1,
        )
        .await
        .unwrap();
    let sid = created["session"]["id"].as_str().unwrap().to_string();

    // B6: tool catalog broadcast fires on disabledAgentTools, subagentEnabled, orchestrationPolicy, skillDraftSuggestions
    let mut rx = core.chat.dim.ports.tool_surface.subscribe_catalog_changes();
    core.handle_route(
        "sessions.updateDisabledAgentTools",
        &json!({"sessionId": sid, "disabledAgentTools": ["image_understand"]}),
        1,
    )
    .await
    .unwrap();
    assert!(
        rx.try_recv().is_ok(),
        "updateDisabledAgentTools must notify catalog"
    );

    core.handle_route(
        "sessions.setSubagentEnabled",
        &json!({"sessionId": sid, "enabled": true}),
        1,
    )
    .await
    .unwrap();
    assert!(
        rx.try_recv().is_ok(),
        "setSubagentEnabled must notify catalog"
    );

    core.handle_route(
        "orchestration.setPolicy",
        &json!({"sessionId": sid, "policy": "proactive"}),
        1,
    )
    .await
    .unwrap();
    assert!(
        rx.try_recv().is_ok(),
        "orchestration.setPolicy must notify catalog"
    );

    core.handle_route(
        "config.setSkillDraftSuggestions",
        &json!({"enabled": true}),
        1,
    )
    .await
    .unwrap();
    assert!(
        rx.try_recv().is_ok(),
        "config.setSkillDraftSuggestions must notify catalog"
    );

    // B6: disabled DIM_MODALITY_TOOLS (`image_understand`) appears in SessionBinding::config().excluded_tools in agent mode!
    let binding = SessionBinding {
        ports: core.chat.dim.ports.clone(),
        sid: sid.clone(),
        op_id: "op-1".into(),
        cancel: CancellationToken::new(),
        provider_id: "openai".into(),
        model_id: "gpt-4o".into(),
        agent_id: "deepchat".into(),
        parent: None,
        project_dir: Some(tmp.path().to_string_lossy().into_owned()),
        permission_mode: RwLock::new("full_access".into()),
        code_mode: false,
        effective_params: core.providers.resolve_effective_generation_params(
            "openai",
            "gpt-4o",
            &Value::Null,
        ),
        caps: core
            .providers
            .resolve_model_capabilities("openai", "gpt-4o"),
        session_system_prompt: None,
        input_order: 1,
        panels: Default::default(),
        fatal: Default::default(),
        summary_boundaries: Default::default(),
        live: None,
    };
    let cfg = binding.config("dim-1");
    assert!(
        cfg.excluded_tools.iter().any(|t| t == "image_understand"),
        "Disabled DIM_MODALITY_TOOLS must be excluded from SessionConfig: {:?}",
        cfg.excluded_tools
    );

    // B7: InputMessageData.web_search is set ONLY on official DeepSeek Responses route when payload.search == true
    let non_ds_input = binding
        .input_async(
            &json!({"text": "check news", "search": true}),
            InputMode::Append,
        )
        .await;
    assert_eq!(non_ds_input.web_search, None);

    let ds_binding = SessionBinding {
        ports: core.chat.dim.ports.clone(),
        sid: sid.clone(),
        op_id: "op-2".into(),
        cancel: CancellationToken::new(),
        provider_id: "deepseek".into(),
        model_id: "deepseek-flash".into(),
        agent_id: "deepchat".into(),
        parent: None,
        project_dir: Some(tmp.path().to_string_lossy().into_owned()),
        permission_mode: RwLock::new("full_access".into()),
        code_mode: false,
        effective_params: core.providers.resolve_effective_generation_params(
            "deepseek",
            "deepseek-flash",
            &Value::Null,
        ),
        caps: core
            .providers
            .resolve_model_capabilities("deepseek", "deepseek-flash"),
        session_system_prompt: None,
        input_order: 2,
        panels: Default::default(),
        fatal: Default::default(),
        summary_boundaries: Default::default(),
        live: None,
    };
    let ds_input_on = ds_binding
        .input_async(
            &json!({"text": "check news", "search": true}),
            InputMode::Append,
        )
        .await;
    assert_eq!(ds_input_on.web_search, Some(true));
    let ds_input_off = ds_binding
        .input_async(
            &json!({"text": "no search", "search": false}),
            InputMode::Append,
        )
        .await;
    assert_eq!(ds_input_off.web_search, None);

    core.shutdown_async().await;
}
