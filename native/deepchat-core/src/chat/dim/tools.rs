use super::*;
use types::{ToolCall, ToolResult};

impl ToolDriver for Product {
    fn definitions(&self) -> Vec<types::ToolDefinition> {
        self.live_tools()
            .into_iter()
            .map(|tool| types::ToolDefinition {
                name: tool.name,
                description: tool.description,
                // Preserve provider-specific MCP schema extensions on the wire.
                input_schema: serde_json::from_value(tool.parameters)
                    .unwrap_or_else(|_| serde_json::from_value(json!({"type":"object"})).unwrap()),
                source: types::ToolSource::Extension,
                risk: Some("product_approval".into()),
                metadata: None,
                file_changes: None,
            })
            .collect()
    }

    fn execute(
        &self,
        call: ToolCall,
        _: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(async move {
            if self.turn.cancel.is_cancelled() || cancel.is_cancelled() {
                return Err(HostError::Cancelled("Stopped".into()));
            }
            let (message, mut blocks, step, index) = {
                let state = self.state.lock().unwrap();
                (
                    state.message_id.clone(),
                    state.blocks.clone(),
                    state.step.saturating_sub(1),
                    state
                        .pending
                        .get(&call.id)
                        .ok_or_else(|| HostError::failed("Unknown Dim tool call"))?
                        .index,
                )
            };
            let tc = payload(&call);
            let block = format!("{message}-tc-{step}-{index}");
            let result = self
                .dispatch(&tc, &message, block, &mut blocks, &cancel)
                .await;
            let settled = {
                let mut state = self.state.lock().unwrap();
                state.pending.remove(&tc.id);
                state.blocks = blocks.clone();
                state.pending.is_empty()
            };
            self.snapshot(&message, blocks);
            // Dim applies steer input in its tool stage before scheduling the
            // follow-up. Never cancel a tool to inject a new user message.
            if settled
                && result.is_ok()
                && !self.turn.cancel.is_cancelled()
                && let Some((id, content)) =
                    self.take_steer(false).map_err(|error| self.fail(error))?
            {
                let line = self
                    .line
                    .get()
                    .and_then(std::sync::Weak::upgrade)
                    .ok_or_else(|| HostError::Cancelled("Dim session closed".into()))?;
                submit_input(&line, id, content, InputMode::Steer, None)
                    .await
                    .map_err(|error| self.fail(error))?;
            }
            result
        })
    }
}

pub(super) fn payload(call: &ToolCall) -> ToolCallPayload {
    ToolCallPayload {
        id: call.id.clone(),
        name: call.name.clone(),
        arguments: json!(call.input).to_string(),
    }
}

impl Product {
    pub(super) fn code_enabled(&self) -> bool {
        let disabled = load_session_disabled_tool_set(&self.sessions, &self.sid);
        self.sessions.resolve_effective_tool_mode(&self.sid).0 == "code"
            && !crate::tools::is_tool_disabled(RUN_JS_TOOL, &disabled)
            && !crate::tools::is_tool_disabled("codemode", &disabled)
    }

    pub(super) fn live_tools(&self) -> Vec<ToolDefinition> {
        let (mode, _) = self.sessions.resolve_effective_tool_mode(&self.sid);
        let disabled = load_session_disabled_tool_set(&self.sessions, &self.sid);
        let orchestration = self
            .sessions
            .is_orchestration_allowed(&self.sid, mode)
            .is_ok();
        let image = self
            .sessions
            .resolve_image_generation_target(Some(&self.sid))
            .is_some();
        let mut tools = if self.provided_tools.is_empty() {
            self.tool_lister
                .as_ref()
                .map(|l| l(&self.sid, mode))
                .unwrap_or_default()
        } else {
            self.provided_tools.clone()
        };
        let mut names = HashSet::new();
        tools.retain(|t| {
            t.name != RUN_JS_TOOL
                && names.insert(t.name.clone())
                && !crate::tools::is_tool_disabled(&t.name, &disabled)
                && crate::tools::is_builtin_tool_allowed_for_mode(
                    &t.name,
                    mode,
                    orchestration,
                    image,
                )
        });
        tools
    }

    pub(super) fn unavailable(&self, name: &str) -> String {
        let (mode, _) = self.sessions.resolve_effective_tool_mode(&self.sid);
        json!({"ok":false,"isError":true, "error":format!("Tool '{name}' is disabled or unavailable in '{mode}' mode"),
            "reason":"tool_disabled_or_unavailable","tool":crate::tools::canonicalize_tool_name(name),
            "requestedTool":name, "toolMode":mode}).to_string()
    }

    fn allowed(&self, name: &str) -> bool {
        let canonical = crate::tools::canonicalize_tool_name(name);
        (!self.code_mode || self.code_enabled())
            && self.state.lock().unwrap().allowed.contains(&canonical)
            && self
                .live_tools()
                .iter()
                .any(|t| crate::tools::canonicalize_tool_name(&t.name) == canonical)
    }

    async fn dispatch(
        &self,
        tc: &ToolCallPayload,
        message: &str,
        block_id: String,
        blocks: &mut Vec<Value>,
        dim_cancel: &CancellationToken,
    ) -> Result<ToolResult, HostError> {
        let started = std::time::Instant::now();
        let timestamp = now_ms();
        let name = crate::tools::canonicalize_tool_name(&tc.name);
        let policy = self
            .tool_policy_checker
            .as_ref()
            .and_then(|check| check(&name).or_else(|| check(&tc.name)));
        let mut action = None;
        let direct_in_code = self.code_mode
            && self
                .state
                .lock()
                .unwrap()
                .pending
                .get(&tc.id)
                .is_none_or(|pending| pending.parent.is_none());
        let outcome = if direct_in_code || !self.allowed(&tc.name) {
            rejected("error", self.unavailable(&tc.name))
        } else if policy.as_deref() == Some("deny") {
            rejected("denied", "Tool call denied by plugin policy")
        } else if name == "ask_user" {
            match parse_ask_user_questions(&tc.arguments) {
                Err(error) => rejected("error", format!("Invalid ask_user input: {error}")),
                Ok(questions) => {
                    let decision = request_ask_user_interaction(
                        &self.pending_interactions,
                        &self.sessions,
                        &self.events,
                        &self.turn.request_id,
                        &self.sid,
                        message,
                        &self.provider_id,
                        &self.model_id,
                        &self.revision,
                        blocks,
                        &block_id,
                        tc,
                        &questions,
                        &self.turn.cancel,
                        dim_cancel,
                    )
                    .await
                    .map_err(|error| self.fail(error))?;
                    let (answer, result) = if decision.approved {
                        let (answer, response) = format_ask_user_answer(&questions, &decision);
                        (
                            Some(answer),
                            ToolExecOutcome {
                                status: "success",
                                output: response,
                                is_error: false,
                                tape_error_summary: None,
                                tape_summary: Some("User answered structured question".into()),
                                cancelled: false,
                            },
                        )
                    } else {
                        let mut declined = rejected(
                            "cancelled",
                            if self.turn.cancel.is_cancelled() {
                                "ask_user cancelled because turn stopped"
                            } else {
                                "User cancelled ask_user question"
                            },
                        );
                        declined.output =
                            json!({"status":"cancelled","declined":true,"answers":[]}).to_string();
                        (None, declined)
                    };
                    action = Some(question_action(
                        message,
                        &self.turn.request_id,
                        tc,
                        timestamp,
                        &questions,
                        answer,
                    ));
                    result
                }
            }
        } else {
            match self
                .authorize(tc, &name, policy.as_deref(), message, blocks, dim_cancel)
                .await
            {
                Err(rejection) => rejection,
                Ok(()) => {
                    self.invoke_tool(tc, &name, message, blocks, &block_id, dim_cancel)
                        .await
                }
            }
        };
        self.sessions
            .record_tool_tape_entry(
                &self.sid,
                "tool_result",
                &self.turn.request_id,
                message,
                &tc.id,
                &tc.name,
                outcome.status,
                Some(started.elapsed().as_millis() as i64),
                outcome.tape_error_summary.as_deref(),
                outcome.tape_summary.as_deref(),
            )
            .map_err(|error| self.fail(error))?;
        let result = self.render_tool(tc, message, blocks, block_id, timestamp, outcome);
        if let Some(action) = action {
            blocks.push(action);
        }
        // Settle product effects and question answers before Dim can ask the model again.
        self.sessions
            .update_message_content(message, &json!(blocks).to_string(), "pending", None)
            .map_err(|error| self.fail(error))?;
        Ok(result)
    }

    async fn authorize(
        &self,
        tc: &ToolCallPayload,
        name: &str,
        policy: Option<&str>,
        message: &str,
        blocks: &[Value],
        dim_cancel: &CancellationToken,
    ) -> Result<(), ToolExecOutcome> {
        let remember_key = tool_approval_remember_key(name, &tc.arguments);
        let remembered = self
            .remembered_tools
            .lock()
            .ok()
            .is_some_and(|g| g.get(&self.sid).is_some_and(|s| s.contains(&remember_key)));
        if policy != Some("allow")
            && self.permission_mode == "default"
            && !remembered
            && (policy == Some("ask") || !is_read_only_tool_call(name, &tc.arguments))
        {
            let decision = request_tool_approval(
                &self.pending_interactions,
                &self.sessions,
                &self.events,
                &self.turn.request_id,
                &self.sid,
                message,
                &self.provider_id,
                &self.model_id,
                self.project_dir.as_deref(),
                &self.revision,
                blocks,
                tc,
                &self.turn.cancel,
                dim_cancel,
            )
            .await
            .map_err(|error| {
                self.fail(error);
                rejected("error", "Could not persist tool approval")
            })?;
            if decision.cancelled || self.turn.cancel.is_cancelled() || dim_cancel.is_cancelled() {
                return Err(rejected("cancelled", "Tool call cancelled"));
            }
            if !decision.approved {
                return Err(rejected("denied", "Tool call denied by user"));
            }
            if !self.allowed(&tc.name) {
                return Err(rejected("error", self.unavailable(&tc.name)));
            }
            if decision.remember_for_session
                && let Ok(mut g) = self.remembered_tools.lock()
            {
                g.entry(self.sid.clone()).or_default().insert(remember_key);
            }
        }
        Ok(())
    }

    async fn invoke_tool(
        &self,
        tc: &ToolCallPayload,
        name: &str,
        message: &str,
        blocks: &[Value],
        block_id: &str,
        dim_cancel: &CancellationToken,
    ) -> ToolExecOutcome {
        let timestamp = now_ms();
        let Some(exec) = &self.tool_executor else {
            return rejected(
                "error",
                format!("Tool `{}` is not registered in this runtime", tc.name),
            );
        };
        let mut live = blocks.to_vec();
        live.push(
            json!({"id":block_id,"type":"tool_call","status":"loading","timestamp":timestamp,
            "tool_call":{"id":tc.id,"name":tc.name,"params":tc.arguments}}),
        );
        self.snapshot(message, live);
        let args = serde_json::from_str(&tc.arguments).expect("serialized Dim input");
        tokio::select! {
            biased;
            _ = self.turn.cancel.cancelled() => rejected("cancelled","Tool execution cancelled"),
            _ = dim_cancel.cancelled() => rejected("cancelled","Tool execution cancelled"),
            result = async { exec(self.sid.clone(),tc.id.clone(),name.to_owned(),args).await } => classify_tool_exec_result(&tc.name,result),
        }
    }

    fn render_tool(
        &self,
        tc: &ToolCallPayload,
        message_id: &str,
        completed_blocks: &mut Vec<Value>,
        block_id: String,
        tc_started_ts: i64,
        outcome: ToolExecOutcome,
    ) -> ToolResult {
        let tool_status = outcome.status;
        let tool_output = outcome.output;
        let (display_output, images) = if !outcome.is_error && tool_status == "success" {
            extract_tool_result_images(&tc.name, &tool_output)
        } else {
            (tool_output.clone(), Vec::new())
        };
        let mut llm_tool_content = display_output.clone();

        let mut tc_obj = json!({
            "id": tc.id,
            "name": tc.name,
            "params": tc.arguments,
            "response": display_output,
        });
        if let Some(parent) = self
            .state
            .lock()
            .unwrap()
            .pending
            .get(&tc.id)
            .and_then(|p| p.parent.clone())
        {
            tc_obj["parentCallId"] = json!(parent);
        }
        let mut extra_obj: Option<Value> = None;
        let mut generated_image_blocks: Vec<Value> = Vec::new();

        if tool_status == "success"
            && matches!(
                tc.name.as_str(),
                "html_render" | "html_render_section" | "image_generate"
            )
            && let Ok(output) = serde_json::from_str::<Value>(&tool_output)
        {
            if tc.name == "image_generate" {
                for (index, artifact) in output["artifacts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .enumerate()
                {
                    let Some(path) = artifact["path"].as_str() else {
                        continue;
                    };
                    let mime = artifact["mimeType"].as_str().unwrap_or("image/png");
                    let uri = format!("file://{path}");
                    generated_image_blocks.push(json!({
                        "id": format!("{block_id}-img-{index}"),
                        "type": "image",
                        "status": "success",
                        "timestamp": now_ms(),
                        "mediaUri": uri,
                        "image_data": { "data": uri, "mimeType": mime }
                    }));
                }
            } else {
                if let Some(summary) = output["summary"].as_str() {
                    tc_obj["response"] = json!(summary);
                    llm_tool_content = summary.to_owned();
                }
                if tc.name == "html_render"
                    && let Some(panel) = output.get("htmlRender")
                {
                    tc_obj["htmlRender"] = panel.clone();
                    extra_obj = Some(json!({"htmlRender":panel,"sections":[]}));
                    if let Some(id) = panel["panelId"].as_str() {
                        self.sessions
                            .bind_html_render_panel_block(&self.sid, id, message_id, &block_id);
                    }
                }
                if tc.name == "html_render_section"
                    && let (Some(id), Some(sections)) =
                        (output["panelId"].as_str(), output["sections"].as_array())
                {
                    for previous in completed_blocks.iter_mut() {
                        if previous
                            .pointer("/tool_call/htmlRender/panelId")
                            .and_then(Value::as_str)
                            == Some(id)
                        {
                            previous["extra"]["sections"] = json!(sections);
                        }
                    }
                }
            }
        }

        let mut blk = json!({
            "id": block_id,
            "type": "tool_call",
            "status": if outcome.cancelled { "denied" } else { tool_status },
            "timestamp": tc_started_ts,
            "tool_call": tc_obj,
        });
        if let Some(ex) = extra_obj {
            blk["extra"] = ex;
        }
        completed_blocks.push(blk);
        completed_blocks.extend(generated_image_blocks);
        if outcome.is_error {
            return ToolResult::error(llm_tool_content);
        }
        if images.is_empty() {
            return ToolResult::text(llm_tool_content);
        }
        if !self.caps.vision {
            return ToolResult::text(format!(
                "{llm_tool_content}\nNote: The current model cannot view images. Do not guess visual coordinates without a vision-capable model."
            ));
        }
        // Keep images typed through Dim, including run_js. A serialized
        // provider envelope here would turn screenshot bytes into JS text.
        let mut parts = vec![types::ToolContentBlock::Text {
            text: llm_tool_content,
        }];
        parts.extend(
            images
                .into_iter()
                .map(|(media_type, data)| types::ToolContentBlock::Image {
                    source: types::ImageSource {
                        source_type: types::ImageSourceType::Base64,
                        media_type,
                        data: Some(data),
                        url: None,
                        file_id: None,
                    },
                }),
        );
        ToolResult {
            content: types::ToolContent::Blocks(parts),
            ..ToolResult::text("")
        }
    }
}

fn rejected(status: &'static str, reason: impl Into<String>) -> ToolExecOutcome {
    let output = reason.into();
    ToolExecOutcome {
        status,
        tape_error_summary: Some(output.clone()),
        tape_summary: None,
        output,
        is_error: true,
        cancelled: status == "cancelled",
    }
}

fn question_action(
    message: &str,
    run: &str,
    tc: &ToolCallPayload,
    timestamp: i64,
    questions: &[Value],
    answer: Option<String>,
) -> Value {
    let text = questions
        .iter()
        .filter_map(|q| q["question"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let first = &questions[0];
    let options = first["options"].as_array().cloned().unwrap_or_default();
    let multi = first["multiSelect"].as_bool().unwrap_or(false);
    let custom = first["allowCustom"].as_bool().unwrap_or(true);
    let answered = answer.is_some();
    let mut action = json!({
        "id":format!("{message}-q-{}",tc.id),"type":"action","action_type":"question_request",
        "status":if answered {"success"} else {"rejected"},"timestamp":timestamp,"content":text,
        "tool_call":{"id":tc.id,"name":"ask_user","params":tc.arguments},
        "extra":{
            "toolCallId":tc.id,"runId":run,"interactionStatus":if answered {"answered"}else{"rejected"},
            "needsUserAction":false,"questionResolution":if answered {"replied"}else{"rejected"},
            "dimRequestId":run,"dimQuestions":json!(questions).to_string(),"questions":questions,
            "questionHeader":first["header"],"question":text,"questionText":text,"options":options,
            "questionOptions":options,"multiSelect":multi,"questionMultiple":multi,
            "allowOther":custom,"questionCustom":custom
        }
    });
    if let Some(answer) = answer {
        action["extra"]["answerText"] = json!(answer);
    }
    action
}
