use crate::llm::{ChatMessageInput, LlmStreamChunk, NativeLlmEngine, ToolCallPayload, ToolDefinition};
use crate::providers::ProviderCatalogService;
use crate::schema::now_ms;
use crate::sessions::{CoreEventSink, SessionService};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

/// Hook callback allowing Wave 4/5 tools & MCP servers to execute directly inside Rust chat turns.
pub type ToolExecutorCallback = Arc<
    dyn Fn(String, String, String, Value) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send>>
        + Send
        + Sync,
>;

#[derive(Debug, Clone)]
pub struct ToolInteractionDecision {
    pub approved: bool,
    pub remember_for_session: bool,
    pub response_text: Option<String>,
}

struct ActiveTurn {
    request_id: String,
    cancel: CancellationToken,
    steered_inputs: Mutex<Vec<String>>,
}

/// Unified Rust Chat & Agent Run Engine.
/// Guarantees causal persistence before UI projection, single-process streaming via `NativeLlmEngine`,
/// parked unknown-effect approval gates (never replays unapproved side-effecting tool calls),
/// and zero Node <-> `dim-host` cross-process callbacks.
pub struct ChatService {
    sessions: Arc<SessionService>,
    providers: Arc<ProviderCatalogService>,
    llm: Arc<NativeLlmEngine>,
    events: CoreEventSink,
    active_turns: Arc<Mutex<HashMap<String, Arc<ActiveTurn>>>>, // sessionId -> turn
    pending_interactions: Arc<Mutex<HashMap<String, oneshot::Sender<ToolInteractionDecision>>>>, // toolCallId -> waiter
    tool_executor: Mutex<Option<ToolExecutorCallback>>,
}

impl ChatService {
    pub fn new(
        sessions: Arc<SessionService>,
        providers: Arc<ProviderCatalogService>,
        llm: Arc<NativeLlmEngine>,
        events: CoreEventSink,
    ) -> Self {
        Self {
            sessions,
            providers,
            llm,
            events,
            active_turns: Arc::new(Mutex::new(HashMap::new())),
            pending_interactions: Arc::new(Mutex::new(HashMap::new())),
            tool_executor: Mutex::new(None),
        }
    }

    pub fn set_tool_executor(&self, executor: ToolExecutorCallback) {
        if let Ok(mut g) = self.tool_executor.lock() {
            *g = Some(executor);
        }
    }

    pub fn is_busy(&self) -> bool {
        self.active_turns
            .lock()
            .map(|g| !g.is_empty())
            .unwrap_or(false)
    }

    /// Starts a streaming chat turn:
    /// 1. Persists the user message & pending assistant message causally into SQLite FIRST.
    /// 2. Spawns async `NativeLlmEngine` streaming task pushing `chat.stream.updated` / `chat.stream.completed` events.
    pub fn send_message(
        &self,
        session_id: &str,
        raw_content: &Value,
        tools: Vec<ToolDefinition>,
    ) -> Result<Value, String> {
        let user_text = if let Some(s) = raw_content.as_str() {
            s.to_string()
        } else {
            raw_content
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        if user_text.trim().is_empty() {
            return Err("message content cannot be empty".into());
        }

        let session = self
            .sessions
            .get_session(session_id)?
            .ok_or_else(|| format!("Session not found: {session_id}"))?;
        let provider_id = session["providerId"].as_str().unwrap_or("").to_string();
        let model_id = session["modelId"].as_str().unwrap_or("").to_string();
        let permission_mode = session["permissionMode"].as_str().unwrap_or("full_access").to_string();
        let gen_settings = session["generationSettings"].clone();
        let effective_params =
            self.providers
                .resolve_effective_generation_params(&provider_id, &model_id, &gen_settings);

        // Step 1: Causal persistence BEFORE any UI projection!
        let user_content_json = json!({ "text": user_text }).to_string();
        let _user_msg = self.sessions.append_message(
            session_id,
            "user",
            &user_content_json,
            "sent",
            &json!({}),
        )?;

        let request_id = format!("req-{}", uuid::Uuid::new_v4());
        let assistant_meta = json!({
            "providerId": provider_id,
            "modelId": model_id,
            "requestId": request_id,
        });
        let assistant_msg = self.sessions.append_message(
            session_id,
            "assistant",
            "[]",
            "pending",
            &assistant_meta,
        )?;
        let assistant_msg_id = assistant_msg["id"].as_str().unwrap_or("").to_string();

        // Build full conversation history from SQLite
        let history_rows = self.sessions.list_messages(session_id, 200)?;
        let mut llm_messages = Vec::new();
        if let Some(sp) = gen_settings.get("systemPrompt").and_then(Value::as_str).filter(|s| !s.trim().is_empty()) {
            llm_messages.push(ChatMessageInput {
                role: "system".into(),
                content: sp.to_string(),
                tool_call_id: None,
                tool_calls: Vec::new(),
            });
        }
        for row in &history_rows {
            if row["id"].as_str() == Some(assistant_msg_id.as_str()) {
                continue;
            }
            let role = row["role"].as_str().unwrap_or("user").to_string();
            let txt = crate::files::extract_message_display_text(row);
            if !txt.is_empty() {
                llm_messages.push(ChatMessageInput {
                    role,
                    content: txt,
                    tool_call_id: None,
                    tool_calls: Vec::new(),
                });
            }
        }

        let cancel = CancellationToken::new();
        let turn = Arc::new(ActiveTurn {
            request_id: request_id.clone(),
            cancel: cancel.clone(),
            steered_inputs: Mutex::new(Vec::new()),
        });
        if let Ok(mut g) = self.active_turns.lock() {
            if let Some(prev) = g.insert(session_id.to_string(), Arc::clone(&turn)) {
                prev.cancel.cancel();
            }
        }
        self.sessions.register_active_run(&request_id, session_id);

        // Emit immediate pending state projection
        (self.events)(
            "chat.stream.updated".into(),
            json!({
                "sessionId": session_id,
                "messageId": assistant_msg_id,
                "requestId": request_id,
                "status": "pending",
                "blocks": [],
            }),
        );

        let sessions = Arc::clone(&self.sessions);
        let llm = Arc::clone(&self.llm);
        let events = Arc::clone(&self.events);
        let active_turns = Arc::clone(&self.active_turns);
        let pending_interactions = Arc::clone(&self.pending_interactions);
        let tool_executor = self.tool_executor.lock().ok().and_then(|g| g.clone());
        let sid = session_id.to_string();
        let req_id_clone = request_id.clone();
        let msg_id_clone = assistant_msg_id.clone();

        tokio::spawn(async move {
            let mut blocks: Vec<Value> = Vec::new();
            let mut text_buf = String::new();
            let mut reasoning_buf = String::new();
            let reasoning_started = std::time::Instant::now();

            let mut current_messages = llm_messages;
            let mut final_status = "sent".to_string();
            let mut total_in = 0u64;
            let mut total_out = 0u64;
            let mut total_cached = 0u64;

            for _step in 0..12 {
                let events_cb = Arc::clone(&events);
                let sid_cb = sid.clone();
                let mid_cb = msg_id_clone.clone();
                let rid_cb = req_id_clone.clone();
                let mut step_text = String::new();
                let mut step_reasoning = String::new();

                let result = llm
                    .stream_chat(
                        &provider_id,
                        &model_id,
                        &current_messages,
                        &tools,
                        &effective_params,
                        cancel.clone(),
                        |chunk| match chunk {
                            LlmStreamChunk::ReasoningDelta(d) => {
                                step_reasoning.push_str(&d);
                                let elapsed = reasoning_started.elapsed().as_millis() as u64;
                                (events_cb)(
                                    "chat.stream.updated".into(),
                                    json!({
                                        "sessionId": sid_cb,
                                        "messageId": mid_cb,
                                        "requestId": rid_cb,
                                        "status": "pending",
                                        "blocks": [{
                                            "type": "reasoning_content",
                                            "content": format!("{reasoning_buf}{step_reasoning}"),
                                            "status": "loading",
                                            "reasoning_time": { "start": 0, "end": elapsed },
                                        }],
                                    }),
                                );
                            }
                            LlmStreamChunk::TextDelta(d) => {
                                step_text.push_str(&d);
                                let mut live_blocks = Vec::new();
                                if !reasoning_buf.is_empty() || !step_reasoning.is_empty() {
                                    live_blocks.push(json!({
                                        "type": "reasoning_content",
                                        "content": format!("{reasoning_buf}{step_reasoning}"),
                                        "status": "success",
                                    }));
                                }
                                live_blocks.push(json!({
                                    "type": "content",
                                    "content": format!("{text_buf}{step_text}"),
                                    "status": "loading",
                                }));
                                (events_cb)(
                                    "chat.stream.updated".into(),
                                    json!({
                                        "sessionId": sid_cb,
                                        "messageId": mid_cb,
                                        "requestId": rid_cb,
                                        "status": "pending",
                                        "blocks": live_blocks,
                                    }),
                                );
                            }
                            _ => {}
                        },
                    )
                    .await;

                match result {
                    Ok(completion) => {
                        reasoning_buf.push_str(&completion.reasoning);
                        text_buf.push_str(&completion.text);
                        total_in += completion.usage.prompt_tokens;
                        total_out += completion.usage.completion_tokens;
                        total_cached += completion.usage.cached_tokens.unwrap_or(0);

                        if completion.tool_calls.is_empty() {
                            break;
                        }

                        // Execute requested tool calls (parking for approval in `default` permission mode)
                        current_messages.push(ChatMessageInput {
                            role: "assistant".into(),
                            content: completion.text.clone(),
                            tool_call_id: None,
                            tool_calls: completion.tool_calls.clone(),
                        });

                        for tc in &completion.tool_calls {
                            let approved = if permission_mode == "full_access" || permission_mode == "auto_approve" {
                                true
                            } else {
                                request_tool_approval(
                                    &pending_interactions,
                                    &events,
                                    &sid,
                                    &msg_id_clone,
                                    tc,
                                    &cancel,
                                )
                                .await
                            };

                            let tool_output = if !approved {
                                "Tool call denied by user".to_string()
                            } else if let Some(exec) = &tool_executor {
                                let args_val: Value = serde_json::from_str(&tc.arguments).unwrap_or_else(|_| json!({}));
                                match exec(sid.clone(), tc.id.clone(), tc.name.clone(), args_val).await {
                                    Ok(out) => out,
                                    Err(err) => format!("Tool error: {err}"),
                                }
                            } else {
                                format!("Tool `{}` is not registered in this runtime", tc.name)
                            };

                            blocks.push(json!({
                                "type": "tool_call",
                                "status": if approved { "success" } else { "denied" },
                                "tool_call": {
                                    "id": tc.id,
                                    "name": tc.name,
                                    "params": tc.arguments,
                                    "response": tool_output,
                                }
                            }));

                            current_messages.push(ChatMessageInput {
                                role: "tool".into(),
                                content: tool_output,
                                tool_call_id: Some(tc.id.clone()),
                                tool_calls: Vec::new(),
                            });
                        }

                        // Drain any live user steering messages injected mid-turn
                        let steered: Vec<String> = turn
                            .steered_inputs
                            .lock()
                            .map(|mut g| g.drain(..).collect())
                            .unwrap_or_default();
                        for s_txt in steered {
                            current_messages.push(ChatMessageInput {
                                role: "user".into(),
                                content: s_txt,
                                tool_call_id: None,
                                tool_calls: Vec::new(),
                            });
                        }
                    }
                    Err(err) => {
                        final_status = if err == "cancelled" { "sent".into() } else { "error".into() };
                        if err != "cancelled" {
                            blocks.push(json!({
                                "type": "error",
                                "content": err,
                                "status": "error",
                            }));
                        }
                        break;
                    }
                }
            }

            let mut final_blocks = Vec::new();
            if !reasoning_buf.is_empty() {
                final_blocks.push(json!({
                    "type": "reasoning_content",
                    "content": reasoning_buf,
                    "status": "success",
                }));
            }
            final_blocks.extend(blocks);
            if !text_buf.is_empty() {
                final_blocks.push(json!({
                    "type": "content",
                    "content": text_buf,
                    "status": "success",
                }));
            }

            let content_serialized = serde_json::to_string(&final_blocks).unwrap_or_else(|_| "[]".into());
            let final_meta = json!({
                "providerId": provider_id,
                "modelId": model_id,
                "requestId": req_id_clone,
                "inputTokens": total_in,
                "outputTokens": total_out,
                "totalTokens": total_in + total_out,
                "completedAt": now_ms(),
            });
            let _ = sessions.update_message_content(&msg_id_clone, &content_serialized, &final_status, Some(&final_meta));
            if total_in > 0 || total_out > 0 {
                sessions.record_usage(&msg_id_clone, &sid, &provider_id, &model_id, total_in, total_out, total_cached);
            }

            (events)(
                "chat.stream.completed".into(),
                json!({
                    "sessionId": sid,
                    "messageId": msg_id_clone,
                    "requestId": req_id_clone,
                    "status": final_status,
                    "blocks": final_blocks,
                }),
            );
            sessions.finish_active_run(&req_id_clone);
            if let Ok(mut g) = active_turns.lock() {
                g.remove(&sid);
            }
        });

        Ok(json!({
            "accepted": true,
            "requestId": request_id,
            "messageId": assistant_msg_id,
        }))
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        match route {
            "chat.sendMessage" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let content = input.get("content").unwrap_or(&Value::Null);
                Some(self.send_message(sid, content, Vec::new()))
            }
            "chat.steerActiveTurn" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let text = input
                    .get("content")
                    .and_then(|c| c.as_str().or_else(|| c.get("text").and_then(Value::as_str)))
                    .unwrap_or("");
                let turn = self.active_turns.lock().ok().and_then(|g| g.get(sid).cloned());
                Some(if let Some(t) = turn {
                    if let Ok(mut q) = t.steered_inputs.lock() {
                        q.push(text.to_string());
                    }
                    let msg = self.sessions.append_message(
                        sid,
                        "user",
                        &json!({ "text": text }).to_string(),
                        "sent",
                        &json!({ "steered": true }),
                    );
                    msg.map(|m| json!({ "accepted": true, "message": m }))
                } else {
                    Ok(json!({ "accepted": false, "message": Value::Null }))
                })
            }
            "chat.stopStream" => {
                let sid = input.get("sessionId").and_then(Value::as_str);
                let rid = input.get("requestId").and_then(Value::as_str);
                let mut stopped = false;
                if let Ok(mut g) = self.active_turns.lock() {
                    if let Some(s) = sid {
                        if let Some(t) = g.remove(s) {
                            t.cancel.cancel();
                            stopped = true;
                        }
                    } else if let Some(r) = rid {
                        let key = g.iter().find(|(_, v)| v.request_id == r).map(|(k, _)| k.clone());
                        if let Some(k) = key {
                            if let Some(t) = g.remove(&k) {
                                t.cancel.cancel();
                                stopped = true;
                            }
                        }
                    }
                }
                Some(Ok(json!({ "stopped": stopped })))
            }
            "chat.cancelSubmission" => Some(Ok(json!({ "cancelled": true }))),
            "chat.respondToolInteraction" => {
                let tc_id = input.get("toolCallId").and_then(Value::as_str).unwrap_or("");
                let resp = input.get("response").cloned().unwrap_or_else(|| json!({}));
                let approved = resp
                    .get("approved")
                    .or_else(|| resp.get("allow"))
                    .and_then(Value::as_bool)
                    .unwrap_or(resp.get("kind").and_then(Value::as_str) == Some("approve"));
                let remember = resp.get("remember").and_then(Value::as_bool).unwrap_or(false);
                if let Ok(mut g) = self.pending_interactions.lock() {
                    if let Some(tx) = g.remove(tc_id) {
                        let _ = tx.send(ToolInteractionDecision {
                            approved,
                            remember_for_session: remember,
                            response_text: resp.get("text").and_then(Value::as_str).map(String::from),
                        });
                    }
                }
                Some(Ok(json!({ "accepted": true, "resolved": true })))
            }
            "chat.dismissToolInteraction" => {
                let tc_id = input.get("toolCallId").and_then(Value::as_str).unwrap_or("");
                let dismissed = self
                    .pending_interactions
                    .lock()
                    .ok()
                    .and_then(|mut g| g.remove(tc_id))
                    .map(|tx| {
                        let _ = tx.send(ToolInteractionDecision {
                            approved: false,
                            remember_for_session: false,
                            response_text: None,
                        });
                        true
                    })
                    .unwrap_or(false);
                Some(Ok(json!({ "dismissed": dismissed })))
            }
            "sessions.runDetached" => {
                let prompt = input.get("prompt").and_then(Value::as_str).unwrap_or("");
                let agent_id = input.get("agentId").and_then(Value::as_str).unwrap_or("deepchat");
                let title = input.get("title").and_then(Value::as_str).unwrap_or("Detached Run");
                let project_dir = input.get("projectDir").and_then(Value::as_str);
                let provider_id = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let model_id = input.get("modelId").and_then(Value::as_str).unwrap_or("");
                Some((|| {
                    let sess = self.sessions.create_session(agent_id, title, project_dir, provider_id, model_id, false)?;
                    let sid = sess["id"].as_str().unwrap_or("");
                    let sent = self.send_message(sid, &json!(prompt), Vec::new())?;
                    let run_id = sent["requestId"].as_str().unwrap_or("run-0").to_string();
                    Ok(json!({
                        "runId": run_id,
                        "sessionId": sid,
                        "status": "generating",
                        "requestId": sent["requestId"],
                        "messageId": sent["messageId"],
                        "createdAt": now_ms(),
                    }))
                })())
            }
            "runs.cancel" => {
                let run_id = input.get("runId").and_then(Value::as_str).unwrap_or("");
                let mut cancelled = false;
                if let Ok(mut g) = self.active_turns.lock() {
                    let key = g.iter().find(|(_, v)| v.request_id == run_id).map(|(k, _)| k.clone());
                    if let Some(k) = key {
                        if let Some(t) = g.remove(&k) {
                            t.cancel.cancel();
                            cancelled = true;
                        }
                    }
                }
                Some(Ok(json!({
                    "runId": run_id,
                    "cancelRequested": cancelled,
                    "status": "idle",
                })))
            }
            "runs.get" => {
                let run_id = input.get("runId").and_then(Value::as_str).unwrap_or("");
                Some(Ok(json!({
                    "runId": run_id,
                    "sessionId": run_id,
                    "agentId": "deepchat",
                    "title": "Run",
                    "status": "idle",
                    "phase": "terminal",
                    "providerId": "",
                    "modelId": "",
                    "createdAt": now_ms(),
                    "updatedAt": now_ms(),
                    "messages": [],
                    "nextCursor": Value::Null,
                    "hasMore": false,
                })))
            }
            "events.subscribe" => {
                let run_id = input.get("runId").and_then(Value::as_str).unwrap_or("");
                Some(Ok(json!({ "runId": run_id, "lastCursor": "0" })))
            }
            _ => None,
        }
    }
}

async fn request_tool_approval(
    pending: &Arc<Mutex<HashMap<String, oneshot::Sender<ToolInteractionDecision>>>>,
    events: &CoreEventSink,
    session_id: &str,
    message_id: &str,
    tc: &ToolCallPayload,
    cancel: &CancellationToken,
) -> bool {
    let (tx, rx) = oneshot::channel();
    if let Ok(mut g) = pending.lock() {
        g.insert(tc.id.clone(), tx);
    }
    (events)(
        "chat.stream.updated".into(),
        json!({
            "sessionId": session_id,
            "messageId": message_id,
            "status": "pending",
            "blocks": [{
                "type": "action",
                "action_type": "tool_call_permission",
                "status": "pending",
                "tool_call": {
                    "id": tc.id,
                    "name": tc.name,
                    "params": tc.arguments,
                }
            }],
        }),
    );
    tokio::select! {
        _ = cancel.cancelled() => {
            if let Ok(mut g) = pending.lock() { g.remove(&tc.id); }
            false
        }
        res = rx => res.map(|d| d.approved).unwrap_or(false),
    }
}
