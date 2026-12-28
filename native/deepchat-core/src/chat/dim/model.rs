use super::*;
use futures_util::StreamExt;
use tokio::sync::mpsc;
use types::{MessageContent, MessagePart, ModelRequest, Role, ToolContent};

pub(super) struct Transport(pub Arc<Product>);

impl PrepareContext for Product {
    fn prepare(
        &self,
        mut request: Arc<ModelRequest>,
        _: ContextSource,
        cancel: CancellationToken,
    ) -> HostFuture<'_, Arc<ModelRequest>> {
        Box::pin(async move {
            if cancel.is_cancelled() || self.turn.cancel.is_cancelled() {
                return Err(HostError::Cancelled("Stopped".into()));
            }
            if let Some(limit) = self.max_rounds
                && self.state.lock().unwrap().step as u64 >= limit
            {
                return Err(HostError::classified(
                    HostErrorKind::InvalidRequest,
                    format!("Maximum agent turns exceeded ({limit})."),
                ));
            }
            if self.code_mode {
                let enabled = self.code_enabled();
                if let Some(tools) = &mut Arc::make_mut(&mut request).tools {
                    Arc::make_mut(tools).retain(|tool| enabled && tool.name == RUN_JS_TOOL);
                }
            }
            let recall = if let Some(callback) = &self.memory_recall {
                let query = {
                    let mut history = self.history.lock().await;
                    let state = self.state.lock().unwrap();
                    select_latest_consumed_user_question(&state.steers)
                        .or_else(|| select_latest_consumed_user_question(history.messages(self)))
                        .unwrap_or_default()
                };
                tokio::select! {
                    _ = cancel.cancelled() => return Err(HostError::Cancelled("Stopped".into())),
                    _ = self.turn.cancel.cancelled() => return Err(HostError::Cancelled("Stopped".into())),
                    result = callback(self.agent_id.clone(), self.sid.clone(), query) => result.ok().flatten(),
                }
            } else {
                None
            };
            let system = assemble_request_messages(
                self.session_system_prompt.as_deref(),
                self.system_prompt_builder.as_ref(),
                &self.sid,
                &self.agent_id,
                recall.as_deref(),
                &[],
            );
            if let Some(prompt) = system.into_iter().next() {
                Arc::make_mut(&mut request).system =
                    Some(Arc::new(types::SystemPrompt::Text(prompt.content)));
            }
            Ok(request)
        })
    }
}

impl ModelDriver for Transport {
    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        _: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        let product = self.0.clone();
        Box::pin(async move {
            // Poll the HTTP producer inside Dim's stream. Dropping the consumer
            // drops the provider request as well, including while awaiting headers.
            let (tx, mut rx) = mpsc::unbounded_channel();
            let producer = async move {
                if let Err(error) = product.stream(&request, &tx, cancel).await {
                    let _ = tx.send(Err(error));
                }
            };
            let output = futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx));
            let drive =
                futures_util::stream::once(producer).filter_map(|()| std::future::ready(None));
            Ok(Box::pin(futures_util::stream::select(output, drive)) as ModelStream)
        })
    }
}

type StreamSink = mpsc::UnboundedSender<Result<ModelChunk, HostError>>;

impl Product {
    async fn stream(
        &self,
        request: &ModelRequest,
        tx: &StreamSink,
        cancel: CancellationToken,
    ) -> Result<(), HostError> {
        let step = self.state.lock().unwrap().step;
        let send = |chunk| {
            let _ = tx.send(Ok(chunk));
        };
        let message_id = uuid::Uuid::new_v4().to_string();
        let mut thinking = String::new();
        let mut text_seen = false;
        let mut thinking_seen = false;
        let mut started = false;
        let mut thinking_open = false;
        let mut text_open = false;
        let mut start = || {
            if !started {
                send(ModelChunk::MessageStart {
                    message_id: message_id.clone(),
                });
                started = true;
            }
        };
        let mut chunk = |delta| match delta {
            LlmStreamChunk::ReasoningDelta(d) if !d.is_empty() => {
                start();
                if text_open {
                    send(ModelChunk::TextEnd);
                    text_open = false;
                }
                thinking.push_str(&d);
                thinking_seen = true;
                thinking_open = true;
                send(ModelChunk::Thinking(d));
            }
            LlmStreamChunk::TextDelta(d) if !d.is_empty() => {
                start();
                if thinking_open {
                    send(ModelChunk::ThinkingEnd {
                        thinking: std::mem::take(&mut thinking),
                    });
                    thinking_open = false;
                }
                text_seen = true;
                text_open = true;
                send(ModelChunk::Text(d));
            }
            _ => {}
        };
        let completion = tokio::select! {
            biased;
            _ = self.turn.cancel.cancelled() => return Err(HostError::Cancelled("Stopped".into())),
            _ = cancel.cancelled() => return Err(HostError::Cancelled("Stopped".into())),
            result = self.request(request, step, &mut chunk) => result.map_err(HostError::failed)?,
        };
        start();
        if thinking_open {
            send(ModelChunk::ThinkingEnd {
                thinking: std::mem::take(&mut thinking),
            });
        }
        if text_open {
            send(ModelChunk::TextEnd);
        }
        if !thinking_seen && !completion.reasoning.is_empty() {
            send(ModelChunk::Thinking(completion.reasoning.clone()));
            send(ModelChunk::ThinkingEnd {
                thinking: completion.reasoning,
            });
        }
        if !text_seen && !completion.text.is_empty() {
            send(ModelChunk::Text(completion.text));
            send(ModelChunk::TextEnd);
        }
        let reason = if !completion.tool_calls.is_empty() {
            ModelStopReason::ToolUse
        } else if matches!(completion.finish_reason.as_str(), "length" | "max_tokens") {
            ModelStopReason::MaxTokens
        } else {
            ModelStopReason::EndTurn
        };
        let mut state = self.state.lock().unwrap();
        for mut call in completion.tool_calls {
            if !state.allowed.contains(&call.name) {
                let canonical = crate::tools::canonicalize_tool_name(&call.name);
                if state.allowed.contains(&canonical) {
                    call.name = canonical;
                }
            }
            if call.id.is_empty() || !state.seen_calls.insert(call.id.clone()) {
                return Err(HostError::failed("Missing or duplicate tool call ID"));
            }
            let input = serde_json::from_str(&call.arguments)
                .map_err(|_| HostError::failed(format!("Invalid arguments for {}", call.name)))?;
            send(ModelChunk::ToolStart {
                id: call.id.clone(),
                name: call.name.clone(),
            });
            send(ModelChunk::ToolUse(types::ToolCall {
                id: call.id,
                name: call.name,
                input,
            }));
        }
        let u = completion.usage;
        send(ModelChunk::Usage(types::Usage {
            prompt_tokens: u.prompt_tokens as f64,
            completion_tokens: u.completion_tokens as f64,
            total_tokens: u.total_tokens as f64,
            cache_read_tokens: u.cached_tokens.map(|v| v as f64),
            cache_write_tokens: u.cache_write_tokens.map(|v| v as f64),
            reasoning_tokens: None,
            cost: None,
            currency: None,
        }));
        send(ModelChunk::MessageStop { message_id, reason });
        Ok(())
    }

    async fn request(
        &self,
        request: &ModelRequest,
        step: usize,
        mut on_chunk: impl FnMut(LlmStreamChunk),
    ) -> Result<crate::llm::LlmCompletionResult, String> {
        let mut history = self.history.lock().await;
        let mut current = history.messages(self).to_vec();
        let mut policy = (step == 1)
            .then(|| self.sessions.compaction_policy(&self.agent_id))
            .flatten();
        // Never advertise a tool without a handler pinned by Dim for this request.
        let mounted = request
            .tools
            .as_deref()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut delegated = self.live_tools();
        let entry = if self.code_mode {
            mounted
                .iter()
                .find(|tool| tool.name == RUN_JS_TOOL && self.code_enabled())
        } else {
            delegated.retain(|tool| mounted.iter().any(|t| t.name == tool.name));
            None
        };
        let id = {
            let mut state = self.state.lock().unwrap();
            state.allowed = delegated
                .iter()
                .flat_map(|t| {
                    [
                        t.name.clone(),
                        crate::tools::canonicalize_tool_name(&t.name),
                    ]
                })
                .collect();
            if entry.is_some() {
                state.allowed.insert(RUN_JS_TOOL.into());
            }
            append_dim_messages(&mut current, request, &state);
            state.message_id.clone()
        };
        let tools = if self.code_mode {
            entry
                .into_iter()
                .map(|tool| ToolDefinition {
                    name: tool.name.clone(),
                    description: tool.description.clone(),
                    parameters: json!(tool.input_schema),
                })
                .collect()
        } else {
            delegated
        };
        let budget = self
            .effective_params
            .context_length
            .saturating_sub(self.effective_params.max_tokens);
        let mut overflow = None;
        loop {
            let mut messages = current;
            if let Some(types::SystemPrompt::Text(system)) = request.system.as_deref() {
                messages.insert(0, ChatMessageInput::text("system", system));
            }
            if let Some(rule) = &policy {
                let used = estimate_request(&messages, &tools);
                if overflow.is_some() || rule.should_compact(used, budget) {
                    let retain = rule.retain;
                    policy = None;
                    match self
                        .sessions
                        .compact_history(
                            &self.sid,
                            &mut history.source,
                            retain,
                            self.turn.cancel.clone(),
                        )
                        .await
                    {
                        Ok(true) => {
                            history.resolved = None;
                            current = history.messages(self).to_vec();
                            continue;
                        }
                        Ok(false) => {
                            if let Some(err) = overflow.take() {
                                return Err(format!(
                                    "{err} (no compactable history, estimated input {used}/{budget})"
                                ));
                            }
                        }
                        Err(err) => {
                            return Err(format!(
                                "Compaction failed (estimated input {used}/{budget}): {err}"
                            ));
                        }
                    }
                }
            }
            let round = {
                let mut state = self.state.lock().unwrap();
                state.rounds += 1;
                state.rounds
            };
            let mut visible = false;
            let result = self.llm.stream_chat(
                &request.provider_id, &request.model_id, &messages, &tools, &self.effective_params,
                self.turn.cancel.clone(), |c| {
                    visible |= matches!(
                        &c,
                        LlmStreamChunk::TextDelta(s) | LlmStreamChunk::ReasoningDelta(s) if !s.is_empty()
                    );
                    on_chunk(c);
                },
            ).await;
            let retry = policy.is_some()
                && !visible
                && result
                    .as_ref()
                    .is_err_and(|e| crate::llm::context_overflow(e));
            let trace = if retry {
                json!({"error":"context_length_exceeded","step":step})
            } else {
                json!({"model":request.model_id, "messageCount":messages.len(), "toolCount":tools.len(),"step":step})
            };
            self.sessions.record_message_trace(
                &id,
                &self.sid,
                &self.provider_id,
                &self.model_id,
                round as i64,
                &format!("provider://{}/{}", self.provider_id, self.model_id),
                "{}",
                &trace.to_string(),
            );
            if !retry {
                return result;
            }
            overflow = result.err();
            current = history.messages(self).to_vec();
        }
    }
}

// The desktop prefix includes the original user input with its resolved OCR,
// inline resources and images. Only append the new history generated by Dim.
fn append_dim_messages(
    out: &mut Vec<ChatMessageInput>,
    request: &ModelRequest,
    state: &Projection,
) {
    let mut steers = state.steers.iter();
    let mut assistant_seen = false;
    for message in &request.messages {
        let mut text = String::new();
        let mut calls = Vec::new();
        match &message.content {
            MessageContent::Text(value) => text.push_str(value),
            MessageContent::Parts(parts) => {
                for part in parts {
                    match part {
                        MessagePart::Text { text: value, .. } => text.push_str(value),
                        MessagePart::ToolUse {
                            id, name, input, ..
                        } => calls.push(ToolCallPayload {
                            id: id.clone(),
                            name: name.clone(),
                            arguments: json!(input).to_string(),
                        }),
                        MessagePart::ToolResult {
                            tool_use_id,
                            content,
                            ..
                        } => {
                            let text = tool_text(content);
                            let content = match content {
                                ToolContent::Text(_) => text,
                                ToolContent::Blocks(parts) => {
                                    let images: Vec<_> = parts.iter().filter_map(|part| {
                                        let types::ToolContentBlock::Image { source } = part else { return None };
                                        let data = source.data.as_ref()?;
                                        Some(json!({"type":"image","mimeType":source.media_type,"data":data}))
                                    }).collect();
                                    crate::llm::encode_multimodal_content(&text, &images)
                                }
                            };
                            out.push(ChatMessageInput {
                                role: "tool".into(),
                                content: state
                                    .rejections
                                    .get(tool_use_id)
                                    .cloned()
                                    .unwrap_or(content),
                                tool_call_id: Some(tool_use_id.clone()),
                                tool_calls: Vec::new(),
                            });
                        }
                        _ => {}
                    }
                }
            }
        }
        match message.role {
            Role::Assistant => {
                assistant_seen = true;
                if !text.is_empty() || !calls.is_empty() {
                    out.push(ChatMessageInput {
                        role: "assistant".into(),
                        content: text,
                        tool_call_id: None,
                        tool_calls: calls,
                    });
                }
            }
            Role::User
                if assistant_seen && !capabilities::context::block::is_state_or_rule(&text) =>
            {
                if let Some(input) = steers.next() {
                    out.push(input.clone());
                }
            }
            _ => {}
        }
    }
}

pub(super) fn tool_text(content: &ToolContent) -> String {
    match content {
        ToolContent::Text(text) => text.clone(),
        ToolContent::Blocks(parts) => parts
            .iter()
            .filter_map(|p| p.text())
            .collect::<Vec<_>>()
            .join("\n"),
    }
}
