//! Dim runs command hooks from enabled plugins, including input vetoes.
//! Desktop notification commands are observers with a distinct payload.
//! Their output never grants permissions or changes an agent decision.
use super::*;
use crate::plugins::PluginSupervisor;
use capabilities::{
    hooks::{
        self, HookEvent, HookGroup, HookSourceId, HookSourceSnapshot, HookSourceState,
        HookSourcesSnapshot, HooksDocument, ReadHookSources, document::HookHandlerSetting,
    },
    host_platform::{
        HostFacts, HostPlatform, OutputLimits, SpawnWithStdinRequest,
        execution_settings::{ExecutionSettings, Switches},
        resolve_shell,
    },
};
use std::path::PathBuf;

impl ChatService {
    pub(crate) fn set_plugins(&self, supervisor: &Arc<PluginSupervisor>) {
        let _ = self
            .dim
            .ports
            .context_host
            .plugins
            .set(Arc::downgrade(supervisor));
    }
}

pub(super) async fn install(builder: &mut AgentBuilder) -> Result<Arc<HostPlatform>, String> {
    // Hook commands must not inherit provider keys, desktop IPC tokens, or
    // arbitrary shell startup overrides from the process that launched NSH.
    let env: Vec<_> = std::env::vars_os()
        .filter(|(name, _)| {
            matches!(
                name.to_string_lossy().to_ascii_uppercase().as_str(),
                "HOME"
                    | "USER"
                    | "USERNAME"
                    | "PATH"
                    | "LANG"
                    | "LC_ALL"
                    | "SHELL"
                    | "TMPDIR"
                    | "TEMP"
                    | "TMP"
                    | "SYSTEMROOT"
                    | "COMSPEC"
                    | "WINDIR"
                    | "PATHEXT"
                    | "USERPROFILE"
                    | "LOCALAPPDATA"
                    | "APPDATA"
            )
        })
        .collect();
    let shell = resolve_shell(Ok(None), &env).await;
    let mut facts = HostFacts::from_process(shell).map_err(|e| e.to_string())?;
    facts.env = env;
    facts.execution = Some(Arc::new(ExecutionSettings::fixed(Switches::default())));
    let platform = HostPlatform::from_facts(facts).map_err(|e| e.to_string())?;
    let platform = Arc::new(platform);
    builder.process_value(platform.clone());
    hooks::install(builder);
    Ok(platform)
}

fn add(doc: &mut HooksDocument, event: HookEvent, hook: &Value) {
    let command = |value: &Value| {
        value
            .as_str()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(|v| {
                // Keep paths in the environment. Never splice a user-controlled
                // directory name into a shell command.
                v.replace("${CLAUDE_PLUGIN_ROOT}", "${DIM_PLUGIN_ROOT}")
                    .replace("${PLUGIN_ROOT}", "${DIM_PLUGIN_ROOT}")
                    .replace("$CLAUDE_PLUGIN_ROOT", "$DIM_PLUGIN_ROOT")
                    .replace("$PLUGIN_ROOT", "$DIM_PLUGIN_ROOT")
            })
    };
    let Some(cmd) = command(&hook["command"]) else {
        return;
    };
    let handler = HookHandlerSetting {
        kind: Some("command".into()),
        command: Some(cmd),
        command_windows: command(&hook["commandWindows"]),
        timeout: hook["timeout"]
            .as_f64()
            .map(|n| n.ceil().clamp(1., 30.) as u64),
        ..Default::default()
    };
    doc.hooks
        .entry(event.name().to_owned())
        .or_default()
        .push(HookGroup {
            matcher: hook["matcher"].as_str().map(str::to_owned),
            hooks: vec![handler],
        });
}

fn source(id: HookSourceId, path: Option<PathBuf>, doc: HooksDocument) -> HookSourceSnapshot {
    HookSourceSnapshot {
        id,
        path,
        enabled: true,
        state: HookSourceState::Ok,
        document: Some(doc),
    }
}

impl ReadHookSources for Bridge {
    fn home(&self) -> Option<PathBuf> {
        None
    }

    fn sources(&self, _: &Path, cancel: CancellationToken) -> HostFuture<'_, HookSourcesSnapshot> {
        Box::pin(async move {
            if self
                .current()
                .ok()
                .and_then(|p| p.live.clone())
                .is_some_and(|l| !l.turn.first_assistant.is_empty())
            {
                self.hook_snapshot("UserPromptSubmit", "", &cancel).await
            } else {
                Ok(HookSourcesSnapshot::default())
            }
        })
    }
}

impl Bridge {
    async fn hook_snapshot(
        &self,
        event: &str,
        matcher: &str,
        cancel: &CancellationToken,
    ) -> Result<HookSourcesSnapshot, HostError> {
        let installed = self.ports.context_host.hook_sources(cancel.clone()).await?;
        let kind = if event == "UserPromptSubmit" {
            HookEvent::UserPromptSubmit
        } else {
            HookEvent::SessionStart
        };
        let mut sources = Vec::new();
        for crate::plugins::EnabledPluginHookSource {
            plugin_id: id,
            root_dir: root,
            hooks: items,
        } in installed
        {
            let mut doc = HooksDocument::default();
            for mut item in items {
                if item["event"] != event {
                    continue;
                }
                if let Some(pattern) = item["matcher"].as_str()
                    && pattern != "*"
                    && !regex::Regex::new(pattern).is_ok_and(|r| r.is_match(matcher))
                {
                    continue;
                }
                item["matcher"] = Value::Null;
                add(&mut doc, kind, &item);
            }
            sources.push(source(HookSourceId::Plugin(id), Some(root), doc));
        }
        Ok(HookSourcesSnapshot { sources })
    }

    // Dim's branch SessionStart is best effort and drops late output after
    // turn/start. Desktop startup contributions must precede the first input,
    // including SubagentStart with its parent and member identities.
    pub(super) async fn startup(
        &self,
        p: &SessionBinding,
        platform: &HostPlatform,
    ) -> Result<Vec<types::InputBlock>, HostError> {
        use capabilities::context::block;
        if p.pending_retry().is_some() || self.started.swap(true, Ordering::AcqRel) {
            return Ok(Vec::new());
        }
        let cwd = p.project_dir.as_deref().unwrap_or(".");
        let mut payload = json!({
            "session_id": p.parent.as_ref().unwrap_or(&p.sid),
            "cwd": cwd, "model": p.model_id, "transcript_path": null,
        });
        let (event, matcher) = if p.parent.is_some() {
            if !matches!(p.task_input(), Some(TaskInput::Delegation { seq: 1, .. })) {
                return Ok(Vec::new());
            }
            payload["agent_id"] = json!(p.sid);
            payload["agent_type"] = json!(p.agent_id);
            ("SubagentStart", p.agent_id.as_str())
        } else {
            let source = if p.input_order == 1 {
                "startup"
            } else {
                "resume"
            };
            payload["source"] = json!(source);
            ("SessionStart", source)
        };
        payload["hook_event_name"] = json!(event);
        let cancel = &p.cancel;
        let snapshot = self.hook_snapshot(event, matcher, cancel).await?;
        let handlers = hooks::handlers(&snapshot, HookEvent::SessionStart, None, &[]);
        let mut verified = handlers.clone();
        let mut blocks = Vec::new();
        for (index, hook) in handlers.iter().enumerate() {
            if cancel.is_cancelled() {
                return Err(HostError::Cancelled("Stopped".into()));
            }
            if !verified.contains(hook) {
                continue;
            }
            let Some(command) = hook.command(cfg!(windows)) else {
                continue;
            };
            let source = hook.source.to_string();
            payload["dim_source"] = json!(source);
            let request = SpawnWithStdinRequest {
                command: command.into(),
                program: None,
                args: vec![],
                cwd: cwd.into(),
                stdin: Some(BASE64.encode(payload.to_string())),
                timeout_ms: hook.timeout.as_millis() as u64,
                limits: OutputLimits {
                    stdout: 64 * 1024,
                    stderr: 0,
                },
                env: [
                    ("DIM_HOOK_EVENT".into(), Some(event.into())),
                    ("DIM_SESSION_ID".into(), Some(p.sid.clone())),
                    ("DIM_PROJECT_DIR".into(), Some(cwd.into())),
                    (
                        "DIM_PLUGIN_ROOT".into(),
                        hook.plugin_root()
                            .and_then(|r| r.to_str())
                            .map(String::from),
                    ),
                ]
                .into(),
                remove_env_prefixes: vec![],
            };
            let result = platform
                .spawn_with_stdin(request, capabilities::host::cancelled_on(cancel))
                .await;
            // A plugin can be disabled or modified while its command runs.
            // Discard stale output and skip any remaining invalid handlers.
            let current = self.hook_snapshot(event, matcher, cancel).await?;
            verified = hooks::handlers(&current, HookEvent::SessionStart, None, &[]);
            let Ok(reply) = result else {
                continue;
            };
            if !verified.contains(hook) || reply.exit_code != Some(0) || reply.stdout_truncated {
                continue;
            }
            let Ok(stdout) = BASE64.decode(reply.stdout) else {
                continue;
            };
            let text = String::from_utf8_lossy(&stdout);
            let json = serde_json::from_str::<Value>(&text).ok();
            let context = match json.as_ref() {
                Some(v) if v.is_object() => v
                    .pointer("/hookSpecificOutput/additionalContext")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                _ => text.trim(),
            };
            if !context.is_empty() {
                blocks.push(block::raw(
                    block::element(
                        "deepchat-context",
                        &[("source", "plugin"), ("event", event), ("plugin", &source)],
                        &block::preview(&[context]),
                    ),
                    Some(format!("deepchat:startup:{source}:{index}")),
                ));
            }
        }
        Ok(blocks)
    }
}

impl ChatService {
    pub(in crate::chat) fn notifications(
        &self,
        session: &Value,
        turn: &ActiveTurn,
    ) -> Option<mpsc::UnboundedSender<Value>> {
        if turn.first_assistant.is_empty() {
            return None;
        }
        let cfg = self
            .sessions
            .database(|db| Ok(crate::schema::get_app_setting(db, "hooksNotifications")))
            .ok()??;
        let mut commands: HashMap<String, Vec<String>> = HashMap::new();
        for hook in cfg["hooks"]
            .as_array()?
            .iter()
            .filter(|h| h["enabled"] == true)
        {
            let Some(command) = hook["command"].as_str().filter(|c| !c.trim().is_empty()) else {
                continue;
            };
            for name in hook["events"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                commands
                    .entry(name.to_owned())
                    .or_default()
                    .push(command.into());
            }
        }
        if commands.is_empty() {
            return None;
        }
        let cwd = session["projectDir"].as_str().unwrap_or(".").to_owned();
        let sid = sha256_hex(session["id"].as_str()?);
        let scope = json!({"conversationId":session["id"],"agentId":session["agentId"],
            "providerId":session["providerId"],"modelId":session["modelId"],"workdir":session["projectDir"]});
        let version = self.ctx.read().ok()?.as_ref()?.app_version.clone();
        let app = json!({"version":version,"platform":crate::config::normalize_platform()});
        let runtime = Arc::downgrade(&self.dim);
        let cancel = self.dim.stopping.child_token();
        let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
        self.tasks.spawn(async move {
            loop {
                let mut payload = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return,
                    item = rx.recv() => match item {
                        Some(item) => item,
                        None => return,
                    },
                };
                let name = payload["event"].as_str().unwrap_or_default().to_owned();
                let Some(selected) = commands.get(&name) else {
                    continue;
                };
                let Some(platform) = runtime
                    .upgrade()
                    .and_then(|rt| rt.host.get().map(|h| h.platform.clone()))
                else {
                    return;
                };
                payload["app"] = app.clone();
                payload["session"] = scope.clone();
                let stdin = BASE64.encode(payload.to_string());
                for command in selected {
                    if cancel.is_cancelled() {
                        return;
                    }
                    let request = SpawnWithStdinRequest {
                        command: command.clone(),
                        program: None,
                        args: vec![],
                        cwd: cwd.clone(),
                        stdin: Some(stdin.clone()),
                        timeout_ms: 5000,
                        limits: OutputLimits {
                            stdout: 0,
                            stderr: 0,
                        },
                        env: [
                            ("DIM_HOOK_EVENT".into(), Some(name.clone())),
                            ("DIM_SESSION_ID".into(), Some(sid.clone())),
                        ]
                        .into(),
                        remove_env_prefixes: vec![],
                    };
                    let _ = platform
                        .spawn_with_stdin(request, capabilities::host::cancelled_on(&cancel))
                        .await;
                }
            }
        });
        Some(tx)
    }
}

pub(super) fn observe(
    tx: &mpsc::UnboundedSender<Value>,
    state: &Projection,
    event: &types::AgentEvent,
) {
    let emit = |name: &str, mut payload: Value| {
        payload["event"] = json!(name);
        payload["time"] = json!(chrono::Utc::now().to_rfc3339());
        payload["payloadVersion"] = json!(1);
        payload["isTest"] = json!(false);
        let _ = tx.send(payload);
    };
    match &event.kind {
        EventKind::TurnStart(_) => emit("SessionStart", json!({})),
        EventKind::InputConsumed(data) => {
            if let Some(PendingInput::Operator(id)) = state.inputs.get(&data.input_id) {
                let prompt = state
                    .steers
                    .get(id)
                    .and_then(|entry| entry.content["text"].as_str())
                    .or(state.operator_text.as_deref());
                let Some(prompt) = prompt else { return };
                emit(
                    "UserPromptSubmit",
                    json!({"user": {
                        "messageId": id,
                        "promptPreview": crate::sessions::redact_tape_text(prompt, 180),
                    }}),
                );
            }
        }
        EventKind::ToolCall(data) => {
            for call in &data.calls {
                emit(
                    "PreToolUse",
                    json!({"tool": {
                        "callId": call.id,
                        "name": call.name,
                        "paramsPreview": summarize_tool_dispatch_metadata(
                            &call.name, &json!(call.input).to_string(),
                        ),
                    }}),
                );
            }
        }
        EventKind::ApprovalRequest(data) => {
            if let types::ApprovalSource::Tool { call_id, .. } = &data.source {
                emit(
                    "PermissionRequest",
                    json!({
                        "tool": {"callId": call_id, "name": data.call.name},
                        "permission": {
                            "approvalId": data.approval_id,
                            "reason": crate::sessions::redact_tape_text(&data.reason, 180),
                        },
                    }),
                );
            }
        }
        EventKind::ToolResult(data) => {
            for result in &data.results {
                if let Some(call) = state.pending.get(&result.call_id) {
                    let name = &call.call.name;
                    let failed = result.result.is_error == Some(true);
                    let summary = summarize_tool_result_metadata(
                        name,
                        &model::tool_text(&result.result.content),
                    );
                    let mut tool = json!({"callId":result.call_id,"name":name});
                    tool[if failed { "error" } else { "responsePreview" }] = json!(summary);
                    emit(
                        if failed {
                            "PostToolUseFailure"
                        } else {
                            "PostToolUse"
                        },
                        json!({"tool":tool}),
                    );
                }
            }
        }
        EventKind::TurnEnd(data) => {
            let reason = match data.outcome {
                TurnOutcome::Completed { .. } => "complete",
                TurnOutcome::Failed { .. } => "error",
                TurnOutcome::Cancelled { .. } => "cancelled",
            };
            let u = &state.usage;
            let payload = json!({
                "stop": {"reason": reason, "userStop": reason == "cancelled"},
                "usage": {
                    "inputTokens": u.prompt_tokens,
                    "outputTokens": u.completion_tokens,
                    "totalTokens": u.prompt_tokens + u.completion_tokens,
                    "cachedInputTokens": u.cached_tokens.unwrap_or_default(),
                    "cacheWriteInputTokens": u.cache_write_tokens.unwrap_or_default(),
                },
            });
            emit("Stop", payload.clone());
            emit("SessionEnd", payload);
        }
        _ => {}
    }
}
