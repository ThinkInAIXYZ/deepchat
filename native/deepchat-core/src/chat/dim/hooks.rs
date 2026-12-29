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
    host_platform::{HostFacts, HostPlatform, OutputLimits, SpawnWithStdinRequest, resolve_shell},
};
use std::path::PathBuf;

impl ChatService {
    pub(crate) fn set_plugins(&self, supervisor: &Arc<PluginSupervisor>) {
        let _ = self.dim.registry.plugins.set(Arc::downgrade(supervisor));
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
            let Ok(p) = self.registry.current(&self.id) else {
                return Ok(HookSourcesSnapshot::default());
            };
            if p.turn.first_assistant.is_empty() {
                return Ok(HookSourcesSnapshot::default());
            }
            let mut sources = Vec::new();
            if let Some(plugins) = self.registry.plugins.get().and_then(Weak::upgrade) {
                let installed = tokio::select! {
                    _ = cancel.cancelled() => return Err(HostError::Cancelled("Stopped".into())),
                    result = tokio::task::spawn_blocking(move || plugins.hook_sources()) =>
                        result.map_err(|_| HostError::failed("Cannot verify plugin hooks"))?,
                };
                for (id, root, items) in installed {
                    let mut doc = HooksDocument::default();
                    for mut item in items {
                        let event = match item["event"].as_str() {
                            Some("UserPromptSubmit") => HookEvent::UserPromptSubmit,
                            Some("SessionStart") if !p.child => HookEvent::SessionStart,
                            Some("SubagentStart") if p.child => {
                                if let Some(matcher) = item["matcher"].as_str()
                                    && matcher != "*"
                                    && !regex::Regex::new(matcher)
                                        .is_ok_and(|r| r.is_match(&p.agent_id))
                                {
                                    continue;
                                }
                                item["matcher"] = Value::Null;
                                HookEvent::SessionStart
                            }
                            _ => continue,
                        };
                        add(&mut doc, event, &item);
                    }
                    sources.push(source(HookSourceId::Plugin(id), Some(root), doc));
                }
            }
            Ok(HookSourcesSnapshot { sources })
        })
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
            if let Some(id) = state.inputs.get(&data.input_id) {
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
            if let types::BranchSource::Tool { call_id, .. } = &data.source {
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
