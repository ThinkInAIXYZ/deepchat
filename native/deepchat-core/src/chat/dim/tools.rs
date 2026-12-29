use super::*;
use capabilities::permission::{AdviceReply, AdviceRequest};
use types::{ToolCall, ToolResult};

impl ToolDriver for Bridge {
    fn definitions(&self) -> Vec<types::ToolDefinition> {
        self.current().map(|p| p.definitions()).unwrap_or_default()
    }
    fn concurrency(&self, call: &ToolCall) -> ToolConcurrency {
        if is_read_only_tool_call(&call.name, &json!(call.input).to_string()) {
            ToolConcurrency::Concurrent
        } else {
            ToolConcurrency::Exclusive
        }
    }
    fn execute(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(async move {
            let p = self.current()?;
            let name = crate::tools::canonicalize_tool_name(&call.name);
            let Some(exec) = &p.tool_executor else {
                return Ok(ToolResult::error(format!(
                    "Tool '{name}' has no desktop handler"
                )));
            };
            let start = std::time::Instant::now();
            let access = p.code_mode.then(|| self.concurrency(&call));
            let result = tokio::select! {
                biased;
                _ = p.turn.cancel.cancelled() => return Err(HostError::Cancelled("Stopped".into())),
                _ = cancel.cancelled() => return Err(HostError::Cancelled("Stopped".into())),
                result = async {
                    // Dim schedules top-level batches by ToolConcurrency. A
                    // run_js child arrives independently, so protect exclusive
                    // desktop effects without blocking concurrent readers.
                    let _read;
                    let _write;
                    match access {
                        Some(ToolConcurrency::Concurrent) => _read = self.child_access.read().await,
                        Some(ToolConcurrency::Exclusive) => _write = self.child_access.write().await,
                        None => {}
                    }
                    if !p.allowed(&call.name) || p.policy(&name).as_deref() == Some("deny") {
                        return Ok(Err(p.unavailable(&call.name)));
                    }
                    p.record("tool-dispatch", json!({
                        "callId": call.id,
                        "name": name,
                        "requestId": context.request_id,
                    }))?;
                    let input = Value::Object(call.input);
                    if name == "skill_manage" {
                        let message = p.state.lock().unwrap().message_id.clone();
                        return Ok(p.skills.manage_draft(&p.sid, &message, &input));
                    }
                    let output = exec(p.sid.clone(), call.id.clone(), name.clone(), input).await;
                    Ok::<_, HostError>(output)
                } => result?,
            };
            let outcome = classify_tool_exec_result(&name, result);
            let (mut text, images) = if outcome.is_error {
                (outcome.output, vec![])
            } else {
                extract_tool_result_images(&name, &outcome.output)
            };
            let mut display = json!({
                "callId": call.id,
                "status": outcome.status,
                "elapsed": start.elapsed().as_millis() as u64,
                "summary": outcome.tape_summary,
                "error": outcome.tape_error_summary,
            });
            if !outcome.is_error
                && matches!(
                    name.as_str(),
                    "html_render" | "html_render_section" | "image_generate"
                )
                && let Ok(panel) = serde_json::from_str::<Value>(&text)
            {
                if name != "image_generate"
                    && let Some(summary) = panel["summary"].as_str()
                {
                    text = summary.to_owned()
                }
                display["presentation"] = panel;
            }
            // Product-only display data is not part of the tool result sent
            // to the model or returned to a JavaScript program.
            p.record("tool-display", display)?;
            // A tool can synchronously submit a steer. Do not publish its
            // result ahead of the input while Dim is running submit hooks.
            let (done, applied) = oneshot::channel();
            if !p
                .turn
                .line_inputs
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|mailbox| mailbox.send(LineCommand::Flush(done)).is_ok())
            {
                return Err(HostError::Cancelled("Dim session stopped".into()));
            }
            tokio::select! {
                _ = cancel.cancelled() => return Err(HostError::Cancelled("Stopped".into())),
                _ = p.turn.cancel.cancelled() => return Err(HostError::Cancelled("Stopped".into())),
                _ = applied => {}
            }
            if outcome.is_error {
                return Ok(ToolResult::error(text));
            }
            if images.is_empty() {
                return Ok(ToolResult::text(text));
            }
            if !p.caps.vision {
                return Ok(ToolResult::text(format!(
                    "{text}\nNote: The current model cannot view images. Do not guess visual coordinates without a vision-capable model."
                )));
            }
            let mut parts = vec![types::ToolContentBlock::Text { text }];
            parts.extend(images.into_iter().map(|(media_type, data)| {
                types::ToolContentBlock::Image {
                    source: types::ImageSource {
                        source_type: types::ImageSourceType::Base64,
                        media_type,
                        data: Some(data),
                        url: None,
                        file_id: None,
                    },
                }
            }));
            Ok(ToolResult {
                content: types::ToolContent::Blocks(parts),
                ..ToolResult::text("")
            })
        })
    }
}

impl Product {
    pub(super) fn approval_key(&self, name: &str, args: &str) -> String {
        json!([
            self.project_dir,
            self.agent_id,
            self.permission_mode,
            tool_approval_remember_key(name, args)
        ])
        .to_string()
    }

    pub(super) fn advice(&self, request: AdviceRequest) -> AdviceReply {
        let call = request.call;
        let name = crate::tools::canonicalize_tool_name(&call.name);
        if name == RUN_JS_TOOL && self.code_mode && self.code_enabled() {
            return AdviceReply::None;
        }
        if !self.allowed(&name) {
            return AdviceReply::Deny {
                reason: self.unavailable(&name),
            };
        }
        let policy = self.policy(&name);
        if policy.as_deref() == Some("deny") {
            return AdviceReply::Deny {
                reason: "Tool call denied by plugin policy".into(),
            };
        }
        let args = json!(call.input).to_string();
        let key = self.approval_key(&name, &args);
        let remembered = self
            .remembered_tools
            .lock()
            .unwrap()
            .get(&self.sid)
            .is_some_and(|keys| keys.contains(&key));
        if name != "ask_user"
            && !remembered
            && (policy.as_deref() == Some("ask")
                || (self.permission_mode == "default"
                    && policy.is_none()
                    && !is_read_only_tool_call(&name, &args)))
        {
            return AdviceReply::Ask {
                reason: "Desktop tool requires confirmation".into(),
            };
        }
        AdviceReply::None
    }

    fn policy(&self, name: &str) -> Option<String> {
        self.tool_policy_checker
            .as_ref()
            .and_then(|check| check(name))
    }

    pub(super) fn definitions(&self) -> Vec<types::ToolDefinition> {
        self.live_tools()
            .into_iter()
            .filter(|tool| !DIM_SESSION_TOOLS.contains(&tool.name.as_str()))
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
}

pub(super) fn payload(call: &ToolCall) -> ToolCallPayload {
    ToolCallPayload {
        id: call.id.clone(),
        name: call.name.clone(),
        arguments: json!(call.input).to_string(),
    }
}

impl Product {
    fn disabled_tools(&self) -> Option<HashSet<String>> {
        let mut disabled = HashSet::new();
        for id in [Some(&self.sid), self.parent.as_ref()]
            .into_iter()
            .flatten()
        {
            let session = self.sessions.get_session(id).ok()??;
            if session["permissionMode"] == "default" && self.permission_mode != "default" {
                // A less permissive policy needs a new approval binding.
                return None;
            }
            disabled.extend(
                session["disabledAgentTools"]
                    .as_array()?
                    .iter()
                    .filter_map(Value::as_str)
                    .map(String::from),
            );
        }
        Some(disabled)
    }

    pub(super) fn code_enabled(&self) -> bool {
        let Some(disabled) = self.disabled_tools() else {
            return false;
        };
        self.sessions.resolve_effective_tool_mode(&self.sid).0 == "code"
            && !crate::tools::is_tool_disabled(RUN_JS_TOOL, &disabled)
            && !crate::tools::is_tool_disabled("codemode", &disabled)
    }

    pub(super) fn live_tools(&self) -> Vec<ToolDefinition> {
        let (mode, _) = self.sessions.resolve_effective_tool_mode(&self.sid);
        // Changing Code Mode changes Dim's tool binding. Until the next
        // session configuration is installed, deny the previous surface.
        if (mode == "code") != self.code_mode {
            return Vec::new();
        }
        let Some(disabled) = self.disabled_tools() else {
            return Vec::new();
        };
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
            self.provided_tools
                .iter()
                .filter(|tool| self.policy(&tool.name).as_deref() != Some("deny"))
                .cloned()
                .collect()
        };
        let mut names = HashSet::new();
        tools.retain(|t| {
            if t.name == "skill_manage"
                && (self.parent.is_some()
                    || self.task_input.is_some()
                    || !self.skills.drafts_enabled())
            {
                return false;
            }
            t.name != RUN_JS_TOOL
                && (t.name != "read_session" || self.parent.is_none())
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
        json!({
            "ok": false,
            "isError": true,
            "error": format!("Tool '{name}' is disabled or unavailable in '{mode}' mode"),
            "reason": "tool_disabled_or_unavailable",
            "tool": crate::tools::canonicalize_tool_name(name),
            "requestedTool": name,
            "toolMode": mode,
        })
        .to_string()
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
}

pub(super) fn question_action(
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
