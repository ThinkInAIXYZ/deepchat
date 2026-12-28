use crate::acp::{
    AcpPermissionDecision, AcpPermissionOption, AcpPermissionPrompt, AcpPromptOutcome,
    AcpPromptStatus, AcpSessionEvent, AcpSessionPromptRequest, compose_acp_error_summary,
    format_concise_acp_error,
};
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

pub type ToolListerCallback = Arc<dyn Fn(&str, &str) -> Vec<ToolDefinition> + Send + Sync>;
pub type SystemPromptBuilder = Arc<dyn Fn(&str, &str) -> String + Send + Sync>;
pub type MemoryRecallCallback = Arc<
    dyn Fn(String, String, String) -> Pin<Box<dyn Future<Output = Result<Option<String>, String>> + Send>>
        + Send
        + Sync,
>;
pub type OcrExtractorCallback = Arc<dyn Fn(&Path) -> Result<String, String> + Send + Sync>;
pub type AcpTurnRunner = Arc<
    dyn Fn(
            AcpSessionPromptRequest,
        ) -> Pin<Box<dyn Future<Output = Result<AcpPromptOutcome, String>> + Send>>
        + Send
        + Sync,
>;

#[derive(Debug, Clone)]
pub struct ToolInteractionDecision {
    pub approved: bool,
    pub remember_for_session: bool,
    pub response_text: Option<String>,
    pub answers: Option<Value>,
    pub cancelled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChildApprovalOutcome {
    Resolved {
        tool_call_id: String,
        permission_request_id: String,
    },
    NoPendingApproval,
    NotFound {
        requested_tool_call_id: Option<String>,
        requested_permission_request_id: Option<String>,
    },
    AlreadyResolved {
        tool_call_id: String,
        permission_request_id: String,
    },
}

#[derive(Debug, Clone)]
struct ToolExecOutcome {
    status: &'static str, // "success" | "error" | "cancelled"
    output: String,
    is_error: bool,
    tape_error_summary: Option<String>,
    tape_summary: Option<String>,
    cancelled: bool,
}

struct PendingInteractionEntry {
    session_id: String,
    tool_call_id: String,
    kind: String, // "permission" | "question"
    question: Option<(String, Vec<Value>)>, // assistant message and normalized questions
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
    first_assistant: String,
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
    turn_start: Mutex<()>,
    active_turns: Arc<Mutex<HashMap<String, Arc<ActiveTurn>>>>, // sessionId -> turn
    pending_interactions: Arc<Mutex<HashMap<String, PendingInteractionEntry>>>, // toolCallId -> waiter
    resolved_child_approvals: Arc<Mutex<HashMap<String, Vec<(String, String)>>>>, // sessionId -> [(toolCallId, permReqId)]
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
            turn_start: Mutex::new(()),
            active_turns: Arc::new(Mutex::new(HashMap::new())),
            pending_interactions: Arc::new(Mutex::new(HashMap::new())),
            resolved_child_approvals: Arc::new(Mutex::new(HashMap::new())),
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
        self.send_message_with_options(session_id, raw_content, tools, None)
    }

    pub(crate) fn send_if_idle(&self, sid: &str, text: &str) -> Result<Option<Value>, String> {
        let start = self.turn_start.lock().map_err(|e| e.to_string())?;
        if self.sessions.has_active_run(sid)
            || self
                .active_turns
                .lock()
                .map_err(|e| e.to_string())?
                .contains_key(sid)
        {
            return Ok(None);
        }
        self.start_turn(start, sid, &json!({ "text": text }), Vec::new(), None, None)
            .map(Some)
    }

    fn send_message_with_options(
        &self,
        session_id: &str,
        raw_content: &Value,
        provided_tools: Vec<ToolDefinition>,
        submission_id: Option<String>,
    ) -> Result<Value, String> {
        let start = self.turn_start.lock().map_err(|e| e.to_string())?;
        self.start_turn(
            start,
            session_id,
            raw_content,
            provided_tools,
            submission_id,
            None,
        )
    }

    fn start_turn(
        &self,
        start_guard: std::sync::MutexGuard<'_, ()>,
        session_id: &str,
        raw_content: &Value,
        provided_tools: Vec<ToolDefinition>,
        submission_id: Option<String>,
        retry: Option<&Value>,
    ) -> Result<Value, String> {
        let (user_text, files, inline_items, search_flag, active_skills) =
            parse_send_message_content(raw_content);
        if user_text.trim().is_empty()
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
        let project_dir = session
            .get("projectDir")
            .and_then(Value::as_str)
            .map(String::from);
        let gen_settings = session["generationSettings"].clone();
        let raw_disabled_tools: Vec<String> = session
            .get("disabledAgentTools")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        let disabled_tools: HashSet<String> =
            crate::tools::canonicalize_disabled_tool_names(&raw_disabled_tools)
                .into_iter()
                .collect();
        // Resolve effective tool mode ONCE per turn: session override -> model config -> fallback ("agent")
        let (effective_tool_mode, _) = self.sessions.resolve_effective_tool_mode(session_id);

        // Step 1: Causal persistence BEFORE any UI projection!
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

        let request_id = format!("req-{}", uuid::Uuid::new_v4());
        let assistant_meta = json!({
            "providerId": provider_id,
            "modelId": model_id,
            "provider": provider_id,
            "model": model_id,
            "requestId": request_id,
        });
        let prepared =
            self.sessions
                .prepare_turn(session_id, retry, &user_payload, &assistant_meta)?;
        let assistant_msg_id = prepared.messages.last().unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let mut history = prepared.history;

        // Register active run BEFORE broadcasting `sessions.messages.changed` so concurrent
        // `sessions.listMessagesPage` / `sessions.restore` calls never treat this live pending
        // turn as an orphaned pre-restart message.
        self.sessions.register_active_run(&request_id, session_id);

        // Emit sessions.messages.changed immediately so optimistic UI messages align to DB IDs!
        (self.events)(
            "sessions.messages.changed".into(),
            json!({
                "sessionId": session_id,
                "messages": prepared.messages,
                "removedMessageIds": prepared.removed,
                "version": now_ms(),
            }),
        );

        let tool_lister = self.tool_lister.read().ok().and_then(|g| g.clone());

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
        let is_first_turn = retry.is_none() && prepared.messages[0]["orderSeq"] == 1;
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

        let llm_messages = history.messages(caps.vision, ocr_extractor.as_ref());

        let cancel = CancellationToken::new();
        let turn = Arc::new(ActiveTurn {
            request_id: request_id.clone(),
            first_assistant: assistant_msg_id.clone(),
            submission_id,
            cancel: cancel.clone(),
            steered_inputs: Mutex::new(Vec::new()),
        });
        if let Ok(mut g) = self.active_turns.lock() {
            if let Some(prev) = g.insert(session_id.to_string(), Arc::clone(&turn)) {
                prev.cancel.cancel();
            }
        }

        // Release only after publication, so a wakeup cannot replace a user turn
        // inserted while its history was being prepared.
        drop(start_guard);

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

            // Optional ACP turn delegation path (A01–A04)
            if provider_id == "acp" {
                if let Some(runner) = acp_runner {
                    provider_rounds = 1;
                    let acp_agent_id = resolve_acp_agent_id(&agent_id, &model_id);
                    let acp_workdir = project_dir.clone().unwrap_or_default();
                    let stream_state = Arc::new(Mutex::new(AcpStreamState::new()));

                    let mut req = AcpSessionPromptRequest::new(
                        sid.clone(),
                        acp_agent_id,
                        acp_workdir,
                        prompt_for_title.clone(),
                    );
                    req.raw_content = Some(raw_content_owned);
                    req.cancel = Some(cancel.clone());
                    req.require_local_session_exists = true;

                    // A09: Rich ACP session/update event callback -> live `chat.stream.updated`
                    // snapshots + persisted reasoning/plan/tool_call blocks + Trace Inspector entries!
                    {
                        let state_cb = Arc::clone(&stream_state);
                        let sessions_cb = Arc::clone(&sessions);
                        let events_cb = Arc::clone(&events);
                        let req_id_cb = req_id_clone.clone();
                        let sid_cb = sid.clone();
                        let mid_cb = msg_id_clone.clone();
                        let pid_cb = provider_id.clone();
                        let mod_cb = model_id.clone();
                        let rev_cb = Arc::clone(&revision);
                        req.on_event = Some(Arc::new(move |ev: AcpSessionEvent| {
                            let (snapshot, tape_entries) = {
                                let Ok(mut st) = state_cb.lock() else {
                                    return;
                                };
                                st.apply_event(&mid_cb, ev)
                            };
                            for tape in tape_entries {
                                let _ = sessions_cb.record_tool_tape_entry(
                                    &sid_cb,
                                    tape.kind,
                                    &req_id_cb,
                                    &mid_cb,
                                    &tape.tool_call_id,
                                    &tape.tool_name,
                                    tape.status,
                                    tape.duration_ms,
                                    tape.error_summary.as_deref(),
                                    tape.summary.as_deref(),
                                );
                            }
                            if let Some(blocks) = snapshot {
                                emit_stream_snapshot(
                                    &events_cb,
                                    &req_id_cb,
                                    &sid_cb,
                                    &mid_cb,
                                    &pid_cb,
                                    &mod_cb,
                                    &rev_cb,
                                    blocks,
                                );
                            }
                        }));
                    }

                    // Bidirectional `session/request_permission` bridge via `pending_interactions`
                    {
                        let pending_cb = Arc::clone(&pending_interactions);
                        let sessions_cb = Arc::clone(&sessions);
                        let state_cb = Arc::clone(&stream_state);
                        let events_cb = Arc::clone(&events);
                        let req_id_cb = req_id_clone.clone();
                        let sid_cb = sid.clone();
                        let mid_cb = msg_id_clone.clone();
                        let pid_cb = provider_id.clone();
                        let mod_cb = model_id.clone();
                        let rev_cb = Arc::clone(&revision);
                        let cancel_cb = cancel.clone();
                        req.on_permission_request =
                            Some(Arc::new(move |prompt: AcpPermissionPrompt| {
                                let pending = Arc::clone(&pending_cb);
                                let sessions = Arc::clone(&sessions_cb);
                                let state = Arc::clone(&state_cb);
                                let events = Arc::clone(&events_cb);
                                let req_id = req_id_cb.clone();
                                let sid = sid_cb.clone();
                                let mid = mid_cb.clone();
                                let pid = pid_cb.clone();
                                let model = mod_cb.clone();
                                let rev = Arc::clone(&rev_cb);
                                let cancel = cancel_cb.clone();
                                Box::pin(async move {
                                    await_acp_permission_decision(
                                        &pending, &state, &sessions, &events, &req_id, &sid, &mid,
                                        &pid, &model, &rev, prompt, &cancel,
                                    )
                                    .await
                                })
                            }));
                    }

                    let mut acp_extra_meta: Option<serde_json::Map<String, Value>> = None;
                    match runner(req).await {
                        Ok(outcome) => {
                            let dangling_tapes = stream_state
                                .lock()
                                .ok()
                                .map(|mut st| st.finalize_open_tool_calls(outcome.status))
                                .unwrap_or_default();
                            for tape in dangling_tapes {
                                let _ = sessions.record_tool_tape_entry(
                                    &sid,
                                    tape.kind,
                                    &req_id_clone,
                                    &msg_id_clone,
                                    &tape.tool_call_id,
                                    &tape.tool_name,
                                    tape.status,
                                    tape.duration_ms,
                                    tape.error_summary.as_deref(),
                                    tape.summary.as_deref(),
                                );
                            }
                            total_tool_calls = stream_state
                                .lock()
                                .map(|st| st.tool_call_count())
                                .unwrap_or(0);
                            let (blocks, status, err) = finalize_acp_outcome_blocks(
                                &stream_state,
                                &msg_id_clone,
                                turn_started_ms,
                                &outcome,
                            );
                            completed_blocks = blocks;
                            final_status = status;
                            failure_error = err;
                            let mut meta_map = serde_json::Map::new();
                            if !outcome.stop_reason.trim().is_empty() {
                                meta_map.insert("stopReason".into(), json!(outcome.stop_reason));
                            }
                            if outcome.status == AcpPromptStatus::Completed
                                && final_status == "sent"
                                && matches!(
                                    outcome.stop_reason.as_str(),
                                    "max_tokens" | "max_turn_requests"
                                )
                            {
                                meta_map.insert("truncated".into(), json!(true));
                            } else if outcome.status == AcpPromptStatus::Cancelled {
                                meta_map.insert("runOutcome".into(), json!("cancelled"));
                            }
                            if !meta_map.is_empty() {
                                acp_extra_meta = Some(meta_map);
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
                        }
                        Err(err) => {
                            let dangling_tapes = stream_state
                                .lock()
                                .ok()
                                .map(|mut st| st.finalize_open_tool_calls(AcpPromptStatus::Error))
                                .unwrap_or_default();
                            for tape in dangling_tapes {
                                let _ = sessions.record_tool_tape_entry(
                                    &sid,
                                    tape.kind,
                                    &req_id_clone,
                                    &msg_id_clone,
                                    &tape.tool_call_id,
                                    &tape.tool_name,
                                    tape.status,
                                    tape.duration_ms,
                                    tape.error_summary.as_deref(),
                                    tape.summary.as_deref(),
                                );
                            }
                            total_tool_calls = stream_state
                                .lock()
                                .map(|st| st.tool_call_count())
                                .unwrap_or(0);
                            let mut blocks = stream_state
                                .lock()
                                .ok()
                                .map(|mut st| {
                                    st.finish_content_blocks();
                                    st.blocks.clone()
                                })
                                .unwrap_or_default();
                            let (concise_err, diagnostic_detail) = format_concise_acp_error(&err);
                            let display_err = if concise_err.is_empty() {
                                err.clone()
                            } else {
                                concise_err
                            };
                            final_status = "error".into();
                            failure_error = Some(display_err.clone());
                            let mut err_blk = json!({
                                "id": format!("{msg_id_clone}-err"),
                                "type": "error",
                                "content": display_err,
                                "status": "error",
                                "timestamp": now_ms(),
                            });
                            if let Some(detail) = diagnostic_detail {
                                err_blk["extra"] = json!({
                                    "diagnosticDetail": detail,
                                });
                            }
                            blocks.push(err_blk);
                            completed_blocks = blocks;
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
                        acp_extra_meta.as_ref(),
                    );
                    return;
                }
            }

            // Standard multi-step DeepChat LLM + tool loop (up to 24 rounds)
            let initial_tool_mode = effective_tool_mode;
            let initial_disabled_tools = disabled_tools;
            let mut llm_extra_meta: Option<serde_json::Map<String, Value>> = None;
            let mut policy = sessions.compaction_policy(&agent_id);
            for step in 0..MAX_TOOL_LOOP_STEPS {
                let events_cb = Arc::clone(&events);
                let sid_cb = sid.clone();
                let mid_cb = msg_id_clone.clone();
                let rid_cb = req_id_clone.clone();
                let pid_cb = provider_id.clone();
                let mod_cb = model_id.clone();
                let rev_cb = Arc::clone(&revision);
                let prior_blocks_snapshot = completed_blocks.clone();

                // T09: Compute the step's exact canonicalized allowed tool definitions from live
                // session mode, capabilities, and disabledAgentTools so the outbound `tools` array
                // and execution-time allowlist ALWAYS stay in lockstep.
                let (step_tool_mode, _) = if step == 0 {
                    (initial_tool_mode, "initial")
                } else {
                    sessions.resolve_effective_tool_mode(&sid)
                };
                let step_disabled_tools: HashSet<String> = if step == 0 {
                    initial_disabled_tools.clone()
                } else {
                    load_session_disabled_tool_set(&sessions, &sid)
                };
                let step_allow_orch = sessions
                    .is_orchestration_allowed(&sid, step_tool_mode)
                    .is_ok();
                let step_allow_img = sessions
                    .resolve_image_generation_target(Some(&sid))
                    .is_some();
                let step_tools: Vec<ToolDefinition> = if !provided_tools.is_empty() {
                    provided_tools.clone()
                } else if let Some(ref lister) = tool_lister {
                    lister(&sid, step_tool_mode)
                } else {
                    Vec::new()
                }
                .into_iter()
                .filter(|t| {
                    !crate::tools::is_tool_disabled(&t.name, &step_disabled_tools)
                        && crate::tools::is_builtin_tool_allowed_for_mode(
                            &t.name,
                            step_tool_mode,
                            step_allow_orch,
                            step_allow_img,
                        )
                })
                .collect();
                let step_allowed_names: HashSet<String> = step_tools
                    .iter()
                    .flat_map(|t| [t.name.clone(), crate::tools::canonicalize_tool_name(&t.name)])
                    .collect();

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
                let mut step_text = String::new();
                let mut step_reasoning = String::new();
                let mut step_reasoning_start: Option<i64> = None;
                let mut step_reasoning_end: Option<i64> = None;
                let mut step_text_start: Option<i64> = None;

                let budget = effective_params
                    .context_length
                    .saturating_sub(effective_params.max_tokens);
                let mut request_messages = Vec::new();
                let mut overflow = None;
                let result = loop {
                    if cancel.is_cancelled() {
                        break Err("cancelled".to_owned());
                    }
                    request_messages = assemble_request_messages(
                        session_system_prompt.as_deref(),
                        system_prompt_builder.as_ref(),
                        &sid,
                        &agent_id,
                        recalled_memory.as_deref(),
                        &current_messages,
                    );
                    if step == 0
                        && let Some(rule) = &policy
                    {
                        let used = estimate_request(&request_messages, &step_tools);
                        if overflow.is_some() || rule.should_compact(used, budget) {
                            let retain = rule.retain;
                            policy = None;
                            match sessions
                                .compact_history(&sid, &mut history, retain, cancel.clone())
                                .await
                            {
                                Ok(true) => {
                                    current_messages =
                                        history.messages(caps.vision, ocr_extractor.as_ref());
                                    continue;
                                }
                                Ok(false) => {
                                    if let Some(err) = overflow.take() {
                                        break Err(format!(
                                            "{err} (no compactable history, estimated input {used}/{budget})"
                                        ));
                                    }
                                }
                                Err(err) if err == "cancelled" => break Err(err),
                                Err(err) => {
                                    break Err(format!(
                                        "Compaction failed (estimated input {used}/{budget}): {err}"
                                    ));
                                }
                            }
                        }
                    }
                    provider_rounds += 1;
                    let attempt = llm
                        .stream_chat(
                            &provider_id,
                            &model_id,
                            &request_messages,
                            &step_tools,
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
                    if step == 0
                        && policy.is_some()
                        && step_text.is_empty()
                        && step_reasoning.is_empty()
                        && let Err(err) = &attempt
                        && crate::llm::context_overflow(err)
                    {
                        overflow = Some(err.clone());
                        sessions.record_message_trace(
                            &msg_id_clone,
                            &sid,
                            &provider_id,
                            &model_id,
                            1,
                            &format!("provider://{provider_id}/{model_id}"),
                            "{}",
                            &json!({"error": "context_length_exceeded", "step": 1}).to_string(),
                        );
                        continue;
                    }
                    break attempt;
                };

                // Record lightweight request trace for message traces / tape inspector
                sessions.record_message_trace(
                    &msg_id_clone,
                    &sid,
                    &provider_id,
                    &model_id,
                    provider_rounds as i64,
                    &format!("provider://{provider_id}/{model_id}"),
                    "{}",
                    &json!({
                        "model": model_id,
                        "messageCount": request_messages.len(),
                        "toolCount": step_tools.len(),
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

                        let mut turn_cancelled = false;
                        for (tc_idx, tc) in completion.tool_calls.iter().enumerate() {
                            total_tool_calls += 1;
                            let canonical_name = crate::tools::canonicalize_tool_name(&tc.name);
                            let block_id = format!("{msg_id_clone}-tc-{step}-{tc_idx}");
                            let tc_started_ts = now_ms();
                            let tc_started_inst = std::time::Instant::now();

                            // D01: Record lightweight redacted `tool_call` tape entry at dispatch
                            let dispatch_summary =
                                summarize_tool_dispatch_metadata(&tc.name, &tc.arguments);
                            let _ = sessions.record_tool_tape_entry(
                                &sid,
                                "tool_call",
                                &req_id_clone,
                                &msg_id_clone,
                                &tc.id,
                                &tc.name,
                                "dispatched",
                                None,
                                None,
                                Some(&dispatch_summary),
                            );

                            // T09: Execution-time allowlist & live session capability gating BEFORE
                            // any user prompt (`ask_user`), permission gate, or tool executor call!
                            let (live_mode, _) = sessions.resolve_effective_tool_mode(&sid);
                            let live_disabled = load_session_disabled_tool_set(&sessions, &sid);
                            let live_allow_orch = sessions
                                .is_orchestration_allowed(&sid, live_mode)
                                .is_ok();
                            let live_allow_img = sessions
                                .resolve_image_generation_target(Some(&sid))
                                .is_some();
                            let in_step_allowlist = step_allowed_names.contains(&tc.name)
                                || step_allowed_names.contains(&canonical_name);
                            let disabled_now =
                                crate::tools::is_tool_disabled(&tc.name, &step_disabled_tools)
                                    || crate::tools::is_tool_disabled(&tc.name, &live_disabled);
                            let mode_cap_ok = crate::tools::is_builtin_tool_allowed_for_mode(
                                &canonical_name,
                                live_mode,
                                live_allow_orch,
                                live_allow_img,
                            );

                            if !in_step_allowlist || disabled_now || !mode_cap_ok {
                                let dur_ms = tc_started_inst.elapsed().as_millis() as i64;
                                let err_text = format!(
                                    "Tool '{}' is disabled or unavailable in '{}' mode",
                                    tc.name, live_mode
                                );
                                let rejected_json = json!({
                                    "ok": false,
                                    "isError": true,
                                    "error": err_text,
                                    "reason": "tool_disabled_or_unavailable",
                                    "tool": canonical_name,
                                    "requestedTool": tc.name,
                                    "toolMode": live_mode,
                                })
                                .to_string();
                                let _ = sessions.record_tool_tape_entry(
                                    &sid,
                                    "tool_result",
                                    &req_id_clone,
                                    &msg_id_clone,
                                    &tc.id,
                                    &tc.name,
                                    "error",
                                    Some(dur_ms),
                                    Some(&err_text),
                                    Some(&err_text),
                                );
                                completed_blocks.push(json!({
                                    "id": block_id,
                                    "type": "tool_call",
                                    "status": "error",
                                    "timestamp": tc_started_ts,
                                    "tool_call": {
                                        "id": tc.id,
                                        "name": tc.name,
                                        "params": tc.arguments,
                                        "response": rejected_json,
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
                                    content: rejected_json,
                                    tool_call_id: Some(tc.id.clone()),
                                    tool_calls: Vec::new(),
                                });
                                continue;
                            }

                            let policy = tool_policy_checker
                                .as_ref()
                                .and_then(|checker| {
                                    checker(&canonical_name).or_else(|| checker(&tc.name))
                                });
                            let remember_key =
                                tool_approval_remember_key(&canonical_name, &tc.arguments);
                            let already_remembered = remembered_tools
                                .lock()
                                .ok()
                                .and_then(|g| g.get(&sid).map(|s| s.contains(&remember_key)))
                                .unwrap_or(false);

                            // T05: Native structured `ask_user` interaction flow (handles canonical aliases)
                            if canonical_name == "ask_user" {
                                match parse_ask_user_questions(&tc.arguments) {
                                    Err(validation_err) => {
                                        let dur_ms = tc_started_inst.elapsed().as_millis() as i64;
                                        let err_out = format!("Invalid ask_user input: {validation_err}");
                                        let _ = sessions.record_tool_tape_entry(
                                            &sid,
                                            "tool_result",
                                            &req_id_clone,
                                            &msg_id_clone,
                                            &tc.id,
                                            &tc.name,
                                            "error",
                                            Some(dur_ms),
                                            Some(&err_out),
                                            None,
                                        );
                                        completed_blocks.push(json!({
                                            "id": block_id,
                                            "type": "tool_call",
                                            "status": "error",
                                            "timestamp": tc_started_ts,
                                            "tool_call": {
                                                "id": tc.id,
                                                "name": tc.name,
                                                "params": tc.arguments,
                                                "response": err_out,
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
                                            content: err_out,
                                            tool_call_id: Some(tc.id.clone()),
                                            tool_calls: Vec::new(),
                                        });
                                        continue;
                                    }
                                    Ok(questions) => {
                                        let decision = request_ask_user_interaction(
                                            &pending_interactions,
                                            &sessions,
                                            &events,
                                            &req_id_clone,
                                            &sid,
                                            &msg_id_clone,
                                            &provider_id,
                                            &model_id,
                                            &revision,
                                            &completed_blocks,
                                            &block_id,
                                            tc,
                                            &questions,
                                            &cancel,
                                        )
                                        .await;
                                        let dur_ms = tc_started_inst.elapsed().as_millis() as i64;
                                        let action_block_id = format!("{msg_id_clone}-q-{}", tc.id);
                                        let q_texts = questions
                                            .iter()
                                            .filter_map(|q| q.get("question").and_then(Value::as_str))
                                            .collect::<Vec<_>>()
                                            .join("\n");
                                        let q_json = serde_json::to_string(&questions)
                                            .unwrap_or_else(|_| "[]".into());
                                        let first_q = questions.first();
                                        let first_multi = first_q
                                            .and_then(|q| q.get("multiSelect"))
                                            .and_then(Value::as_bool)
                                            .unwrap_or(false);
                                        let first_custom = first_q
                                            .and_then(|q| q.get("allowCustom"))
                                            .and_then(Value::as_bool)
                                            .unwrap_or(true);
                                        let first_opts = first_q
                                            .and_then(|q| q.get("options"))
                                            .cloned()
                                            .unwrap_or_else(|| json!([]));

                                        if decision.approved {
                                            let (answer_summary, response_json) =
                                                format_ask_user_answer(&questions, &decision);
                                            let _ = sessions.record_tool_tape_entry(
                                                &sid,
                                                "tool_result",
                                                &req_id_clone,
                                                &msg_id_clone,
                                                &tc.id,
                                                &tc.name,
                                                "success",
                                                Some(dur_ms),
                                                None,
                                                Some("User answered structured question"),
                                            );
                                            completed_blocks.push(json!({
                                                "id": block_id,
                                                "type": "tool_call",
                                                "status": "success",
                                                "timestamp": tc_started_ts,
                                                "tool_call": {
                                                    "id": tc.id,
                                                    "name": tc.name,
                                                    "params": tc.arguments,
                                                    "response": response_json,
                                                }
                                            }));
                                            completed_blocks.push(json!({
                                                "id": action_block_id,
                                                "type": "action",
                                                "action_type": "question_request",
                                                "status": "success",
                                                "timestamp": tc_started_ts,
                                                "content": q_texts,
                                                "tool_call": {
                                                    "id": tc.id,
                                                    "name": "ask_user",
                                                    "params": tc.arguments,
                                                },
                                                "extra": {
                                                    "toolCallId": tc.id,
                                                    "runId": req_id_clone,
                                                    "interactionStatus": "answered",
                                                    "needsUserAction": false,
                                                    "questionResolution": "replied",
                                                    "dimRequestId": req_id_clone,
                                                    "dimQuestions": q_json,
                                                    "questions": questions,
                                                    "questionHeader": first_q.and_then(|q| q.get("header")).cloned().unwrap_or(Value::Null),
                                                    "question": q_texts,
                                                    "questionText": q_texts,
                                                    "options": first_opts,
                                                    "questionOptions": first_opts,
                                                    "multiSelect": first_multi,
                                                    "questionMultiple": first_multi,
                                                    "allowOther": first_custom,
                                                    "questionCustom": first_custom,
                                                    "answerText": answer_summary,
                                                }
                                            }));
                                            // T13: Durably persist answered ask_user state immediately so a crash
                                            // after submission preserves the user's answer without duplicating tool_result!
                                            let settled_json = serde_json::to_string(&completed_blocks)
                                                .unwrap_or_else(|_| "[]".into());
                                            let _ = sessions.update_message_content(
                                                &msg_id_clone,
                                                &settled_json,
                                                "pending",
                                                None,
                                            );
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
                                                content: response_json,
                                                tool_call_id: Some(tc.id.clone()),
                                                tool_calls: Vec::new(),
                                            });
                                            continue;
                                        } else {
                                            let is_turn_cancel = cancel.is_cancelled();
                                            let cancel_json = json!({
                                                "status": "cancelled",
                                                "declined": true,
                                                "answers": [],
                                            })
                                            .to_string();
                                            let err_note = if is_turn_cancel {
                                                "ask_user cancelled because turn stopped"
                                            } else {
                                                "User cancelled ask_user question"
                                            };
                                            let _ = sessions.record_tool_tape_entry(
                                                &sid,
                                                "tool_result",
                                                &req_id_clone,
                                                &msg_id_clone,
                                                &tc.id,
                                                &tc.name,
                                                "cancelled",
                                                Some(dur_ms),
                                                Some(err_note),
                                                None,
                                            );
                                            completed_blocks.push(json!({
                                                "id": block_id,
                                                "type": "tool_call",
                                                "status": "denied",
                                                "timestamp": tc_started_ts,
                                                "tool_call": {
                                                    "id": tc.id,
                                                    "name": tc.name,
                                                    "params": tc.arguments,
                                                    "response": cancel_json,
                                                }
                                            }));
                                            completed_blocks.push(json!({
                                                "id": action_block_id,
                                                "type": "action",
                                                "action_type": "question_request",
                                                "status": "rejected",
                                                "timestamp": tc_started_ts,
                                                "content": q_texts,
                                                "tool_call": {
                                                    "id": tc.id,
                                                    "name": "ask_user",
                                                    "params": tc.arguments,
                                                },
                                                "extra": {
                                                    "toolCallId": tc.id,
                                                    "runId": req_id_clone,
                                                    "interactionStatus": "rejected",
                                                    "needsUserAction": false,
                                                    "questionResolution": "rejected",
                                                    "dimRequestId": req_id_clone,
                                                    "dimQuestions": q_json,
                                                    "questions": questions,
                                                    "questionHeader": first_q.and_then(|q| q.get("header")).cloned().unwrap_or(Value::Null),
                                                    "question": q_texts,
                                                    "questionText": q_texts,
                                                    "options": first_opts,
                                                    "questionOptions": first_opts,
                                                    "multiSelect": first_multi,
                                                    "questionMultiple": first_multi,
                                                    "allowOther": first_custom,
                                                    "questionCustom": first_custom,
                                                }
                                            }));
                                            let settled_json = serde_json::to_string(&completed_blocks)
                                                .unwrap_or_else(|_| "[]".into());
                                            let _ = sessions.update_message_content(
                                                &msg_id_clone,
                                                &settled_json,
                                                "pending",
                                                None,
                                            );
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
                                            if is_turn_cancel {
                                                turn_cancelled = true;
                                                break;
                                            }
                                            current_messages.push(ChatMessageInput {
                                                role: "tool".into(),
                                                content: cancel_json,
                                                tool_call_id: Some(tc.id.clone()),
                                                tool_calls: Vec::new(),
                                            });
                                            continue;
                                        }
                                    }
                                }
                            }

                            if policy.as_deref() == Some("deny") {
                                let denied_msg = "Tool call denied by plugin policy".to_string();
                                let dur_ms = tc_started_inst.elapsed().as_millis() as i64;
                                let _ = sessions.record_tool_tape_entry(
                                    &sid,
                                    "tool_result",
                                    &req_id_clone,
                                    &msg_id_clone,
                                    &tc.id,
                                    &tc.name,
                                    "denied",
                                    Some(dur_ms),
                                    Some(&denied_msg),
                                    None,
                                );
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
                                        && !is_read_only_tool_call(&canonical_name, &tc.arguments)
                                        && !already_remembered
                                }
                            };

                            let (approved, cancelled_at_approval) = if !needs_approval {
                                (true, false)
                            } else {
                                let decision = request_tool_approval(
                                    &pending_interactions,
                                    &sessions,
                                    &events,
                                    &req_id_clone,
                                    &sid,
                                    &msg_id_clone,
                                    &provider_id,
                                    &model_id,
                                    project_dir.as_deref(),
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
                                (decision.approved, decision.cancelled || cancel.is_cancelled())
                            };

                            if !approved {
                                let dur_ms = tc_started_inst.elapsed().as_millis() as i64;
                                let (tape_st, denied_msg) = if cancelled_at_approval {
                                    ("cancelled", "Tool call cancelled".to_string())
                                } else {
                                    ("denied", "Tool call denied by user".to_string())
                                };
                                let _ = sessions.record_tool_tape_entry(
                                    &sid,
                                    "tool_result",
                                    &req_id_clone,
                                    &msg_id_clone,
                                    &tc.id,
                                    &tc.name,
                                    tape_st,
                                    Some(dur_ms),
                                    Some(&denied_msg),
                                    None,
                                );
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
                                if cancelled_at_approval {
                                    turn_cancelled = true;
                                    break;
                                }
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

                            let outcome = if let Some(exec) = &tool_executor {
                                let args_val: Value = serde_json::from_str(&tc.arguments)
                                    .unwrap_or_else(|_| json!({}));
                                let exec_fut = exec(
                                    sid.clone(),
                                    tc.id.clone(),
                                    canonical_name.clone(),
                                    args_val,
                                );
                                tokio::select! {
                                    _ = cancel.cancelled() => ToolExecOutcome {
                                        status: "cancelled",
                                        output: "Tool execution cancelled".to_string(),
                                        is_error: true,
                                        tape_error_summary: Some("Tool execution cancelled".to_string()),
                                        tape_summary: Some("Tool execution cancelled".to_string()),
                                        cancelled: true,
                                    },
                                    res = exec_fut => classify_tool_exec_result(&tc.name, res),
                                }
                            } else {
                                let msg = format!(
                                    "Tool `{}` is not registered in this runtime",
                                    tc.name
                                );
                                ToolExecOutcome {
                                    status: "error",
                                    output: msg.clone(),
                                    is_error: true,
                                    tape_error_summary: Some(msg.clone()),
                                    tape_summary: Some(msg),
                                    cancelled: false,
                                }
                            };

                            let tool_status = outcome.status;
                            let tool_output = outcome.output;
                            let cancelled_during_exec = outcome.cancelled;
                            let dur_ms = tc_started_inst.elapsed().as_millis() as i64;
                            let _ = sessions.record_tool_tape_entry(
                                &sid,
                                "tool_result",
                                &req_id_clone,
                                &msg_id_clone,
                                &tc.id,
                                &tc.name,
                                tool_status,
                                Some(dur_ms),
                                outcome.tape_error_summary.as_deref(),
                                outcome.tape_summary.as_deref(),
                            );

                            let (display_output, llm_tool_content) =
                                if !outcome.is_error && tool_status == "success" {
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
                                    (tool_output.clone(), tool_output.clone())
                                };

                            let mut tc_obj = json!({
                                "id": tc.id,
                                "name": tc.name,
                                "params": tc.arguments,
                                "response": display_output,
                            });
                            let mut llm_tool_content = llm_tool_content;
                            let mut extra_obj: Option<Value> = None;
                            let mut generated_image_blocks: Vec<Value> = Vec::new();

                            if tool_status == "success" {
                                if tc.name == "html_render" {
                                    if let Ok(parsed_out) = serde_json::from_str::<Value>(&tool_output)
                                    {
                                        if let Some(summary) =
                                            parsed_out.get("summary").and_then(Value::as_str)
                                        {
                                            tc_obj["response"] = json!(summary);
                                            llm_tool_content = summary.to_string();
                                        }
                                        if let Some(hr) = parsed_out.get("htmlRender") {
                                            tc_obj["htmlRender"] = hr.clone();
                                            extra_obj = Some(json!({
                                                "htmlRender": hr,
                                                "sections": [],
                                            }));
                                            if let Some(pid) =
                                                hr.get("panelId").and_then(Value::as_str)
                                            {
                                                sessions.bind_html_render_panel_block(
                                                    &sid,
                                                    pid,
                                                    &msg_id_clone,
                                                    &block_id,
                                                );
                                            }
                                        }
                                    }
                                } else if tc.name == "html_render_section" {
                                    if let Ok(parsed_out) = serde_json::from_str::<Value>(&tool_output)
                                    {
                                        if let Some(summary) =
                                            parsed_out.get("summary").and_then(Value::as_str)
                                        {
                                            tc_obj["response"] = json!(summary);
                                            llm_tool_content = summary.to_string();
                                        }
                                        if let (Some(pid), Some(secs)) = (
                                            parsed_out.get("panelId").and_then(Value::as_str),
                                            parsed_out.get("sections").and_then(Value::as_array),
                                        ) {
                                            for prev in &mut completed_blocks {
                                                if prev.pointer("/tool_call/htmlRender/panelId")
                                                    .and_then(Value::as_str)
                                                    == Some(pid)
                                                {
                                                    if let Some(obj) = prev.as_object_mut() {
                                                        let ex = obj
                                                            .entry("extra".to_string())
                                                            .or_insert_with(|| json!({}));
                                                        if let Some(ex_map) = ex.as_object_mut() {
                                                            ex_map.insert(
                                                                "sections".into(),
                                                                Value::Array(secs.clone()),
                                                            );
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                } else if tc.name == "image_generate" {
                                    if let Ok(parsed_out) = serde_json::from_str::<Value>(&tool_output)
                                    {
                                        if let Some(arts) =
                                            parsed_out.get("artifacts").and_then(Value::as_array)
                                        {
                                            for (img_idx, art) in arts.iter().enumerate() {
                                                if let Some(path) =
                                                    art.get("path").and_then(Value::as_str)
                                                {
                                                    let mime = art
                                                        .get("mimeType")
                                                        .and_then(Value::as_str)
                                                        .unwrap_or("image/png");
                                                    let uri = format!("file://{path}");
                                                    generated_image_blocks.push(json!({
                                                        "id": format!("{block_id}-img-{img_idx}"),
                                                        "type": "image",
                                                        "status": "success",
                                                        "timestamp": now_ms(),
                                                        "mediaUri": uri,
                                                        "image_data": {
                                                            "data": uri,
                                                            "mimeType": mime,
                                                        }
                                                    }));
                                                }
                                            }
                                        }
                                    }
                                }
                            }

                            let mut blk = json!({
                                "id": block_id,
                                "type": "tool_call",
                                "status": if cancelled_during_exec { "denied" } else { tool_status },
                                "timestamp": tc_started_ts,
                                "tool_call": tc_obj,
                            });
                            if let Some(ex) = extra_obj {
                                blk["extra"] = ex;
                            }
                            completed_blocks.push(blk);
                            completed_blocks.extend(generated_image_blocks);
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

                            if cancelled_during_exec {
                                turn_cancelled = true;
                                break;
                            }

                            current_messages.push(ChatMessageInput {
                                role: "tool".into(),
                                content: llm_tool_content,
                                tool_call_id: Some(tc.id.clone()),
                                tool_calls: Vec::new(),
                            });
                        }

                        if turn_cancelled {
                            final_status = "sent".into();
                            let mut m = serde_json::Map::new();
                            m.insert("runOutcome".into(), json!("cancelled"));
                            llm_extra_meta = Some(m);
                            break;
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
                        // Keep already displayed output on cancellation and transport errors.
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
                        if err == "cancelled" {
                            final_status = "sent".into();
                            let mut m = serde_json::Map::new();
                            m.insert("runOutcome".into(), json!("cancelled"));
                            llm_extra_meta = Some(m);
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
                llm_extra_meta.as_ref(),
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
        let start = self.turn_start.lock().map_err(|e| e.to_string())?;
        if self.sessions.has_active_run(session_id) {
            return Err("Cannot retry while a turn is active".into());
        }
        let user = self.sessions.retry_user(session_id, target_message_id)?;
        let raw = user["content"].as_str().unwrap_or("");
        let payload = serde_json::from_str::<Value>(raw)
            .ok()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({ "text": raw }));
        self.start_turn(start, session_id, &payload, Vec::new(), None, Some(&user))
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
                Some(self.send_message_with_options(sid, content, Vec::new(), sub_id))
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
                let req_sid = input
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let tc_id = input.get("toolCallId").and_then(Value::as_str).unwrap_or("");
                let resp = input.get("response").cloned().unwrap_or_else(|| json!({}));
                let kind = resp.get("kind").and_then(Value::as_str).unwrap_or("");
                let perm_req_id = resp.get("permissionRequestId").and_then(Value::as_str);

                let (approved, remember, response_text, answers, waiting_for_user, cancelled) =
                    match kind {
                        "permission" => {
                            let granted = resp
                                .get("granted")
                                .or_else(|| resp.get("approved"))
                                .or_else(|| resp.get("allow"))
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            let rem = resp.get("remember").and_then(Value::as_bool).unwrap_or(false);
                            let option_id = resp
                                .get("optionId")
                                .and_then(Value::as_str)
                                .map(String::from);
                            let cancelled = resp
                                .get("cancelled")
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            (granted, rem, option_id, None, false, cancelled)
                        }
                        "question_option" => {
                            let ans = resp.get("answers").cloned();
                            let txt = resp
                                .get("optionLabel")
                                .and_then(Value::as_str)
                                .map(String::from)
                                .or_else(|| ans.as_ref().map(|v| v.to_string()));
                            (true, false, txt, ans, false, false)
                        }
                        "question_custom" => {
                            let txt = resp
                                .get("answerText")
                                .or_else(|| resp.get("text"))
                                .and_then(Value::as_str)
                                .map(String::from);
                            (true, false, txt, None, false, false)
                        }
                        "question_other" => (false, false, None, None, true, true),
                        "question_skip" => (false, false, None, None, false, true),
                        _ => {
                            let granted = resp
                                .get("granted")
                                .or_else(|| resp.get("approved"))
                                .or_else(|| resp.get("allow"))
                                .and_then(Value::as_bool)
                                .unwrap_or(kind == "approve");
                            let rem = resp.get("remember").and_then(Value::as_bool).unwrap_or(false);
                            let txt = resp.get("text").and_then(Value::as_str).map(String::from);
                            let ans = resp.get("answers").cloned();
                            (granted, rem, txt, ans, false, !granted)
                        }
                    };

                // Enforce session ownership BEFORE consuming the single-use pending entry!
                let lookup_res: Result<Option<PendingInteractionEntry>, String> = self
                    .pending_interactions
                    .lock()
                    .map_err(|_| "pending interactions lock poisoned".to_string())
                    .and_then(|mut g| {
                        let target_key = perm_req_id
                            .filter(|pid| !pid.is_empty())
                            .and_then(|pid| {
                                g.iter()
                                    .find(|(_, e)| e.permission_request_id == pid)
                                    .map(|(k, _)| k.clone())
                            })
                            .or_else(|| {
                                if !tc_id.is_empty() {
                                    if let Some(want_sid) = req_sid {
                                        return g
                                            .iter()
                                            .find(|(k, e)| {
                                                e.session_id == want_sid
                                                    && (k.as_str() == tc_id
                                                        || e.tool_call_id == tc_id)
                                            })
                                            .map(|(k, _)| k.clone());
                                    }
                                }
                                None
                            })
                            .or_else(|| {
                                if tc_id.is_empty() {
                                    None
                                } else if g.contains_key(tc_id) {
                                    Some(tc_id.to_string())
                                } else {
                                    g.iter()
                                        .find(|(_, e)| e.tool_call_id == tc_id)
                                        .map(|(k, _)| k.clone())
                                }
                            });
                        let Some(key) = target_key else {
                            return Ok(None);
                        };
                        if let Some(entry) = g.get(&key) {
                            let acp = entry.remember_key.starts_with("acp:");
                            if (acp && kind != "permission")
                                || (resp.get("optionId").is_some()
                                    && (!acp
                                        || perm_req_id
                                            != Some(entry.permission_request_id.as_str())))
                                || perm_req_id.is_some_and(|id| id != entry.permission_request_id)
                                || (!tc_id.is_empty()
                                    && entry.tool_call_id != tc_id
                                    && key != tc_id)
                            {
                                return Ok(None);
                            }
                        }
                        if let Some(want_sid) = req_sid {
                            if let Some(entry) = g.get(&key) {
                                if entry.session_id != want_sid {
                                    return Err(
                                        "Native interaction does not belong to this session".into(),
                                    );
                                }
                            }
                        }
                        Ok(g.remove(&key))
                    });

                let entry_opt = match lookup_res {
                    Ok(opt) => opt,
                    Err(e) => return Some(Err(e)),
                };

                let resumed = if let Some(entry) = entry_opt {
                    if entry.kind == "permission" {
                        self.record_resolved_child_approval(
                            &entry.session_id,
                            &entry.tool_call_id,
                            &entry.permission_request_id,
                        );
                    }
                    if approved && remember && !cancelled && !entry.remember_key.starts_with("acp:")
                    {
                        if let Ok(mut g) = self.remembered_tools_by_session.lock() {
                            g.entry(entry.session_id)
                                .or_default()
                                .insert(entry.remember_key);
                        }
                    }
                    entry
                        .tx
                        .send(ToolInteractionDecision {
                            approved: approved && !cancelled,
                            remember_for_session: remember,
                            response_text,
                            answers,
                            cancelled,
                        })
                        .is_ok()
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
                let req_sid = input
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let tc_id = input.get("toolCallId").and_then(Value::as_str).unwrap_or("");
                let lookup_res: Result<Option<PendingInteractionEntry>, String> =
                    self.pending_interactions
                        .lock()
                        .map_err(|_| "pending interactions lock poisoned".to_string())
                        .and_then(|mut g| {
                            let target_key = if !tc_id.is_empty() {
                                if let Some(want_sid) = req_sid {
                                    g.iter()
                                        .find(|(k, e)| {
                                            e.session_id == want_sid
                                                && (k.as_str() == tc_id
                                                    || e.tool_call_id == tc_id)
                                        })
                                        .map(|(k, _)| k.clone())
                                } else {
                                    None
                                }
                                .or_else(|| {
                                    if g.contains_key(tc_id) {
                                        Some(tc_id.to_string())
                                    } else {
                                        g.iter()
                                            .find(|(_, e)| e.tool_call_id == tc_id)
                                            .map(|(k, _)| k.clone())
                                    }
                                })
                            } else {
                                None
                            };
                            let Some(key) = target_key else {
                                return Ok(None);
                            };
                            if let Some(want_sid) = req_sid {
                                if let Some(entry) = g.get(&key) {
                                    if entry.session_id != want_sid {
                                        return Err(
                                            "Native interaction does not belong to this session"
                                                .into(),
                                        );
                                    }
                                }
                            }
                            Ok(g.remove(&key))
                        });
                let entry_opt = match lookup_res {
                    Ok(opt) => opt,
                    Err(e) => return Some(Err(e)),
                };
                let dismissed = entry_opt
                    .map(|entry| {
                        if entry.kind == "permission" {
                            self.record_resolved_child_approval(
                                &entry.session_id,
                                &entry.tool_call_id,
                                &entry.permission_request_id,
                            );
                        }
                        let _ = entry.tx.send(ToolInteractionDecision {
                            approved: false,
                            remember_for_session: false,
                            response_text: None,
                            answers: None,
                            cancelled: true,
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

    pub(crate) fn stop_remote_turn(&self, sid: &str, first_assistant: &str) {
        if let Ok(turns) = self.active_turns.lock()
            && let Some(turn) = turns.get(sid)
            && turn.first_assistant == first_assistant
        {
            turn.cancel.cancel();
        }
    }

    pub(crate) fn pending_question(
        &self,
        sid: &str,
        assistant: &str,
    ) -> Option<(String, Vec<Value>)> {
        self.pending_interactions
            .lock()
            .ok()?
            .iter()
            .find_map(|(key, entry)| {
                let (id, questions) = entry.question.as_ref()?;
                (entry.session_id == sid && id == assistant)
                    .then(|| (key.clone(), questions.clone()))
            })
    }

    // Consume only the question we actually showed, even if the provider reuses tool call IDs.
    pub(crate) fn answer_remote_question(&self, sid: &str, key: &str, answers: Vec<Value>) -> bool {
        let Ok(mut pending) = self.pending_interactions.lock() else {
            return false;
        };
        if !pending
            .get(key)
            .is_some_and(|e| e.session_id == sid && e.question.is_some())
        {
            return false;
        }
        pending.remove(key).is_some_and(|entry| {
            entry
                .tx
                .send(ToolInteractionDecision {
                    approved: true,
                    remember_for_session: false,
                    response_text: None,
                    answers: Some(Value::Array(answers)),
                    cancelled: false,
                })
                .is_ok()
        })
    }

    pub fn cancel_session_stream(&self, session_id: &str) -> bool {
        let cancelled = if let Ok(mut g) = self.active_turns.lock() {
            if let Some(t) = g.remove(session_id) {
                t.cancel.cancel();
                true
            } else {
                false
            }
        } else {
            false
        };
        // A22: Immediately unblock any pending permission/question interactions for this session
        let pending_entries: Vec<PendingInteractionEntry> = self
            .pending_interactions
            .lock()
            .ok()
            .map(|mut g| {
                let keys: Vec<String> = g
                    .iter()
                    .filter(|(_, e)| e.session_id == session_id)
                    .map(|(k, _)| k.clone())
                    .collect();
                keys.into_iter().filter_map(|k| g.remove(&k)).collect()
            })
            .unwrap_or_default();
        let unblocked = !pending_entries.is_empty();
        for entry in pending_entries {
            let _ = entry.tx.send(ToolInteractionDecision {
                approved: false,
                remember_for_session: false,
                response_text: None,
                answers: None,
                cancelled: true,
            });
        }
        cancelled || unblocked
    }

    fn record_resolved_child_approval(
        &self,
        session_id: &str,
        tool_call_id: &str,
        permission_request_id: &str,
    ) {
        if let Ok(mut g) = self.resolved_child_approvals.lock() {
            let entries = g.entry(session_id.to_string()).or_default();
            entries.push((tool_call_id.to_string(), permission_request_id.to_string()));
            if entries.len() > 128 {
                let excess = entries.len() - 128;
                entries.drain(0..excess);
            }
        }
    }

    fn find_resolved_child_approval(
        &self,
        session_id: &str,
        tool_call_id: Option<&str>,
        permission_request_id: Option<&str>,
    ) -> Option<(String, String)> {
        let tid = tool_call_id.map(str::trim).filter(|s| !s.is_empty());
        let pid = permission_request_id
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if tid.is_none() && pid.is_none() {
            return None;
        }
        self.resolved_child_approvals.lock().ok().and_then(|g| {
            g.get(session_id).and_then(|list| {
                list.iter()
                    .rev()
                    .find(|(t, p)| {
                        let t_ok = tid.is_none_or(|want| t == want);
                        let p_ok = pid.is_none_or(|want| p == want);
                        t_ok && p_ok
                    })
                    .cloned()
            })
        })
    }

    pub fn respond_child_permission_interaction(
        &self,
        child_session_id: &str,
        tool_call_id: Option<&str>,
        permission_request_id: Option<&str>,
        approved: bool,
        remember: bool,
    ) -> ChildApprovalOutcome {
        let want_tid = tool_call_id.map(str::trim).filter(|s| !s.is_empty());
        let want_pid = permission_request_id
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let (entry_opt, had_any_pending_for_child) = self
            .pending_interactions
            .lock()
            .ok()
            .map(|mut g| {
                let has_any = g
                    .values()
                    .any(|e| e.session_id == child_session_id && e.kind == "permission");
                let key = if want_tid.is_some() || want_pid.is_some() {
                    g.iter()
                        .find(|(k, e)| {
                            e.session_id == child_session_id
                                && e.kind == "permission"
                                && want_tid
                                    .is_none_or(|tid| k.as_str() == tid || e.tool_call_id == tid)
                                && want_pid.is_none_or(|pid| e.permission_request_id == pid)
                        })
                        .map(|(k, _)| k.clone())
                } else {
                    g.iter()
                        .find(|(_, e)| e.session_id == child_session_id && e.kind == "permission")
                        .map(|(k, _)| k.clone())
                };
                (key.and_then(|k| g.remove(&k)), has_any)
            })
            .unwrap_or((None, false));

        if let Some(entry) = entry_opt {
            let resolved_tid = entry.tool_call_id.clone();
            let resolved_pid = entry.permission_request_id.clone();
            let send_res = entry.tx.send(ToolInteractionDecision {
                approved,
                remember_for_session: remember,
                response_text: None,
                answers: None,
                cancelled: !approved,
            });
            if send_res.is_ok() {
                if approved && remember && !entry.remember_key.starts_with("acp:") {
                    if let Ok(mut g) = self.remembered_tools_by_session.lock() {
                        g.entry(entry.session_id)
                            .or_default()
                            .insert(entry.remember_key);
                    }
                }
                self.record_resolved_child_approval(child_session_id, &resolved_tid, &resolved_pid);
                ChildApprovalOutcome::Resolved {
                    tool_call_id: resolved_tid,
                    permission_request_id: resolved_pid,
                }
            } else {
                ChildApprovalOutcome::NoPendingApproval
            }
        } else if let Some((resolved_tid, resolved_pid)) =
            self.find_resolved_child_approval(child_session_id, want_tid, want_pid)
        {
            ChildApprovalOutcome::AlreadyResolved {
                tool_call_id: resolved_tid,
                permission_request_id: resolved_pid,
            }
        } else if !had_any_pending_for_child {
            ChildApprovalOutcome::NoPendingApproval
        } else {
            ChildApprovalOutcome::NotFound {
                requested_tool_call_id: want_tid.map(String::from),
                requested_permission_request_id: want_pid.map(String::from),
            }
        }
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
    extra_meta: Option<&serde_json::Map<String, Value>>,
) {
    let completed_at = now_ms();
    let content_serialized = serde_json::to_string(&final_blocks).unwrap_or_else(|_| "[]".into());
    let mut final_meta = json!({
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
    if let (Some(dst), Some(extra)) = (final_meta.as_object_mut(), extra_meta) {
        for (k, v) in extra {
            dst.insert(k.clone(), v.clone());
        }
    }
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

struct AcpTapeRecord {
    kind: &'static str,
    tool_call_id: String,
    tool_name: String,
    status: &'static str,
    duration_ms: Option<i64>,
    error_summary: Option<String>,
    summary: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AcpToolProtocolStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
    Cancelled,
}

impl AcpToolProtocolStatus {
    fn from_raw(status: Option<&str>) -> Option<Self> {
        match status
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("pending") => Some(Self::Pending),
            Some("in_progress" | "in-progress" | "running") => Some(Self::InProgress),
            Some("completed" | "done" | "succeeded" | "success") => Some(Self::Completed),
            Some("failed" | "error") => Some(Self::Failed),
            Some("cancelled" | "canceled") => Some(Self::Cancelled),
            _ => None,
        }
    }

    fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    fn to_block_and_trace_status(self) -> (&'static str, Option<&'static str>) {
        match self {
            Self::Pending | Self::InProgress => ("loading", None),
            Self::Completed => ("success", Some("success")),
            Self::Failed => ("error", Some("error")),
            Self::Cancelled => ("cancelled", Some("cancelled")),
        }
    }
}

struct AcpTrackedToolCall {
    block_idx: usize,
    tool_call_id: String,
    tool_name: String,
    started_at: std::time::Instant,
    dispatched_recorded: bool,
    result_recorded: bool,
    protocol_status: AcpToolProtocolStatus,
    last_output: Option<String>,
}

struct AcpStreamState {
    blocks: Vec<Value>,
    content_block_seq: usize,
    reasoning_block_seq: usize,
    tool_block_seq: usize,
    active_content_idx: Option<usize>,
    active_reasoning_idx: Option<usize>,
    plan_block_idx: Option<usize>,
    tool_calls: HashMap<(String, String), AcpTrackedToolCall>,
}

impl AcpStreamState {
    fn new() -> Self {
        Self {
            blocks: Vec::new(),
            content_block_seq: 0,
            reasoning_block_seq: 0,
            tool_block_seq: 0,
            active_content_idx: None,
            active_reasoning_idx: None,
            plan_block_idx: None,
            tool_calls: HashMap::new(),
        }
    }

    fn close_active_content(&mut self) {
        if let Some(idx) = self.active_content_idx.take() {
            if let Some(blk) = self.blocks.get_mut(idx) {
                blk["status"] = json!("success");
            }
        }
    }

    fn close_active_reasoning(&mut self) {
        if let Some(idx) = self.active_reasoning_idx.take() {
            if let Some(blk) = self.blocks.get_mut(idx) {
                blk["status"] = json!("success");
                if let Some(rt) = blk.get_mut("reasoning_time").and_then(Value::as_object_mut) {
                    rt.insert("end".into(), json!(now_ms()));
                }
            }
        }
    }

    fn append_chunk(&mut self, msg_id: &str, chunk: &str) -> Vec<Value> {
        if chunk.is_empty() {
            return self.blocks.clone();
        }
        self.close_active_reasoning();
        if let Some(idx) = self.active_content_idx {
            if let Some(blk) = self.blocks.get_mut(idx) {
                if let Some(cur) = blk.get("content").and_then(Value::as_str) {
                    let mut next = String::with_capacity(cur.len() + chunk.len());
                    next.push_str(cur);
                    next.push_str(chunk);
                    blk["content"] = json!(next);
                    return self.blocks.clone();
                }
            }
        }
        let seq = self.content_block_seq;
        self.content_block_seq += 1;
        let idx = self.blocks.len();
        self.blocks.push(json!({
            "id": format!("{msg_id}-c-{seq}"),
            "type": "content",
            "content": chunk,
            "status": "loading",
            "timestamp": now_ms(),
        }));
        self.active_content_idx = Some(idx);
        self.blocks.clone()
    }

    fn append_thought(&mut self, msg_id: &str, chunk: &str) -> Vec<Value> {
        if chunk.is_empty() {
            return self.blocks.clone();
        }
        self.close_active_content();
        let now = now_ms();
        if let Some(idx) = self.active_reasoning_idx {
            if let Some(blk) = self.blocks.get_mut(idx) {
                if let Some(cur) = blk.get("content").and_then(Value::as_str) {
                    let mut next = String::with_capacity(cur.len() + chunk.len());
                    next.push_str(cur);
                    next.push_str(chunk);
                    blk["content"] = json!(next);
                    if let Some(rt) = blk.get_mut("reasoning_time").and_then(Value::as_object_mut) {
                        rt.insert("end".into(), json!(now));
                    }
                    return self.blocks.clone();
                }
            }
        }
        let seq = self.reasoning_block_seq;
        self.reasoning_block_seq += 1;
        let idx = self.blocks.len();
        self.blocks.push(json!({
            "id": format!("{msg_id}-r-{seq}"),
            "type": "reasoning_content",
            "content": chunk,
            "status": "loading",
            "timestamp": now,
            "reasoning_time": { "start": now, "end": now },
        }));
        self.active_reasoning_idx = Some(idx);
        self.blocks.clone()
    }

    fn apply_plan(&mut self, msg_id: &str, entries: Vec<Value>, raw: Value) -> Vec<Value> {
        let now = now_ms();
        let formatted = format_acp_plan_entries(&entries);
        let all_done = !entries.is_empty()
            && entries.iter().all(|e| {
                matches!(
                    e.get("status").and_then(Value::as_str),
                    Some("completed" | "done")
                )
            });
        let status = if all_done { "success" } else { "loading" };
        let extra = json!({
            "entries": entries,
            "rawPlan": raw,
        });
        if let Some(idx) = self.plan_block_idx {
            if let Some(blk) = self.blocks.get_mut(idx) {
                blk["content"] = json!(formatted);
                blk["status"] = json!(status);
                blk["extra"] = extra;
                return self.blocks.clone();
            }
        }
        self.close_active_content();
        self.close_active_reasoning();
        let idx = self.blocks.len();
        self.blocks.push(json!({
            "id": format!("{msg_id}-plan-0"),
            "type": "plan",
            "content": formatted,
            "status": status,
            "timestamp": now,
            "extra": extra,
        }));
        self.plan_block_idx = Some(idx);
        self.blocks.clone()
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_tool_call(
        &mut self,
        msg_id: &str,
        remote_session_id: String,
        tool_call_id: String,
        title: Option<String>,
        kind: Option<String>,
        status: Option<String>,
        raw_input: Option<Value>,
        raw_output: Option<Value>,
        content: Option<Value>,
        locations: Option<Value>,
    ) -> (Vec<Value>, Vec<AcpTapeRecord>) {
        let mut tapes = Vec::new();
        let key = (remote_session_id.clone(), tool_call_id.clone());
        let params_str = format_acp_tool_params(raw_input.as_ref(), locations.as_ref());
        let response_str = format_acp_tool_output(content.as_ref(), raw_output.as_ref());

        let parsed_status = AcpToolProtocolStatus::from_raw(status.as_deref());
        let initial_proto = parsed_status.unwrap_or(AcpToolProtocolStatus::Pending);
        let (initial_block_status, mut terminal_trace_status) =
            initial_proto.to_block_and_trace_status();

        if !self.tool_calls.contains_key(&key) {
            self.close_active_content();
            self.close_active_reasoning();
            let seq = self.tool_block_seq;
            self.tool_block_seq += 1;
            let idx = self.blocks.len();
            let tool_name = title
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| tool_call_id.clone());
            let mut tc_obj = json!({
                "id": tool_call_id,
                "name": tool_name,
                "params": params_str.clone().unwrap_or_default(),
            });
            if let Some(ref resp) = response_str {
                tc_obj["response"] = json!(resp);
            }
            let mut extra = serde_json::Map::new();
            extra.insert("acpRemoteSessionId".into(), json!(remote_session_id));
            extra.insert("toolSource".into(), json!("acp"));
            extra.insert("acpToolStatus".into(), json!(initial_proto.as_str()));
            if let Some(ref k) = kind {
                extra.insert("kind".into(), json!(k));
            }
            if let Some(ref locs) = locations {
                extra.insert("locations".into(), locs.clone());
            }
            self.blocks.push(json!({
                "id": format!("{msg_id}-acp-tc-{seq}"),
                "type": "tool_call",
                "status": initial_block_status,
                "timestamp": now_ms(),
                "tool_call": tc_obj,
                "extra": Value::Object(extra),
            }));
            self.tool_calls.insert(
                key.clone(),
                AcpTrackedToolCall {
                    block_idx: idx,
                    tool_call_id: tool_call_id.clone(),
                    tool_name: tool_name.clone(),
                    started_at: std::time::Instant::now(),
                    dispatched_recorded: true,
                    result_recorded: false,
                    protocol_status: initial_proto,
                    last_output: response_str.clone(),
                },
            );
            tapes.push(AcpTapeRecord {
                kind: "tool_call",
                tool_call_id: tool_call_id.clone(),
                tool_name,
                status: "dispatched",
                duration_ms: None,
                error_summary: None,
                summary: params_str.clone(),
            });
        } else if let Some(tracked) = self.tool_calls.get_mut(&key) {
            if let Some(ref new_title) = title.as_ref().filter(|s| !s.is_empty()) {
                tracked.tool_name = (*new_title).clone();
            }
            if let Some(ref resp) = response_str {
                tracked.last_output = Some(resp.clone());
            }
            let next_proto = if let Some(ps) = parsed_status {
                if !tracked.protocol_status.is_terminal() || ps.is_terminal() {
                    tracked.protocol_status = ps;
                }
                Some(tracked.protocol_status)
            } else {
                None
            };
            let effective_proto = next_proto.unwrap_or(tracked.protocol_status);
            let (block_status, next_trace) = effective_proto.to_block_and_trace_status();
            terminal_trace_status = if tracked.result_recorded {
                None
            } else {
                next_trace
            };
            if let Some(blk) = self.blocks.get_mut(tracked.block_idx) {
                if next_proto.is_some() {
                    blk["status"] = json!(block_status);
                }
                if let Some(tc_obj) = blk.get_mut("tool_call").and_then(Value::as_object_mut) {
                    tc_obj.insert("name".into(), json!(tracked.tool_name));
                    if let Some(ref p) = params_str {
                        tc_obj.insert("params".into(), json!(p));
                    }
                    if let Some(ref resp) = response_str {
                        let merged = match tc_obj.get("response").and_then(Value::as_str) {
                            Some(prev)
                                if !prev.is_empty()
                                    && prev != resp
                                    && !resp.starts_with(prev)
                                    && !effective_proto.is_terminal() =>
                            {
                                format!("{prev}\n{resp}")
                            }
                            _ => resp.clone(),
                        };
                        tc_obj.insert("response".into(), json!(merged));
                        tracked.last_output = Some(merged);
                    }
                }
                if let Some(extra) = blk.get_mut("extra").and_then(Value::as_object_mut) {
                    extra.insert("acpToolStatus".into(), json!(effective_proto.as_str()));
                    if let Some(ref k) = kind {
                        extra.insert("kind".into(), json!(k));
                    }
                    if let Some(ref locs) = locations {
                        extra.insert("locations".into(), locs.clone());
                    }
                }
            }
        }

        if let Some(trace_st) = terminal_trace_status {
            if let Some(tracked) = self.tool_calls.get_mut(&key) {
                if !tracked.result_recorded {
                    tracked.result_recorded = true;
                    let dur_ms = tracked.started_at.elapsed().as_millis() as i64;
                    let is_err = trace_st == "error";
                    let out_preview = tracked.last_output.clone();
                    tapes.push(AcpTapeRecord {
                        kind: "tool_result",
                        tool_call_id: tracked.tool_call_id.clone(),
                        tool_name: tracked.tool_name.clone(),
                        status: trace_st,
                        duration_ms: Some(dur_ms),
                        error_summary: if is_err {
                            out_preview
                                .clone()
                                .or_else(|| Some(format!("ACP tool `{}` failed", tracked.tool_name)))
                        } else {
                            None
                        },
                        summary: if trace_st == "cancelled" {
                            out_preview.or_else(|| {
                                Some(format!("ACP tool `{}` cancelled", tracked.tool_name))
                            })
                        } else if !is_err {
                            out_preview
                        } else {
                            None
                        },
                    });
                }
            }
        }

        (self.blocks.clone(), tapes)
    }

    fn apply_event(
        &mut self,
        msg_id: &str,
        event: AcpSessionEvent,
    ) -> (Option<Vec<Value>>, Vec<AcpTapeRecord>) {
        match event {
            AcpSessionEvent::MessageChunk { text } => {
                if text.is_empty() {
                    (None, Vec::new())
                } else {
                    (Some(self.append_chunk(msg_id, &text)), Vec::new())
                }
            }
            AcpSessionEvent::ThoughtChunk { text } => {
                if text.is_empty() {
                    (None, Vec::new())
                } else {
                    (Some(self.append_thought(msg_id, &text)), Vec::new())
                }
            }
            AcpSessionEvent::Plan { entries, raw } => {
                (Some(self.apply_plan(msg_id, entries, raw)), Vec::new())
            }
            AcpSessionEvent::ToolCall {
                remote_session_id,
                tool_call_id,
                title,
                kind,
                status,
                raw_input,
                raw_output,
                content,
                locations,
                is_update: _,
            } => {
                let (blocks, tapes) = self.apply_tool_call(
                    msg_id,
                    remote_session_id,
                    tool_call_id,
                    title,
                    kind,
                    status,
                    raw_input,
                    raw_output,
                    content,
                    locations,
                );
                (Some(blocks), tapes)
            }
        }
    }

    fn finalize_open_tool_calls(&mut self, turn_status: AcpPromptStatus) -> Vec<AcpTapeRecord> {
        let mut tapes = Vec::new();
        for tracked in self.tool_calls.values_mut() {
            if !tracked.result_recorded {
                tracked.result_recorded = true;
                let dur_ms = tracked.started_at.elapsed().as_millis() as i64;
                match turn_status {
                    AcpPromptStatus::Completed => {
                        // A25: NEVER fabricate `success` for ACP tool calls that lacked an
                        // explicit terminal `tool_call_update` (`completed`/`failed`/`cancelled`).
                        if let Some(blk) = self.blocks.get_mut(tracked.block_idx) {
                            blk["status"] = json!("unconfirmed");
                            if let Some(obj) = blk.as_object_mut() {
                                let ex = obj
                                    .entry("extra".to_string())
                                    .or_insert_with(|| json!({}));
                                if let Some(ex_map) = ex.as_object_mut() {
                                    ex_map.insert("unconfirmed".into(), json!(true));
                                    ex_map.insert(
                                        "unconfirmedReason".into(),
                                        json!("acp_turn_ended_without_tool_result"),
                                    );
                                    ex_map.insert(
                                        "acpToolStatus".into(),
                                        json!(tracked.protocol_status.as_str()),
                                    );
                                }
                            }
                        }
                        tapes.push(AcpTapeRecord {
                            kind: "tool_result",
                            tool_call_id: tracked.tool_call_id.clone(),
                            tool_name: tracked.tool_name.clone(),
                            status: "unconfirmed",
                            duration_ms: Some(dur_ms),
                            error_summary: None,
                            summary: Some(format!(
                                "{} unconfirmed: ACP turn ended without a terminal tool_call_update",
                                tracked.tool_name
                            )),
                        });
                    }
                    AcpPromptStatus::Cancelled => {
                        tracked.protocol_status = AcpToolProtocolStatus::Cancelled;
                        if let Some(blk) = self.blocks.get_mut(tracked.block_idx) {
                            if blk.get("status").and_then(Value::as_str) == Some("loading") {
                                blk["status"] = json!("cancelled");
                            }
                            if let Some(ex_map) =
                                blk.get_mut("extra").and_then(Value::as_object_mut)
                            {
                                ex_map.insert("acpToolStatus".into(), json!("cancelled"));
                            }
                        }
                        tapes.push(AcpTapeRecord {
                            kind: "tool_result",
                            tool_call_id: tracked.tool_call_id.clone(),
                            tool_name: tracked.tool_name.clone(),
                            status: "cancelled",
                            duration_ms: Some(dur_ms),
                            error_summary: None,
                            summary: tracked.last_output.clone().or_else(|| {
                                Some(format!("ACP tool `{}` cancelled", tracked.tool_name))
                            }),
                        });
                    }
                    AcpPromptStatus::Refused | AcpPromptStatus::Error => {
                        tracked.protocol_status = AcpToolProtocolStatus::Failed;
                        if let Some(blk) = self.blocks.get_mut(tracked.block_idx) {
                            if blk.get("status").and_then(Value::as_str) == Some("loading") {
                                blk["status"] = json!("error");
                            }
                            if let Some(ex_map) =
                                blk.get_mut("extra").and_then(Value::as_object_mut)
                            {
                                ex_map.insert("acpToolStatus".into(), json!("failed"));
                            }
                        }
                        tapes.push(AcpTapeRecord {
                            kind: "tool_result",
                            tool_call_id: tracked.tool_call_id.clone(),
                            tool_name: tracked.tool_name.clone(),
                            status: "error",
                            duration_ms: Some(dur_ms),
                            error_summary: tracked.last_output.clone().or_else(|| {
                                Some(format!(
                                    "ACP tool `{}` terminated with turn status `{}`",
                                    tracked.tool_name,
                                    turn_status.as_str()
                                ))
                            }),
                            summary: None,
                        });
                    }
                }
            }
            let _ = tracked.dispatched_recorded;
        }
        tapes
    }

    fn tool_call_count(&self) -> usize {
        self.tool_calls.len()
    }

    fn push_permission_block(&mut self, action_block: Value) -> Vec<Value> {
        self.close_active_content();
        self.close_active_reasoning();
        self.blocks.push(action_block);
        self.blocks.clone()
    }

    fn settle_permission_block(
        &mut self,
        block_id: &str,
        status: &str,
        resolution: &str,
        selected_option_id: Option<&str>,
    ) -> Vec<Value> {
        if let Some(blk) = self
            .blocks
            .iter_mut()
            .find(|b| b.get("id").and_then(Value::as_str) == Some(block_id))
        {
            blk["status"] = json!(status);
            if let Some(extra) = blk.get_mut("extra").and_then(Value::as_object_mut) {
                extra.insert("needsUserAction".into(), json!(false));
                extra.insert("permissionResolution".into(), json!(resolution));
                extra.remove("selectedOptionId");
                if let Some(opt_id) = selected_option_id {
                    extra.insert("selectedOptionId".into(), json!(opt_id));
                }
            }
        }
        self.blocks.clone()
    }

    fn finish_content_blocks(&mut self) {
        self.close_active_content();
        self.close_active_reasoning();
        for blk in &mut self.blocks {
            if matches!(
                blk.get("type").and_then(Value::as_str),
                Some("content" | "reasoning_content" | "plan")
            ) && blk.get("status").and_then(Value::as_str) == Some("loading")
            {
                blk["status"] = json!("success");
            }
        }
    }

    fn has_content_text(&self) -> bool {
        self.blocks.iter().any(|b| {
            b.get("type").and_then(Value::as_str) == Some("content")
                && b.get("content")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
        })
    }
}

fn format_acp_plan_entries(entries: &[Value]) -> String {
    if entries.is_empty() {
        return String::new();
    }
    entries
        .iter()
        .filter_map(|entry| {
            let content = entry
                .get("content")
                .or_else(|| entry.get("title"))
                .or_else(|| entry.get("step"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            let status = entry
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("pending");
            let marker = match status {
                "completed" | "done" => "[x]",
                "in_progress" => "[-]",
                _ => "[ ]",
            };
            Some(format!("- {marker} {content}"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn format_acp_tool_params(raw_input: Option<&Value>, locations: Option<&Value>) -> Option<String> {
    if let Some(input) = raw_input.filter(|v| !v.is_null()) {
        if let Some(s) = input.as_str() {
            return Some(s.to_string());
        }
        return serde_json::to_string(input).ok();
    }
    if let Some(locs) = locations.and_then(Value::as_array).filter(|a| !a.is_empty()) {
        return serde_json::to_string(&json!({ "locations": locs })).ok();
    }
    None
}

fn format_acp_tool_output(content: Option<&Value>, raw_output: Option<&Value>) -> Option<String> {
    if let Some(c) = content.filter(|v| !v.is_null()) {
        let mut parts: Vec<String> = Vec::new();
        if let Some(s) = c.as_str() {
            if !s.is_empty() {
                parts.push(s.to_string());
            }
        } else if let Some(arr) = c.as_array() {
            for item in arr {
                if let Some(txt) = item
                    .pointer("/content/text")
                    .or_else(|| item.get("text"))
                    .and_then(Value::as_str)
                {
                    if !txt.is_empty() {
                        parts.push(txt.to_string());
                    }
                } else if item.get("type").and_then(Value::as_str) == Some("diff") {
                    let p = item.get("path").and_then(Value::as_str).unwrap_or("");
                    parts.push(format!("diff: {p}"));
                } else if let Some(s) = item.as_str() {
                    if !s.is_empty() {
                        parts.push(s.to_string());
                    }
                }
            }
        } else if let Some(txt) = c
            .pointer("/content/text")
            .or_else(|| c.get("text"))
            .and_then(Value::as_str)
        {
            if !txt.is_empty() {
                parts.push(txt.to_string());
            }
        }
        if !parts.is_empty() {
            return Some(parts.join("\n"));
        }
    }
    if let Some(ro) = raw_output.filter(|v| !v.is_null()) {
        if let Some(s) = ro.as_str() {
            return Some(s.to_string());
        }
        return serde_json::to_string(ro).ok();
    }
    None
}

struct AcpPendingCleanupGuard<'a> {
    on_cancel: Box<dyn Fn(Vec<Value>) + Send + 'a>,
    pending: Arc<Mutex<HashMap<String, PendingInteractionEntry>>>,
    pending_key: String,
    stream_state: Arc<Mutex<AcpStreamState>>,
    action_block_id: String,
    armed: bool,
}

impl Drop for AcpPendingCleanupGuard<'_> {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Ok(mut g) = self.pending.lock() {
            g.remove(&self.pending_key);
        }
        if let Ok(mut st) = self.stream_state.lock() {
            let blocks =
                st.settle_permission_block(&self.action_block_id, "denied", "cancelled", None);
            (self.on_cancel)(blocks);
        }
    }
}

fn resolve_acp_agent_id(agent_id: &str, model_id: &str) -> String {
    let aid = agent_id.trim();
    let mid = model_id.trim();
    if !aid.is_empty() && aid != "deepchat" && aid != "acp" {
        aid.to_string()
    } else if !mid.is_empty() && mid != "deepchat" && mid != "acp" {
        mid.to_string()
    } else if !aid.is_empty() {
        aid.to_string()
    } else {
        mid.to_string()
    }
}

fn format_acp_outcome_error(
    outcome: &AcpPromptOutcome,
    fallback: &str,
) -> (String, Option<String>) {
    // A24: When `classify_prompt_outcome` already composed the single-pass headline and preserved
    // the full sanitized `diagnostic_detail`, NEVER re-merge `stderr_summary` a second time.
    if outcome.diagnostic_detail.is_some() {
        let headline = outcome
            .error
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback)
            .to_string();
        return (headline, outcome.diagnostic_detail.clone());
    }
    compose_acp_error_summary(
        outcome.error.as_deref(),
        outcome.stderr_summary.as_deref(),
        fallback,
    )
}

fn has_visible_acp_output(blocks: &[Value]) -> bool {
    blocks.iter().any(|b| {
        let btype = b.get("type").and_then(Value::as_str).unwrap_or("");
        let is_notice = b
            .pointer("/extra/acpNotice")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if is_notice {
            return false;
        }
        match btype {
            "content" => b
                .get("content")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty()),
            "tool_call" | "plan" | "image" | "action" => true,
            "reasoning_content" => b
                .get("content")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty()),
            _ => false,
        }
    })
}

fn finalize_acp_outcome_blocks(
    stream_state: &Arc<Mutex<AcpStreamState>>,
    msg_id: &str,
    turn_started_ms: i64,
    outcome: &AcpPromptOutcome,
) -> (Vec<Value>, String, Option<String>) {
    let (mut blocks, has_streamed_content) = stream_state
        .lock()
        .ok()
        .map(|mut st| {
            st.finish_content_blocks();
            let has_text = st.has_content_text();
            (st.blocks.clone(), has_text)
        })
        .unwrap_or_else(|| (Vec::new(), false));

    if let Some(notice) = outcome
        .resume_notice
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        blocks.insert(
            0,
            json!({
                "id": format!("{msg_id}-acp-notice"),
                "type": "content",
                "content": format!("> {notice}"),
                "status": "success",
                "timestamp": turn_started_ms,
                "extra": {
                    "acpNotice": true,
                    "noticeKind": "session_resume",
                    "remoteSessionId": outcome.remote_session_id,
                }
            }),
        );
    }

    if !has_streamed_content && !outcome.text.trim().is_empty() {
        blocks.push(json!({
            "id": format!("{msg_id}-c-0"),
            "type": "content",
            "content": outcome.text,
            "status": "success",
            "timestamp": now_ms(),
        }));
    }

    match outcome.status {
        AcpPromptStatus::Completed => {
            // A20: Preserve valid tool-only, plan-only, reasoning-only, or text replies as `sent`.
            // When genuinely NO visible output exists (empty or whitespace-only text AND zero
            // visible tool/plan/reasoning/image/action blocks), NEVER fabricate a blank
            // `content: "", status: "success"` block — emit an explicit empty-output error notice!
            if !has_visible_acp_output(&blocks) {
                blocks.retain(|b| {
                    b.get("type").and_then(Value::as_str) != Some("content")
                        || b.pointer("/extra/acpNotice")
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                });
                let empty_msg =
                    "ACP agent finished the turn without producing any output. You can retry the message."
                        .to_string();
                blocks.push(json!({
                    "id": format!("{msg_id}-empty"),
                    "type": "error",
                    "content": empty_msg,
                    "status": "error",
                    "timestamp": now_ms(),
                    "extra": {
                        "acpStatus": "empty_output",
                        "emptyOutput": true,
                        "stopReason": outcome.stop_reason,
                        "remoteSessionId": outcome.remote_session_id,
                    }
                }));
                return (blocks, "error".into(), Some(empty_msg));
            }
            // A26: Persist structured output-limit truncation indicator for non-empty
            // `max_tokens` / `max_turn_requests` turns while keeping `status: "sent"`.
            if matches!(
                outcome.stop_reason.as_str(),
                "max_tokens" | "max_turn_requests"
            ) {
                blocks.push(json!({
                    "id": format!("{msg_id}-truncated"),
                    "type": "action",
                    "action_type": "output_truncated",
                    "status": "warning",
                    "content": "",
                    "timestamp": now_ms(),
                    "extra": {
                        "truncated": true,
                        "stopReason": outcome.stop_reason,
                        "canContinue": true,
                    }
                }));
            }
            (blocks, "sent".into(), None)
        }
        AcpPromptStatus::Refused => {
            let (err_msg, detail) =
                format_acp_outcome_error(outcome, "ACP agent refused the prompt");
            let mut extra = json!({
                "acpStatus": outcome.status.as_str(),
                "stopReason": outcome.stop_reason,
                "remoteSessionId": outcome.remote_session_id,
            });
            if let Some(d) = detail {
                extra["diagnosticDetail"] = json!(d);
            }
            blocks.push(json!({
                "id": format!("{msg_id}-err"),
                "type": "error",
                "content": err_msg,
                "status": "error",
                "timestamp": now_ms(),
                "extra": extra,
            }));
            (blocks, "error".into(), Some(err_msg))
        }
        AcpPromptStatus::Cancelled => {
            let (err_msg, detail) =
                format_acp_outcome_error(outcome, "ACP prompt was cancelled");
            let mut extra = json!({
                "acpStatus": outcome.status.as_str(),
                "stopReason": outcome.stop_reason,
                "remoteSessionId": outcome.remote_session_id,
            });
            if let Some(d) = detail {
                extra["diagnosticDetail"] = json!(d);
            }
            blocks.push(json!({
                "id": format!("{msg_id}-err"),
                "type": "error",
                "content": err_msg,
                "status": "error",
                "timestamp": now_ms(),
                "extra": extra,
            }));
            (blocks, "error".into(), Some(err_msg))
        }
        AcpPromptStatus::Error => {
            let (err_msg, detail) = format_acp_outcome_error(outcome, "ACP prompt failed");
            let mut extra = json!({
                "acpStatus": outcome.status.as_str(),
                "stopReason": outcome.stop_reason,
                "remoteSessionId": outcome.remote_session_id,
            });
            if let Some(d) = detail {
                extra["diagnosticDetail"] = json!(d);
            }
            blocks.push(json!({
                "id": format!("{msg_id}-err"),
                "type": "error",
                "content": err_msg,
                "status": "error",
                "timestamp": now_ms(),
                "extra": extra,
            }));
            (blocks, "error".into(), Some(err_msg))
        }
    }
}

fn map_interaction_decision_to_acp(
    decision: &ToolInteractionDecision,
    options: &[AcpPermissionOption],
) -> AcpPermissionDecision {
    if decision.cancelled {
        return AcpPermissionDecision::Cancelled;
    }
    if let Some(option_id) = &decision.response_text {
        let selection = AcpPermissionDecision::Selected {
            option_id: option_id.clone(),
        };
        return match selection.resolve(options) {
            Some(opt)
                if matches!(
                    (decision.approved, opt.kind.as_str()),
                    (true, "allow_once" | "allow_always")
                        | (false, "reject_once" | "reject_always")
                ) =>
            {
                selection
            }
            _ => AcpPermissionDecision::Cancelled,
        };
    }
    // Remembering a session decision cannot authorize a persistent ACP policy.
    // Persistent choices must provide an explicit option ID.
    if decision.approved {
        AcpPermissionDecision::AllowOnce
    } else {
        AcpPermissionDecision::RejectOnce
    }
}

#[allow(clippy::too_many_arguments)]
async fn await_acp_permission_decision(
    pending: &Arc<Mutex<HashMap<String, PendingInteractionEntry>>>,
    stream_state: &Arc<Mutex<AcpStreamState>>,
    sessions: &SessionService,
    events: &CoreEventSink,
    request_id: &str,
    session_id: &str,
    message_id: &str,
    provider_id: &str,
    model_id: &str,
    revision: &Arc<AtomicU64>,
    prompt: AcpPermissionPrompt,
    cancel: &CancellationToken,
) -> AcpPermissionDecision {
    let (tx, rx) = oneshot::channel();
    let perm_req_id = format!("acp_perm_{}", uuid::Uuid::new_v4().simple());
    let pending_key = format!("acp:{session_id}:{perm_req_id}");
    let action_block_id = format!("{message_id}-acp-perm-{perm_req_id}");

    if let Ok(mut g) = pending.lock() {
        g.insert(
            pending_key.clone(),
            PendingInteractionEntry {
                session_id: session_id.to_string(),
                tool_call_id: prompt.tool_call_id.clone(),
                kind: "permission".into(),
                question: None,
                remember_key: format!("acp:{}:{}", prompt.agent_id, prompt.tool_call_id),
                permission_request_id: perm_req_id.clone(),
                tx,
            },
        );
    }

    let mut guard = AcpPendingCleanupGuard {
        on_cancel: Box::new(|blocks| {
            let _ = sessions.update_message_content(
                message_id,
                &json!(blocks).to_string(),
                "pending",
                None,
            );
            emit_stream_snapshot(
                events,
                request_id,
                session_id,
                message_id,
                provider_id,
                model_id,
                revision,
                blocks,
            );
        }),
        pending: Arc::clone(pending),
        pending_key: pending_key.clone(),
        stream_state: Arc::clone(stream_state),
        action_block_id: action_block_id.clone(),
        armed: true,
    };

    let perm_type = match prompt.kind.as_deref() {
        Some("execute" | "command") => "command",
        Some("read") => "read",
        _ if prompt.command.is_some() => "command",
        _ => "write",
    };
    let description = if let Some(ref cmd) = prompt.command {
        if prompt.locations.is_empty() {
            format!("{} · {cmd}", prompt.title)
        } else {
            format!("{} · {cmd} ({})", prompt.title, prompt.locations.join(", "))
        }
    } else if !prompt.locations.is_empty() {
        format!("{} · {}", prompt.title, prompt.locations.join(", "))
    } else {
        prompt.title.clone()
    };
    let tool_params = if let Some(ref raw) = prompt.raw_input {
        raw.to_string()
    } else if let Some(ref cmd) = prompt.command {
        json!({ "command": cmd }).to_string()
    } else {
        "{}".to_string()
    };
    let options_val = serde_json::to_value(&prompt.options).unwrap_or_else(|_| json!([]));
    let perm_request_meta = json!({
        "toolName": prompt.title,
        "toolCallId": prompt.tool_call_id,
        "agentId": prompt.agent_id,
        "requestId": prompt.request_id,
        "kind": prompt.kind,
        "command": prompt.command,
        "locations": prompt.locations,
        "permissionType": perm_type,
        "options": options_val,
    });
    let rememberable = prompt.options.iter().any(|o| o.kind == "allow_always");

    let action_block = json!({
        "id": action_block_id,
        "type": "action",
        "action_type": "tool_call_permission",
        "status": "pending",
        "timestamp": now_ms(),
        "content": description,
        "tool_call": {
            "id": prompt.tool_call_id,
            "name": prompt.title,
            "params": tool_params,
        },
        "extra": {
            "needsUserAction": true,
            "permissionRequestId": perm_req_id,
            "permissionRequest": perm_request_meta.to_string(),
            "toolName": prompt.title,
            "toolSource": "acp",
            "agentId": prompt.agent_id,
            "acpRequestId": prompt.request_id,
            "acpOptions": options_val,
            "permissionType": perm_type,
            "rememberable": rememberable,
        }
    });

    if let Ok(mut st) = stream_state.lock() {
        let live_blocks = st.push_permission_block(action_block);
        if let Err(message) = sessions.update_message_content(
            message_id,
            &json!(live_blocks).to_string(),
            "pending",
            None,
        ) {
            st.settle_permission_block(&action_block_id, "denied", "error", None);
            return AcpPermissionDecision::Error {
                code: -32603,
                message,
            };
        }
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
    }

    let decision = tokio::select! {
        _ = cancel.cancelled() => {
            if let Ok(mut g) = pending.lock() {
                g.remove(&pending_key);
            }
            ToolInteractionDecision {
                approved: false,
                remember_for_session: false,
                response_text: None,
                answers: None,
                cancelled: true,
            }
        }
        res = rx => res.unwrap_or(ToolInteractionDecision {
            approved: false,
            remember_for_session: false,
            response_text: None,
            answers: None,
            cancelled: true,
        }),
    };

    guard.armed = false;
    let acp_decision = map_interaction_decision_to_acp(&decision, &prompt.options);
    let selected = acp_decision.resolve(&prompt.options);
    let (block_status, resolution, selected_opt) = match selected {
        Some(opt) => (
            if opt.kind.starts_with("allow") {
                "granted"
            } else {
                "denied"
            },
            opt.kind.as_str(),
            Some(opt.option_id.as_str()),
        ),
        None => ("denied", "cancelled", None),
    };

    if let Ok(mut st) = stream_state.lock() {
        let updated_blocks =
            st.settle_permission_block(&action_block_id, block_status, resolution, selected_opt);
        if let Err(message) = sessions.update_message_content(
            message_id,
            &json!(updated_blocks).to_string(),
            "pending",
            None,
        ) {
            st.settle_permission_block(&action_block_id, "denied", "error", None);
            return AcpPermissionDecision::Error {
                code: -32603,
                message,
            };
        }
        emit_stream_snapshot(
            events,
            request_id,
            session_id,
            message_id,
            provider_id,
            model_id,
            revision,
            updated_blocks,
        );
    }

    acp_decision
}

#[allow(clippy::too_many_arguments)]
async fn request_tool_approval(
    pending: &Arc<Mutex<HashMap<String, PendingInteractionEntry>>>,
    sessions: &Arc<SessionService>,
    events: &CoreEventSink,
    request_id: &str,
    session_id: &str,
    message_id: &str,
    provider_id: &str,
    model_id: &str,
    project_dir: Option<&str>,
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
                tool_call_id: tc.id.clone(),
                kind: "permission".into(),
                question: None,
                remember_key: tool_approval_remember_key(&tc.name, &tc.arguments),
                permission_request_id: perm_req_id.clone(),
                tx,
            },
        );
    }

    let (perm_description, perm_request_meta) =
        build_permission_confirmation_context(&tc.name, &tc.arguments, project_dir);

    let mut live_blocks = prior_blocks.to_vec();
    live_blocks.push(json!({
        "id": format!("{message_id}-perm-{}", tc.id),
        "type": "action",
        "action_type": "tool_call_permission",
        "status": "pending",
        "timestamp": now_ms(),
        "content": perm_description,
        "tool_call": {
            "id": tc.id,
            "name": tc.name,
            "params": tc.arguments,
        },
        "extra": {
            "toolCallId": tc.id,
            "runId": request_id,
            "interactionStatus": "pending",
            "needsUserAction": true,
            "permissionRequestId": perm_req_id,
            "permissionRequest": perm_request_meta.to_string(),
            "toolName": tc.name,
            "toolSource": "agent",
            "permissionType": if tc.name == "exec" { "command" } else { "write" },
            "rememberable": !matches!(tc.name.as_str(), "schedule" | "wait" | "wakeup" | "image_generate"),
        }
    }));
    // T13: Persist pending permission prompt durably before awaiting user input.
    let persisted_json = serde_json::to_string(&live_blocks).unwrap_or_else(|_| "[]".into());
    let _ = sessions.update_message_content(message_id, &persisted_json, "pending", None);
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
                answers: None,
                cancelled: true,
            }
        }
        res = rx => res.unwrap_or(ToolInteractionDecision {
            approved: false,
            remember_for_session: false,
            response_text: None,
            answers: None,
            cancelled: true,
        }),
    }
}

#[allow(clippy::too_many_arguments)]
async fn request_ask_user_interaction(
    pending: &Arc<Mutex<HashMap<String, PendingInteractionEntry>>>,
    sessions: &Arc<SessionService>,
    events: &CoreEventSink,
    request_id: &str,
    session_id: &str,
    message_id: &str,
    provider_id: &str,
    model_id: &str,
    revision: &Arc<AtomicU64>,
    prior_blocks: &[Value],
    tool_block_id: &str,
    tc: &ToolCallPayload,
    questions: &[Value],
    cancel: &CancellationToken,
) -> ToolInteractionDecision {
    let (tx, rx) = oneshot::channel();
    let req_key = format!("q_{}", uuid::Uuid::new_v4().simple());
    if let Ok(mut g) = pending.lock() {
        g.insert(
            req_key.clone(),
            PendingInteractionEntry {
                session_id: session_id.to_string(),
                tool_call_id: tc.id.clone(),
                kind: "question".into(),
                question: Some((message_id.into(), questions.to_vec())),
                remember_key: String::new(),
                permission_request_id: req_key.clone(),
                tx,
            },
        );
    }

    let q_texts = questions
        .iter()
        .filter_map(|q| q.get("question").and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join("\n");
    let q_json = serde_json::to_string(questions).unwrap_or_else(|_| "[]".into());
    let first_q = questions.first();
    let first_multi = first_q
        .and_then(|q| q.get("multiSelect"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let first_custom = first_q
        .and_then(|q| q.get("allowCustom"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let first_opts = first_q
        .and_then(|q| q.get("options"))
        .cloned()
        .unwrap_or_else(|| json!([]));

    let mut live_blocks = prior_blocks.to_vec();
    live_blocks.push(json!({
        "id": tool_block_id,
        "type": "tool_call",
        "status": "loading",
        "timestamp": now_ms(),
        "tool_call": {
            "id": tc.id,
            "name": tc.name,
            "params": tc.arguments,
        }
    }));
    live_blocks.push(json!({
        "id": format!("{message_id}-q-{}", tc.id),
        "type": "action",
        "action_type": "question_request",
        "status": "pending",
        "timestamp": now_ms(),
        "content": q_texts,
        "tool_call": {
            "id": tc.id,
            "name": "ask_user",
            "params": tc.arguments,
        },
        "extra": {
            "toolCallId": tc.id,
            "runId": request_id,
            "interactionStatus": "pending",
            "needsUserAction": true,
            "questionResolution": "asked",
            "dimRequestId": request_id,
            "dimQuestions": q_json,
            "questions": questions,
            "questionHeader": first_q.and_then(|q| q.get("header")).cloned().unwrap_or(Value::Null),
            "question": q_texts,
            "questionText": q_texts,
            "options": first_opts,
            "questionOptions": first_opts,
            "multiSelect": first_multi,
            "questionMultiple": first_multi,
            "allowOther": first_custom,
            "questionCustom": first_custom,
        }
    }));
    // T13: Persist structured pending ask_user snapshot durably to SQLite BEFORE waiting for input!
    let persisted_json = serde_json::to_string(&live_blocks).unwrap_or_else(|_| "[]".into());
    let _ = sessions.update_message_content(message_id, &persisted_json, "pending", None);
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
                g.remove(&req_key);
            }
            ToolInteractionDecision {
                approved: false,
                remember_for_session: false,
                response_text: None,
                answers: None,
                cancelled: true,
            }
        }
        res = rx => res.unwrap_or(ToolInteractionDecision {
            approved: false,
            remember_for_session: false,
            response_text: None,
            answers: None,
            cancelled: true,
        }),
    }
}

pub(crate) fn parse_ask_user_questions(raw_args: &str) -> Result<Vec<Value>, String> {
    let val: Value =
        serde_json::from_str(raw_args).map_err(|e| format!("arguments must be valid JSON: {e}"))?;
    let raw_list: Vec<Value> = if let Some(arr) = val.get("questions").and_then(Value::as_array) {
        arr.clone()
    } else if val.get("question").and_then(Value::as_str).is_some() {
        vec![val.clone()]
    } else {
        return Err("questions must be an array of 1 to 4 structured questions".into());
    };
    if raw_list.is_empty() || raw_list.len() > 4 {
        return Err("questions must contain between 1 and 4 items".into());
    }
    let mut seen_ids = HashSet::new();
    let mut normalized = Vec::with_capacity(raw_list.len());
    for (idx, item) in raw_list.iter().enumerate() {
        let obj = item
            .as_object()
            .ok_or_else(|| format!("question #{idx} must be an object"))?;
        let question = obj
            .get("question")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("question #{idx} requires non-empty `question` text"))?;
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| (idx + 1).to_string());
        if !seen_ids.insert(id.clone()) {
            return Err(format!("duplicate question id `{id}`"));
        }
        let raw_opts = obj
            .get("options")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut opts = Vec::with_capacity(raw_opts.len());
        for opt in &raw_opts {
            if let Some(s) = opt.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                opts.push(json!({ "label": s }));
            } else if let Some(o) = opt.as_object() {
                let label = o
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| format!("question `{id}` option requires non-empty label"))?;
                let mut opt_json = json!({ "label": label });
                if let Some(desc) = o
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    opt_json["description"] = json!(desc);
                }
                opts.push(opt_json);
            } else {
                return Err(format!("question `{id}` contains an invalid option"));
            }
        }
        let multi_select = obj
            .get("multiSelect")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let allow_custom = obj
            .get("allowCustom")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let mut q_out = json!({
            "id": id,
            "question": question,
            "options": opts,
            "multiSelect": multi_select,
            "allowCustom": allow_custom,
        });
        if let Some(header) = obj
            .get("header")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            q_out["header"] = json!(header);
        }
        normalized.push(q_out);
    }
    Ok(normalized)
}

fn format_ask_user_answer(
    questions: &[Value],
    decision: &ToolInteractionDecision,
) -> (String, String) {
    let mut structured_answers: Vec<Value> = Vec::new();
    let mut summary_lines: Vec<String> = Vec::new();

    if let Some(Value::Array(ans_arr)) = &decision.answers {
        for ans in ans_arr {
            let qid = ans
                .get("questionId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let q_text = questions
                .iter()
                .find(|q| q.get("id").and_then(Value::as_str) == Some(qid.as_str()))
                .and_then(|q| q.get("question").and_then(Value::as_str))
                .unwrap_or("");
            let selected: Vec<String> = ans
                .get("selected")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
                .unwrap_or_default();
            let custom = ans
                .get("custom")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);
            let mut parts = selected.clone();
            if let Some(ref c) = custom {
                parts.push(c.clone());
            }
            if !parts.is_empty() {
                summary_lines.push(parts.join(", "));
            }
            let mut item = json!({
                "questionId": qid,
                "question": q_text,
                "selected": selected,
            });
            if let Some(c) = custom {
                item["custom"] = json!(c);
            }
            structured_answers.push(item);
        }
    } else if let Some(ref txt) = decision.response_text {
        let trimmed = txt.trim();
        if let Some(first) = questions.first() {
            let qid = first.get("id").and_then(Value::as_str).unwrap_or("1");
            let q_text = first.get("question").and_then(Value::as_str).unwrap_or("");
            let is_multi = first
                .get("multiSelect")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let opt_labels: HashSet<&str> = first
                .get("options")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|o| o.get("label").and_then(Value::as_str))
                        .collect()
                })
                .unwrap_or_default();
            let selected: Vec<String> = if is_multi {
                trimmed
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && opt_labels.contains(*s))
                    .map(String::from)
                    .collect()
            } else if opt_labels.contains(trimmed) {
                vec![trimmed.to_string()]
            } else {
                Vec::new()
            };
            let custom = if selected.is_empty() && !trimmed.is_empty() {
                Some(trimmed.to_string())
            } else {
                None
            };
            let mut item = json!({
                "questionId": qid,
                "question": q_text,
                "selected": selected,
            });
            if let Some(c) = custom {
                item["custom"] = json!(c);
            }
            structured_answers.push(item);
        }
        if !trimmed.is_empty() {
            summary_lines.push(trimmed.to_string());
        }
    }

    let summary = summary_lines.join("\n");
    let response_json = json!({
        "status": "answered",
        "answers": structured_answers,
        "summary": summary,
    })
    .to_string();
    (summary, response_json)
}

fn build_permission_confirmation_context(
    tool_name: &str,
    raw_args: &str,
    project_dir: Option<&str>,
) -> (String, Value) {
    let parsed: Value = serde_json::from_str(raw_args).unwrap_or_else(|_| json!({}));
    let ws = parsed
        .get("workspace")
        .or_else(|| parsed.get("projectDir"))
        .and_then(Value::as_str)
        .or(project_dir)
        .unwrap_or("(none)");
    match tool_name {
        "schedule" | "wait" | "wakeup" => {
            let tz = parsed
                .get("timezone")
                .and_then(Value::as_str)
                .unwrap_or("UTC");
            let action = parsed
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("create");
            let trigger_desc = if let Some(cron) = parsed
                .get("cronExpr")
                .or_else(|| parsed.get("schedule"))
                .and_then(Value::as_str)
            {
                format!("cron `{cron}`")
            } else if let Some(secs) = parsed.get("delaySeconds").and_then(Value::as_f64) {
                format!("after {secs}s")
            } else if let Some(ms) = parsed.get("delayMs").and_then(Value::as_i64) {
                format!("after {ms}ms")
            } else if let Some(ts) = parsed
                .get("at")
                .or_else(|| parsed.get("until"))
                .or_else(|| parsed.get("triggerAt"))
            {
                format!("at {ts}")
            } else {
                action.to_string()
            };
            let desc = format!(
                "{tool_name} ({action}) · trigger: {trigger_desc} · timezone: {tz} · workspace: {ws}"
            );
            let meta = json!({
                "toolName": tool_name,
                "permissionType": "write",
                "action": action,
                "timezone": tz,
                "trigger": trigger_desc,
                "workspace": ws,
            });
            (desc, meta)
        }
        "image_generate" => {
            let size = parsed.get("size").and_then(Value::as_str).unwrap_or("default");
            let quality = parsed
                .get("quality")
                .and_then(Value::as_str)
                .unwrap_or("default");
            let desc = format!(
                "Generate image (may incur provider image generation cost) · size: {size} · quality: {quality}"
            );
            let meta = json!({
                "toolName": tool_name,
                "permissionType": "write",
                "size": size,
                "quality": quality,
                "costConfirmation": true,
            });
            (desc, meta)
        }
        _ => (
            String::new(),
            json!({
                "toolName": tool_name,
                "permissionType": if tool_name == "exec" { "command" } else { "write" },
            }),
        ),
    }
}

fn summarize_tool_dispatch_metadata(tool_name: &str, raw_args: &str) -> String {
    let keys: Vec<String> = serde_json::from_str::<Value>(raw_args)
        .ok()
        .and_then(|v| v.as_object().map(|m| m.keys().take(8).cloned().collect()))
        .unwrap_or_default();
    if keys.is_empty() {
        format!("{tool_name}()")
    } else {
        format!("{tool_name}({})", keys.join(", "))
    }
}

fn load_session_disabled_tool_set(
    sessions: &Arc<SessionService>,
    session_id: &str,
) -> HashSet<String> {
    let raw: Vec<String> = sessions
        .get_session(session_id)
        .ok()
        .flatten()
        .and_then(|s| s.get("disabledAgentTools").and_then(Value::as_array).cloned())
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    crate::tools::canonicalize_disabled_tool_names(&raw)
        .into_iter()
        .collect()
}

/// B05: Separates transport success (`Ok(String)`) from structured operational failure
/// (`ok: false` or `isError: true`) while preserving the full structured JSON payload for the LLM
/// and emitting a redacted, non-secret failure summary for Trace Inspector.
fn classify_tool_exec_result(tool_name: &str, res: Result<String, String>) -> ToolExecOutcome {
    match res {
        Ok(out) => {
            let parsed = serde_json::from_str::<Value>(&out).ok();
            let structured_error = parsed.as_ref().is_some_and(|v| {
                v.get("ok").and_then(Value::as_bool) == Some(false)
                    || v.get("isError").and_then(Value::as_bool) == Some(true)
            });
            if structured_error {
                let summary = parsed
                    .as_ref()
                    .map(|v| summarize_structured_tool_failure(tool_name, v))
                    .unwrap_or_else(|| format!("{tool_name} failed"));
                ToolExecOutcome {
                    status: "error",
                    output: out,
                    is_error: true,
                    tape_error_summary: Some(summary.clone()),
                    tape_summary: Some(summary),
                    cancelled: false,
                }
            } else {
                let summary = summarize_tool_result_metadata(tool_name, &out);
                ToolExecOutcome {
                    status: "success",
                    output: out,
                    is_error: false,
                    tape_error_summary: None,
                    tape_summary: Some(summary),
                    cancelled: false,
                }
            }
        }
        Err(err) => {
            let redacted = crate::sessions::redact_tape_text(&err, 220);
            let summary = format!("{tool_name} failed: {redacted}");
            ToolExecOutcome {
                status: "error",
                output: format!("Tool error: {err}"),
                is_error: true,
                tape_error_summary: Some(summary.clone()),
                tape_summary: Some(summary),
                cancelled: false,
            }
        }
    }
}

/// Builds a concise, secret-safe failure summary from a structured tool JSON payload.
/// Never reads raw `actual` or `expected` text fields (protecting password/sensitive inputs).
fn summarize_structured_tool_failure(tool_name: &str, val: &Value) -> String {
    if let Some(sum) = val
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return crate::sessions::redact_tape_text(sum, 240);
    }
    if let Some(err) = val
        .get("error")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let redacted = crate::sessions::redact_tape_text(err, 200);
        if redacted.starts_with(tool_name) {
            return redacted;
        }
        return format!("{tool_name} failed: {redacted}");
    }
    let status = val
        .get("status")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let reason = val
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if val.get("timedOut").and_then(Value::as_bool) == Some(true)
        || reason == Some("exec_timeout")
    {
        if let Some(ms) = val.get("timeoutMs").and_then(Value::as_u64) {
            return format!("{tool_name} timed out after {ms}ms (exec_timeout)");
        }
        return format!("{tool_name} timed out (exec_timeout)");
    }
    let lengths = match (
        val.get("actualLength").and_then(Value::as_u64),
        val.get("expectedLength").and_then(Value::as_u64),
    ) {
        (Some(a), Some(e)) => Some(format!("actualLength={a}, expectedLength={e}")),
        _ => None,
    };
    let mut parts = Vec::new();
    if let Some(st) = status {
        parts.push(format!("[{st}]"));
    }
    if let Some(r) = reason {
        parts.push(format!("({r})"));
    }
    if let Some(l) = lengths {
        parts.push(l);
    }
    if parts.is_empty() {
        format!("{tool_name} failed")
    } else {
        format!("{tool_name} failed {}", parts.join(" "))
    }
}

fn summarize_tool_result_metadata(tool_name: &str, raw_output: &str) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(raw_output) {
        if let Some(sum) = v.get("summary").and_then(Value::as_str) {
            return crate::sessions::redact_tape_text(sum, 180);
        }
        if let Some(pid) = v.get("panelId").and_then(Value::as_str) {
            return format!("{tool_name} ok (panelId={pid})");
        }
        if let Some(jid) = v
            .get("jobId")
            .or_else(|| v.get("waitId"))
            .or_else(|| v.get("wakeupId"))
            .or_else(|| v.get("delegationId"))
            .and_then(Value::as_str)
        {
            return format!("{tool_name} ok (id={jid})");
        }
        if let Some(cnt) = v.get("imageCount").and_then(Value::as_u64) {
            return format!("{tool_name} generated {cnt} image(s)");
        }
        if tool_name == "exec" {
            if let Some(code) = v.get("exitCode").and_then(Value::as_i64) {
                return format!("{tool_name} exited with code {code}");
            }
        }
    }
    format!("{tool_name} succeeded ({} bytes)", raw_output.len())
}

fn is_read_only_tool_call(name: &str, raw_args: &str) -> bool {
    if matches!(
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
            | "html_render"
            | "html_render_section"
            | "ask_user"
    ) {
        return true;
    }
    if matches!(name, "schedule" | "wait" | "wakeup" | "agent" | "branch") {
        if let Ok(v) = serde_json::from_str::<Value>(raw_args) {
            if let Some(act) = v.get("action").and_then(Value::as_str) {
                return matches!(act, "list" | "get" | "preview" | "inspect");
            }
        }
    }
    false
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

pub(crate) fn estimate_request(messages: &[ChatMessageInput], tools: &[ToolDefinition]) -> usize {
    use crate::files::estimate_tokens;
    messages
        .iter()
        .map(|m| {
            4 + estimate_tokens(&m.content)
                + m.tool_calls
                    .iter()
                    .map(|tc| estimate_tokens(&tc.arguments) + estimate_tokens(&tc.name))
                    .sum::<usize>()
        })
        .sum::<usize>()
        + tools
            .iter()
            .map(|t| {
                estimate_tokens(&t.name)
                    + estimate_tokens(&t.description)
                    + estimate_tokens(&t.parameters.to_string())
            })
            .sum::<usize>()
}

impl crate::sessions::ConversationHistory {
    pub(crate) fn messages(
        &self,
        vision: bool,
        ocr_extractor: Option<&OcrExtractorCallback>,
    ) -> Vec<ChatMessageInput> {
        let mut llm_messages = Vec::new();
        if let Some(summary) = &self.summary {
            llm_messages.push(ChatMessageInput::text(
                "user",
                "Recall the summary of the earlier conversation.",
            ));
            llm_messages.push(ChatMessageInput::text("assistant", summary));
        }
        for row in &self.rows {
            let role = row["role"].as_str().unwrap_or("user");
            if role == "user" {
                if let Some(msg) = build_user_history_message(row, vision, ocr_extractor) {
                    llm_messages.push(msg);
                }
            } else {
                append_assistant_history_messages(row, &mut llm_messages);
            }
        }

        llm_messages
    }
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
    if matches!(
        tool_name,
        "schedule" | "wait" | "wakeup" | "image_generate"
    ) {
        let digest = sha256_hex(tool_args.trim());
        return format!("{tool_name}:{digest}");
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
        // Schedule and image_generate keys are content-hashed so each distinct request is reviewed
        assert!(
            tool_approval_remember_key("schedule", r#"{"cronExpr":"0 9 * * *"}"#)
                .starts_with("schedule:")
        );
        assert!(
            tool_approval_remember_key("image_generate", r#"{"prompt":"cat"}"#)
                .starts_with("image_generate:")
        );
    }

    #[test]
    fn ask_user_parsing_and_permission_confirmation_metadata() {
        let parsed = parse_ask_user_questions(
            &json!({
                "questions": [
                    {
                        "id": "env",
                        "header": "Environment",
                        "question": "Pick target",
                        "options": [{ "label": "Staging" }, { "label": "Prod" }],
                        "multiSelect": false
                    },
                    {
                        "id": "flags",
                        "question": "Pick flags",
                        "options": [{ "label": "Verbose" }, { "label": "DryRun" }],
                        "multiSelect": true
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0]["id"], "env");
        assert_eq!(parsed[1]["multiSelect"], true);

        // Duplicate IDs or >4 questions rejected
        assert!(
            parse_ask_user_questions(
                &json!({
                    "questions": [
                        { "id": "dup", "question": "A?", "options": [{ "label": "1" }] },
                        { "id": "dup", "question": "B?", "options": [{ "label": "2" }] }
                    ]
                })
                .to_string()
            )
            .is_err()
        );

        let (sched_desc, sched_meta) = build_permission_confirmation_context(
            "schedule",
            &json!({ "cronExpr": "0 9 * * *", "timezone": "Asia/Tokyo", "prompt": "hi" }).to_string(),
            Some("/work/repo"),
        );
        assert!(sched_desc.contains("Asia/Tokyo"));
        assert!(sched_desc.contains("0 9 * * *"));
        assert!(sched_desc.contains("/work/repo"));
        assert_eq!(sched_meta["timezone"], "Asia/Tokyo");
        assert_eq!(sched_meta["workspace"], "/work/repo");

        let (img_desc, img_meta) = build_permission_confirmation_context(
            "image_generate",
            &json!({ "prompt": "logo", "size": "1024x1024", "quality": "high" }).to_string(),
            None,
        );
        assert!(img_desc.contains("cost"));
        assert_eq!(img_meta["costConfirmation"], true);
    }

    #[test]
    fn b05_classify_tool_exec_result_distinguishes_structured_errors_and_never_leaks_secrets() {
        let partial = classify_tool_exec_result(
            "yo_browser_type",
            Ok(json!({
                "ok": false,
                "isError": true,
                "status": "partial",
                "actualLength": 2,
                "expectedLength": 5,
                "actual": "12",
                "expected": "12345",
                "reason": "maxlength_or_truncated",
                "summary": "Input truncated (2/5 chars)"
            })
            .to_string()),
        );
        assert_eq!(partial.status, "error");
        assert!(partial.is_error);
        assert_eq!(
            partial.tape_summary.as_deref(),
            Some("Input truncated (2/5 chars)")
        );
        assert!(partial.output.contains("\"status\":\"partial\""));

        // Fallback summary when `summary` & `error` are absent MUST NOT read raw `actual`/`expected`!
        let fallback_pw = classify_tool_exec_result(
            "yo_browser_type",
            Ok(json!({
                "ok": false,
                "status": "not_written",
                "actualLength": 0,
                "expectedLength": 12,
                "expected": "TopSecretPass!",
                "reason": "readonly_or_disabled"
            })
            .to_string()),
        );
        assert_eq!(fallback_pw.status, "error");
        assert!(fallback_pw.is_error);
        let sum = fallback_pw.tape_summary.as_deref().unwrap_or("");
        assert!(!sum.contains("TopSecretPass!"));
        assert!(!sum.contains("succeeded"));
        assert!(sum.contains("not_written"));

        let ok_res = classify_tool_exec_result(
            "yo_browser_type",
            Ok(json!({
                "ok": true,
                "isError": false,
                "status": "written",
                "summary": "yo_browser_type wrote 3/3 chars"
            })
            .to_string()),
        );
        assert_eq!(ok_res.status, "success");
        assert!(!ok_res.is_error);
    }

    #[test]
    fn acp_persistent_permissions_require_explicit_matching_ids() {
        let options = [AcpPermissionOption {
            option_id: "persistent".into(),
            name: "Allow".into(),
            kind: "allow_always".into(),
        }];
        let mut decision = ToolInteractionDecision {
            approved: true,
            remember_for_session: true,
            response_text: None,
            answers: None,
            cancelled: false,
        };
        let resolve = |d: &ToolInteractionDecision| {
            map_interaction_decision_to_acp(d, &options)
                .resolve(&options)
                .is_some()
        };
        assert!(!resolve(&decision));
        decision.response_text = Some("persistent".into());
        assert!(resolve(&decision));
        decision.approved = false;
        assert!(!resolve(&decision));
    }

    #[test]
    fn a24_format_acp_outcome_error_never_duplicates_composed_refusal() {
        let stderr = concat!(
            "117360 |       text: responseBody,\n",
            "              ^\n",
            "AI_APICallError: 请求参数 max_tokens 无效\n",
            "    at Object.doStream (file:///Users/dev/dim/index.mjs:117360:15)"
        );
        let (composed, detail) = compose_acp_error_summary(
            Some("ACP agent refused the prompt"),
            Some(stderr),
            "ACP agent refused the prompt",
        );
        let outcome = AcpPromptOutcome {
            text: String::new(),
            stop_reason: "refusal".into(),
            status: AcpPromptStatus::Refused,
            error: Some(composed),
            stderr_summary: Some(stderr.into()),
            diagnostic_detail: detail,
            remote_session_id: "rem-1".into(),
            resumed: false,
            resume_notice: None,
        };
        let (headline, diag) = format_acp_outcome_error(&outcome, "ACP agent refused the prompt");
        assert_eq!(headline.matches("请求参数 max_tokens 无效").count(), 1);
        assert!(!headline.contains("117360"));
        assert!(!headline.contains("responseBody"));
        assert!(headline.chars().count() <= 240);
        assert!(diag.as_deref().unwrap_or("").contains("117360"));
    }

    #[test]
    fn a25_acp_tool_calls_never_fabricate_success_and_deduplicate_per_turn() {
        // 1. Multi-tool same turn: pending, in_progress (no terminal), completed (duplicate update),
        //    failed, and explicit cancelled + generated answer text preserved!
        let mut st = AcpStreamState::new();
        let (_, t_pend) = st.apply_event(
            "m1",
            AcpSessionEvent::ToolCall {
                remote_session_id: "rem-1".into(),
                tool_call_id: "tc-pending".into(),
                title: Some("read pending".into()),
                kind: Some("read".into()),
                status: Some("pending".into()),
                raw_input: None,
                raw_output: None,
                content: None,
                locations: None,
                is_update: false,
            },
        );
        assert_eq!(t_pend.len(), 1);
        assert_eq!(t_pend[0].kind, "tool_call");

        let (_, t_prog) = st.apply_event(
            "m1",
            AcpSessionEvent::ToolCall {
                remote_session_id: "rem-1".into(),
                tool_call_id: "tc-inprog".into(),
                title: Some("read demo".into()),
                kind: Some("read".into()),
                status: Some("in_progress".into()),
                raw_input: None,
                raw_output: None,
                content: None,
                locations: None,
                is_update: false,
            },
        );
        assert_eq!(t_prog.len(), 1);

        // Explicit completed + duplicate completed -> ONLY 1 tool_result tape!
        let (_, t_comp_start) = st.apply_event(
            "m1",
            AcpSessionEvent::ToolCall {
                remote_session_id: "rem-1".into(),
                tool_call_id: "tc-ok".into(),
                title: Some("search".into()),
                kind: Some("read".into()),
                status: Some("in_progress".into()),
                raw_input: None,
                raw_output: None,
                content: None,
                locations: None,
                is_update: false,
            },
        );
        assert_eq!(t_comp_start.len(), 1);
        let (_, t_comp_1) = st.apply_event(
            "m1",
            AcpSessionEvent::ToolCall {
                remote_session_id: "rem-1".into(),
                tool_call_id: "tc-ok".into(),
                title: Some("search".into()),
                kind: Some("read".into()),
                status: Some("completed".into()),
                raw_input: None,
                raw_output: Some(json!("done")),
                content: None,
                locations: None,
                is_update: true,
            },
        );
        assert_eq!(t_comp_1.len(), 1);
        assert_eq!(t_comp_1[0].kind, "tool_result");
        assert_eq!(t_comp_1[0].status, "success");
        let (_, t_comp_dup) = st.apply_event(
            "m1",
            AcpSessionEvent::ToolCall {
                remote_session_id: "rem-1".into(),
                tool_call_id: "tc-ok".into(),
                title: Some("search".into()),
                kind: Some("read".into()),
                status: Some("completed".into()),
                raw_input: None,
                raw_output: Some(json!("done")),
                content: None,
                locations: None,
                is_update: true,
            },
        );
        assert!(t_comp_dup.is_empty(), "duplicate terminal update must not emit second tape");

        // Explicit failed
        let (_, t_fail) = st.apply_event(
            "m1",
            AcpSessionEvent::ToolCall {
                remote_session_id: "rem-1".into(),
                tool_call_id: "tc-fail".into(),
                title: Some("run".into()),
                kind: Some("execute".into()),
                status: Some("failed".into()),
                raw_input: None,
                raw_output: Some(json!("boom")),
                content: None,
                locations: None,
                is_update: false,
            },
        );
        assert_eq!(t_fail.len(), 2);
        assert_eq!(t_fail[1].status, "error");

        // Explicit cancelled
        let (_, t_cancel) = st.apply_event(
            "m1",
            AcpSessionEvent::ToolCall {
                remote_session_id: "rem-1".into(),
                tool_call_id: "tc-cancel".into(),
                title: Some("edit".into()),
                kind: Some("edit".into()),
                status: Some("cancelled".into()),
                raw_input: None,
                raw_output: None,
                content: None,
                locations: None,
                is_update: false,
            },
        );
        assert_eq!(t_cancel.len(), 2);
        assert_eq!(t_cancel[1].status, "cancelled");

        // Assistant produces normal text answer then turn finishes Completed
        st.apply_event(
            "m1",
            AcpSessionEvent::MessageChunk {
                text: "Here is the answer.".into(),
            },
        );
        let dangling = st.finalize_open_tool_calls(AcpPromptStatus::Completed);
        assert_eq!(dangling.len(), 2, "only pending & in_progress should be finalized as unconfirmed");
        for d in &dangling {
            assert_eq!(d.kind, "tool_result");
            assert_eq!(d.status, "unconfirmed");
            assert!(d.error_summary.is_none());
            assert!(
                d.summary
                    .as_deref()
                    .unwrap_or("")
                    .contains("unconfirmed: ACP turn ended without a terminal tool_call_update")
            );
        }

        let find_tc = |id: &str| {
            st.blocks
                .iter()
                .find(|b| b.pointer("/tool_call/id").and_then(Value::as_str) == Some(id))
                .cloned()
                .unwrap()
        };
        for unconf_id in ["tc-pending", "tc-inprog"] {
            let blk = find_tc(unconf_id);
            assert_eq!(blk["status"], "unconfirmed");
            assert_eq!(blk.pointer("/extra/unconfirmed"), Some(&json!(true)));
            assert_eq!(
                blk.pointer("/extra/unconfirmedReason"),
                Some(&json!("acp_turn_ended_without_tool_result"))
            );
        }
        assert_eq!(find_tc("tc-ok")["status"], "success");
        assert_eq!(find_tc("tc-fail")["status"], "error");
        assert_eq!(find_tc("tc-cancel")["status"], "cancelled");

        // Answer text is preserved!
        assert!(st.blocks.iter().any(|b| {
            b["type"] == "content"
                && b["content"].as_str().unwrap_or("").contains("Here is the answer.")
        }));

        // 2. Cancelled turn finalizes open in_progress tool as cancelled (not success)
        let mut st_cancel = AcpStreamState::new();
        st_cancel.apply_event(
            "m2",
            AcpSessionEvent::ToolCall {
                remote_session_id: "rem-1".into(),
                tool_call_id: "tc-inprog".into(), // reused ID on next turn gets fresh state!
                title: Some("read demo".into()),
                kind: Some("read".into()),
                status: Some("in_progress".into()),
                raw_input: None,
                raw_output: None,
                content: None,
                locations: None,
                is_update: false,
            },
        );
        let cancel_tapes = st_cancel.finalize_open_tool_calls(AcpPromptStatus::Cancelled);
        assert_eq!(cancel_tapes.len(), 1);
        assert_eq!(cancel_tapes[0].status, "cancelled");
        assert_eq!(st_cancel.blocks[0]["status"], "cancelled");

        // 3. Persistence roundtrip: unconfirmed & cancelled survive SQLite reload and tape records
        let dir = std::env::temp_dir().join(format!("deepchat-a25-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let storage = Arc::new(deepchat_storage::StorageRuntime::start_in_process(dir.clone()).unwrap());
        let handle = crate::schema::open_main_db_handle(&storage, None, None).unwrap();
        let events: CoreEventSink = Arc::new(|_, _| {});
        let sessions = SessionService::new(Arc::clone(&storage), handle, events);
        let sess = sessions
            .create_session("acp", "A25", None, "acp", "mock", false)
            .unwrap();
        let sid = sess["id"].as_str().unwrap().to_string();
        let msg = sessions
            .append_message(&sid, "assistant", "[]", "pending", &json!({}))
            .unwrap();
        let mid = msg["id"].as_str().unwrap().to_string();
        sessions
            .update_message_content(&mid, &serde_json::to_string(&st.blocks).unwrap(), "sent", None)
            .unwrap();
        let reloaded = sessions.get_message(&mid).unwrap().unwrap();
        let rblks: Vec<Value> = serde_json::from_str(reloaded["content"].as_str().unwrap()).unwrap();
        let r_unconf = rblks
            .iter()
            .find(|b| b.pointer("/tool_call/id").and_then(Value::as_str) == Some("tc-inprog"))
            .unwrap();
        assert_eq!(r_unconf["status"], "unconfirmed");
        assert_eq!(r_unconf.pointer("/extra/unconfirmed"), Some(&json!(true)));
        let r_canc = rblks
            .iter()
            .find(|b| b.pointer("/tool_call/id").and_then(Value::as_str) == Some("tc-cancel"))
            .unwrap();
        assert_eq!(r_canc["status"], "cancelled");

        // Next turn reusing same toolCallId under a new run_id writes a distinct tape entry
        let e_turn1 = sessions
            .record_tool_tape_entry(
                &sid,
                "tool_result",
                "run-turn-1",
                &mid,
                "tc-inprog",
                "read demo",
                "unconfirmed",
                Some(15),
                None,
                Some("read demo unconfirmed: ACP turn ended without a terminal tool_call_update"),
            )
            .unwrap();
        let e_turn2 = sessions
            .record_tool_tape_entry(
                &sid,
                "tool_result",
                "run-turn-2",
                &mid,
                "tc-inprog",
                "read demo",
                "success",
                Some(10),
                None,
                Some("done"),
            )
            .unwrap();
        assert_ne!(e_turn1, e_turn2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a26_acp_output_truncation_block_and_metadata_persist_only_for_non_empty_limits() {
        let make_outcome = |status: AcpPromptStatus, stop_reason: &str, text: &str| {
            AcpPromptOutcome {
                text: text.into(),
                stop_reason: stop_reason.into(),
                status,
                error: if status == AcpPromptStatus::Completed {
                    None
                } else {
                    Some(format!("stopped: {stop_reason}"))
                },
                stderr_summary: None,
                diagnostic_detail: None,
                remote_session_id: "rem-a26".into(),
                resumed: false,
                resume_notice: None,
            }
        };

        // 1. max_tokens with text -> sent + output_truncated warning action block
        let st1 = Arc::new(Mutex::new(AcpStreamState::new()));
        st1.lock().unwrap().append_chunk("m1", "Partial answer");
        let (blks1, status1, err1) = finalize_acp_outcome_blocks(
            &st1,
            "m1",
            1000,
            &make_outcome(AcpPromptStatus::Completed, "max_tokens", "Partial answer"),
        );
        assert_eq!(status1, "sent");
        assert!(err1.is_none());
        let trunc1 = blks1
            .iter()
            .find(|b| b.get("action_type").and_then(Value::as_str) == Some("output_truncated"))
            .expect("max_tokens with text must append output_truncated action block");
        assert_eq!(trunc1["type"], "action");
        assert_eq!(trunc1["status"], "warning");
        assert_eq!(trunc1.pointer("/extra/truncated"), Some(&json!(true)));
        assert_eq!(trunc1.pointer("/extra/stopReason"), Some(&json!("max_tokens")));
        assert_eq!(trunc1.pointer("/extra/canContinue"), Some(&json!(true)));

        // Persist to SQLite and verify reload preserves status="warning" & metadata.truncated=true
        let dir = std::env::temp_dir().join(format!("deepchat-a26-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let storage = Arc::new(deepchat_storage::StorageRuntime::start_in_process(dir.clone()).unwrap());
        let handle = crate::schema::open_main_db_handle(&storage, None, None).unwrap();
        let events: CoreEventSink = Arc::new(|_, _| {});
        let sessions = SessionService::new(Arc::clone(&storage), handle, events);
        let sess = sessions
            .create_session("acp", "A26", None, "acp", "mock", false)
            .unwrap();
        let sid = sess["id"].as_str().unwrap().to_string();
        let msg = sessions
            .append_message(&sid, "assistant", "[]", "pending", &json!({}))
            .unwrap();
        let mid = msg["id"].as_str().unwrap().to_string();
        sessions
            .update_message_content(
                &mid,
                &serde_json::to_string(&blks1).unwrap(),
                &status1,
                Some(&json!({ "stopReason": "max_tokens", "truncated": true })),
            )
            .unwrap();
        let reloaded = sessions.get_message(&mid).unwrap().unwrap();
        assert_eq!(reloaded["status"], "sent");
        let meta: Value = serde_json::from_str(reloaded["metadata"].as_str().unwrap()).unwrap();
        assert_eq!(meta["stopReason"], "max_tokens");
        assert_eq!(meta["truncated"], true);
        let rblks: Vec<Value> = serde_json::from_str(reloaded["content"].as_str().unwrap()).unwrap();
        let r_trunc = rblks
            .iter()
            .find(|b| b.get("action_type").and_then(Value::as_str) == Some("output_truncated"))
            .expect("output_truncated block must persist across reload");
        assert_eq!(r_trunc["status"], "warning");
        assert_eq!(r_trunc.pointer("/extra/stopReason"), Some(&json!("max_tokens")));
        let _ = std::fs::remove_dir_all(&dir);

        // 2. max_turn_requests with text -> sent + output_truncated with stopReason=max_turn_requests
        let st2 = Arc::new(Mutex::new(AcpStreamState::new()));
        st2.lock().unwrap().append_chunk("m2", "Step 1 done");
        let (blks2, status2, err2) = finalize_acp_outcome_blocks(
            &st2,
            "m2",
            1000,
            &make_outcome(AcpPromptStatus::Completed, "max_turn_requests", "Step 1 done"),
        );
        assert_eq!(status2, "sent");
        assert!(err2.is_none());
        let trunc2 = blks2
            .iter()
            .find(|b| b.get("action_type").and_then(Value::as_str) == Some("output_truncated"))
            .unwrap();
        assert_eq!(trunc2.pointer("/extra/stopReason"), Some(&json!("max_turn_requests")));

        // 3. Empty max_tokens -> error, NO output_truncated block
        let st3 = Arc::new(Mutex::new(AcpStreamState::new()));
        let (blks3, status3, err3) = finalize_acp_outcome_blocks(
            &st3,
            "m3",
            1000,
            &make_outcome(AcpPromptStatus::Error, "max_tokens", ""),
        );
        assert_eq!(status3, "error");
        assert!(err3.is_some());
        assert!(
            !blks3
                .iter()
                .any(|b| b.get("action_type").and_then(Value::as_str) == Some("output_truncated"))
        );

        // 4. Normal end_turn -> sent, NO output_truncated block
        let st4 = Arc::new(Mutex::new(AcpStreamState::new()));
        st4.lock().unwrap().append_chunk("m4", "Complete answer");
        let (blks4, status4, err4) = finalize_acp_outcome_blocks(
            &st4,
            "m4",
            1000,
            &make_outcome(AcpPromptStatus::Completed, "end_turn", "Complete answer"),
        );
        assert_eq!(status4, "sent");
        assert!(err4.is_none());
        assert!(
            !blks4
                .iter()
                .any(|b| b.get("action_type").and_then(Value::as_str) == Some("output_truncated"))
        );

        // 5. User cancel -> NO output_truncated block
        let st5 = Arc::new(Mutex::new(AcpStreamState::new()));
        st5.lock().unwrap().append_chunk("m5", "Halfway");
        let (blks5, _status5, _err5) = finalize_acp_outcome_blocks(
            &st5,
            "m5",
            1000,
            &make_outcome(AcpPromptStatus::Cancelled, "cancelled", "Halfway"),
        );
        assert!(
            !blks5
                .iter()
                .any(|b| b.get("action_type").and_then(Value::as_str) == Some("output_truncated"))
        );
    }

    #[test]
    fn t20_classify_tool_exec_result_distinguishes_exec_timeout_nonzero_and_web_json() {
        // 1. Exec timeout (ok: false, isError: true, reason: exec_timeout, timedOut: true, exitCode: -1)
        let timed_out = classify_tool_exec_result(
            "exec",
            Ok(json!({
                "ok": false,
                "isError": true,
                "reason": "exec_timeout",
                "timedOut": true,
                "exitCode": -1,
                "timeoutMs": 350,
                "stdout": "",
                "stderr": ""
            })
            .to_string()),
        );
        assert_eq!(timed_out.status, "error");
        assert!(timed_out.is_error);
        let sum = timed_out.tape_error_summary.as_deref().unwrap_or("");
        assert!(sum.contains("timed out") || sum.contains("exec_timeout"), "summary: {sum}");

        // 2. Normal exec non-zero exit (e.g. `false` / `grep`) with ok: true, exitCode: 1
        let nonzero = classify_tool_exec_result(
            "exec",
            Ok(json!({
                "ok": true,
                "exitCode": 1,
                "timedOut": false,
                "stdout": "",
                "stderr": ""
            })
            .to_string()),
        );
        assert_eq!(nonzero.status, "success");
        assert!(!nonzero.is_error);
        assert!(nonzero.output.contains("\"exitCode\":1"));
        assert!(
            nonzero
                .tape_summary
                .as_deref()
                .unwrap_or("")
                .contains("exit"),
            "summary should preserve exit code info: {:?}",
            nonzero.tape_summary
        );

        // 3. Non-exec tool (web_fetch) returning arbitrary JSON with exitCode / timedOut fields
        let web_exit = classify_tool_exec_result(
            "web_fetch",
            Ok(json!({ "exitCode": 1, "title": "API docs" }).to_string()),
        );
        assert_eq!(web_exit.status, "success");
        assert!(!web_exit.is_error);

        let web_timeout_field = classify_tool_exec_result(
            "web_fetch",
            Ok(json!({ "timedOut": true, "body": "example" }).to_string()),
        );
        assert_eq!(web_timeout_field.status, "success");
        assert!(!web_timeout_field.is_error);
    }
}
