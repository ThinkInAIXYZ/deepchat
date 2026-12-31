use super::*;
use crate::llm::{ChatMessageInput, LlmStreamChunk, encode_multimodal_content};
use futures_util::StreamExt;
use std::borrow::Cow;
use tokio::sync::mpsc;
use types::{MessageContent, MessagePart, ModelRequest, Role, ToolContent};

use super::provider::Catalog;

impl Registry {
    fn request(&self, request: &ModelRequest) -> Result<Arc<SessionBinding>, HostError> {
        let id = request
            .metadata
            .as_ref()
            .and_then(|m| m.session_id.as_deref())
            .ok_or_else(|| HostError::failed("Missing Dim session binding"))?;
        self.current(id).map_err(HostError::Cancelled)
    }
}

impl ResolveContextModel for Registry {
    fn resolve(
        &self,
        request: Arc<ModelRequest>,
        _: CancellationToken,
    ) -> HostFuture<'_, Arc<dyn ContextModel>> {
        Box::pin(async move {
            let p = self.request(&request)?;
            let params = &p.effective_params;
            let base = capabilities::context::model::window_facts(
                params.context_length,
                params.max_tokens as f64,
                &request,
            );
            let threshold = match p.ports.sessions.compaction_policy(&p.agent_id) {
                Some(policy) if policy.threshold != 80.0 => base
                    .threshold_tokens()
                    .min(base.compaction_budget() * policy.threshold / 100.0),
                Some(_) => base.threshold_tokens(),
                None => f64::MAX,
            };
            Ok(Arc::new(Window {
                base,
                threshold,
                panels: p.panel_calls().clone(),
            }) as Arc<dyn ContextModel>)
        })
    }
}

struct Window {
    base: Arc<dyn ContextModel>,
    threshold: f64,
    panels: PanelCalls,
}

impl ContextModel for Window {
    fn context_window(&self) -> f64 {
        self.base.context_window()
    }
    fn output_tokens(&self) -> f64 {
        self.base.output_tokens()
    }
    fn threshold_tokens(&self) -> f64 {
        self.threshold
    }
    fn compaction_budget(&self) -> f64 {
        self.base.compaction_budget()
    }
    fn count_tokens(&self, request: &ModelRequest) -> f64 {
        let projected = panel_receipts(request, &self.panels);
        self.base
            .count_tokens(projected.as_ref().unwrap_or(request))
    }
    fn contribution_counter(&self) -> Option<&dyn ContextCounter> {
        self.base
            .contribution_counter()
            .map(|_| self as &dyn ContextCounter)
    }
}

impl Window {
    fn counter(&self) -> &dyn ContextCounter {
        self.base
            .contribution_counter()
            .expect("Dim window has a counter")
    }
}

// Dim persists incremental samples. Bump the identifier when the contribution
// changes so an existing session can be recounted from its original events.
pub(super) const COUNTER: &str = "deepchat/window-facts/panel-receipts/v3";

impl ContextCounter for Window {
    fn algorithm(&self) -> &str {
        COUNTER
    }
    fn fixed(
        &self,
        system: Option<&types::SystemPrompt>,
        tools: Option<&[types::ToolDefinition]>,
    ) -> ContextContribution {
        self.counter().fixed(system, tools)
    }
    fn message(&self, message: &types::Message) -> ContextContribution {
        self.counter()
            .message(without_panel_source(message, &self.panels).as_ref())
    }
    fn message_parts(&self, message: &types::Message) -> (ContextContribution, u64) {
        // Dim can count model-output-end before the script dispatches a
        // child. Charge the program text with its result, once the executed
        // tools are known. Full requests already have the complete pairing.
        let (mut cost, replay) = self
            .counter()
            .message_parts(project_parts(message, None).as_ref());
        for part in parts(message) {
            if let MessagePart::ToolResult {
                tool_use_id,
                content,
                ..
            } = part
            {
                cost.serialized_bytes += self.panels.program_bytes(tool_use_id, content);
            }
        }
        (cost, replay)
    }
    fn replays_provider_output(&self) -> bool {
        self.counter().replays_provider_output()
    }
    fn estimate(&self, contribution: ContextContribution) -> f64 {
        self.counter().estimate(contribution)
    }
}

impl PrepareContext for Bridge {
    fn prepare(
        &self,
        mut request: Arc<ModelRequest>,
        source: ContextSource,
        cancel: CancellationToken,
    ) -> HostFuture<'_, Arc<ModelRequest>> {
        Box::pin(async move {
            let p = self.current()?;
            let live = p.live()?;
            if cancel.is_cancelled() || live.turn.cancel.is_cancelled() {
                return Err(HostError::Cancelled("Stopped".into()));
            }
            // Dim reuses the source boundary for a context recovery attempt.
            // It must not spend another logical round or repeat a tool.
            {
                let mut state = live.state.lock().unwrap();
                if state.prepared_through != Some(source.through) {
                    if state.step as u64 >= live.max_rounds {
                        return Err(HostError::classified(
                            HostErrorKind::InvalidRequest,
                            format!("Maximum agent turns exceeded ({}).", live.max_rounds),
                        ));
                    }
                    state.prepared_through = Some(source.through);
                    state.step += 1;
                }
            }
            let surface_ctx = p.tool_surface_ctx();
            p.ports
                .tool_surface
                .refresh_tool_catalog(&surface_ctx, cancel.clone())
                .await;
            let product_tools = p.live_tools();
            let native_tools = p.enabled_dim_native_tools();
            let req = Arc::make_mut(&mut request);
            let enabled = p.code_mode && p.code_enabled();
            if let Some(tools) = &mut req.tools {
                Arc::make_mut(tools).retain(|t| {
                    if p.code_mode {
                        enabled && t.name == RUN_JS_TOOL
                    } else {
                        native_tools.contains(&t.name)
                            || product_tools.iter().any(|d| d.name == t.name)
                    }
                });
            }
            let mut allowed: HashSet<_> = product_tools
                .iter()
                .flat_map(|t| {
                    [
                        t.name.clone(),
                        crate::tools::canonicalize_tool_name(&t.name),
                    ]
                })
                .collect();
            for native in &native_tools {
                allowed.insert(native.clone());
                allowed.insert(crate::tools::canonicalize_tool_name(native));
            }
            if enabled {
                allowed.insert(RUN_JS_TOOL.into());
            }
            // Code Mode only advertises run_js. Supply the opt-in independently
            // of tool discovery and never persist it in the operator's history.
            let draft_guidance = p.draft_guidance_allowed(&allowed);
            live.state.lock().unwrap().allowed = allowed;
            let query = live.state.lock().unwrap().operator_text.clone();
            let recall = if let Some(query) = query {
                tokio::select! {
                    _ = cancel.cancelled() => return Err(HostError::Cancelled("Stopped".into())),
                    _ = live.turn.cancel.cancelled() => return Err(HostError::Cancelled("Stopped".into())),
                    result = p.ports.context_host.recall_memory(&p.agent_id, &p.sid, &query, cancel.clone()) => result.ok().flatten()
                }
            } else {
                None
            };
            // These contributions belong only to this prepared request. Leave
            // Dim's system prompt, history, and operator messages intact.
            use capabilities::context::block;
            let skills = live.state.lock().unwrap().skills.prompt();
            for (source, content) in [
                ("skills", skills.trim()),
                ("skill-drafts", draft_guidance),
                ("memory", recall.as_deref().unwrap_or_default().trim()),
            ] {
                if !content.is_empty() {
                    let body = block::element(
                        "deepchat-context",
                        &[("source", source)],
                        &block::text(content),
                    );
                    req.messages
                        .push(Arc::new(types::Message::text(Role::User, body)));
                }
            }
            Ok(request)
        })
    }
}

fn system_text(request: &ModelRequest) -> String {
    match request.system.as_deref() {
        None => String::new(),
        Some(types::SystemPrompt::Text(text)) => text.clone(),
        Some(types::SystemPrompt::Parts(parts)) => parts
            .iter()
            .map(|types::SystemPromptPart::Text { text, .. }| text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n"),
    }
}

impl ModelDriver for Catalog {
    fn decide(
        &self,
        request: Arc<ModelDecisionRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelDecisionReply> {
        self.aimux.0.decide(request, connection, cancel)
    }

    fn invoke(
        &self,
        request: Arc<ModelRequest>,
        connection: ModelConnection,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ModelStream> {
        Box::pin(async move {
            let binding = match request
                .metadata
                .as_ref()
                .and_then(|m| m.session_id.as_ref())
            {
                Some(id) => Some(self.registry.current(id).map_err(HostError::Cancelled)?),
                None => None,
            };
            if cancel.is_cancelled() || binding.as_ref().is_some_and(|p| p.cancel.is_cancelled()) {
                return Err(HostError::Cancelled("Stopped".into()));
            }
            let mut request = binding
                .as_ref()
                .and_then(|p| panel_receipts(&request, p.panel_calls()))
                .map(Arc::new)
                .unwrap_or(request);
            if let Some(p) = &binding {
                encode_tool_errors(&mut request, p);
                // Only conversation calls have turn input. Summary and title
                // requests must not appear as attempts of the active step.
                if let Some(live) = &p.live
                    && request
                        .metadata
                        .as_ref()
                        .is_some_and(|m| m.turn_input.is_some())
                {
                    live.state.lock().unwrap().attempts.push((
                        request.messages.len(),
                        request.tools.as_ref().map_or(0, |tools| tools.len()),
                    ));
                }
            }
            let stream = if let ModelConnection::Http(http) = &connection
                && let Some(api_type) = http
                    .preset
                    .as_deref()
                    .and_then(|v| v.strip_prefix(provider::DESKTOP_PRESET))
            {
                let provider = self
                    .providers
                    .get_provider(&request.provider_id)
                    .map_err(|_| HostError::failed("Cannot load provider"))?
                    .filter(|p| {
                        p.enable
                            && p.base_url == http.base_url
                            && p.api_type == api_type
                            && p.custom_headers == http.headers
                    })
                    .ok_or_else(|| HostError::failed("The model endpoint changed"))?;
                let llm = self.llm.clone();
                let params = if let Some(p) = &binding {
                    p.effective_params.clone()
                } else {
                    let mut params = self.providers.resolve_effective_generation_params(
                        &request.provider_id,
                        &request.model_id,
                        &Value::Null,
                    );
                    params.max_tokens = request
                        .config
                        .as_ref()
                        .and_then(|c| c.max_tokens)
                        .map(|n| n as u64)
                        .unwrap_or(params.max_tokens);
                    params.thinking_budget = None;
                    params
                };
                Wire {
                    llm,
                    provider,
                    secret: http.bearer.clone().unwrap_or_default(),
                    params,
                    binding: binding.clone(),
                }
                .stream_response(request, cancel)
            } else {
                self.aimux
                    .0
                    .invoke(request, connection, cancel)
                    .await
                    .map_err(safe_failure)?
            };
            let stream: ModelStream = Box::pin(stream.map(move |chunk| {
                let mut chunk = chunk.map_err(safe_failure)?;
                if let ModelChunk::ToolStart { id, .. } = &chunk
                    && let Some(live) = binding.as_ref().and_then(|p| p.live.as_ref())
                    && (id.is_empty() || live.state.lock().unwrap().seen_calls.contains(id))
                {
                    return Err(HostError::failed("Missing or duplicate tool call ID"));
                }
                if let ModelChunk::ToolUse(call) = &mut chunk {
                    let live = binding
                        .as_ref()
                        .and_then(|p| p.live.as_ref())
                        .ok_or_else(|| HostError::failed("Unexpected auxiliary tool call"))?;
                    let mut state = live.state.lock().unwrap();
                    if call.id.is_empty() || !state.seen_calls.insert(call.id.clone()) {
                        return Err(HostError::failed("Missing or duplicate tool call ID"));
                    }
                    if !state.allowed.contains(&call.name) {
                        let canonical = crate::tools::canonicalize_tool_name(&call.name);
                        if state.allowed.contains(&canonical) {
                            call.name = canonical;
                        }
                    }
                    if call.name == "ask_user"
                        && let Ok(questions) =
                            parse_ask_user_questions(&json!(call.input).to_string())
                    {
                        call.input = serde_json::from_value(json!({"questions":questions}))
                            .map_err(|_| HostError::failed("Invalid questions"))?;
                    }
                }
                Ok(chunk)
            }));
            Ok(stream)
        })
    }
}

struct Wire {
    llm: Arc<NativeLlmEngine>,
    provider: crate::providers::ProviderRecord,
    secret: String,
    params: EffectiveGenerationParams,
    binding: Option<Arc<SessionBinding>>,
}

impl Wire {
    fn stream_response(self, request: Arc<ModelRequest>, cancel: CancellationToken) -> ModelStream {
        // Poll the HTTP producer inside Dim's stream. Dropping the consumer
        // drops the provider request as well, including while awaiting headers.
        let (tx, mut rx) = mpsc::unbounded_channel();
        let producer = async move {
            if let Err(error) = self.stream(&request, &tx, cancel).await {
                let _ = tx.send(Err(error));
            }
        };
        let output = futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx));
        let drive = futures_util::stream::once(producer).filter_map(|()| std::future::ready(None));
        Box::pin(futures_util::stream::select(output, drive))
    }
}

type StreamSink = mpsc::UnboundedSender<Result<ModelChunk, HostError>>;

impl Wire {
    async fn stream(
        self,
        request: &ModelRequest,
        tx: &StreamSink,
        cancel: CancellationToken,
    ) -> Result<(), HostError> {
        let stop = self
            .binding
            .as_ref()
            .map(|p| p.cancel.clone())
            .unwrap_or_else(|| cancel.clone());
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
            _ = stop.cancelled() => return Err(HostError::Cancelled("Stopped".into())),
            _ = cancel.cancelled() => return Err(HostError::Cancelled("Stopped".into())),
            result = self.request(request, cancel.clone(), &mut chunk) => result.map_err(classify)?,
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
        if completion.finish_reason == "content_filter" {
            return Err(HostError::failed(
                "Provider rejected the response by content filter",
            ));
        }
        let reason = if !completion.tool_calls.is_empty() {
            ModelStopReason::ToolUse
        } else if matches!(completion.finish_reason.as_str(), "length" | "max_tokens") {
            ModelStopReason::MaxTokens
        } else {
            ModelStopReason::EndTurn
        };
        for call in completion.tool_calls {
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
        self,
        request: &ModelRequest,
        cancel: CancellationToken,
        on_chunk: impl FnMut(LlmStreamChunk),
    ) -> Result<crate::llm::LlmCompletionResult, String> {
        let messages = wire_messages(request);
        let tools: Vec<_> = request
            .tools
            .iter()
            .flat_map(|tools| tools.iter())
            .map(|t| ToolDefinition {
                name: t.name.clone(),
                description: t.description.clone(),
                parameters: json!(t.input_schema),
            })
            .collect();
        self.llm
            .stream_resolved(
                self.provider,
                self.secret,
                &request.model_id,
                &messages,
                &tools,
                &self.params,
                cancel,
                on_chunk,
            )
            .await
    }
}

// Remote error bodies and request URLs can contain credentials. Preserve
// Dim's typed retry facts without copying arbitrary text into durable events.
fn safe_failure(mut error: HostError) -> HostError {
    if let HostError::Failed {
        message,
        model: Some(facts),
        presentation,
        kind,
        ..
    } = &mut error
    {
        *presentation = None;
        facts.cause.clear();
        facts.request_id = None;
        facts.reason = None;
        if !matches!(
            facts.provider_code.as_deref(),
            Some("context_length_exceeded" | "model_context_window_exceeded")
        ) {
            facts.provider_code = None;
        }
        if let HostErrorKind::Http { code, .. } = kind {
            *code = facts.provider_code.clone();
        }
        *message = if facts.kind == types::ModelFailureKind::MalformedResponse {
            "Provider stream failed validation or ended without a terminal event".to_owned()
        } else if let Some(status) = facts.status {
            format!(
                "Provider HTTP {status} ({})",
                facts
                    .provider_code
                    .as_deref()
                    .unwrap_or(facts.kind.keyword())
            )
        } else {
            format!("Provider request failed ({})", facts.kind.keyword())
        };
    }
    error
}

fn classify(error: String) -> HostError {
    use types::ModelFailureKind as Failure;
    let http = error
        .split_once(": ")
        .and_then(|(prefix, _)| prefix.rsplit_once(" HTTP "))
        .and_then(|(_, code)| code.parse::<u16>().ok());
    // Native transports report the same rejection facts as the Aimux driver.
    // Keep all retry and compaction decisions inside Dim.
    if let Some(status) = http
        && let Some((_, body)) = error.split_once(": ")
        && let Ok(data) = serde_json::from_str::<Value>(body)
        && data["error"].is_object()
    {
        use aimux_provider::{AiMuxError, ApiCallError, ApiCallErrorOrigin};
        let origin = if status == 200 {
            ApiCallErrorOrigin::StreamEvent
        } else {
            ApiCallErrorOrigin::HttpResponse
        };
        let mut detail = ApiCallError::new(
            data["error"]["message"]
                .as_str()
                .unwrap_or("Provider request failed"),
            "",
            json!({}),
        )
        .with_origin(origin);
        detail.status_code = Some(status);
        detail.data = Some(data);
        return safe_failure(dim_agent_aimux::failure(
            AiMuxError::ApiCall(Box::new(detail)),
            &CancellationToken::new(),
        ));
    }
    let mut facts = ModelFailureFacts::unknown(None);
    facts.status = http;
    facts.http_rejection = http.is_some();
    facts.kind = match http {
        Some(401 | 403) => Failure::AuthRejected,
        Some(429) => Failure::RateLimited,
        Some(500..=599) => Failure::ServerError,
        Some(408) => Failure::Network,
        Some(404) => Failure::NotFound,
        Some(_) => Failure::InvalidRequest,
        None if error.contains("HTTP request failed") || error.contains("stream read") => {
            Failure::Network
        }
        None if error.contains("terminal event") => Failure::MalformedResponse,
        _ => Failure::Unknown,
    };
    let kind = match http {
        Some(_) => HostErrorKind::Http {
            status: http,
            code: facts.provider_code.clone(),
        },
        None if facts.kind == Failure::Network => HostErrorKind::Transport,
        _ => HostErrorKind::Other,
    };
    let message = format!("Provider request failed ({})", facts.kind.keyword());
    HostError::Failed {
        message,
        kind,
        model: Some(Box::new(facts)),
        budget: None,
        presentation: None,
    }
}

#[test]
fn native_rejections_use_dim_failure_precedence() {
    use types::ModelFailureKind::*;
    for (status, body, expected) in [
        (
            400,
            json!({"code":1261,"type":"invalid_request_error"}),
            ContextTooLong,
        ),
        (
            200,
            json!({"code":400,"metadata":{"error_type":"context_length_exceeded"}}),
            ContextTooLong,
        ),
        (
            400,
            json!({"code":400,"type":"exceed_context_size_error"}),
            ContextTooLong,
        ),
        (429, json!({"code":"context_length_exceeded"}), RateLimited),
        (
            200,
            json!({"code":1261,"type":"rate_limit_error","metadata":{"error_type":"overloaded_error"}}),
            RateLimited,
        ),
        (401, json!({"code":"1261"}), AuthRejected),
        (
            200,
            json!({"code":"insufficient_quota","type":"exceed_context_size_error"}),
            QuotaExhausted,
        ),
        (
            400,
            json!({"code":1261,"type":"too_many_images"}),
            InvalidRequest,
        ),
        (
            400,
            json!({"code":"context_length_exceeded","type":"max_tokens_exceeded"}),
            InvalidRequest,
        ),
        (
            400,
            json!({"code":"context_too_long","type":"safety_block"}),
            ContentFiltered,
        ),
        (413, json!({"code":"request_too_large"}), InvalidRequest),
    ] {
        let error = classify(format!("Provider HTTP {status}: {}", json!({"error":body})));
        assert!(
            matches!(&error,HostError::Failed {model:Some(facts),..} if facts.kind == expected),
            "{status} {body}: {error:?}"
        );
    }
    assert!(
        matches!(classify("Provider HTTP 400: context_length_exceeded".into()),
        HostError::Failed {model:Some(facts),..} if facts.kind == InvalidRequest)
    );
}

fn parts(message: &types::Message) -> &[MessagePart] {
    match &message.content {
        MessageContent::Parts(parts) => parts,
        MessageContent::Text(_) => &[],
    }
}

pub(super) const PANEL_STUB: &str = "/* Panel source retained by the desktop. */";

pub(super) fn is_panel(name: &str) -> bool {
    matches!(name, "html_render" | "html_render_section")
}

// A program can construct its tool name at runtime. Bind the dispatched
// child to its outer call in the same model request. A provider can reuse a
// call ID in a later step, so also match the code without retaining a copy.
#[derive(Clone, Default)]
pub(in crate::chat) struct PanelCalls(Arc<Mutex<HashMap<String, Program>>>);

#[derive(Default)]
struct Program {
    panels: HashSet<String>,
    result_bytes: HashMap<[u8; 32], u64>,
}

fn result_key(content: &ToolContent) -> [u8; 32] {
    Sha256::digest(serde_json::to_vec(content).expect("serializable Dim tool result")).into()
}

impl PanelCalls {
    pub(super) fn observe(&self, events: &[runtime::StoredEvent], from: usize) {
        for (i, row) in events.iter().enumerate().skip(from) {
            let outer = |request: &str, id: &str| {
                events[..i]
                    .iter()
                    .rev()
                    .take_while(|r| !matches!(r.event.kind, EventKind::ModelCall(_)))
                    .find_map(|prior| match &prior.event.kind {
                        EventKind::ToolUse(data)
                            if data.request_id == request
                                && data.call.id == id
                                && matches!(data.call.name.as_str(), RUN_JS_TOOL | "codemode") =>
                        {
                            data.call.input.get("code").and_then(Value::as_str)
                        }
                        _ => None,
                    })
            };
            match (&row.event.kind, row.event.parent_call_id.as_deref()) {
                (EventKind::ToolCall(child), Some(parent))
                    if child.calls.iter().any(|call| is_panel(&call.name)) =>
                {
                    if let Some(code) = outer(&child.request_id, parent) {
                        self.0
                            .lock()
                            .unwrap()
                            .entry(parent.into())
                            .or_default()
                            .panels
                            .insert(sha256_hex(code));
                    }
                }
                (EventKind::ToolResult(done), None) => {
                    for result in &done.results {
                        let Some(code) = outer(&done.request_id, &result.call_id) else {
                            continue;
                        };
                        let code = if self.contains(&result.call_id, code) {
                            PANEL_STUB
                        } else {
                            code
                        };
                        // The empty JSON string already contributed its two quotes.
                        let size = serde_json::to_string(code).unwrap().len() as u64 - 2;
                        let key = result_key(&result.result.content);
                        self.0
                            .lock()
                            .unwrap()
                            .entry(result.call_id.clone())
                            .or_default()
                            .result_bytes
                            .entry(key)
                            .and_modify(|old| *old = (*old).max(size))
                            .or_insert(size);
                    }
                }
                _ => {}
            }
        }
    }

    fn contains(&self, id: &str, code: &str) -> bool {
        self.0
            .lock()
            .unwrap()
            .get(id)
            .is_some_and(|p| !p.panels.is_empty() && p.panels.contains(&sha256_hex(code)))
    }

    fn program_bytes(&self, id: &str, content: &ToolContent) -> u64 {
        let map = self.0.lock().unwrap();
        map.get(id)
            .and_then(|p| p.result_bytes.get(&result_key(content)))
            .copied()
            .unwrap_or_default()
    }
}

impl SessionBinding {
    pub(super) fn panel_calls(&self) -> &PanelCalls {
        self.panels.get_or_init(Default::default)
    }
}

fn panel_call(part: &MessagePart) -> Option<(&str, &str)> {
    if let MessagePart::ToolUse { id, name, .. } = part
        && is_panel(name)
    {
        return Some((id, name));
    }
    None
}

// Code Mode includes a numbered source line after the program.js location.
// Retain the diagnostic, stack frames and side-effect warning.
fn program_diagnostic(text: &str) -> Option<String> {
    if !text.starts_with("Code Mode program failed:") || !text.contains("(program.js:") {
        return None;
    }
    let (error, excerpt) = text.split_once("\n  ")?;
    let (number, rest) = excerpt.split_once(" | ")?;
    number.parse::<usize>().ok()?;
    let tail = rest.find('\n').map_or("", |i| &rest[i..]);
    Some(format!("{error}{tail}"))
}

// Keep original parts and provider replay data on Dim's timeline. The wire,
// token counter and compaction transcript all use the same projection.
pub(super) fn without_panel_source<'a>(
    message: &'a types::Message,
    panels: &PanelCalls,
) -> Cow<'a, types::Message> {
    project_parts(message, Some(panels))
}

fn project_parts<'a>(
    message: &'a types::Message,
    panels: Option<&PanelCalls>,
) -> Cow<'a, types::Message> {
    if !matches!(message.role, Role::Assistant | Role::ToolResult) {
        return Cow::Borrowed(message);
    }
    let parts = parts(message);
    let mut kept: Option<Vec<MessagePart>> = None;
    for (index, part) in parts.iter().enumerate() {
        let replacement = match part {
            // A desktop receipt replaces the direct call and result.
            p if panel_call(p).is_some() => None,
            // One Code Mode call can also return unrelated work. Retain
            // its identity and result, omitting only the document-bearing code.
            MessagePart::ToolUse {
                id,
                name,
                input,
                start_time,
                ..
            } if matches!(name.as_str(), RUN_JS_TOOL | "codemode")
                && input
                    .get("code")
                    .and_then(Value::as_str)
                    .is_some_and(|code| panels.is_none_or(|panels| panels.contains(id, code))) =>
            {
                let mut args: types::JsonObject = input
                    .iter()
                    .filter(|(k, _)| *k != "code")
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect();
                args.insert(
                    "code".into(),
                    json!(if panels.is_some() { PANEL_STUB } else { "" }),
                );
                Some(MessagePart::ToolUse {
                    id: id.clone(),
                    name: name.clone(),
                    input: args,
                    provider_metadata: None,
                    start_time: start_time.clone(),
                })
            }
            MessagePart::ToolResult {
                content: ToolContent::Text(text),
                is_error: Some(true),
                tool_use_id,
                structured_content,
            } if let Some(diagnostic) = program_diagnostic(text) => Some(MessagePart::ToolResult {
                tool_use_id: tool_use_id.clone(),
                content: ToolContent::Text(diagnostic),
                structured_content: structured_content.clone(),
                is_error: Some(true),
            }),
            _ => {
                if let Some(kept) = &mut kept {
                    kept.push(part.clone());
                }
                continue;
            }
        };
        kept.get_or_insert_with(|| parts[..index].to_vec())
            .extend(replacement);
    }
    match kept {
        None => Cow::Borrowed(message),
        Some(parts) => Cow::Owned(types::Message {
            role: message.role,
            content: MessageContent::Parts(parts),
            response_output: None,
        }),
    }
}

// Bind by ID within a model step. An event can arrive between a call and
// its result, and a later step can reuse a provider's call ID.
fn panel_receipts(request: &ModelRequest, panels: &PanelCalls) -> Option<ModelRequest> {
    use capabilities::context::block;
    let mut messages = Vec::new();
    let mut pending = HashMap::new();
    let mut receipts = Vec::new();
    let mut changed = false;
    for (index, message) in request.messages.iter().enumerate() {
        if message.role != Role::ToolResult {
            // Keep all ordinary parallel results adjacent to their assistant.
            messages.append(&mut receipts);
        }
        if message.role == Role::Assistant {
            pending.clear();
        }
        if let Cow::Owned(kept) = without_panel_source(message, panels) {
            if !changed {
                messages.extend_from_slice(&request.messages[..index]);
                changed = true;
            }
            pending.extend(parts(message).iter().filter_map(panel_call));
            if !parts(&kept).is_empty() {
                messages.push(Arc::new(kept));
            }
            continue;
        }
        // Dim projects a single result per ToolResult message.
        if message.role == Role::ToolResult
            && let [
                MessagePart::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                    ..
                },
            ] = parts(message)
            && let Some(name) = pending.remove(tool_use_id.as_str())
        {
            let mut text = tool_text(content);
            if *is_error == Some(true) {
                text = format!("{name} failed. {text}");
            }
            let receipt = block::element(
                "deepchat-context",
                &[("source", "panel")],
                &block::text(&text),
            );
            receipts.push(Arc::new(types::Message::text(Role::User, receipt)));
        } else if changed {
            messages.push(message.clone());
        }
    }
    messages.append(&mut receipts);
    changed.then(|| ModelRequest {
        messages,
        ..request.clone()
    })
}

// Adapt the wire copy for both transports. The original tool error stays on the timeline.
fn encode_tool_errors(request: &mut Arc<ModelRequest>, binding: &SessionBinding) {
    for index in 0..request.messages.len() {
        let message = &request.messages[index];
        if message.role != Role::ToolResult {
            continue;
        }
        let MessageContent::Parts(parts) = &message.content else {
            continue;
        };
        let mut replacements = Vec::new();
        for (part_index, part) in parts.iter().enumerate() {
            if let MessagePart::ToolResult {
                is_error: Some(true),
                content: ToolContent::Text(text),
                ..
            } = part
                && let Some(name) = text
                    .strip_prefix("Unknown tool: ")
                    .and_then(|s| s.split(". ").next())
            {
                replacements.push((part_index, binding.unavailable(name)));
            }
        }
        if !replacements.is_empty() {
            let msg = Arc::make_mut(&mut Arc::make_mut(request).messages[index]);
            if let MessageContent::Parts(parts) = &mut msg.content {
                for (part_index, text) in replacements {
                    if let MessagePart::ToolResult { content, .. } = &mut parts[part_index] {
                        *content = ToolContent::Text(text);
                    }
                }
            }
        }
    }
}

// Encode only the request rendered by Dim, including its own context blocks.
fn wire_messages(request: &ModelRequest) -> Vec<ChatMessageInput> {
    let mut out = Vec::new();
    let system = system_text(request);
    if !system.is_empty() {
        out.push(ChatMessageInput::text("system", system))
    }
    for message in &request.messages {
        let mut text = String::new();
        let mut calls = Vec::new();
        let mut images = Vec::new();
        match &message.content {
            MessageContent::Text(value) => text.push_str(value),
            MessageContent::Parts(parts) => {
                for part in parts {
                    match part {
                        MessagePart::Text { text: value, .. } => text.push_str(value),
                        MessagePart::Image { source } => images.extend(image(source)),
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
                            let mut text = tool_text(content);
                            if let ToolContent::Blocks(parts) = content {
                                let parts: Vec<_> = parts
                                    .iter()
                                    .filter_map(|p| match p {
                                        types::ToolContentBlock::Image { source } => image(source),
                                        _ => None,
                                    })
                                    .collect();
                                text = encode_multimodal_content(&text, &parts);
                            }
                            out.push(ChatMessageInput {
                                role: "tool".into(),
                                content: text,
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
            Role::Assistant if !text.is_empty() || !calls.is_empty() => {
                out.push(ChatMessageInput {
                    role: "assistant".into(),
                    content: text,
                    tool_call_id: None,
                    tool_calls: calls,
                })
            }
            Role::User => out.push(ChatMessageInput::with_parts("user", &text, &images)),
            _ => {}
        }
    }
    out
}

fn image(source: &types::ImageSource) -> Option<Value> {
    let data = source.data.as_ref().or(source.url.as_ref())?;
    Some(json!({"type":"image","mimeType":source.media_type,"data":data}))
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
