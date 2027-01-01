//! Only this ordered listener projects committed Dim events into desktop blocks.
use super::*;
use capabilities::permission::{
    AdviceReply, Permission,
    approval::{Approval, DecideError, DecideRequest},
};

impl DesktopTurn {
    pub(in crate::chat) fn finish_dim(
        &self,
        binding: &SessionBinding,
        result: Result<TurnOutcome, String>,
        limit: Option<u64>,
        mut inbox: mpsc::UnboundedReceiver<LineCommand>,
    ) {
        *self.turn.line_inputs.lock().unwrap() = None;
        let Ok(live) = binding.live() else {
            self.release("error");
            return;
        };
        let mut projection = std::mem::take(&mut *live.state.lock().unwrap());
        while let Ok(command) = inbox.try_recv() {
            if let LineCommand::Submit(entry) = command {
                projection.steers.insert(entry.message_id.clone(), entry);
            }
        }
        let mut result = result;
        for entry in projection.steers.values() {
            if let Err(error) = binding.reject_steer(entry) {
                result = Err(error);
            }
        }
        let mut extra = serde_json::Map::new();
        extra.insert("dimRunId".into(), json!(self.turn.request_id));
        if let Some(event) = binding.report_for(&projection.message_id) {
            extra.insert("delegationEvent".into(), json!(event));
        }
        if let Some(limit) = limit {
            extra.insert("maxProviderRounds".into(), json!(limit));
        }
        let failure = match result {
            Ok(TurnOutcome::Cancelled { .. }) => {
                extra.insert("runOutcome".into(), json!("cancelled"));
                None
            }
            Ok(TurnOutcome::Failed { error }) | Err(error) => Some(error),
            Ok(TurnOutcome::Completed { .. }) => None,
        };
        if let Some(retry) = self.turn.pending_retry() {
            // No reply exists until the replacement transaction commits.
            self.release("error");
            retry.respond(Err(failure.unwrap_or_else(|| "Retry cancelled".into())));
            return;
        }
        if let Some(error) = &failure {
            projection.blocks.push(json!({
                "id": format!("{}-err", projection.message_id),
                "type": "error",
                "content": error,
                "status": "error",
                "timestamp": now_ms(),
            }));
        }
        self.finish(
            &projection.message_id,
            projection.blocks,
            if failure.is_some() { "error" } else { "sent" },
            failure.as_deref(),
            projection.usage,
            projection.rounds,
            projection.calls,
            extra,
            None,
        );
    }
}

pub(super) struct Subscriber {
    pub registry: Arc<Registry>,
    pub ports: Arc<DimPorts>,
    pub dispatcher: Key<runtime::Dispatcher>,
    pub lifecycle: Key<runtime::BranchLifecycle>,
    pub permission: Key<Permission>,
    pub approval: Key<Approval>,
    pub methods: Key<SessionMethods>,
}

impl DynPlugin for Subscriber {
    fn name(&self) -> &str {
        "DeepChatProjection"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.dispatcher.erase(),
            self.lifecycle.erase(),
            self.permission.erase(),
            self.approval.erase(),
            self.methods.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let id = ctx.require_at(&self.lifecycle)?.identity().session_id;
            let registry = self.registry.clone();
            let session = id.clone();
            let permission = ctx.require_at(&self.permission)?;
            let perm_for_advice = permission.clone();
            permission.advise(ctx, "DeepChat".into(), move |request| {
                let registry = registry.clone();
                let session = session.clone();
                let perm = perm_for_advice.clone();
                Box::pin(async move {
                    let binding = match registry.current(&session) {
                        Ok(binding) => binding,
                        Err(reason) => return Ok(AdviceReply::Deny { reason }),
                    };
                    let live_preset = perm.state().policy.preset;
                    Ok(binding.advice(request, live_preset).await)
                })
            })?;
            let registry = self.registry.clone();
            let approval = ctx.require_at(&self.approval)?;
            let methods = ctx.require_at(&self.methods)?;
            ctx.require_at(&self.dispatcher)?.listen(
                ctx,
                self.name().into(),
                vec!["*".into()],
                Arc::new(move |event| {
                    let result = registry.current(&id).map_or(Ok(()), |p| {
                        p.project(&event, &approval, &methods).map_err(|error| {
                            p.fail(error.clone());
                            rutis::Error::msg(error)
                        })
                    });
                    Box::pin(async move { result })
                }),
            )?;
            let _ = &self.ports;
            Ok(Effect::Done)
        })
    }
}

// Code Mode sends its child calls straight to Dim, without the desktop
// adapter that accepts shorthand options from a model. A rejected tool
// call has no waiter and must not create an actionable question.
fn pending_questions(arguments: &str) -> Option<Vec<Value>> {
    use capabilities::agent_loop::external_agent::QuestionItem;
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Input {
        questions: Vec<QuestionItem>,
    }
    let input: Input = serde_json::from_str(arguments).ok()?;
    if !(1..=4).contains(&input.questions.len()) {
        return None;
    }
    let mut ids = std::collections::HashSet::new();
    input
        .questions
        .into_iter()
        .enumerate()
        .map(|(index, mut q)| {
            let id = q.id.get_or_insert_with(|| (index + 1).to_string());
            let mut labels = std::collections::HashSet::new();
            if id.is_empty()
                || !ids.insert(id.clone())
                || q.question.trim().is_empty()
                || q.header.as_ref().is_some_and(|h| h.chars().count() > 40)
                || !(2..=6).contains(&q.options.len())
                || q.options
                    .iter()
                    .any(|o| o.label.trim().is_empty() || !labels.insert(&o.label))
            {
                return None;
            }
            Some(json!(q))
        })
        .collect()
}

fn rememberable(name: &str) -> bool {
    !matches!(
        name,
        "schedule" | "wait" | "wakeup" | "image_generate" | "video_generate"
    )
}

impl SessionBinding {
    fn project(
        self: &Arc<Self>,
        event: &types::AgentEvent,
        approval: &Arc<Approval>,
        methods: &Arc<SessionMethods>,
    ) -> Result<(), String> {
        if let EventKind::ContextCompaction(data) = &event.kind {
            return self.project_compaction(&data.outcome);
        }
        let Some(live) = &self.live else {
            return Ok(());
        };
        let mut state = live.state.lock().unwrap();
        if let Some(notifications) = &live.notifications {
            hooks::observe(notifications, &state, event);
        }
        let mut persist = false;
        let mut changed = true;
        match &event.kind {
            EventKind::ContextCompaction(_) => return Ok(()),
            EventKind::InputMessage(input) => {
                let mode = input.effective_mode();
                let pending = if let Some(saved) = history::SavedContext::from_input(input)
                    && !(saved.event.is_some() && saved.event == self.report_for(&state.message_id))
                {
                    PendingInput::Context(saved, mode)
                } else if mode == InputMode::Append {
                    return Ok(());
                } else if input.user.is_some()
                    && (mode == InputMode::Steer || live.task_input.is_none())
                    && let Some(id) = input.submission_id.clone()
                {
                    PendingInput::Operator(id)
                } else {
                    PendingInput::Task
                };
                state.inputs.insert(event.id.clone(), pending);
                return Ok(());
            }
            EventKind::InputConsumed(data) => match state.inputs.remove(&data.input_id) {
                Some(PendingInput::Operator(id)) => {
                    let Some(steer) = state.steers.remove(&id) else {
                        return Ok(());
                    };
                    self.consume_steer(&mut state, steer)?;
                }
                Some(PendingInput::Context(saved, mode)) => {
                    // Dim can consume an update between model steps in one
                    // assistant bubble. Keep the boundary without splitting it.
                    self.ports.sessions.database(|db| {
                        if mode == InputMode::Append
                            && state.step == 0
                            && state.blocks.is_empty()
                            && self.input_order > 1
                        {
                            saved.save_tail(db, &self.sid, self.input_order - 1)
                        } else {
                            saved.save(db, &state.message_id, Some(state.blocks.len()))
                        }
                    })?;
                    if mode != InputMode::Append {
                        state.operator_text = None;
                    }
                    return Ok(());
                }
                Some(PendingInput::Task) => {
                    state.operator_text = None;
                    return Ok(());
                }
                None => return Ok(()),
            },
            EventKind::ModelCall(_) => {
                state.rounds += 1;
                state.call_index = 0;
                return Ok(());
            }
            EventKind::Text(d) | EventKind::Thinking(d) => {
                state.delta(&d.delta, matches!(event.kind, EventKind::Thinking(_)));
                changed = state
                    .last_snapshot
                    .is_none_or(|t| t.elapsed().as_millis() >= 32);
            }
            EventKind::ModelOutputEnd(data) => {
                // One logical request can have several native transport attempts.
                // Keep only counts, never the prompt, raw endpoint or headers.
                let attempts = std::mem::take(&mut state.attempts);
                let count = attempts.len();
                let completed = matches!(data.outcome, types::ModelOutputOutcome::Completed { .. });
                for (index, (messages, tools)) in attempts.into_iter().enumerate() {
                    state.request_seq += 1;
                    self.ports.sessions.record_message_trace(
                        &state.message_id,
                        &self.sid,
                        &self.provider_id,
                        &self.model_id,
                        state.request_seq,
                        state.step,
                        index + 1,
                        &json!({
                            "model": self.model_id,
                            "messageCount": messages,
                            "toolCount": tools,
                            "step": state.step,
                            "failed": !completed || index + 1 < count,
                        })
                        .to_string(),
                    );
                }
                state.close_delta();
                persist = true;
            }
            EventKind::ModelUsage(data) => {
                state.add_usage(&data.usage);
                return Ok(());
            }
            EventKind::ToolCall(data) => {
                for call in &data.calls {
                    let tc = tools::payload(call);
                    let block_id = format!(
                        "{}-tc-{}-{}",
                        state.message_id,
                        state.step.saturating_sub(1),
                        state.call_index
                    );
                    state.call_index += 1;
                    state.calls += 1;
                    self.ports.projection_sink.record_tape(
                        &self.sid,
                        "tool_call",
                        &live.turn.request_id,
                        &state.message_id,
                        &call.id,
                        &call.name,
                        "dispatched",
                        None,
                        None,
                        Some(&summarize_tool_dispatch_metadata(&call.name, &tc.arguments)),
                    )?;
                    let mut payload = json!({"id":tc.id,"name":tc.name,"params":tc.arguments});
                    if let Some(parent) = &event.parent_call_id {
                        payload["parentCallId"] = json!(parent)
                    }
                    state.blocks.push(json!({
                        "id": block_id,
                        "type": "tool_call",
                        "timestamp": event.create_at,
                        "status": "loading",
                        "tool_call": payload,
                    }));
                    state.pending.insert(
                        call.id.clone(),
                        PendingCall {
                            block_id,
                            call: call.clone(),
                            parent: event.parent_call_id.clone(),
                            display: Value::Null,
                        },
                    );
                    if call.name == "ask_user"
                        && (!self.code_mode || event.parent_call_id.is_some())
                        && state.allowed.contains("ask_user")
                    {
                        self.question(
                            live,
                            &mut state,
                            tc,
                            event.create_at as i64,
                            &data.request_id,
                            methods,
                        );
                    }
                }
                persist = true;
            }
            EventKind::Extension(ext) if ext.key() == "deepchat/tool-display" => {
                if let Some(id) = ext.data()["callId"].as_str()
                    && let Some(call) = state.pending.get_mut(id)
                {
                    call.display = ext.data().clone();
                }
                return Ok(());
            }
            EventKind::ApprovalRequest(request) => {
                let types::ApprovalSource::Tool { call_id, .. } = &request.source else {
                    return Err("Unsupported Dim approval source".into());
                };
                let tc = ToolCallPayload {
                    id: call_id.clone(),
                    name: request.call.name.clone(),
                    arguments: json!(request.call.input).to_string(),
                };
                let id = request.approval_id.clone();
                let (description, meta) = build_permission_confirmation_context(
                    &tc.name,
                    &tc.arguments,
                    self.project_dir.as_deref(),
                );
                let block = json!({
                    "id": format!("{}-perm-{call_id}", state.message_id),
                    "type": "action",
                    "action_type": "tool_call_permission",
                    "status": "pending",
                    "timestamp": event.create_at,
                    "content": description,
                    "tool_call": {"id": tc.id, "name": tc.name, "params": tc.arguments},
                    "extra": {
                        "toolCallId": call_id,
                        "runId": live.turn.request_id,
                        "interactionStatus": "pending",
                        "needsUserAction": true,
                        "permissionRequestId": id,
                        "permissionRequest": meta.to_string(),
                        "toolName": tc.name,
                        "toolSource": "agent",
                        "permissionType": if matches!(tc.name.as_str(), "exec" | "execute") { "command" } else { "write" },
                        "rememberable": rememberable(&tc.name),
                    },
                });
                state.blocks.push(block);
                let (tx, rx) = oneshot::channel();
                self.interaction(
                    live,
                    &id,
                    &tc,
                    &state.message_id,
                    InteractionTarget::permission(tx),
                );
                let approval = approval.clone();
                let cancel = live.turn.cancel.clone();
                let p = self.clone();
                live.tasks.spawn(async move {
                    let decision = tokio::select! {
                        _ = cancel.cancelled() => return,
                        response = rx => match response {
                            Ok(d) => Some(d),
                            Err(_) => return,
                        },
                        // Match the desktop's five-minute permission window.
                        _ = tokio::time::sleep(std::time::Duration::from_secs(300)) => None,
                    };
                    let allow = decision
                        .as_ref()
                        .is_some_and(|d| d.approved && !d.cancelled);
                    let reply = if allow {
                        types::ApprovalDecision::Allow
                    } else {
                        types::ApprovalDecision::Deny
                    };
                    match approval.decide(DecideRequest::new(id, reply)).await {
                        Ok(()) => {}
                        Err(DecideError::Cancelled | DecideError::Unknown) => return,
                        Err(error) => {
                            p.fail(format!("Dim could not apply the approval: {error}"));
                            return;
                        }
                    }
                    if allow
                        && decision.is_some_and(|d| d.remember_for_session)
                        && rememberable(&tc.name)
                    {
                        let key = p.approval_key(&tc.name, &tc.arguments);
                        p.ports.permission_host.remember_approval(&p.sid, key);
                    }
                });
                persist = true;
            }
            EventKind::ApprovalRespond(d) => {
                state.resolve_permission(
                    &d.approval_id,
                    d.decision == types::ApprovalDecision::Allow,
                );
                live.pending_interactions
                    .lock()
                    .unwrap()
                    .remove(&d.approval_id);
                persist = true;
            }
            EventKind::ApprovalCancelled(d) => {
                state.resolve_permission(&d.approval_id, false);
                live.pending_interactions
                    .lock()
                    .unwrap()
                    .remove(&d.approval_id);
                persist = true;
            }
            EventKind::ToolResult(data) => {
                for result in &data.results {
                    self.finish_tool(live, &mut state, &result.call_id, &result.result)?;
                }
                persist = true;
            }
            EventKind::TurnEnd(end) => {
                state.close_delta();
                let ids: Vec<_> = state.pending.keys().cloned().collect();
                for id in ids {
                    self.finish_tool(
                        live,
                        &mut state,
                        &id,
                        &types::ToolResult::error("Tool execution cancelled"),
                    )?;
                }
                state.outcome = Some(end.outcome.clone());
                persist = true;
            }
            _ => return Ok(()),
        }
        if persist {
            if let Some(TaskInput::Delegation { id, seq }) = &live.task_input {
                let status = state
                    .blocks
                    .iter()
                    .filter(|b| b["status"] == "pending")
                    .find_map(|b| match b["action_type"].as_str() {
                        Some("tool_call_permission") => Some("waiting_permission"),
                        Some("question_request") => Some("waiting_question"),
                        _ => None,
                    })
                    .unwrap_or("running");
                self.ports.projection_sink.update_delegation_progress(
                    id,
                    *seq,
                    &live.turn.request_id,
                    status,
                )?;
            }
            self.ports
                .projection_sink
                .persist_blocks(&state.message_id, &state.blocks)?;
        }
        if changed {
            state.last_snapshot = Some(std::time::Instant::now());
            let message = state.message_id.clone();
            let blocks = state.blocks.clone();
            drop(state);
            self.snapshot(&message, blocks);
        }
        Ok(())
    }

    // Dim claims top-level questions before publishing the batch. Code Mode
    // publishes nested calls first and signals attention when the waiter exists.
    fn question(
        self: &Arc<Self>,
        live: &Arc<LiveTurn>,
        state: &mut Projection,
        tc: ToolCallPayload,
        timestamp: i64,
        request: &str,
        methods: &Arc<SessionMethods>,
    ) {
        let Some(questions) = pending_questions(&tc.arguments) else {
            return;
        };
        let mut block = tools::question_action(
            &state.message_id,
            &live.turn.request_id,
            &tc,
            timestamp,
            &questions,
            None,
        );
        block["status"] = json!("pending");
        block["extra"]["interactionStatus"] = json!("pending");
        block["extra"]["needsUserAction"] = json!(true);
        block["extra"]["questionResolution"] = json!("asked");
        state.blocks.push(block);
        let key = format!("q-{}-{}", live.turn.request_id, tc.id);
        let question = Question {
            batch: questions,
            methods: methods.clone(),
            attention: self.code_mode.then(|| live.attention.subscribe()),
            // Remote deliveries must end with this question, even on a desktop answer.
            cancel: live.turn.cancel.child_token().drop_guard(),
            params: json!({
                "sessionId": sha256_hex(&self.sid),
                "branchId": types::ROOT_BRANCH_ID,
                "requestId": request,
                "callId": tc.id,
            }),
        };
        self.interaction(
            live,
            &key,
            &tc,
            &state.message_id,
            InteractionTarget::Question(Arc::new(question)),
        );
    }

    fn interaction(
        &self,
        live: &Arc<LiveTurn>,
        key: &str,
        tc: &ToolCallPayload,
        message: &str,
        target: InteractionTarget,
    ) {
        live.pending_interactions.lock().unwrap().insert(
            key.into(),
            PendingInteractionEntry {
                session_id: self.sid.clone(),
                tool_call_id: tc.id.clone(),
                message_id: message.into(),
                target,
                acp: false,
                permission_request_id: key.into(),
            },
        );
    }

    fn finish_tool(
        &self,
        live: &Arc<LiveTurn>,
        state: &mut Projection,
        id: &str,
        result: &types::ToolResult,
    ) -> Result<(), String> {
        let Some(PendingCall {
            call,
            block_id,
            parent,
            display,
        }) = state.pending.remove(id)
        else {
            return Ok(());
        };
        let name = &call.name;
        let unavailable = (self.code_mode && parent.is_none() && name != RUN_JS_TOOL)
            || (!state.allowed.contains(name)
                && !state
                    .allowed
                    .contains(&crate::tools::canonicalize_tool_name(name)));
        let response = if unavailable {
            self.unavailable(name)
        } else {
            model::tool_text(&result.content)
        };
        let declined = result
            .structured_content
            .as_ref()
            .and_then(|s| s.get("declined"))
            .is_some_and(|v| v == true);
        let status = if live.turn.cancel.is_cancelled() || declined {
            "cancelled"
        } else if unavailable {
            "error"
        } else if result.is_error == Some(true)
            && state.blocks.iter().any(|b| {
                b["action_type"] == "tool_call_permission"
                    && b["extra"]["toolCallId"] == id
                    && b["status"] == "rejected"
            })
        {
            "denied"
        } else if result.is_error == Some(true) {
            "error"
        } else {
            "success"
        };
        self.ports.projection_sink.record_tape(
            &self.sid,
            "tool_result",
            &live.turn.request_id,
            &state.message_id,
            id,
            name,
            status,
            display["elapsed"].as_i64(),
            display["error"]
                .as_str()
                .or_else(|| (status == "error").then_some("Dim tool failed")),
            display["summary"]
                .as_str()
                .or_else(|| (status == "success").then_some("Dim tool completed")),
        )?;
        let Some(index) = state.blocks.iter().position(|b| b["id"] == block_id) else {
            return Err("Missing projected Dim tool".into());
        };
        let block = &mut state.blocks[index];
        block["status"] = json!(if status == "cancelled" {
            "denied"
        } else {
            status
        });
        block["tool_call"]["response"] = json!(response);
        let presentation = &display["presentation"];
        if name == "html_render"
            && let Some(panel) = presentation.get("htmlRender")
        {
            block["tool_call"]["htmlRender"] = panel.clone();
            block["extra"] = json!({"htmlRender":panel,"sections":[]});
            if let Some(panel_id) = panel["panelId"].as_str() {
                self.ports.projection_sink.bind_html_panel(
                    &self.sid,
                    panel_id,
                    &state.message_id,
                    &block_id,
                );
            }
        }
        if name == "html_render_section"
            && let Some(panel) = presentation["panelId"].as_str()
        {
            for previous in &mut state.blocks {
                if previous["tool_call"]["htmlRender"]["panelId"] == panel {
                    previous["extra"]["sections"] = presentation["sections"].clone();
                }
            }
        }
        if matches!(name.as_str(), "image_generate" | "video_generate")
            && let Some(artifacts) = presentation["artifacts"].as_array()
        {
            for (offset, item) in artifacts
                .iter()
                .filter(|a| a["path"].is_string())
                .enumerate()
            {
                let uri = format!("file://{}", item["path"].as_str().unwrap());
                let mime = item["mimeType"]
                    .as_str()
                    .unwrap_or(if name == "video_generate" {
                        "video/mp4"
                    } else {
                        "image/png"
                    });
                state.blocks.insert(
                    index + offset + 1,
                    json!({
                        "id": format!("{block_id}-img-{offset}"),
                        "type": if name == "video_generate" { "video" } else { "image" },
                        "status": "success",
                        "timestamp": now_ms(),
                        "mediaUri": uri,
                        "image_data": {"data": uri, "mimeType": mime},
                    }),
                );
            }
        }
        if name == "ask_user" {
            live.pending_interactions
                .lock()
                .unwrap()
                .remove(&format!("q-{}-{id}", live.turn.request_id));
            live.attention.send_replace(());
            if let Some(action) = state
                .blocks
                .iter_mut()
                .find(|b| b["action_type"] == "question_request" && b["extra"]["toolCallId"] == id)
            {
                let questions = action["extra"]["questions"].as_array().unwrap();
                let answer = if status == "success" {
                    Question::answer_text(result)
                } else {
                    None
                };
                *action = tools::question_action(
                    &state.message_id,
                    &live.turn.request_id,
                    &tools::payload(&call),
                    now_ms(),
                    questions,
                    answer,
                );
            }
        }
        Ok(())
    }

    pub(super) fn reject_steer(&self, entry: &SteeredInputEntry) -> Result<(), String> {
        let messages = self.ports.sessions.settle_steer(
            &self.sid,
            &entry.message_id,
            entry.pending_input_id.as_deref(),
            None,
        )?;
        (self.ports.events)(
            "sessions.messages.changed".into(),
            json!({"sessionId":self.sid,"messages":messages,"version":now_ms()}),
        );
        Ok(())
    }

    fn report_for(&self, message: &str) -> Option<i64> {
        let live = self.live.as_ref()?;
        match &live.task_input {
            Some(TaskInput::Report { event, .. }) if message == live.turn.first_assistant => {
                Some(*event)
            }
            _ => None,
        }
    }

    fn consume_steer(
        &self,
        state: &mut Projection,
        entry: SteeredInputEntry,
    ) -> Result<(), String> {
        let Some(live) = &self.live else {
            return Ok(());
        };
        state.close_delta();
        let header = json!({
            "provider": self.provider_id,
            "model": self.model_id,
            "providerId": self.provider_id,
            "modelId": self.model_id,
            "requestId": live.turn.request_id,
            "dimRunId": live.turn.request_id,
        });
        let mut meta = header.clone();
        if let Some(event) = self.report_for(&state.message_id) {
            meta["delegationEvent"] = json!(event);
        }
        write_usage(&mut meta, &state.usage, state.rounds, state.calls);
        let updated = self.ports.sessions.settle_steer(
            &self.sid,
            &entry.message_id,
            entry.pending_input_id.as_deref(),
            Some(crate::sessions::SteerSplit {
                previous: &state.message_id,
                blocks: &state.blocks,
                meta: &meta,
                header: &header,
            }),
        )?;
        state.message_id = updated
            .last()
            .and_then(|row| row["id"].as_str())
            .ok_or("Missing Dim steer message")?
            .into();
        state.blocks.clear();
        state.usage = TokenUsage::default();
        state.rounds = 0;
        state.request_seq = 0;
        state.calls = 0;
        let (text, _, items, _, mut skills) =
            parse_send_message_content(&entry.content, self.project_dir.as_deref());
        state.operator_text = Some(text);
        skills.extend(
            items
                .iter()
                .filter(|item| item["type"] == "skill")
                .filter_map(|item| {
                    item.get("skillName")
                        .or_else(|| item.get("name"))
                        .and_then(Value::as_str)
                        .map(String::from)
                }),
        );
        if !skills.is_empty() {
            self.ports
                .sessions
                .activate_skills(&self.sid, self.project_dir.as_deref(), &skills)?;
            state.skills.activate(&skills);
        }
        (self.ports.events)(
            "sessions.messages.changed".into(),
            json!({"sessionId":self.sid,"messages":updated,"version":now_ms()}),
        );
        Ok(())
    }
}

pub(crate) struct Question {
    pub(in crate::chat) batch: Vec<Value>,
    methods: Arc<SessionMethods>,
    attention: Option<tokio::sync::watch::Receiver<()>>,
    pub(in crate::chat) cancel: tokio_util::sync::DropGuard,
    params: Value,
}

impl Question {
    fn answer_text(result: &types::ToolResult) -> Option<String> {
        let answers = result
            .structured_content
            .as_ref()?
            .get("answers")?
            .as_array()?;
        let lines = answers.iter().map(|answer| {
            answer["selected"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .chain(answer["custom"].as_str())
                .collect::<Vec<_>>()
                .join(", ")
        });
        Some(lines.collect::<Vec<_>>().join("\n"))
    }

    pub(in crate::chat) async fn respond(
        self: &Arc<Self>,
        pending: &Mutex<HashMap<String, PendingInteractionEntry>>,
        key: &str,
        decision: ToolInteractionDecision,
    ) -> Result<bool, String> {
        let mut params = self.params.clone();
        if decision.approved {
            params["answers"] = decision.answers.unwrap_or_else(|| {
                let text = decision.response_text.unwrap_or_default();
                let first = &self.batch[0];
                let selected = first["options"]
                    .as_array()
                    .is_some_and(|opts| opts.iter().any(|o| o["label"] == text));
                if selected {
                    json!([{"questionId":first["id"],"selected":[text]}])
                } else {
                    json!([{"questionId":first["id"],"selected":[],"custom":text}])
                }
            });
        } else {
            params["declined"] = json!(true);
        }
        let current = |entries: &HashMap<String, PendingInteractionEntry>| {
            entries
                .get(key)
                .and_then(PendingInteractionEntry::question)
                .is_some_and(|q| Arc::ptr_eq(q, self))
        };
        let mut attention = self.attention.clone();
        loop {
            // Observe changes even if Dim registers during the method call.
            if let Some(rx) = &mut attention {
                rx.mark_unchanged();
            }
            if self.cancel.token().is_cancelled() || !current(&pending.lock().unwrap()) {
                return Ok(false);
            }
            match session_method(
                &self.methods,
                "session.question.respond",
                params.clone(),
                self.cancel.token().clone(),
            )
            .await
            {
                Ok(_) => break,
                Err(e)
                    if e.data
                        .as_ref()
                        .is_some_and(|d| d.app_error == "question_not_pending") =>
                {
                    let Some(rx) = &mut attention else {
                        return Ok(false);
                    };
                    tokio::select! {
                        _ = self.cancel.token().cancelled() => return Ok(false),
                        changed = rx.changed() => if changed.is_err() { return Ok(false) },
                    }
                }
                // Invalid answers leave the Dim waiter and desktop action intact.
                Err(e) => return Err(e.message),
            }
        }
        let mut pending = pending.lock().unwrap();
        if current(&pending) {
            pending.remove(key);
        }
        Ok(true)
    }
}

impl Projection {
    fn resolve_permission(&mut self, id: &str, allow: bool) {
        if let Some(block) = self
            .blocks
            .iter_mut()
            .find(|b| b["extra"]["permissionRequestId"] == id)
        {
            block["status"] = json!(if allow { "success" } else { "rejected" });
            block["extra"]["interactionStatus"] =
                json!(if allow { "approved" } else { "rejected" });
            block["extra"]["needsUserAction"] = json!(false);
        }
    }
    pub(super) fn add_usage(&mut self, u: &types::Usage) {
        self.usage.prompt_tokens += u.prompt_tokens as u64;
        self.usage.completion_tokens += u.completion_tokens as u64;
        *self.usage.cached_tokens.get_or_insert(0) +=
            u.cache_read_tokens.unwrap_or_default() as u64;
        *self.usage.cache_write_tokens.get_or_insert(0) +=
            u.cache_write_tokens.unwrap_or_default() as u64;
    }

    pub(super) fn close_delta(&mut self) {
        if let Some(block) = self.blocks.last_mut()
            && block["status"] == "loading"
            && matches!(
                block["type"].as_str(),
                Some("content" | "reasoning_content")
            )
        {
            block["status"] = json!("success");
        }
    }

    pub(super) fn delta(&mut self, text: &str, reasoning: bool) {
        if text.is_empty() {
            return;
        }
        let now = now_ms();
        let kind = if reasoning {
            "reasoning_content"
        } else {
            "content"
        };
        if let Some(block) = self.blocks.last_mut()
            && block["type"] == kind
            && block["status"] == "loading"
            && matches!(
                block["type"].as_str(),
                Some("content" | "reasoning_content")
            )
        {
            if let Value::String(s) = &mut block["content"] {
                s.push_str(text);
            }
            if reasoning {
                block["reasoning_time"]["end"] = json!(now);
            }
            return;
        }
        self.close_delta();
        let id = format!(
            "{}-{kind}-{}-{}",
            self.message_id,
            self.step,
            self.blocks.len()
        );
        let mut block =
            json!({"id":id,"type":kind,"status":"loading","content":text,"timestamp":now});
        if reasoning {
            block["reasoning_time"] = json!({"start":now,"end":now});
        }
        self.blocks.push(block);
    }
}
