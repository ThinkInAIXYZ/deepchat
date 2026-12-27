use crate::files::{detect_mime_type, extract_document};
use crate::llm::{
    ChatMessageInput, LlmStreamChunk, NativeLlmEngine, ToolCallPayload, ToolDefinition,
    encode_multimodal_content,
};
use crate::providers::ProviderCatalogService;
use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::now_ms;
use crate::sessions::{CoreEventSink, SessionService};
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

const MAX_TOOL_LOOP_STEPS: usize = 24;
const RUN_MESSAGE_MAX_TEXT_BYTES: usize = 128 * 1024;

/// Hook callback allowing Wave 4/5 tools & MCP servers to execute directly inside Rust chat turns.
pub type ToolExecutorCallback = Arc<
    dyn Fn(String, String, String, Value) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send>>
        + Send
        + Sync,
>;

pub type ToolListerCallback = Arc<dyn Fn(&str) -> Vec<ToolDefinition> + Send + Sync>;
pub type SystemPromptBuilder = Arc<dyn Fn(&str, &str) -> String + Send + Sync>;
pub type MemoryRecallCallback = Arc<
    dyn Fn(String, String, String) -> Pin<Box<dyn Future<Output = Result<Option<String>, String>> + Send>>
        + Send
        + Sync,
>;
pub type OcrExtractorCallback = Arc<dyn Fn(&Path) -> Result<String, String> + Send + Sync>;
pub type AcpTurnRunner = Arc<
    dyn Fn(String, String, String, Value) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send>>
        + Send
        + Sync,
>;

#[derive(Debug, Clone)]
pub struct ToolInteractionDecision {
    pub approved: bool,
    pub remember_for_session: bool,
    pub response_text: Option<String>,
}

struct PendingInteractionEntry {
    session_id: String,
    remember_key: String,
    permission_request_id: String,
    tx: oneshot::Sender<ToolInteractionDecision>,
}

#[derive(Debug, Clone)]
struct SteeredInputEntry {
    text: String,
    files: Vec<Value>,
    message_id: String,
    pending_input_id: Option<String>,
}

struct ActiveTurn {
    request_id: String,
    submission_id: Option<String>,
    cancel: CancellationToken,
    steered_inputs: Mutex<Vec<SteeredInputEntry>>,
}

#[derive(Debug, Clone)]
struct RunRecord {
    run_id: String,
    session_id: String,
    created_at: i64,
    cursor_seq: u64,
}

/// Unified Rust Chat & Agent Run Engine.
/// Guarantees causal persistence before UI projection, single-process streaming via `NativeLlmEngine`,
/// full multi-step tool loop with permission gates, multimodal attachment encoding, and Zod-strict
/// stream/session/run events.
pub struct ChatService {
    sessions: Arc<SessionService>,
    providers: Arc<ProviderCatalogService>,
    llm: Arc<NativeLlmEngine>,
    events: CoreEventSink,
    ctx: RwLock<Option<Arc<CoreRuntimeContext>>>,
    active_turns: Arc<Mutex<HashMap<String, Arc<ActiveTurn>>>>, // sessionId -> turn
    pending_interactions: Arc<Mutex<HashMap<String, PendingInteractionEntry>>>, // toolCallId -> waiter
    remembered_tools_by_session: Arc<Mutex<HashMap<String, HashSet<String>>>>,
    run_records: Arc<Mutex<HashMap<String, RunRecord>>>, // runId -> record
    tool_executor: RwLock<Option<ToolExecutorCallback>>,
    tool_lister: RwLock<Option<ToolListerCallback>>,
    tool_policy_checker: RwLock<Option<Arc<dyn Fn(&str) -> Option<String> + Send + Sync>>>,
    system_prompt_builder: RwLock<Option<SystemPromptBuilder>>,
    memory_recall: RwLock<Option<MemoryRecallCallback>>,
    ocr_extractor: RwLock<Option<OcrExtractorCallback>>,
    acp_turn_runner: RwLock<Option<AcpTurnRunner>>,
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
            ctx: RwLock::new(None),
            active_turns: Arc::new(Mutex::new(HashMap::new())),
            pending_interactions: Arc::new(Mutex::new(HashMap::new())),
            remembered_tools_by_session: Arc::new(Mutex::new(HashMap::new())),
            run_records: Arc::new(Mutex::new(HashMap::new())),
            tool_executor: RwLock::new(None),
            tool_lister: RwLock::new(None),
            tool_policy_checker: RwLock::new(None),
            system_prompt_builder: RwLock::new(None),
            memory_recall: RwLock::new(None),
            ocr_extractor: RwLock::new(None),
            acp_turn_runner: RwLock::new(None),
        }
    }

    pub fn set_ctx(&self, ctx: Arc<CoreRuntimeContext>) {
        if let Ok(mut g) = self.ctx.write() {
            *g = Some(ctx);
        }
    }

    pub fn set_tool_executor(&self, executor: ToolExecutorCallback) {
        if let Ok(mut g) = self.tool_executor.write() {
            *g = Some(executor);
        }
    }

    pub fn set_tool_lister(&self, lister: ToolListerCallback) {
        if let Ok(mut g) = self.tool_lister.write() {
            *g = Some(lister);
        }
    }

    pub fn set_tool_policy_checker(
        &self,
        checker: Arc<dyn Fn(&str) -> Option<String> + Send + Sync>,
    ) {
        if let Ok(mut g) = self.tool_policy_checker.write() {
            *g = Some(checker);
        }
    }

    pub fn set_system_prompt_builder(&self, builder: SystemPromptBuilder) {
        if let Ok(mut g) = self.system_prompt_builder.write() {
            *g = Some(builder);
        }
    }

    pub fn set_memory_recall(&self, callback: MemoryRecallCallback) {
        if let Ok(mut g) = self.memory_recall.write() {
            *g = Some(callback);
        }
    }

    pub fn set_ocr_extractor(&self, ocr: OcrExtractorCallback) {
        if let Ok(mut g) = self.ocr_extractor.write() {
            *g = Some(ocr);
        }
    }

    pub fn set_acp_turn_runner(&self, runner: AcpTurnRunner) {
        if let Ok(mut g) = self.acp_turn_runner.write() {
            *g = Some(runner);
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
    /// 2. Spawns async `NativeLlmEngine` multi-step tool loop pushing Zod-valid stream/session events.
    pub fn send_message(
        &self,
        session_id: &str,
        raw_content: &Value,
        tools: Vec<ToolDefinition>,
    ) -> Result<Value, String> {
        self.send_message_with_options(session_id, raw_content, tools, None, true)
    }

    fn send_message_with_options(
        &self,
        session_id: &str,
        raw_content: &Value,
        provided_tools: Vec<ToolDefinition>,
        submission_id: Option<String>,
        append_user_message: bool,
    ) -> Result<Value, String> {
        let (user_text, files, inline_items, search_flag, active_skills) =
            parse_send_message_content(raw_content);
        if append_user_message
            && user_text.trim().is_empty()
            && files.is_empty()
            && inline_items.is_empty()
        {
            return Err("message content cannot be empty".into());
        }

        // Persist skills activated via turn payload or composer `/`/`$` inlineItems BEFORE
        // assembling the system prompt so `get_active_skills_prompt` injects their SKILL.md!
        let mut turn_skills = active_skills.clone();
        for item in &inline_items {
            if item.get("type").and_then(Value::as_str) == Some("skill") {
                if let Some(name) = item
                    .get("skillName")
                    .or_else(|| item.get("name"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if !turn_skills.iter().any(|existing| existing == name) {
                        turn_skills.push(name.to_string());
                    }
                }
            }
        }
        if !turn_skills.is_empty() {
            let _ = self.sessions.activate_skills(session_id, &turn_skills);
        }

        let session = self
            .sessions
            .get_session(session_id)?
            .ok_or_else(|| format!("Session not found: {session_id}"))?;
        let agent_id = session["agentId"].as_str().unwrap_or("deepchat").to_string();
        let session_title = session["title"].as_str().unwrap_or("New Chat").to_string();
        let provider_id = session["providerId"].as_str().unwrap_or("").to_string();
        let model_id = session["modelId"].as_str().unwrap_or("").to_string();
        let permission_mode = session["permissionMode"]
            .as_str()
            .unwrap_or("full_access")
            .to_string();
        let gen_settings = session["generationSettings"].clone();
        let disabled_tools: HashSet<String> = session
            .get("disabledAgentTools")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();

        // Step 1: Causal persistence BEFORE any UI projection!
        let mut emitted_messages: Vec<Value> = Vec::new();
        if append_user_message {
            let mut user_payload = json!({
                "text": user_text,
                "files": files,
                "links": [],
                "search": search_flag,
                "think": false,
            });
            if !active_skills.is_empty() {
                user_payload["activeSkills"] = json!(active_skills);
            }
            if !inline_items.is_empty() {
                user_payload["inlineItems"] = Value::Array(inline_items.clone());
            }
            let user_msg = self.sessions.append_message(
                session_id,
                "user",
                &user_payload.to_string(),
                "sent",
                &json!({}),
            )?;
            emitted_messages.push(user_msg);
        }

        let request_id = format!("req-{}", uuid::Uuid::new_v4());
        let assistant_meta = json!({
            "providerId": provider_id,
            "modelId": model_id,
            "provider": provider_id,
            "model": model_id,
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
        emitted_messages.push(assistant_msg);

        // Emit sessions.messages.changed immediately so optimistic UI messages align to DB IDs!
        (self.events)(
            "sessions.messages.changed".into(),
            json!({
                "sessionId": session_id,
                "messages": emitted_messages,
                "version": now_ms(),
            }),
        );

        // Resolve available tools from argument or injected tool_lister, filtering disabled tools
        let effective_tools: Vec<ToolDefinition> = if !provided_tools.is_empty() {
            provided_tools
        } else if let Some(lister) = self.tool_lister.read().ok().and_then(|g| g.clone()) {
            lister(session_id)
        } else {
            Vec::new()
        }
        .into_iter()
        .filter(|t| !disabled_tools.contains(&t.name))
        .collect();

        let effective_params = self.providers.resolve_effective_generation_params(
            &provider_id,
            &model_id,
            &gen_settings,
        );
        let caps = self
            .providers
            .resolve_model_capabilities(&provider_id, &model_id);
        let ocr_extractor = self.ocr_extractor.read().ok().and_then(|g| g.clone());

        // Build clean conversation history from SQLite (NEVER polluting with reasoning or error blocks!)
        let history_rows = self.sessions.list_messages(session_id, 200)?;
        let is_first_turn = history_rows.len() <= 2;
        let session_system_prompt = gen_settings
            .get("systemPrompt")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let system_prompt_builder = self
            .system_prompt_builder
            .read()
            .ok()
            .and_then(|g| g.clone());
        let memory_recall = self.memory_recall.read().ok().and_then(|g| g.clone());

        let mut llm_messages = Vec::new();
        for row in &history_rows {
            if row["id"].as_str() == Some(assistant_msg_id.as_str()) {
                continue;
            }
            let role = row["role"].as_str().unwrap_or("user");
            if role == "user" {
                if let Some(msg) =
                    build_user_history_message(row, caps.vision, ocr_extractor.as_ref())
                {
                    llm_messages.push(msg);
                }
            } else {
                append_assistant_history_messages(row, &mut llm_messages);
            }
        }

        let cancel = CancellationToken::new();
        let turn = Arc::new(ActiveTurn {
            request_id: request_id.clone(),
            submission_id,
            cancel: cancel.clone(),
            steered_inputs: Mutex::new(Vec::new()),
        });
        if let Ok(mut g) = self.active_turns.lock() {
            if let Some(prev) = g.insert(session_id.to_string(), Arc::clone(&turn)) {
                prev.cancel.cancel();
            }
        }
        self.sessions.register_active_run(&request_id, session_id);

        // Emit Zod-valid initial snapshot (`chat.stream.updated` + `chat.stream.activity`)
        let revision = Arc::new(AtomicU64::new(0));
        emit_stream_snapshot(
            &self.events,
            &request_id,
            session_id,
            &assistant_msg_id,
            &provider_id,
            &model_id,
            &revision,
            Vec::new(),
        );

        let sessions = Arc::clone(&self.sessions);
        let llm = Arc::clone(&self.llm);
        let events = Arc::clone(&self.events);
        let active_turns = Arc::clone(&self.active_turns);
        let pending_interactions = Arc::clone(&self.pending_interactions);
        let remembered_tools = Arc::clone(&self.remembered_tools_by_session);
        let run_records = Arc::clone(&self.run_records);
        let tool_executor = self.tool_executor.read().ok().and_then(|g| g.clone());
        let tool_policy_checker = self.tool_policy_checker.read().ok().and_then(|g| g.clone());
        let acp_runner = self.acp_turn_runner.read().ok().and_then(|g| g.clone());
        let sid = session_id.to_string();
        let req_id_clone = request_id.clone();
        let mut msg_id_clone = assistant_msg_id.clone();
        let raw_content_owned = raw_content.clone();
        let prompt_for_title = user_text.clone();

        tokio::spawn(async move {
            let turn_started_ms = now_ms();
            let mut completed_blocks: Vec<Value> = Vec::new();
            let mut current_messages = llm_messages;
            let mut final_status = "sent".to_string();
            let mut failure_error: Option<String> = None;
            let mut total_in = 0u64;
            let mut total_out = 0u64;
            let mut total_cached = 0u64;
            let mut total_cache_write = 0u64;
            let mut total_tool_calls = 0usize;
            let mut provider_rounds = 0usize;

            // Optional ACP turn delegation path
            if provider_id == "acp" {
                if let Some(runner) = acp_runner {
                    match runner(
                        sid.clone(),
                        agent_id.clone(),
                        prompt_for_title.clone(),
                        raw_content_owned,
                    )
                    .await
                    {
                        Ok(reply) => {
                            let ts = now_ms();
                            completed_blocks.push(json!({
                                "id": format!("{msg_id_clone}-c-0"),
                                "type": "content",
                                "content": reply,
                                "status": "success",
                                "timestamp": ts,
                            }));
                            emit_stream_snapshot(
                                &events,
                                &req_id_clone,
                                &sid,
                                &msg_id_clone,
                                &provider_id,
                                &model_id,
                                &revision,
                                completed_blocks.clone(),
                            );
                        }
                        Err(err) => {
                            final_status = "error".into();
                            failure_error = Some(err.clone());
                            completed_blocks.push(json!({
                                "id": format!("{msg_id_clone}-err"),
                                "type": "error",
                                "content": err,
                                "status": "error",
                                "timestamp": now_ms(),
                            }));
                        }
                    }
                    finalize_turn(
                        &sessions,
                        &events,
                        &active_turns,
                        &run_records,
                        &sid,
                        &msg_id_clone,
                        &req_id_clone,
                        &provider_id,
                        &model_id,
                        &session_title,
                        &prompt_for_title,
                        is_first_turn,
                        completed_blocks,
                        &final_status,
                        failure_error.as_deref(),
                        turn_started_ms,
                        total_in,
                        total_out,
                        total_cached,
                        total_cache_write,
                        provider_rounds,
                        total_tool_calls,
                    );
                    return;
                }
            }

            // Standard multi-step DeepChat LLM + tool loop (up to 24 rounds)
            for step in 0..MAX_TOOL_LOOP_STEPS {
                provider_rounds += 1;
                let events_cb = Arc::clone(&events);
                let sid_cb = sid.clone();
                let mid_cb = msg_id_clone.clone();
                let rid_cb = req_id_clone.clone();
                let pid_cb = provider_id.clone();
                let mod_cb = model_id.clone();
                let rev_cb = Arc::clone(&revision);
                let prior_blocks_snapshot = completed_blocks.clone();

                // Automatic memory recall before EACH model request (#2817):
                // Uses the latest consumed user question so tool follow-ups keep the last
                // consumed user question until a new user input (e.g. steer) is consumed.
                let recall_query =
                    select_latest_consumed_user_question(&current_messages).unwrap_or_default();
                let recalled_memory = if let Some(ref recall_cb) = memory_recall {
                    match recall_cb(agent_id.clone(), sid.clone(), recall_query).await {
                        Ok(section) => section.filter(|s| !s.trim().is_empty()),
                        Err(err) => {
                            eprintln!(
                                "[deepchat-core] automatic memory recall failed (non-fatal): {err}"
                            );
                            None
                        }
                    }
                } else {
                    None
                };
                let request_messages = assemble_request_messages(
                    session_system_prompt.as_deref(),
                    system_prompt_builder.as_ref(),
                    &sid,
                    &agent_id,
                    recalled_memory.as_deref(),
                    &current_messages,
                );

                let mut step_text = String::new();
                let mut step_reasoning = String::new();
                let mut step_reasoning_start: Option<i64> = None;
                let mut step_reasoning_end: Option<i64> = None;
                let mut step_text_start: Option<i64> = None;

                let result = llm
                    .stream_chat(
                        &provider_id,
                        &model_id,
                        &request_messages,
                        &effective_tools,
                        &effective_params,
                        cancel.clone(),
                        |chunk| match chunk {
                            LlmStreamChunk::ReasoningDelta(d) => {
                                let ts = now_ms();
                                if step_reasoning_start.is_none() {
                                    step_reasoning_start = Some(ts);
                                }
                                step_reasoning_end = Some(ts);
                                step_reasoning.push_str(&d);
                                let r_start = step_reasoning_start.unwrap_or(ts);
                                let r_end = step_reasoning_end.unwrap_or(ts);

                                let mut live_blocks = prior_blocks_snapshot.clone();
                                live_blocks.push(json!({
                                    "id": format!("{mid_cb}-r-{step}"),
                                    "type": "reasoning_content",
                                    "content": step_reasoning,
                                    "status": "loading",
                                    "timestamp": r_start,
                                    "reasoning_time": { "start": r_start, "end": r_end },
                                }));
                                emit_stream_snapshot(
                                    &events_cb,
                                    &rid_cb,
                                    &sid_cb,
                                    &mid_cb,
                                    &pid_cb,
                                    &mod_cb,
                                    &rev_cb,
                                    live_blocks,
                                );
                            }
                            LlmStreamChunk::TextDelta(d) => {
                                let ts = now_ms();
                                if step_text_start.is_none() {
                                    step_text_start = Some(ts);
                                }
                                step_text.push_str(&d);

                                let mut live_blocks = prior_blocks_snapshot.clone();
                                if !step_reasoning.is_empty() {
                                    let r_start = step_reasoning_start.unwrap_or(ts);
                                    let r_end = step_reasoning_end.unwrap_or(r_start);
                                    live_blocks.push(json!({
                                        "id": format!("{mid_cb}-r-{step}"),
                                        "type": "reasoning_content",
                                        "content": step_reasoning,
                                        "status": "success",
                                        "timestamp": r_start,
                                        "reasoning_time": { "start": r_start, "end": r_end },
                                    }));
                                }
                                live_blocks.push(json!({
                                    "id": format!("{mid_cb}-c-{step}"),
                                    "type": "content",
                                    "content": step_text,
                                    "status": "loading",
                                    "timestamp": step_text_start.unwrap_or(ts),
                                }));
                                emit_stream_snapshot(
                                    &events_cb,
                                    &rid_cb,
                                    &sid_cb,
                                    &mid_cb,
                                    &pid_cb,
                                    &mod_cb,
                                    &rev_cb,
                                    live_blocks,
                                );
                            }
                            _ => {}
                        },
                    )
                    .await;

                // Record lightweight request trace for message traces / tape inspector
                sessions.record_message_trace(
                    &msg_id_clone,
                    &sid,
                    &provider_id,
                    &model_id,
                    (step + 1) as i64,
                    &format!("provider://{provider_id}/{model_id}"),
                    "{}",
                    &json!({
                        "model": model_id,
                        "messageCount": request_messages.len(),
                        "toolCount": effective_tools.len(),
                        "step": step + 1,
                    })
                    .to_string(),
                );

                match result {
                    Ok(completion) => {
                        total_in += completion.usage.prompt_tokens;
                        total_out += completion.usage.completion_tokens;
                        total_cached += completion.usage.cached_tokens.unwrap_or(0);
                        total_cache_write += completion.usage.cache_write_tokens.unwrap_or(0);

                        let step_done_ts = now_ms();
                        if !completion.reasoning.is_empty() {
                            let r_start = step_reasoning_start.unwrap_or(step_done_ts);
                            let r_end = step_reasoning_end.unwrap_or(step_done_ts).max(r_start);
                            completed_blocks.push(json!({
                                "id": format!("{msg_id_clone}-r-{step}"),
                                "type": "reasoning_content",
                                "content": completion.reasoning,
                                "status": "success",
                                "timestamp": r_start,
                                "reasoning_time": { "start": r_start, "end": r_end },
                            }));
                        }
                        if !completion.text.is_empty() {
                            completed_blocks.push(json!({
                                "id": format!("{msg_id_clone}-c-{step}"),
                                "type": "content",
                                "content": completion.text,
                                "status": "success",
                                "timestamp": step_text_start.unwrap_or(step_done_ts),
                            }));
                        }

                        if completion.tool_calls.is_empty() {
                            // If a user steered mid-stream while the model was producing its answer,
                            // finalize the pre-steer assistant message, flip steered receipt unread -> read,
                            // start a fresh assistant message chronologically after the steered user message,
                            // and continue the loop so the model addresses it!
                            let consumed_steer = drain_and_mark_steered_inputs(
                                &turn,
                                &sessions,
                                &events,
                                &sid,
                                &req_id_clone,
                                &provider_id,
                                &model_id,
                                &revision,
                                caps.vision,
                                ocr_extractor.as_ref(),
                                &mut msg_id_clone,
                                &mut completed_blocks,
                                &mut current_messages,
                                if !completion.text.is_empty() {
                                    Some(completion.text.as_str())
                                } else {
                                    None
                                },
                            );
                            if consumed_steer {
                                continue;
                            }
                            emit_stream_snapshot(
                                &events,
                                &req_id_clone,
                                &sid,
                                &msg_id_clone,
                                &provider_id,
                                &model_id,
                                &revision,
                                completed_blocks.clone(),
                            );
                            break;
                        }

                        current_messages.push(ChatMessageInput {
                            role: "assistant".into(),
                            content: completion.text.clone(),
                            tool_call_id: None,
                            tool_calls: completion.tool_calls.clone(),
                        });

                        for (tc_idx, tc) in completion.tool_calls.iter().enumerate() {
                            total_tool_calls += 1;
                            let policy = tool_policy_checker
                                .as_ref()
                                .and_then(|checker| checker(&tc.name));
                            let remember_key =
                                tool_approval_remember_key(&tc.name, &tc.arguments);
                            let already_remembered = remembered_tools
                                .lock()
                                .ok()
                                .and_then(|g| g.get(&sid).map(|s| s.contains(&remember_key)))
                                .unwrap_or(false);
                            let block_id = format!("{msg_id_clone}-tc-{step}-{tc_idx}");
                            let tc_started_ts = now_ms();

                            if policy.as_deref() == Some("deny") {
                                let denied_msg = "Tool call denied by plugin policy".to_string();
                                completed_blocks.push(json!({
                                    "id": block_id,
                                    "type": "tool_call",
                                    "status": "denied",
                                    "timestamp": tc_started_ts,
                                    "tool_call": {
                                        "id": tc.id,
                                        "name": tc.name,
                                        "params": tc.arguments,
                                        "response": denied_msg,
                                    }
                                }));
                                emit_stream_snapshot(
                                    &events,
                                    &req_id_clone,
                                    &sid,
                                    &msg_id_clone,
                                    &provider_id,
                                    &model_id,
                                    &revision,
                                    completed_blocks.clone(),
                                );
                                current_messages.push(ChatMessageInput {
                                    role: "tool".into(),
                                    content: denied_msg,
                                    tool_call_id: Some(tc.id.clone()),
                                    tool_calls: Vec::new(),
                                });
                                continue;
                            }

                            let needs_approval = match policy.as_deref() {
                                Some("allow") => false,
                                Some("ask") => permission_mode == "default" && !already_remembered,
                                _ => {
                                    permission_mode == "default"
                                        && !is_read_only_tool(&tc.name)
                                        && !already_remembered
                                }
                            };

                            let approved = if !needs_approval {
                                true
                            } else {
                                let decision = request_tool_approval(
                                    &pending_interactions,
                                    &events,
                                    &req_id_clone,
                                    &sid,
                                    &msg_id_clone,
                                    &provider_id,
                                    &model_id,
                                    &revision,
                                    &completed_blocks,
                                    tc,
                                    &cancel,
                                )
                                .await;
                                if decision.approved && decision.remember_for_session {
                                    if let Ok(mut g) = remembered_tools.lock() {
                                        g.entry(sid.clone())
                                            .or_default()
                                            .insert(remember_key.clone());
                                    }
                                }
                                decision.approved
                            };

                            if !approved {
                                let denied_msg = "Tool call denied by user".to_string();
                                completed_blocks.push(json!({
                                    "id": block_id,
                                    "type": "tool_call",
                                    "status": "denied",
                                    "timestamp": tc_started_ts,
                                    "tool_call": {
                                        "id": tc.id,
                                        "name": tc.name,
                                        "params": tc.arguments,
                                        "response": denied_msg,
                                    }
                                }));
                                emit_stream_snapshot(
                                    &events,
                                    &req_id_clone,
                                    &sid,
                                    &msg_id_clone,
                                    &provider_id,
                                    &model_id,
                                    &revision,
                                    completed_blocks.clone(),
                                );
                                current_messages.push(ChatMessageInput {
                                    role: "tool".into(),
                                    content: denied_msg,
                                    tool_call_id: Some(tc.id.clone()),
                                    tool_calls: Vec::new(),
                                });
                                continue;
                            }

                            // Emit live loading tool_call block while executing!
                            let mut running_snapshot = completed_blocks.clone();
                            running_snapshot.push(json!({
                                "id": block_id,
                                "type": "tool_call",
                                "status": "loading",
                                "timestamp": tc_started_ts,
                                "tool_call": {
                                    "id": tc.id,
                                    "name": tc.name,
                                    "params": tc.arguments,
                                }
                            }));
                            emit_stream_snapshot(
                                &events,
                                &req_id_clone,
                                &sid,
                                &msg_id_clone,
                                &provider_id,
                                &model_id,
                                &revision,
                                running_snapshot,
                            );

                            let (tool_status, tool_output) = if let Some(exec) = &tool_executor {
                                let args_val: Value = serde_json::from_str(&tc.arguments)
                                    .unwrap_or_else(|_| json!({}));
                                match exec(sid.clone(), tc.id.clone(), tc.name.clone(), args_val)
                                    .await
                                {
                                    Ok(out) => ("success", out),
                                    Err(err) => ("error", format!("Tool error: {err}")),
                                }
                            } else {
                                (
                                    "error",
                                    format!("Tool `{}` is not registered in this runtime", tc.name),
                                )
                            };

                            let (display_output, llm_tool_content) =
                                if tool_status == "success" {
                                    let (clean_text, images) =
                                        extract_tool_result_images(&tc.name, &tool_output);
                                    if images.is_empty() {
                                        (clean_text.clone(), clean_text)
                                    } else if caps.vision {
                                        let parts: Vec<Value> = images
                                            .into_iter()
                                            .map(|(mime, b64)| {
                                                json!({
                                                    "type": "image",
                                                    "mimeType": mime,
                                                    "data": b64,
                                                })
                                            })
                                            .collect();
                                        (
                                            clean_text.clone(),
                                            crate::llm::encode_multimodal_content(&clean_text, &parts),
                                        )
                                    } else {
                                        let note = format!(
                                            "{clean_text}\nNote: The current model cannot view images. Do not guess visual coordinates without a vision-capable model."
                                        );
                                        (clean_text, note)
                                    }
                                } else {
                                    (tool_output.clone(), tool_output)
                                };

                            completed_blocks.push(json!({
                                "id": block_id,
                                "type": "tool_call",
                                "status": tool_status,
                                "timestamp": tc_started_ts,
                                "tool_call": {
                                    "id": tc.id,
                                    "name": tc.name,
                                    "params": tc.arguments,
                                    "response": display_output,
                                }
                            }));
                            emit_stream_snapshot(
                                &events,
                                &req_id_clone,
                                &sid,
                                &msg_id_clone,
                                &provider_id,
                                &model_id,
                                &revision,
                                completed_blocks.clone(),
                            );

                            current_messages.push(ChatMessageInput {
                                role: "tool".into(),
                                content: llm_tool_content,
                                tool_call_id: Some(tc.id.clone()),
                                tool_calls: Vec::new(),
                            });
                        }

                        // Drain any live user steering messages injected mid-turn and mark them read!
                        let _ = drain_and_mark_steered_inputs(
                            &turn,
                            &sessions,
                            &events,
                            &sid,
                            &req_id_clone,
                            &provider_id,
                            &model_id,
                            &revision,
                            caps.vision,
                            ocr_extractor.as_ref(),
                            &mut msg_id_clone,
                            &mut completed_blocks,
                            &mut current_messages,
                            None,
                        );
                    }
                    Err(err) => {
                        if err == "cancelled" {
                            // Preserve any partial text/reasoning accumulated before cancel
                            let ts = now_ms();
                            if !step_reasoning.is_empty() {
                                let r_start = step_reasoning_start.unwrap_or(ts);
                                let r_end = step_reasoning_end.unwrap_or(ts).max(r_start);
                                completed_blocks.push(json!({
                                    "id": format!("{msg_id_clone}-r-{step}"),
                                    "type": "reasoning_content",
                                    "content": step_reasoning,
                                    "status": "success",
                                    "timestamp": r_start,
                                    "reasoning_time": { "start": r_start, "end": r_end },
                                }));
                            }
                            if !step_text.is_empty() {
                                completed_blocks.push(json!({
                                    "id": format!("{msg_id_clone}-c-{step}"),
                                    "type": "content",
                                    "content": step_text,
                                    "status": "success",
                                    "timestamp": step_text_start.unwrap_or(ts),
                                }));
                            }
                            final_status = "sent".into();
                        } else {
                            final_status = "error".into();
                            failure_error = Some(err.clone());
                            completed_blocks.push(json!({
                                "id": format!("{msg_id_clone}-err-{step}"),
                                "type": "error",
                                "content": err,
                                "status": "error",
                                "timestamp": now_ms(),
                            }));
                        }
                        break;
                    }
                }
            }

            finalize_turn(
                &sessions,
                &events,
                &active_turns,
                &run_records,
                &sid,
                &msg_id_clone,
                &req_id_clone,
                &provider_id,
                &model_id,
                &session_title,
                &prompt_for_title,
                is_first_turn,
                completed_blocks,
                &final_status,
                failure_error.as_deref(),
                turn_started_ms,
                total_in,
                total_out,
                total_cached,
                total_cache_write,
                provider_rounds,
                total_tool_calls,
            );
        });

        Ok(json!({
            "accepted": true,
            "requestId": request_id,
            "messageId": assistant_msg_id,
        }))
    }

    /// Steers an active turn by appending the user message immediately with an unread receipt
    /// (`inputReceipt: { mode: "steer", readAt: null }`) and queueing it into the running loop.
    /// When the loop drains the entry before the next LLM round, `readAt` is stamped and broadcast.
    pub fn steer_active_turn(
        &self,
        session_id: &str,
        content: &Value,
        pending_input_id: Option<&str>,
    ) -> Result<Value, String> {
        let (text, files, inline_items, search_flag, active_skills) =
            parse_send_message_content(content);
        if text.trim().is_empty() && files.is_empty() && inline_items.is_empty() {
            return Err("steer content cannot be empty".into());
        }
        let turn = self
            .active_turns
            .lock()
            .ok()
            .and_then(|g| g.get(session_id).cloned());
        let Some(t) = turn else {
            return Ok(json!({ "accepted": false, "message": Value::Null }));
        };

        let mut user_payload = json!({
            "text": text,
            "files": files,
            "links": [],
            "search": search_flag,
            "think": false,
        });
        if !active_skills.is_empty() {
            user_payload["activeSkills"] = json!(active_skills);
        }
        if !inline_items.is_empty() {
            user_payload["inlineItems"] = Value::Array(inline_items);
        }
        let meta = json!({
            "inputReceipt": {
                "mode": "steer",
                "readAt": Value::Null,
            }
        });
        let msg = self.sessions.append_message(
            session_id,
            "user",
            &user_payload.to_string(),
            "sent",
            &meta,
        )?;
        let message_id = msg["id"].as_str().unwrap_or("").to_string();

        if let Ok(mut q) = t.steered_inputs.lock() {
            q.push(SteeredInputEntry {
                text,
                files,
                message_id: message_id.clone(),
                pending_input_id: pending_input_id.map(String::from),
            });
        }

        (self.events)(
            "sessions.messages.changed".into(),
            json!({
                "sessionId": session_id,
                "messages": [&msg],
                "version": now_ms(),
            }),
        );
        Ok(json!({ "accepted": true, "message": msg }))
    }

    pub fn regenerate_turn(
        &self,
        session_id: &str,
        target_message_id: Option<&str>,
    ) -> Result<Value, String> {
        let msgs = self.sessions.list_messages(session_id, 500)?;
        let last_user_text = if let Some(mid) = target_message_id {
            msgs.iter()
                .find(|m| m["id"].as_str() == Some(mid))
                .map(crate::files::extract_message_display_text)
                .unwrap_or_default()
        } else {
            msgs.iter()
                .rev()
                .find(|m| m["role"].as_str() == Some("user"))
                .map(crate::files::extract_message_display_text)
                .unwrap_or_default()
        };
        self.send_message_with_options(session_id, &json!(last_user_text), Vec::new(), None, false)
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        match route {
            "chat.sendMessage" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let content = input.get("content").unwrap_or(&Value::Null);
                let sub_id = input
                    .get("submissionId")
                    .and_then(Value::as_str)
                    .map(String::from);
                Some(self.send_message_with_options(sid, content, Vec::new(), sub_id, true))
            }
            "chat.regenerate" | "chat.retryFromUserMessage" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let mid = input.get("messageId").and_then(Value::as_str);
                Some(self.regenerate_turn(sid, mid))
            }
            "chat.steerActiveTurn" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let content = input.get("content").unwrap_or(&Value::Null);
                Some(self.steer_active_turn(sid, content, None))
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
                        let key = g
                            .iter()
                            .find(|(_, v)| v.request_id == r)
                            .map(|(k, _)| k.clone());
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
            "chat.cancelSubmission" => {
                let sub_id = input
                    .get("submissionId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let mut cancelled = false;
                if !sub_id.is_empty() {
                    if let Ok(mut g) = self.active_turns.lock() {
                        let key = g
                            .iter()
                            .find(|(_, v)| v.submission_id.as_deref() == Some(sub_id))
                            .map(|(k, _)| k.clone());
                        if let Some(k) = key {
                            if let Some(t) = g.remove(&k) {
                                t.cancel.cancel();
                                cancelled = true;
                            }
                        }
                    }
                }
                Some(Ok(json!({ "cancelled": cancelled })))
            }
            "chat.respondToolInteraction" => {
                let tc_id = input.get("toolCallId").and_then(Value::as_str).unwrap_or("");
                let resp = input.get("response").cloned().unwrap_or_else(|| json!({}));
                let kind = resp.get("kind").and_then(Value::as_str).unwrap_or("");
                let perm_req_id = resp.get("permissionRequestId").and_then(Value::as_str);

                let (approved, remember, response_text, waiting_for_user) = match kind {
                    "permission" => {
                        let granted = resp
                            .get("granted")
                            .or_else(|| resp.get("approved"))
                            .or_else(|| resp.get("allow"))
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let rem = resp.get("remember").and_then(Value::as_bool).unwrap_or(false);
                        (granted, rem, None, false)
                    }
                    "question_option" => {
                        let txt = resp
                            .get("answers")
                            .map(|v| v.to_string())
                            .or_else(|| {
                                resp.get("optionLabel")
                                    .and_then(Value::as_str)
                                    .map(String::from)
                            });
                        (true, false, txt, false)
                    }
                    "question_custom" => {
                        let txt = resp
                            .get("answerText")
                            .or_else(|| resp.get("text"))
                            .and_then(Value::as_str)
                            .map(String::from);
                        (true, false, txt, false)
                    }
                    "question_other" => (false, false, None, true),
                    "question_skip" => (false, false, None, false),
                    _ => {
                        let granted = resp
                            .get("granted")
                            .or_else(|| resp.get("approved"))
                            .or_else(|| resp.get("allow"))
                            .and_then(Value::as_bool)
                            .unwrap_or(kind == "approve");
                        let rem = resp.get("remember").and_then(Value::as_bool).unwrap_or(false);
                        let txt = resp.get("text").and_then(Value::as_str).map(String::from);
                        (granted, rem, txt, false)
                    }
                };

                let entry_opt = self.pending_interactions.lock().ok().and_then(|mut g| {
                    if let Some(e) = g.remove(tc_id) {
                        return Some(e);
                    }
                    if let Some(pid) = perm_req_id {
                        let found_key = g
                            .iter()
                            .find(|(_, e)| e.permission_request_id == pid)
                            .map(|(k, _)| k.clone());
                        if let Some(k) = found_key {
                            return g.remove(&k);
                        }
                    }
                    None
                });

                let resumed = if let Some(entry) = entry_opt {
                    if approved && remember {
                        if let Ok(mut g) = self.remembered_tools_by_session.lock() {
                            g.entry(entry.session_id)
                                .or_default()
                                .insert(entry.remember_key);
                        }
                    }
                    let _ = entry.tx.send(ToolInteractionDecision {
                        approved,
                        remember_for_session: remember,
                        response_text,
                    });
                    true
                } else {
                    false
                };

                let mut out = json!({
                    "accepted": true,
                    "resumed": resumed,
                    "handledInline": resumed && !waiting_for_user,
                });
                if waiting_for_user {
                    out["waitingForUserMessage"] = json!(true);
                }
                Some(Ok(out))
            }
            "chat.dismissToolInteraction" => {
                let tc_id = input.get("toolCallId").and_then(Value::as_str).unwrap_or("");
                let dismissed = self
                    .pending_interactions
                    .lock()
                    .ok()
                    .and_then(|mut g| g.remove(tc_id))
                    .map(|entry| {
                        let _ = entry.tx.send(ToolInteractionDecision {
                            approved: false,
                            remember_for_session: false,
                            response_text: None,
                        });
                        true
                    })
                    .unwrap_or(false);
                Some(Ok(json!({ "dismissed": dismissed })))
            }
            "sessions.runDetached" => Some(self.handle_sessions_run_detached(input)),
            "runs.cancel" => Some(self.handle_runs_cancel(input)),
            "runs.get" => Some(self.handle_runs_get(input)),
            "runs.list" => Some(self.handle_runs_list()),
            "events.subscribe" => Some(self.handle_events_subscribe(input)),
            _ => None,
        }
    }

    fn handle_sessions_run_detached(&self, input: &Value) -> Result<Value, String> {
        let prompt = input.get("prompt").and_then(Value::as_str).unwrap_or("");
        let agent_id = input
            .get("agentId")
            .and_then(Value::as_str)
            .unwrap_or("deepchat");
        let title = input
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("Detached Run");
        let project_dir = input.get("projectDir").and_then(Value::as_str);
        let provider_id = input.get("providerId").and_then(Value::as_str).unwrap_or("");
        let model_id = input.get("modelId").and_then(Value::as_str).unwrap_or("");

        let sess = self.sessions.create_session(
            agent_id,
            title,
            project_dir,
            provider_id,
            model_id,
            false,
        )?;
        let sid = sess["id"].as_str().unwrap_or("").to_string();

        // Apply optional systemPrompt / activeSkills / disabledAgentTools & mark cli_run metadata
        let sys_prompt = input.get("systemPrompt").and_then(Value::as_str);
        let active_skills: Option<Vec<String>> = input
            .get("activeSkills")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect());
        let disabled_tools: Option<Vec<String>> = input
            .get("disabledAgentTools")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect());
        let _ = self.sessions.apply_detached_run_options(
            &sid,
            sys_prompt,
            active_skills.as_deref(),
            disabled_tools.as_deref(),
        );

        let sent = self.send_message(&sid, &json!(prompt), Vec::new())?;
        let created_at = now_ms();
        let req_id = sent["requestId"].as_str().map(String::from);
        let msg_id = sent["messageId"].as_str().map(String::from);
        let run_id = req_id
            .clone()
            .unwrap_or_else(|| format!("run-{}", uuid::Uuid::new_v4().simple()));

        if let Ok(mut g) = self.run_records.lock() {
            g.insert(
                run_id.clone(),
                RunRecord {
                    run_id: run_id.clone(),
                    session_id: sid.clone(),
                    created_at,
                    cursor_seq: 1,
                },
            );
        }

        (self.events)(
            "runs.created".into(),
            json!({
                "runId": run_id,
                "sessionId": sid,
                "status": "generating",
                "createdAt": created_at,
            }),
        );
        (self.events)(
            "runs.turn.accepted".into(),
            json!({
                "runId": run_id,
                "sessionId": sid,
                "requestId": req_id,
                "messageId": msg_id,
                "acceptedAt": created_at,
            }),
        );

        Ok(json!({
            "runId": run_id,
            "sessionId": sid,
            "status": "generating",
            "requestId": sent["requestId"],
            "messageId": sent["messageId"],
            "createdAt": created_at,
        }))
    }

    fn handle_runs_cancel(&self, input: &Value) -> Result<Value, String> {
        let run_id = input.get("runId").and_then(Value::as_str).unwrap_or("");
        let mut cancelled = false;
        let mut session_id = self
            .run_records
            .lock()
            .ok()
            .and_then(|g| g.get(run_id).map(|r| r.session_id.clone()))
            .unwrap_or_else(|| run_id.to_string());

        if let Ok(mut g) = self.active_turns.lock() {
            let key = g
                .iter()
                .find(|(sid, v)| v.request_id == run_id || sid.as_str() == session_id.as_str())
                .map(|(k, _)| k.clone());
            if let Some(k) = key {
                session_id = k.clone();
                if let Some(t) = g.remove(&k) {
                    t.cancel.cancel();
                    cancelled = true;
                }
            }
        }
        if cancelled {
            (self.events)(
                "runs.cancel.requested".into(),
                json!({
                    "runId": run_id,
                    "sessionId": session_id,
                    "requestedAt": now_ms(),
                }),
            );
        }
        let status = self.sessions.get_session_status(&session_id);
        Ok(json!({
            "runId": run_id,
            "cancelRequested": cancelled,
            "status": status,
        }))
    }

    fn handle_runs_get(&self, input: &Value) -> Result<Value, String> {
        let run_id = input.get("runId").and_then(Value::as_str).unwrap_or("");
        let limit = input
            .get("limit")
            .and_then(Value::as_i64)
            .unwrap_or(50)
            .clamp(1, 100);
        let cursor_seq = input.pointer("/cursor/orderSeq").and_then(Value::as_i64);
        let cursor_id = input.pointer("/cursor/id").and_then(Value::as_str);

        let rec_opt = self
            .run_records
            .lock()
            .ok()
            .and_then(|g| g.get(run_id).cloned());
        let sid = rec_opt
            .as_ref()
            .map(|r| r.session_id.clone())
            .unwrap_or_else(|| run_id.to_string());

        let sess = self.sessions.get_session(&sid)?;
        let (agent_id, title, status, provider_id, model_id, created_at, updated_at) =
            if let Some(s) = sess {
                (
                    s["agentId"].as_str().unwrap_or("deepchat").to_string(),
                    s["title"].as_str().unwrap_or("Run").to_string(),
                    s["status"].as_str().unwrap_or("idle").to_string(),
                    s["providerId"].as_str().unwrap_or("").to_string(),
                    s["modelId"].as_str().unwrap_or("").to_string(),
                    s["createdAt"].as_i64().unwrap_or_else(now_ms),
                    s["updatedAt"].as_i64().unwrap_or_else(now_ms),
                )
            } else {
                let now = now_ms();
                (
                    "deepchat".into(),
                    "Run".into(),
                    "idle".into(),
                    String::new(),
                    String::new(),
                    rec_opt.as_ref().map(|r| r.created_at).unwrap_or(now),
                    now,
                )
            };

        let awaiting = self
            .pending_interactions
            .lock()
            .map(|g| g.values().any(|e| e.session_id == sid))
            .unwrap_or(false);
        let is_running = self
            .active_turns
            .lock()
            .map(|g| g.contains_key(&sid))
            .unwrap_or(false);
        let phase = if awaiting {
            "awaiting_interaction"
        } else if is_running || status == "generating" {
            "running"
        } else {
            "terminal"
        };

        let page = self
            .sessions
            .list_messages_page(&sid, cursor_seq, cursor_id, limit)?;
        let raw_msgs = page["messages"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let messages: Vec<Value> = raw_msgs
            .iter()
            .map(|m| {
                let plain = crate::files::extract_message_display_text(m);
                let (bounded, truncated) = truncate_utf8_bytes(&plain, RUN_MESSAGE_MAX_TEXT_BYTES);
                json!({
                    "id": m["id"],
                    "role": m["role"],
                    "status": m["status"],
                    "text": bounded,
                    "textTruncated": truncated,
                    "createdAt": m["createdAt"],
                    "updatedAt": m["updatedAt"],
                })
            })
            .collect();

        Ok(json!({
            "runId": run_id,
            "sessionId": sid,
            "agentId": agent_id,
            "title": title,
            "status": status,
            "phase": phase,
            "providerId": provider_id,
            "modelId": model_id,
            "createdAt": created_at,
            "updatedAt": updated_at,
            "messages": messages,
            "nextCursor": page["nextCursor"],
            "hasMore": page["hasMore"],
        }))
    }

    fn handle_runs_list(&self) -> Result<Value, String> {
        let records: Vec<RunRecord> = self
            .run_records
            .lock()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default();
        let mut runs = Vec::new();
        for rec in records {
            if let Ok(snap) = self.handle_runs_get(&json!({ "runId": rec.run_id, "limit": 10 })) {
                runs.push(snap);
            }
        }
        Ok(json!({ "runs": runs }))
    }

    fn handle_events_subscribe(&self, input: &Value) -> Result<Value, String> {
        let run_id = input.get("runId").and_then(Value::as_str).unwrap_or("");
        let safe_prefix = sanitize_cursor_prefix(run_id);
        let seq = self
            .run_records
            .lock()
            .ok()
            .and_then(|mut g| {
                g.get_mut(run_id).map(|r| {
                    r.cursor_seq += 1;
                    r.cursor_seq
                })
            })
            .unwrap_or(0);
        // Must strictly match `/^[A-Za-z0-9_-]+:(?:0|[1-9][0-9]*)$/`!
        let cursor = format!("{safe_prefix}:{seq}");
        Ok(json!({
            "runId": run_id,
            "lastCursor": cursor,
        }))
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_stream_snapshot(
    events: &CoreEventSink,
    request_id: &str,
    session_id: &str,
    message_id: &str,
    provider_id: &str,
    model_id: &str,
    revision: &Arc<AtomicU64>,
    blocks: Vec<Value>,
) {
    let rev = revision.fetch_add(1, Ordering::SeqCst);
    let mut payload = json!({
        "kind": "snapshot",
        "requestId": request_id,
        "sessionId": session_id,
        "messageId": message_id,
        "updatedAt": now_ms(),
        "revision": rev,
        "blocks": blocks,
    });
    if !provider_id.is_empty() {
        payload["providerId"] = json!(provider_id);
    }
    if !model_id.is_empty() {
        payload["modelId"] = json!(model_id);
    }
    (events)("chat.stream.updated".into(), payload);
    (events)(
        "chat.stream.activity".into(),
        json!({ "sessionId": session_id }),
    );
}

#[allow(clippy::too_many_arguments)]
fn finalize_turn(
    sessions: &Arc<SessionService>,
    events: &CoreEventSink,
    active_turns: &Arc<Mutex<HashMap<String, Arc<ActiveTurn>>>>,
    run_records: &Arc<Mutex<HashMap<String, RunRecord>>>,
    sid: &str,
    msg_id: &str,
    req_id: &str,
    provider_id: &str,
    model_id: &str,
    session_title: &str,
    prompt_for_title: &str,
    is_first_turn: bool,
    final_blocks: Vec<Value>,
    final_status: &str,
    failure_error: Option<&str>,
    turn_started_ms: i64,
    total_in: u64,
    total_out: u64,
    total_cached: u64,
    total_cache_write: u64,
    provider_rounds: usize,
    total_tool_calls: usize,
) {
    let completed_at = now_ms();
    let content_serialized = serde_json::to_string(&final_blocks).unwrap_or_else(|_| "[]".into());
    let final_meta = json!({
        "provider": provider_id,
        "model": model_id,
        "providerId": provider_id,
        "modelId": model_id,
        "requestId": req_id,
        "inputTokens": total_in,
        "outputTokens": total_out,
        "totalTokens": total_in + total_out,
        "cachedInputTokens": total_cached,
        "cacheWriteInputTokens": total_cache_write,
        "providerRounds": provider_rounds,
        "toolCalls": total_tool_calls,
        "generationTime": (completed_at - turn_started_ms).max(0),
        "runOutcome": if failure_error.is_some() { "error" } else { "completed" },
    });
    let _ = sessions.update_message_content(msg_id, &content_serialized, final_status, Some(&final_meta));
    if total_in > 0 || total_out > 0 {
        sessions.record_usage(msg_id, sid, provider_id, model_id, total_in, total_out, total_cached);
    }

    if let Ok(Some(updated_msg)) = sessions.get_message(msg_id) {
        (events)(
            "sessions.messages.changed".into(),
            json!({
                "sessionId": sid,
                "messages": [updated_msg],
                "version": completed_at,
            }),
        );
    }

    // Auto-title after first successful turn if title is still placeholder
    if is_first_turn
        && failure_error.is_none()
        && matches!(session_title, "" | "New Chat" | "Untitled" | "Detached Run")
    {
        let auto_title = build_concise_title(prompt_for_title);
        if !auto_title.is_empty() && auto_title != session_title {
            let _ = sessions.update_session_title(sid, &auto_title);
        }
    }

    if let Ok(mut g) = run_records.lock() {
        if let Some(rec) = g.get_mut(req_id) {
            rec.cursor_seq += 1;
        }
    }

    if let Some(err_msg) = failure_error {
        sessions.set_session_status(sid, "error");
        (events)(
            "chat.stream.failed".into(),
            json!({
                "requestId": req_id,
                "sessionId": sid,
                "messageId": msg_id,
                "failedAt": completed_at,
                "error": err_msg,
            }),
        );
        if run_records.lock().map(|g| g.contains_key(req_id)).unwrap_or(false) {
            (events)(
                "runs.turn.failed".into(),
                json!({
                    "runId": req_id,
                    "sessionId": sid,
                    "failedAt": completed_at,
                    "error": err_msg.chars().take(4096).collect::<String>(),
                }),
            );
        }
    } else {
        (events)(
            "chat.stream.completed".into(),
            json!({
                "requestId": req_id,
                "sessionId": sid,
                "messageId": msg_id,
                "completedAt": completed_at,
            }),
        );
    }

    sessions.finish_active_run(req_id);
    if let Ok(mut g) = active_turns.lock() {
        if g.get(sid).is_some_and(|t| t.request_id == req_id) {
            g.remove(sid);
        }
    }

    // Automatically drain the next queued pending input on a fresh task tick once this turn
    // settles cleanly, guaranteeing Turn 1 completion events flush cleanly before Turn 2 starts.
    if failure_error.is_none() && final_status != "cancelled" {
        let sessions_next = Arc::clone(sessions);
        let sid_next = sid.to_string();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                let _ = sessions_next.trigger_next_pending_queue_item(&sid_next);
            });
        } else {
            let _ = sessions.trigger_next_pending_queue_item(sid);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn drain_and_mark_steered_inputs(
    turn: &Arc<ActiveTurn>,
    sessions: &Arc<SessionService>,
    events: &CoreEventSink,
    sid: &str,
    req_id: &str,
    provider_id: &str,
    model_id: &str,
    revision: &Arc<AtomicU64>,
    supports_vision: bool,
    ocr_extractor: Option<&OcrExtractorCallback>,
    current_assistant_msg_id: &mut String,
    completed_blocks: &mut Vec<Value>,
    current_messages: &mut Vec<ChatMessageInput>,
    preceding_assistant_text: Option<&str>,
) -> bool {
    let steered: Vec<SteeredInputEntry> = turn
        .steered_inputs
        .lock()
        .map(|mut g| g.drain(..).collect())
        .unwrap_or_default();
    if steered.is_empty() {
        return false;
    }

    if let Some(assistant_text) = preceding_assistant_text {
        if !assistant_text.trim().is_empty() {
            current_messages.push(ChatMessageInput::text("assistant", assistant_text));
        }
    }

    let read_at = now_ms();
    let mut updated_msgs = Vec::new();

    // 1. Settle the pre-steer assistant message in-place so tool calls / text stay chronologically
    //    above the steered user message.
    let pre_steer_content =
        serde_json::to_string(completed_blocks).unwrap_or_else(|_| "[]".into());
    let pre_steer_meta = json!({
        "provider": provider_id,
        "model": model_id,
        "providerId": provider_id,
        "modelId": model_id,
        "requestId": req_id,
    });
    let _ = sessions.update_message_content(
        current_assistant_msg_id,
        &pre_steer_content,
        "sent",
        Some(&pre_steer_meta),
    );
    if let Ok(Some(settled)) = sessions.get_message(current_assistant_msg_id) {
        updated_msgs.push(settled);
    }

    // 2. Mark steered user message(s) read (unread -> read receipt) & append to LLM history.
    for entry in steered {
        let synthetic_row = json!({
            "content": json!({
                "text": entry.text,
                "files": entry.files,
            }).to_string()
        });
        if let Some(msg_input) =
            build_user_history_message(&synthetic_row, supports_vision, ocr_extractor)
        {
            current_messages.push(msg_input);
        } else if !entry.text.trim().is_empty() {
            current_messages.push(ChatMessageInput::text("user", entry.text.clone()));
        }

        if !entry.message_id.is_empty() {
            let read_meta = json!({
                "inputReceipt": {
                    "mode": "steer",
                    "readAt": read_at,
                }
            });
            if let Ok(Some(updated)) = sessions.update_message_metadata(&entry.message_id, &read_meta)
            {
                updated_msgs.push(updated);
            }
        }
        if let Some(ref item_id) = entry.pending_input_id {
            sessions.mark_pending_input_consumed(sid, item_id, Some(&entry.message_id));
        }
    }

    // 3. Spawn a fresh pending assistant message chronologically AFTER the steered user message
    //    so the LLM's response to the steer appears underneath it.
    let next_meta = json!({
        "provider": provider_id,
        "model": model_id,
        "providerId": provider_id,
        "modelId": model_id,
        "requestId": req_id,
    });
    if let Ok(next_assistant) =
        sessions.append_message(sid, "assistant", "[]", "pending", &next_meta)
    {
        if let Some(new_id) = next_assistant.get("id").and_then(Value::as_str) {
            *current_assistant_msg_id = new_id.to_string();
            completed_blocks.clear();
            updated_msgs.push(next_assistant);
        }
    }

    if !updated_msgs.is_empty() {
        (events)(
            "sessions.messages.changed".into(),
            json!({
                "sessionId": sid,
                "messages": updated_msgs,
                "version": read_at,
            }),
        );
    }
    emit_stream_snapshot(
        events,
        req_id,
        sid,
        current_assistant_msg_id,
        provider_id,
        model_id,
        revision,
        Vec::new(),
    );
    true
}

#[allow(clippy::too_many_arguments)]
async fn request_tool_approval(
    pending: &Arc<Mutex<HashMap<String, PendingInteractionEntry>>>,
    events: &CoreEventSink,
    request_id: &str,
    session_id: &str,
    message_id: &str,
    provider_id: &str,
    model_id: &str,
    revision: &Arc<AtomicU64>,
    prior_blocks: &[Value],
    tc: &ToolCallPayload,
    cancel: &CancellationToken,
) -> ToolInteractionDecision {
    let (tx, rx) = oneshot::channel();
    let perm_req_id = format!("perm_{}", uuid::Uuid::new_v4().simple());
    if let Ok(mut g) = pending.lock() {
        g.insert(
            tc.id.clone(),
            PendingInteractionEntry {
                session_id: session_id.to_string(),
                remember_key: tool_approval_remember_key(&tc.name, &tc.arguments),
                permission_request_id: perm_req_id.clone(),
                tx,
            },
        );
    }

    let mut live_blocks = prior_blocks.to_vec();
    live_blocks.push(json!({
        "id": format!("{message_id}-perm-{}", tc.id),
        "type": "action",
        "action_type": "tool_call_permission",
        "status": "pending",
        "timestamp": now_ms(),
        "tool_call": {
            "id": tc.id,
            "name": tc.name,
            "params": tc.arguments,
        },
        "extra": {
            "needsUserAction": true,
            "permissionRequestId": perm_req_id,
            "toolName": tc.name,
            "toolSource": "agent",
            "permissionType": if tc.name == "exec" { "command" } else { "write" },
            "rememberable": true,
        }
    }));
    emit_stream_snapshot(
        events,
        request_id,
        session_id,
        message_id,
        provider_id,
        model_id,
        revision,
        live_blocks,
    );

    tokio::select! {
        _ = cancel.cancelled() => {
            if let Ok(mut g) = pending.lock() {
                g.remove(&tc.id);
            }
            ToolInteractionDecision {
                approved: false,
                remember_for_session: false,
                response_text: None,
            }
        }
        res = rx => res.unwrap_or(ToolInteractionDecision {
            approved: false,
            remember_for_session: false,
            response_text: None,
        }),
    }
}

fn is_read_only_tool(name: &str) -> bool {
    matches!(
        name,
        "read_file"
            | "list_dir"
            | "find_files"
            | "grep_search"
            | "web_fetch"
            | "memory_search"
            | "knowledge_search"
            | "yo_browser_screenshot"
            | "yo_browser_get_content"
    )
}

/// Unpacks tool-returned screenshots (Browser Use `yo_browser_screenshot` and MCP `CallToolResult`
/// image content such as Freefall/CUA `get_window_state`) so:
/// 1. Raw base64 blobs are stripped from UI/SQLite `tool_call.response` text, and
/// 2. Extracted `(mimeType, base64)` frames can be forwarded natively to vision-capable LLMs.
fn extract_tool_result_images(tool_name: &str, raw_output: &str) -> (String, Vec<(String, String)>) {
    let Ok(val) = serde_json::from_str::<Value>(raw_output) else {
        return (raw_output.to_string(), Vec::new());
    };

    // Pattern 1: Browser screenshot JSON (`{ mimeType, dataBase64 / imageBase64, width?, height? }`)
    if let Some(b64) = val
        .get("dataBase64")
        .or_else(|| val.get("imageBase64"))
        .and_then(Value::as_str)
        .filter(|s| s.len() > 32)
    {
        let mime = val
            .get("mimeType")
            .and_then(Value::as_str)
            .unwrap_or("image/png")
            .to_string();
        let w = val.get("width").and_then(Value::as_u64);
        let h = val.get("height").and_then(Value::as_u64);
        let summary = match (w, h) {
            (Some(w), Some(h)) => format!("Screenshot captured ({w}x{h}, {mime})."),
            _ => format!("Screenshot captured ({mime})."),
        };
        return (summary, vec![(mime, b64.to_string())]);
    }

    // Pattern 2: Standard MCP CallToolResult (`{ content: [{ type: "text"|"image", ... }], structuredContent? }`)
    if let Some(arr) = val.get("content").and_then(Value::as_array) {
        let mut texts: Vec<String> = Vec::new();
        let mut images: Vec<(String, String)> = Vec::new();
        for item in arr {
            match item.get("type").and_then(Value::as_str).unwrap_or("") {
                "text" => {
                    if let Some(t) = item.get("text").and_then(Value::as_str) {
                        if !t.trim().is_empty() {
                            texts.push(t.to_string());
                        }
                    }
                }
                "image" => {
                    if let Some(data) = item.get("data").and_then(Value::as_str).filter(|s| s.len() > 32) {
                        let mime = item
                            .get("mimeType")
                            .and_then(Value::as_str)
                            .unwrap_or("image/jpeg")
                            .to_string();
                        images.push((mime, data.to_string()));
                    }
                }
                _ => {}
            }
        }
        if !images.is_empty() || !texts.is_empty() {
            let text_body = if !texts.is_empty() {
                texts.join("\n")
            } else if let Some(sc) = val.get("structuredContent") {
                serde_json::to_string(sc).unwrap_or_else(|_| format!("{tool_name} completed."))
            } else {
                format!("{tool_name} captured {} screenshot(s).", images.len())
            };
            return (text_body, images);
        }
    }

    (raw_output.to_string(), Vec::new())
}

fn parse_send_message_content(
    raw_content: &Value,
) -> (String, Vec<Value>, Vec<Value>, bool, Vec<String>) {
    if let Some(s) = raw_content.as_str() {
        return (s.to_string(), Vec::new(), Vec::new(), false, Vec::new());
    }
    let text = raw_content
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let files = raw_content
        .get("files")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let inline_items = raw_content
        .get("inlineItems")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let search = raw_content
        .get("search")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let active_skills = raw_content
        .get("activeSkills")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
        .unwrap_or_default();
    (text, files, inline_items, search, active_skills)
}

fn build_user_history_message(
    row: &Value,
    supports_vision: bool,
    ocr_extractor: Option<&OcrExtractorCallback>,
) -> Option<ChatMessageInput> {
    let raw_str = row.get("content").and_then(Value::as_str).unwrap_or("");
    let parsed: Value = serde_json::from_str(raw_str).unwrap_or_else(|_| json!({ "text": raw_str }));
    let text = parsed
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let mut parts: Vec<Value> = Vec::new();

    if let Some(files) = parsed.get("files").and_then(Value::as_array) {
        for f in files {
            let name = f.get("name").and_then(Value::as_str).unwrap_or("attachment");
            let path_str = f.get("path").and_then(Value::as_str).unwrap_or("");
            let mime = f
                .get("mimeType")
                .or_else(|| f.get("type"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| detect_mime_type(Path::new(path_str)));
            let inline_content = f.get("content").and_then(Value::as_str).unwrap_or("");

            if mime.starts_with("image/") {
                if supports_vision {
                    if inline_content.starts_with("data:image/") {
                        parts.push(json!({
                            "type": "image",
                            "mimeType": mime,
                            "data": inline_content,
                        }));
                    } else if !path_str.is_empty() {
                        if let Ok(bytes) = std::fs::read(path_str) {
                            if bytes.len() <= 20 * 1024 * 1024 {
                                parts.push(json!({
                                    "type": "image",
                                    "mimeType": mime,
                                    "data": BASE64.encode(bytes),
                                }));
                            }
                        }
                    }
                } else if let Some(ocr) = ocr_extractor {
                    if !path_str.is_empty() {
                        if let Ok(ocr_text) = ocr(Path::new(path_str)) {
                            if !ocr_text.trim().is_empty() {
                                parts.push(json!({
                                    "type": "document",
                                    "name": format!("{name} (OCR)"),
                                    "mimeType": "text/plain",
                                    "text": ocr_text,
                                }));
                            }
                        }
                    }
                } else {
                    parts.push(json!({
                        "type": "document",
                        "name": name,
                        "mimeType": mime,
                        "text": format!("[Image attached: {name}]"),
                    }));
                }
            } else if !inline_content.trim().is_empty() {
                parts.push(json!({
                    "type": "document",
                    "name": name,
                    "mimeType": mime,
                    "text": inline_content,
                }));
            } else if !path_str.is_empty() {
                if let Ok(doc) = extract_document(Path::new(path_str)) {
                    if !doc.text.trim().is_empty() {
                        parts.push(json!({
                            "type": "document",
                            "name": name,
                            "mimeType": doc.mime_type,
                            "text": doc.text,
                        }));
                    }
                }
            }
        }
    }

    if let Some(inlines) = parsed.get("inlineItems").and_then(Value::as_array) {
        for item in inlines {
            match item.get("type").and_then(Value::as_str).unwrap_or("") {
                "file" | "file-reference" => {
                    let fp = item.get("filePath").and_then(Value::as_str).unwrap_or("");
                    let name = item
                        .get("relativePath")
                        .or_else(|| item.get("fileName"))
                        .and_then(Value::as_str)
                        .unwrap_or(fp);
                    if !fp.is_empty() {
                        if let Ok(doc) = extract_document(Path::new(fp)) {
                            if !doc.text.trim().is_empty() {
                                parts.push(json!({
                                    "type": "document",
                                    "name": name,
                                    "mimeType": doc.mime_type,
                                    "text": doc.text.chars().take(32_000).collect::<String>(),
                                }));
                            }
                        }
                    }
                }
                "session" => {
                    let title = item.get("title").and_then(Value::as_str).unwrap_or("Session");
                    let sid = item.get("sessionId").and_then(Value::as_str).unwrap_or("");
                    if !sid.is_empty() {
                        parts.push(json!({
                            "type": "text",
                            "text": format!("[Referenced Session: {title} ({sid})]"),
                        }));
                    }
                }
                "skill" => {
                    let skill_name = item
                        .get("skillName")
                        .or_else(|| item.get("name"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .trim();
                    if !skill_name.is_empty() {
                        parts.push(json!({
                            "type": "text",
                            "text": format!("[Activated Skill: {skill_name}]"),
                        }));
                    }
                }
                _ => {}
            }
        }
    }

    if text.trim().is_empty() && parts.is_empty() {
        return None;
    }
    Some(ChatMessageInput {
        role: "user".into(),
        content: encode_multimodal_content(&text, &parts),
        tool_call_id: None,
        tool_calls: Vec::new(),
    })
}

/// Reconstructs assistant history cleanly from persisted blocks:
/// - Extracts ONLY `"content"` / `"text"` blocks (NEVER injects `reasoning_content` or `error`!)
/// - Reconstructs prior `"tool_call"` blocks as proper assistant `tool_calls` + `tool` result messages
fn append_assistant_history_messages(row: &Value, out: &mut Vec<ChatMessageInput>) {
    let raw_str = row.get("content").and_then(Value::as_str).unwrap_or("");
    let Ok(Value::Array(blocks)) = serde_json::from_str::<Value>(raw_str) else {
        if !raw_str.trim().is_empty() {
            out.push(ChatMessageInput::text("assistant", raw_str));
        }
        return;
    };

    let mut pending_text = String::new();
    let mut pending_tcs: Vec<(ToolCallPayload, String)> = Vec::new();

    for blk in &blocks {
        let btype = blk.get("type").and_then(Value::as_str).unwrap_or("");
        match btype {
            "content" | "text" => {
                if !pending_tcs.is_empty() {
                    flush_assistant_tool_group(&mut pending_text, &mut pending_tcs, out);
                }
                if let Some(c) = blk.get("content").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    if !pending_text.is_empty() {
                        pending_text.push_str("\n\n");
                    }
                    pending_text.push_str(c);
                }
            }
            "tool_call" => {
                if let Some(tc) = blk.get("tool_call") {
                    let id = tc
                        .get("id")
                        .and_then(Value::as_str)
                        .map(String::from)
                        .unwrap_or_else(|| format!("call_{}", uuid::Uuid::new_v4()));
                    let name = tc.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                    let params = tc
                        .get("params")
                        .and_then(Value::as_str)
                        .unwrap_or("{}")
                        .to_string();
                    let resp = tc
                        .get("response")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if !name.is_empty() {
                        pending_tcs.push((
                            ToolCallPayload {
                                id,
                                name,
                                arguments: params,
                            },
                            resp,
                        ));
                    }
                }
            }
            // Deliberately skip `reasoning_content`, `error`, `action` from model history!
            _ => {}
        }
    }

    if !pending_tcs.is_empty() {
        flush_assistant_tool_group(&mut pending_text, &mut pending_tcs, out);
    } else if !pending_text.trim().is_empty() {
        out.push(ChatMessageInput::text("assistant", pending_text));
    }
}

fn flush_assistant_tool_group(
    pending_text: &mut String,
    pending_tcs: &mut Vec<(ToolCallPayload, String)>,
    out: &mut Vec<ChatMessageInput>,
) {
    let text = std::mem::take(pending_text);
    let pairs = std::mem::take(pending_tcs);
    let tcs: Vec<ToolCallPayload> = pairs.iter().map(|(tc, _)| tc.clone()).collect();
    out.push(ChatMessageInput {
        role: "assistant".into(),
        content: text,
        tool_call_id: None,
        tool_calls: tcs,
    });
    for (tc, resp) in pairs {
        out.push(ChatMessageInput {
            role: "tool".into(),
            content: resp,
            tool_call_id: Some(tc.id),
            tool_calls: Vec::new(),
        });
    }
}

fn build_concise_title(prompt: &str) -> String {
    let first_line = prompt
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    if first_line.is_empty() {
        return String::new();
    }
    let trimmed: String = first_line.chars().take(48).collect();
    trimmed.trim().to_string()
}

fn sanitize_cursor_prefix(run_id: &str) -> String {
    let cleaned: String = run_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "run".into()
    } else {
        cleaned
    }
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> (String, bool) {
    if s.len() <= max_bytes {
        return (s.to_string(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    (s[..end].to_string(), true)
}

/// Computes a session approval key for a tool call.
/// For shell execution tools (`exec` / `exec_command`), binds session approval strictly to the
/// SHA-256 hash of the exact command (never bare `"exec"`), preventing one remembered command
/// from auto-approving unrelated shell commands (#2760).
pub(crate) fn tool_approval_remember_key(tool_name: &str, tool_args: &str) -> String {
    if matches!(tool_name, "exec" | "exec_command") {
        let canonical = extract_exec_approval_signature(tool_args);
        let digest = sha256_hex(canonical.trim());
        return format!("exec:{digest}");
    }
    tool_name.to_string()
}

fn extract_exec_approval_signature(tool_args: &str) -> String {
    if let Ok(val) = serde_json::from_str::<Value>(tool_args) {
        if let Some(cmd) = val.get("command").and_then(Value::as_str) {
            let args: Vec<&str> = val
                .get("args")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if args.is_empty() {
                return cmd.trim().to_string();
            }
            return format!("{}\0{}", cmd.trim(), args.join("\0"));
        }
    }
    tool_args.trim().to_string()
}

fn sha256_hex(input: &str) -> String {
    let digest = Sha256::digest(input.as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Selects the latest consumed user question from the conversation messages sent to the model
/// (#2817). Ignores system, assistant, tool, and empty/non-text user messages so tool follow-ups
/// keep recalling with the last consumed user question until a new user input (e.g. a consumed
/// steer message) arrives.
pub(crate) fn select_latest_consumed_user_question(messages: &[ChatMessageInput]) -> Option<String> {
    for msg in messages.iter().rev() {
        if msg.role != "user" {
            continue;
        }
        let (text, _parts) = crate::llm::decode_multimodal_content(&msg.content);
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

/// Assembles the full outbound message list for a single model request, combining the session
/// system prompt, active skills prompt, and per-request recalled memories into a single leading
/// system message without mutating the underlying conversation history.
pub(crate) fn assemble_request_messages(
    session_system_prompt: Option<&str>,
    system_prompt_builder: Option<&SystemPromptBuilder>,
    session_id: &str,
    agent_id: &str,
    recalled_memory: Option<&str>,
    conversation_messages: &[ChatMessageInput],
) -> Vec<ChatMessageInput> {
    let mut system_parts = Vec::new();
    if let Some(sp) = session_system_prompt
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        system_parts.push(sp.to_string());
    }
    if let Some(builder) = system_prompt_builder {
        let built = builder(session_id, agent_id);
        if !built.trim().is_empty() {
            system_parts.push(built);
        }
    }
    if let Some(mem) = recalled_memory.map(str::trim).filter(|s| !s.is_empty()) {
        system_parts.push(mem.to_string());
    }

    let mut out = Vec::with_capacity(
        conversation_messages.len() + usize::from(!system_parts.is_empty()),
    );
    if !system_parts.is_empty() {
        out.push(ChatMessageInput::text("system", system_parts.join("\n\n")));
    }
    out.extend(conversation_messages.iter().cloned());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_latest_consumed_user_question_preserves_question_across_tools_and_updates_on_steer() {
        // 1. Initial user prompt
        let mut msgs = vec![ChatMessageInput::text(
            "user",
            "Which database port does staging use?",
        )];
        assert_eq!(
            select_latest_consumed_user_question(&msgs).as_deref(),
            Some("Which database port does staging use?")
        );

        // 2. Assistant tool call + tool result follow-up MUST keep the same last consumed question
        msgs.push(ChatMessageInput {
            role: "assistant".into(),
            content: String::new(),
            tool_call_id: None,
            tool_calls: vec![ToolCallPayload {
                id: "tc_1".into(),
                name: "read_file".into(),
                arguments: r#"{"path":"README.md"}"#.into(),
            }],
        });
        msgs.push(ChatMessageInput {
            role: "tool".into(),
            content: "Unrelated tool output mentioning jasmine tea".into(),
            tool_call_id: Some("tc_1".into()),
            tool_calls: Vec::new(),
        });
        assert_eq!(
            select_latest_consumed_user_question(&msgs).as_deref(),
            Some("Which database port does staging use?")
        );

        // 3. Empty/attachment-only user message falls back to prior non-empty user question
        msgs.push(ChatMessageInput::text(
            "user",
            encode_multimodal_content(
                "   ",
                &[json!({ "type": "image", "mimeType": "image/png", "data": "abc" })],
            ),
        ));
        assert_eq!(
            select_latest_consumed_user_question(&msgs).as_deref(),
            Some("Which database port does staging use?")
        );

        // 4. Once a new steered user message with text is consumed, recall switches to it
        msgs.push(ChatMessageInput::text(
            "user",
            encode_multimodal_content(
                "Actually check my preferred tea instead",
                &[json!({ "type": "text", "text": "[Activated Skill: tea]" })],
            ),
        ));
        assert_eq!(
            select_latest_consumed_user_question(&msgs).as_deref(),
            Some("Actually check my preferred tea instead")
        );
    }

    #[test]
    fn assemble_request_messages_injects_recalled_memory_cleanly_per_step() {
        let skill_builder: SystemPromptBuilder =
            Arc::new(|_sid: &str, _aid: &str| "## Active Skills\n- deploy".to_string());
        let conv = vec![ChatMessageInput::text("user", "What port?")];

        let with_recall = assemble_request_messages(
            Some("You are helpful."),
            Some(&skill_builder),
            "sess-1",
            "deepchat",
            Some("## Relevant Memories\n- Port 5433"),
            &conv,
        );
        assert_eq!(with_recall.len(), 2);
        assert_eq!(with_recall[0].role, "system");
        assert!(with_recall[0].content.contains("You are helpful."));
        assert!(with_recall[0].content.contains("## Active Skills"));
        assert!(with_recall[0].content.contains("## Relevant Memories\n- Port 5433"));
        assert_eq!(with_recall[1].role, "user");

        // When recall is disabled/None, no memory section leaks
        let without_recall = assemble_request_messages(
            Some("You are helpful."),
            Some(&skill_builder),
            "sess-1",
            "deepchat",
            None,
            &conv,
        );
        assert_eq!(without_recall.len(), 2);
        assert!(!without_recall[0].content.contains("Port 5433"));
    }

    #[test]
    fn exec_remember_key_hashes_exact_command_and_never_uses_bare_exec() {
        let k1 = tool_approval_remember_key("exec", r#"{"command":"ls -la"}"#);
        let k1_trimmed = tool_approval_remember_key("exec", r#"{"command":"  ls -la  "}"#);
        let k2 = tool_approval_remember_key("exec", r#"{"command":"rm -rf /tmp/foo"}"#);
        let k3 = tool_approval_remember_key("exec", r#"{"command":"rm","args":["a.txt"]}"#);
        let k4 = tool_approval_remember_key("exec", r#"{"command":"rm","args":["-rf","/"]}"#);

        assert!(k1.starts_with("exec:"));
        assert_ne!(k1, "exec");
        assert_eq!(k1.len(), "exec:".len() + 64);
        assert_eq!(k1, k1_trimmed);
        assert_ne!(k1, k2);
        assert_ne!(k3, k4);

        // Non-exec tools remain scoped cleanly by tool name
        assert_eq!(
            tool_approval_remember_key("write_file", r#"{"path":"a.txt"}"#),
            "write_file"
        );
    }
}
