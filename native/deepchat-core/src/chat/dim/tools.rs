//! DeepChat's product & MCP tool provider registered into Dim's `ToolRegistry`
//! via `ToolRegistry::register_source`.
//!
//! Standard workspace/shell tools (`read`, `write`, `edit`, `glob`, `grep`, `exec`,
//! `exec_stop`, `execute`) live on Dim's native `WorkspaceTools` + `ShellTools`.
use super::ports::{
    DimContextHost, DimPermissionHost, DimToolSurface, PermissionCheckContext, PermissionVerdict,
};
use super::*;
use capabilities::{
    permission::{AdviceReply, AdviceRequest, Decision},
    tool_registry::{ToolContribution, ToolHandler, ToolProvider, ToolSourceSet},
};
use types::{ToolCall, ToolResult};

pub(super) struct DeepChatToolProvider {
    bridge: Arc<Bridge>,
    /// Tracks `(last_definitions_hash, monotonic_version)` so `ToolRegistry::refresh`
    /// always adopts changed per-session definitions without ever reusing a version.
    version_state: Mutex<(u64, u64)>,
}

impl DeepChatToolProvider {
    pub(super) fn new(bridge: Arc<Bridge>) -> Self {
        Self {
            bridge,
            version_state: Mutex::new((0, 0)),
        }
    }
}

struct DeepChatToolHandler {
    bridge: Arc<Bridge>,
}

impl ToolProvider for DeepChatToolProvider {
    fn sets(&self) -> Vec<Arc<ToolSourceSet>> {
        use std::hash::{Hash, Hasher};
        let Ok(binding) = self.bridge.current() else {
            return Vec::new();
        };
        let handler: Arc<dyn ToolHandler> = Arc::new(DeepChatToolHandler {
            bridge: self.bridge.clone(),
        });
        let defs = binding.definitions();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.bridge
            .ports
            .tool_surface
            .catalog_version()
            .hash(&mut hasher);
        for d in &defs {
            d.name.hash(&mut hasher);
            d.description.hash(&mut hasher);
            if let Ok(s) = serde_json::to_string(&d.input_schema) {
                s.hash(&mut hasher);
            }
        }
        let digest = hasher.finish();
        let version = {
            let mut state = self.version_state.lock().unwrap();
            if state.1 == 0 || state.0 != digest {
                state.0 = digest;
                state.1 += 1;
            }
            state.1.to_string()
        };
        let tools = defs
            .into_iter()
            .map(|definition| {
                Arc::new(ToolContribution {
                    definition,
                    handler: handler.clone(),
                })
            })
            .collect();
        vec![Arc::new(ToolSourceSet {
            key: "deepchat".into(),
            version,
            tools,
        })]
    }
}

impl ToolHandler for DeepChatToolHandler {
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
            let binding = self.bridge.current()?;
            let live = binding.live()?;
            let name = crate::tools::canonicalize_tool_name(&call.name);
            let start = std::time::Instant::now();
            let access = binding.code_mode.then(|| self.concurrency(&call));
            let result = tokio::select! {
                biased;
                _ = live.turn.cancel.cancelled() => return Err(HostError::Cancelled("Stopped".into())),
                _ = cancel.cancelled() => return Err(HostError::Cancelled("Stopped".into())),
                result = async {
                    // Dim schedules top-level batches by ToolConcurrency. A
                    // run_js child arrives independently, so protect exclusive
                    // desktop effects without blocking concurrent readers.
                    let _read;
                    let _write;
                    match access {
                        Some(ToolConcurrency::Concurrent) => _read = self.bridge.child_access.read().await,
                        Some(ToolConcurrency::Exclusive) => _write = self.bridge.child_access.write().await,
                        None => {}
                    }
                    let denied_by_policy = binding
                        .ports
                        .tool_surface
                        .tool_policy(&call.name)
                        .or_else(|| {
                            (name != call.name)
                                .then(|| binding.ports.tool_surface.tool_policy(&name))
                                .flatten()
                        })
                        .as_deref()
                        == Some("deny");
                    if !binding.allowed(&call.name) || denied_by_policy {
                        return Ok(Err(binding.unavailable(&call.name)));
                    }
                    binding.record("tool-dispatch", json!({
                        "callId": call.id,
                        "name": name,
                        "requestId": context.request_id,
                    }))?;
                    let input = Value::Object(call.input);
                    let message_id = live.state.lock().unwrap().message_id.clone();
                    let output = binding
                        .ports
                        .tool_surface
                        .execute_product_tool(
                            &binding.sid,
                            &call.id,
                            &message_id,
                            &name,
                            input,
                            cancel.clone(),
                        )
                        .await;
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
                    "html_render" | "html_render_section" | "image_generate" | "video_generate"
                )
                && let Ok(panel) = serde_json::from_str::<Value>(&text)
            {
                if !matches!(name.as_str(), "image_generate" | "video_generate")
                    && let Some(summary) = panel["summary"].as_str()
                {
                    text = summary.to_owned();
                }
                display["presentation"] = panel;
            }
            binding.record("tool-display", display)?;
            let (done, applied) = oneshot::channel();
            if !live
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
                _ = live.turn.cancel.cancelled() => return Err(HostError::Cancelled("Stopped".into())),
                _ = applied => {}
            }
            if outcome.is_error {
                return Ok(ToolResult::error(text));
            }
            if images.is_empty() {
                return Ok(ToolResult::text(text));
            }
            if !binding.caps.vision {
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

impl SessionBinding {
    pub(super) fn permission_context(&self) -> PermissionCheckContext {
        self.permission_context_for_mode(self.effective_permission_mode())
    }

    pub(super) fn permission_context_for_mode(
        &self,
        permission_mode: String,
    ) -> PermissionCheckContext {
        let (allowed_tools, recent_context) = if let Some(live) = &self.live {
            let state = live.state.lock().unwrap();
            let mut recent = Vec::new();
            if let Some(op) = &state.operator_text
                && !op.trim().is_empty()
            {
                recent.push(format!("user: {op}"));
            }
            for block in state.blocks.iter().rev().take(4).rev() {
                if let Some(text) = block.get("content").and_then(Value::as_str)
                    && !text.trim().is_empty()
                {
                    recent.push(format!("assistant: {text}"));
                }
            }
            (state.allowed.clone(), recent)
        } else {
            (HashSet::new(), Vec::new())
        };
        PermissionCheckContext {
            session_id: self.sid.clone(),
            agent_id: self.agent_id.clone(),
            parent_session_id: self.parent.clone(),
            project_dir: self.project_dir.clone(),
            permission_mode,
            code_mode: self.code_mode,
            code_enabled: self.code_enabled(),
            allowed_tools,
            recent_context,
        }
    }

    pub(super) fn approval_key(&self, name: &str, args: &str) -> String {
        let ctx = self.permission_context();
        self.ports.permission_host.approval_key(&ctx, name, args)
    }

    /// Async DeepChat permission advisor mounted into Dim's `Permission::advise`.
    /// Enforces workspace boundaries, disabled tools, plugin policies, session
    /// remembered approvals, and delegates `auto_approve` (`助手代审`) calls to the
    /// JEV AI permission reviewer (failing closed to `AdviceReply::Ask`).
    pub(super) async fn advice(
        &self,
        request: AdviceRequest,
        live_preset: PermissionPreset,
    ) -> AdviceReply {
        let call = ToolCall {
            id: String::new(),
            name: request.call.name.clone(),
            input: request.call.input.clone(),
        };
        let name = crate::tools::canonicalize_tool_name(&call.name);
        if name == RUN_JS_TOOL && self.code_mode && self.code_enabled() {
            return AdviceReply::None;
        }
        if !self.allowed(&call.name) {
            return AdviceReply::Deny {
                reason: self.unavailable(&call.name),
            };
        }

        // Reconcile the live persisted session/parent permission mode with the active
        // Dim branch preset, always failing safe to the stricter of the two during any
        // in-flight mode transition (matching `origin/dev:native/dim-host/src/permissions.rs`).
        let db_mode = self.effective_permission_mode();
        let preset_cap = preset_max_permission_mode(live_preset);
        let effective_mode = strictest_permission_mode(&db_mode, preset_cap).to_owned();
        let pctx = self.permission_context_for_mode(effective_mode.clone());
        let verdict = self.ports.permission_host.evaluate_policy(&pctx, &call);

        match verdict {
            PermissionVerdict::Deny { reason } => AdviceReply::Deny { reason },
            PermissionVerdict::Allow => {
                if request.decision == Decision::Allow {
                    AdviceReply::None
                } else {
                    AdviceReply::Allow
                }
            }
            PermissionVerdict::Ask {
                reason,
                explicit_plugin,
            } => {
                // Respect Dim's explicit `CommandRule::Allow` on native `exec`/`execute` when
                // no plugin policy requires asking.
                if !explicit_plugin
                    && matches!(call.name.as_str(), "exec" | "execute")
                    && request.decision == Decision::Allow
                    && effective_mode != "full_access"
                {
                    return AdviceReply::None;
                }
                if !explicit_plugin && matches!(request.decision, Decision::Ask { .. }) {
                    return AdviceReply::None;
                }
                AdviceReply::Ask { reason }
            }
            PermissionVerdict::ReviewWithJev { reason } => {
                // Respect Dim's explicit `CommandRule::Allow` on native `exec`/`execute`.
                if matches!(call.name.as_str(), "exec" | "execute")
                    && request.decision == Decision::Allow
                {
                    return AdviceReply::None;
                }
                // Run JEV AI permission reviewer in `auto_approve` (`助手代审`) mode only;
                // always fails closed to `AdviceReply::Ask`.
                let jev_reply = self
                    .ports
                    .permission_host
                    .review_with_jev(&pctx, &call, self.cancel.clone())
                    .await;
                match jev_reply {
                    AdviceReply::Allow => {
                        if request.decision == Decision::Allow {
                            AdviceReply::None
                        } else {
                            AdviceReply::Allow
                        }
                    }
                    AdviceReply::Deny { reason } => AdviceReply::Deny { reason },
                    AdviceReply::Ask { reason: r } if r == "Desktop tool requires confirmation" => {
                        AdviceReply::Ask { reason }
                    }
                    AdviceReply::Ask { reason } => AdviceReply::Ask { reason },
                    AdviceReply::None => AdviceReply::Ask { reason },
                }
            }
        }
    }

    fn tool_risk(&self, tool_name: &str) -> &'static str {
        let canonical = crate::tools::canonicalize_tool_name(tool_name);
        let policy = self.ports.tool_surface.tool_policy(tool_name).or_else(|| {
            (canonical != tool_name)
                .then(|| self.ports.tool_surface.tool_policy(&canonical))
                .flatten()
        });
        match policy.as_deref() {
            Some("ask") => {
                if self
                    .ports
                    .tool_surface
                    .is_freefall_computer_use_tool(tool_name)
                {
                    "computer_use"
                } else {
                    "product_approval"
                }
            }
            Some("allow") => "session",
            _ if is_read_only_tool_call(&canonical, "{}") => "session",
            _ => "network",
        }
    }

    pub(super) fn definitions(&self) -> Vec<types::ToolDefinition> {
        self.live_tools()
            .into_iter()
            .filter(|tool| !DIM_SESSION_TOOLS.contains(&tool.name.as_str()))
            .map(|tool| {
                let risk = self.tool_risk(&tool.name);
                types::ToolDefinition {
                    name: tool.name,
                    description: tool.description,
                    // Preserve provider-specific MCP schema extensions on the wire.
                    input_schema: serde_json::from_value(tool.parameters).unwrap_or_else(|_| {
                        serde_json::from_value(json!({"type":"object"})).unwrap()
                    }),
                    source: types::ToolSource::Extension,
                    risk: Some(risk.into()),
                    metadata: None,
                    file_changes: None,
                }
            })
            .collect()
    }

    pub(super) fn disabled_tools(&self) -> Option<HashSet<String>> {
        let mut disabled = HashSet::new();
        for id in [Some(&self.sid), self.parent.as_ref()]
            .into_iter()
            .flatten()
        {
            let session = self.ports.sessions.get_session(id).ok()??;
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
        self.ports.sessions.resolve_effective_tool_mode(&self.sid).0 == "code"
            && !crate::tools::is_tool_disabled(RUN_JS_TOOL, &disabled)
            && !crate::tools::is_tool_disabled("codemode", &disabled)
    }

    pub(super) fn live_tools(&self) -> Vec<ToolDefinition> {
        let ctx = self.tool_surface_ctx();
        self.ports.tool_surface.product_tools(&ctx)
    }

    /// Names of Dim's native tools that are currently enabled for this session.
    pub(super) fn enabled_dim_native_tools(&self) -> HashSet<String> {
        let mut out = HashSet::new();
        let Some(disabled) = self.disabled_tools() else {
            return out;
        };
        let (mode, _) = self.ports.sessions.resolve_effective_tool_mode(&self.sid);
        if (mode == "code") != self.code_mode {
            return out;
        }
        if self.uses_dim_native_harness_tools() {
            for native in crate::tools::DIM_NATIVE_HARNESS_TOOLS {
                if native == workspace_tools::REQUEST_RESOURCE_ACCESS_TOOL {
                    continue;
                }
                let blocked_in_minimal = mode == "minimal"
                    && matches!(native, "write" | "edit" | "exec" | "exec_stop" | "execute");
                if !blocked_in_minimal && !crate::tools::is_tool_disabled(native, &disabled) {
                    out.insert(native.to_owned());
                }
            }
            for name in DIM_SESSION_TOOLS {
                if !crate::tools::is_tool_disabled(name, &disabled)
                    && !(name == "ask_user" && mode == "minimal")
                {
                    out.insert(name.to_owned());
                }
            }
            if mode != "minimal" {
                for name in DIM_MODALITY_TOOLS {
                    if !crate::tools::is_tool_disabled(name, &disabled) {
                        out.insert(name.to_owned());
                    }
                }
            }
        } else {
            for name in DIM_SESSION_TOOLS {
                if !crate::tools::is_tool_disabled(name, &disabled)
                    && !(name == "ask_user" && mode == "minimal")
                {
                    out.insert(name.to_owned());
                }
            }
        }
        if self.code_mode && self.code_enabled() {
            out.insert(RUN_JS_TOOL.into());
        }
        out
    }

    pub(super) fn unavailable(&self, name: &str) -> String {
        let (mode, _) = self.ports.sessions.resolve_effective_tool_mode(&self.sid);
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

    pub(super) fn allowed(&self, name: &str) -> bool {
        let Ok(live) = self.live() else {
            return false;
        };
        let canonical = crate::tools::canonicalize_tool_name(name);
        if self.code_mode && !self.code_enabled() {
            return false;
        }
        let in_state = {
            let state = live.state.lock().unwrap();
            state.allowed.contains(name) || state.allowed.contains(&canonical)
        };
        if !in_state {
            return false;
        }
        if self.enabled_dim_native_tools().contains(name) {
            return true;
        }
        self.live_tools()
            .iter()
            .any(|t| t.name == name || crate::tools::canonicalize_tool_name(&t.name) == canonical)
    }

    pub(super) fn draft_guidance_allowed(&self, allowed: &HashSet<String>) -> &'static str {
        if allowed.contains("skill_manage") && (!self.code_mode || self.code_enabled()) {
            self.ports.context_host.skill_draft_guidance()
        } else {
            ""
        }
    }
}

pub(super) fn payload(call: &ToolCall) -> ToolCallPayload {
    ToolCallPayload {
        id: call.id.clone(),
        name: call.name.clone(),
        arguments: json!(call.input).to_string(),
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
