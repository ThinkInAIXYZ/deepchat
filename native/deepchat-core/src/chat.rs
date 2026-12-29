use crate::acp::{
    AcpPermissionDecision, AcpPermissionOption, AcpPermissionPrompt, AcpPromptOutcome,
    AcpPromptStatus, AcpSessionEvent, AcpSessionPromptRequest, compose_acp_error_summary,
    format_concise_acp_error,
};
use crate::llm::{NativeLlmEngine, TokenUsage, ToolDefinition};
use crate::providers::ProviderCatalogService;
use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::now_ms;
use crate::sessions::{CoreEventSink, SessionService};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::oneshot;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

mod dim;
pub(crate) use dim::recovery;

const RUN_MESSAGE_MAX_TEXT_BYTES: usize = 128 * 1024;

/// Execute one authorized desktop or MCP tool on behalf of Dim.
pub type ToolExecutorCallback = Arc<
    dyn Fn(String, String, String, Value) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send>>
        + Send
        + Sync,
>;

type ToolPolicy = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
pub type ToolListerCallback = Arc<dyn Fn(&str, &str) -> Vec<ToolDefinition> + Send + Sync>;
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
}

struct PendingInteractionEntry {
    session_id: String,
    tool_call_id: String,
    message_id: String,
    target: InteractionTarget,
    acp: bool,
    permission_request_id: String,
}

enum InteractionTarget {
    Permission(
        oneshot::Sender<ToolInteractionDecision>,
        tokio_util::sync::DropGuard,
    ),
    Question(Arc<dim::Question>),
}

impl InteractionTarget {
    fn permission(tx: oneshot::Sender<ToolInteractionDecision>) -> Self {
        Self::Permission(tx, CancellationToken::new().drop_guard())
    }
}

impl PendingInteractionEntry {
    fn question(&self) -> Option<&Arc<dim::Question>> {
        match &self.target {
            InteractionTarget::Question(question) => Some(question),
            InteractionTarget::Permission(..) => None,
        }
    }
}

#[derive(Debug, Clone)]
struct SteeredInputEntry {
    content: Value,
    message_id: String,
    pending_input_id: Option<String>,
}

enum LineCommand {
    Submit(SteeredInputEntry),
    Flush(oneshot::Sender<()>),
    DelegationResults,
}

/// Only a trusted desktop dispatch can mark a prompt as a background task.
#[derive(Debug)]
pub(crate) enum TaskInput {
    Delegation {
        id: String,
        seq: i64,
    },
    Report {
        event: i64,
        context: String,
    },
    Wakeup {
        id: String,
    },
    Job {
        job: String,
        run: String,
        name: String,
        instruction: Option<String>,
    },
    Imported {
        submission: String,
    },
}

impl TaskInput {
    const REPORT_PREFIX: &str = "deepchat:delegation-result:";

    pub(crate) fn submission_id(&self) -> String {
        match self {
            Self::Report { event, .. } => format!("{}{event}", Self::REPORT_PREFIX),
            Self::Delegation { id, seq } => format!("delegation:{id}:{seq}"),
            Self::Wakeup { id } => format!("wakeup:{id}"),
            Self::Job { run, .. } => format!("scheduler:{run}"),
            Self::Imported { submission } => submission.clone(),
        }
    }

    pub(crate) fn metadata(&self) -> Value {
        let mut meta = match self {
            Self::Imported { .. } | Self::Report { .. } => json!({}),
            Self::Delegation { id, seq } => json!({"delegationId": id, "turnSeq": seq}),
            Self::Wakeup { id } => json!({"wakeupId": id}),
            Self::Job { job, run, name, .. } => {
                json!({"cronJobId": job, "cronRunId": run, "cronJobName": name})
            }
        };
        meta["dim"] = json!({"nonOperator": true, "submissionId": self.submission_id()});
        meta
    }

    pub(crate) fn from_row(row: &Value) -> Option<Self> {
        let meta: Value = serde_json::from_str(row["metadata"].as_str()?).ok()?;
        if let (Some(id), Some(seq)) = (meta["delegationId"].as_str(), meta["turnSeq"].as_i64()) {
            return Some(Self::Delegation { id: id.into(), seq });
        }
        if let Some(id) = meta["wakeupId"].as_str() {
            return Some(Self::Wakeup { id: id.into() });
        }
        if let (Some(job), Some(run)) = (meta["cronJobId"].as_str(), meta["cronRunId"].as_str()) {
            return Some(Self::Job {
                job: job.into(),
                run: run.into(),
                name: meta["cronJobName"].as_str().unwrap_or("").into(),
                instruction: None,
            });
        }
        // Electron marks scheduler deliveries without always retaining the job ID.
        if meta["dim"]["nonOperator"] == true {
            return Some(Self::Imported {
                submission: meta["dim"]["submissionId"]
                    .as_str()
                    .unwrap_or(row["id"].as_str()?)
                    .into(),
            });
        }
        None
    }
}

#[derive(Default)]
struct TurnOptions {
    tools: Vec<ToolDefinition>,
    submission_id: Option<String>,
    max_rounds: Option<u64>,
    task_input: Option<TaskInput>,
}

type RetryReceipt = oneshot::Sender<Result<(), String>>;

struct ActiveTurn {
    request_id: String,
    project_dir: Option<String>,
    first_assistant: String,
    is_acp: bool,
    retry: Option<dim::Retry>,
    // Caller-supplied cancellation handles must not reserve Dim input identities.
    cancellation_id: Option<String>,
    submission_id: Option<String>,
    cancel: CancellationToken,
    line_inputs: Mutex<Option<tokio::sync::mpsc::UnboundedSender<LineCommand>>>,
}

#[derive(Debug, Clone)]
struct RunRecord {
    run_id: String,
    session_id: String,
    created_at: i64,
    cursor_seq: u64,
}

// Shared output destination. Execution state belongs to Dim or the ACP peer.
struct DesktopTurn {
    tasks: TaskTracker,
    sessions: Arc<SessionService>,
    events: CoreEventSink,
    active_turns: Arc<Mutex<HashMap<String, Arc<ActiveTurn>>>>,
    run_records: Arc<Mutex<HashMap<String, RunRecord>>>,
    turn: Arc<ActiveTurn>,
    sid: String,
    provider_id: String,
    model_id: String,
    revision: Arc<AtomicU64>,
    started_at: i64,
}

/// Desktop routing and presentation for embedded Dim and external ACP sessions.
pub struct ChatService {
    tasks: TaskTracker,
    dim: Arc<dim::Runtime>,
    sessions: Arc<SessionService>,
    providers: Arc<ProviderCatalogService>,
    events: CoreEventSink,
    ctx: RwLock<Option<Arc<CoreRuntimeContext>>>,
    active_turns: Arc<Mutex<HashMap<String, Arc<ActiveTurn>>>>, // sessionId -> turn
    pending_interactions: Arc<Mutex<HashMap<String, PendingInteractionEntry>>>, // interaction ID -> waiter
    resolved_child_approvals: Arc<Mutex<HashMap<String, Vec<(String, String)>>>>, // sessionId -> [(toolCallId, permReqId)]
    remembered_tools_by_session: Arc<Mutex<HashMap<String, HashSet<String>>>>,
    run_records: Arc<Mutex<HashMap<String, RunRecord>>>, // runId -> record
    tool_executor: RwLock<Option<ToolExecutorCallback>>,
    tool_lister: RwLock<Option<ToolListerCallback>>,
    tool_policy_checker: RwLock<Option<ToolPolicy>>,
    skills: Arc<crate::skills::SkillService>,
    memory_recall: RwLock<Option<MemoryRecallCallback>>,
    ocr_extractor: RwLock<Option<OcrExtractorCallback>>,
    acp_turn_runner: RwLock<Option<AcpTurnRunner>>,
}

impl ChatService {
    pub fn new(
        sessions: Arc<SessionService>,
        providers: Arc<ProviderCatalogService>,
        llm: Arc<NativeLlmEngine>,
        skills: Arc<crate::skills::SkillService>,
        events: CoreEventSink,
    ) -> Self {
        let tasks = TaskTracker::new();
        Self {
            dim: dim::Runtime::new(sessions.clone(), providers.clone(), llm, tasks.clone()),
            tasks,
            sessions,
            providers,
            events,
            ctx: RwLock::new(None),
            active_turns: Arc::new(Mutex::new(HashMap::new())),
            pending_interactions: Arc::new(Mutex::new(HashMap::new())),
            resolved_child_approvals: Arc::new(Mutex::new(HashMap::new())),
            remembered_tools_by_session: Arc::new(Mutex::new(HashMap::new())),
            run_records: Arc::new(Mutex::new(HashMap::new())),
            tool_executor: RwLock::new(None),
            tool_lister: RwLock::new(None),
            tool_policy_checker: RwLock::new(None),
            skills,
            memory_recall: RwLock::new(None),
            ocr_extractor: RwLock::new(None),
            acp_turn_runner: RwLock::new(None),
        }
    }

    pub(crate) fn start(&self) {
        self.dim.start();
    }

    pub(crate) fn stop(&self) {
        let _guard = self.sessions.turn_start.lock().unwrap();
        self.tasks.close();
        self.dim.stop();
        for turn in self.active_turns.lock().unwrap().values() {
            turn.cancel.cancel();
        }
    }

    pub(crate) async fn shutdown(&self) {
        self.stop();
        self.tasks.wait().await;
        self.dim.shutdown().await;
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

    pub fn set_tool_policy_checker(&self, checker: ToolPolicy) {
        if let Ok(mut g) = self.tool_policy_checker.write() {
            *g = Some(checker);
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

    /// Persist the input and pending assistant before starting the agent.
    pub fn send_message(
        &self,
        session_id: &str,
        raw_content: &Value,
        tools: Vec<ToolDefinition>,
    ) -> Result<Value, String> {
        self.send_message_with_options(session_id, raw_content, tools, None, None)
    }

    pub(crate) fn send_if_idle(&self, sid: &str, text: &str) -> Result<Option<Value>, String> {
        self.start_if_idle(sid, text, TurnOptions::default())
    }

    pub(crate) fn send_task(
        &self,
        sid: &str,
        text: &str,
        source: TaskInput,
        max_rounds: Option<u64>,
    ) -> Result<Option<Value>, String> {
        self.start_if_idle(
            sid,
            text,
            TurnOptions {
                max_rounds,
                task_input: Some(source),
                ..Default::default()
            },
        )
    }

    fn start_if_idle(
        &self,
        sid: &str,
        text: &str,
        options: TurnOptions,
    ) -> Result<Option<Value>, String> {
        let start = self.sessions.turn_start.lock().map_err(|e| e.to_string())?;
        if start.contains(sid) {
            return Ok(None);
        }
        let active = self
            .active_turns
            .lock()
            .map_err(|e| e.to_string())?
            .get(sid)
            .cloned();
        if let Some(turn) = active {
            if matches!(options.task_input, Some(TaskInput::Report { .. }))
                && let Some(line) = turn.line_inputs.lock().unwrap().as_ref()
            {
                let _ = line.send(LineCommand::DelegationResults);
            }
            return Ok(None);
        }
        if self.sessions.has_active_run(sid) {
            return Ok(None);
        }
        self.start_turn(
            start,
            sid,
            &json!({ "text": text }),
            options,
            None,
        )
        .map(Some)
    }

    pub(crate) fn send_message_with_options(
        &self,
        session_id: &str,
        raw_content: &Value,
        provided_tools: Vec<ToolDefinition>,
        submission_id: Option<String>,
        max_rounds: Option<u64>,
    ) -> Result<Value, String> {
        let start = self.sessions.turn_start.lock().map_err(|e| e.to_string())?;
        self.start_turn(
            start,
            session_id,
            raw_content,
            TurnOptions {
                tools: provided_tools,
                submission_id,
                max_rounds,
                task_input: None,
            },
            None,
        )
    }

    fn dim_product(
        &self,
        session: &Value,
        turn: Arc<ActiveTurn>,
        revision: Arc<AtomicU64>,
        user_text: String,
        input_order: i64,
        options: TurnOptions,
    ) -> Arc<dim::Product> {
        let sid = session["id"].as_str().unwrap_or_default();
        let agent_id = session["agentId"].as_str().unwrap_or("deepchat");
        let provider = session["providerId"].as_str().unwrap_or_default();
        let model = session["modelId"].as_str().unwrap_or_default();
        let settings = &session["generationSettings"];
        let (caps, effective_params) = self.providers.generation_profile(provider, model, settings);
        let skills = self.skills.run_skills(sid, Some(&session["projectDir"]));
        let operator = options.task_input.is_none().then_some(user_text);
        let state = dim::Projection::new(turn.first_assistant.clone(), operator, skills);
        Arc::new(dim::Product {
            tasks: self.tasks.clone(),
            skills: self.skills.clone(),
            notifications: self.notifications(session, &turn),
            sessions: self.sessions.clone(),
            events: self.events.clone(),
            turn,
            revision,
            sid: sid.into(),
            provider_id: provider.into(),
            model_id: model.into(),
            agent_id: agent_id.into(),
            parent: session["parentSessionId"].as_str().map(String::from),
            project_dir: session["projectDir"].as_str().map(String::from),
            permission_mode: session["permissionMode"]
                .as_str()
                .unwrap_or("full_access")
                .into(),
            pending_interactions: self.pending_interactions.clone(),
            attention: Default::default(),
            remembered_tools: self.remembered_tools_by_session.clone(),
            tool_executor: self.tool_executor.read().unwrap().clone(),
            tool_lister: self.tool_lister.read().unwrap().clone(),
            tool_policy_checker: self.tool_policy_checker.read().unwrap().clone(),
            code_mode: self.sessions.resolve_effective_tool_mode(sid).0 == "code",
            provided_tools: options.tools,
            task_input: options.task_input,
            // The public run contract permits up to 100 provider rounds.
            max_rounds: options.max_rounds.unwrap_or(100),
            effective_params,
            caps,
            memory_recall: self.memory_recall.read().unwrap().clone(),
            session_system_prompt: settings["systemPrompt"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from),
            ocr_extractor: self.ocr_extractor.read().unwrap().clone(),
            input_order,
            state: Mutex::new(state),
            panels: Default::default(),
            line: Default::default(),
            fatal: Default::default(),
            title_ready: tokio::sync::watch::channel(None).0,
        })
    }

    fn start_turn(
        &self,
        start_guard: std::sync::MutexGuard<'_, HashSet<String>>,
        session_id: &str,
        raw_content: &Value,
        mut options: TurnOptions,
        retry: Option<(&Value, RetryReceipt)>,
    ) -> Result<Value, String> {
        if self.tasks.is_closed() {
            return Err("Chat service is shutting down".into());
        }
        if start_guard.contains(session_id) {
            return Err("Session history is being cleared".into());
        }
        let max_rounds = options.max_rounds;
        let report = match &options.task_input {
            Some(TaskInput::Report { event, .. }) => Some(*event),
            _ => None,
        };
        let session = self
            .sessions
            .get_session(session_id)?
            .ok_or_else(|| format!("Session not found: {session_id}"))?;
        let (user_text, files, inline_items, search_flag, active_skills) =
            parse_send_message_content(raw_content, session["projectDir"].as_str());
        if report.is_none()
            && user_text.trim().is_empty()
            && files.is_empty()
            && inline_items.is_empty()
        {
            return Err("message content cannot be empty".into());
        }

        let provider_id = session["providerId"].as_str().unwrap_or("").to_string();
        if provider_id == "acp" && inline_items.iter().any(|item| item["type"] == "session") {
            return Err("Session references require the built-in read_session tool".into());
        }

        let mut turn_skills = active_skills.clone();
        for item in &inline_items {
            if item["type"] == "skill"
                && let Some(name) = item
                    .get("skillName")
                    .or_else(|| item.get("name"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                && !turn_skills.iter().any(|existing| existing == name)
            {
                turn_skills.push(name.to_owned());
            }
        }
        // Retries use the session's current selection. A historical skill name
        // may refer to a different package after a workspace change.
        if retry.is_none() && !turn_skills.is_empty() {
            self.sessions.activate_skills(
                session_id,
                session["projectDir"].as_str(),
                &turn_skills,
            )?;
        }

        let model_id = session["modelId"].as_str().unwrap_or("").to_string();
        let acp_runner = if provider_id == "acp" {
            if report.is_some() {
                return Err("Cannot deliver a Dim event to an ACP session".into());
            }
            Some(
                self.acp_turn_runner
                    .read()
                    .ok()
                    .and_then(|g| g.clone())
                    .ok_or("External ACP runtime is unavailable")?,
            )
        } else {
            None
        };
        // Acknowledge the input only after the outbox transaction commits.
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
        let mut assistant_meta = json!({
            "providerId": provider_id,
            "modelId": model_id,
            "provider": provider_id,
            "model": model_id,
            "requestId": request_id,
        });
        if provider_id != "acp" {
            assistant_meta["dimRunId"] = json!(request_id);
        }
        if let Some(event) = report {
            assistant_meta["delegationEvent"] = json!(event);
        }
        let assistant_msg_id = format!("msg-{}", uuid::Uuid::new_v4());
        // A Dim retry must pass the session's submit hooks before it may
        // truncate history. Reserve its identity without touching the transcript.
        let input = retry.as_ref().map(|(input, _)| *input);
        let (prepared, input_order) = if let Some(input) = input.filter(|_| acp_runner.is_none()) {
            (
                None,
                input["orderSeq"].as_i64().ok_or("Invalid retry boundary")?,
            )
        } else {
            let turn = self.sessions.database(|db| {
                let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
                let turn = SessionService::prepare_turn(
                    &tx,
                    session_id,
                    &assistant_msg_id,
                    input,
                    &user_payload,
                    options.task_input.as_ref().map(TaskInput::metadata),
                    &assistant_meta,
                )?;
                if input.is_none()
                    && let Some(TaskInput::Delegation { id, seq }) = &options.task_input
                {
                    SessionService::start_delegation(&tx, session_id, id, *seq, &request_id)?;
                }
                tx.commit().map_err(|e| e.to_string())?;
                Ok(turn)
            })?;
            let order = turn.input_order;
            (Some(turn), order)
        };

        // Never let restore treat a live pending reply as an interrupted run.
        self.sessions.register_active_run(&request_id, session_id);
        if let Some(turn) = &prepared {
            self.sessions.publish_turn(session_id, turn);
        }

        let cancel = CancellationToken::new();
        let (steer_tx, mut steers) = tokio::sync::mpsc::unbounded_channel();
        let turn = Arc::new(ActiveTurn {
            request_id: request_id.clone(),
            project_dir: session["projectDir"].as_str().map(String::from),
            first_assistant: assistant_msg_id.clone(),
            is_acp: acp_runner.is_some(),
            cancellation_id: options.submission_id.take(),
            submission_id: options
                .task_input
                .as_ref()
                .map(TaskInput::submission_id)
                .or_else(|| {
                    let user = input.or_else(|| prepared.as_ref()?.messages.first())?;
                    user["id"].as_str().map(String::from)
                }),
            retry: retry.and_then(|(input, receipt)| {
                if prepared.is_some() {
                    let _ = receipt.send(Ok(()));
                    None
                } else {
                    Some(dim::Retry::new(input.clone(), assistant_meta, receipt))
                }
            }),
            cancel: cancel.clone(),
            line_inputs: Mutex::new((provider_id != "acp").then_some(steer_tx)),
        });
        if let Some(prev) = self
            .active_turns
            .lock()
            .unwrap()
            .insert(session_id.to_string(), Arc::clone(&turn))
        {
            prev.cancel.cancel();
        }

        let output = Arc::new(DesktopTurn {
            tasks: self.tasks.clone(),
            sessions: self.sessions.clone(),
            events: self.events.clone(),
            active_turns: self.active_turns.clone(),
            run_records: self.run_records.clone(),
            sid: session_id.to_owned(),
            turn: turn.clone(),
            provider_id,
            model_id,
            revision: Arc::new(AtomicU64::new(0)),
            started_at: now_ms(),
        });
        if prepared.is_some() {
            output.snapshot(Vec::new());
        }
        if let Some(runner) = acp_runner {
            let first = input.is_none() && input_order == 1;
            let pending = self.pending_interactions.clone();
            let content = raw_content.clone();
            self.tasks
                .spawn(output.run_acp(runner, pending, session, content, user_text, first));
        } else {
            let product = self.dim_product(
                &session,
                turn,
                output.revision.clone(),
                user_text,
                input_order,
                options,
            );
            let dim = self.dim.clone();
            self.tasks.spawn(async move {
                let _guard = dim.lock(&output.sid).await;
                let result = dim.run(&product, user_payload, &mut steers).await;
                output.finish_dim(&product, result, max_rounds, steers);
            });
        }
        // Shutdown cannot pass a turn that is published but not yet tracked.
        drop(start_guard);

        Ok(json!({
            "accepted": true,
            "requestId": request_id,
            "messageId": assistant_msg_id,
        }))
    }

    /// Persist an unread steer. Dim reports when it has consumed the input.
    pub fn steer_active_turn(
        &self,
        session_id: &str,
        content: &Value,
        pending_input_id: Option<&str>,
    ) -> Result<Value, String> {
        let turn = self
            .active_turns
            .lock()
            .ok()
            .and_then(|g| g.get(session_id).cloned());
        let Some(t) = turn else {
            return Ok(json!({ "accepted": false, "message": Value::Null }));
        };

        let (text, files, inline_items, search_flag, active_skills) =
            parse_send_message_content(content, t.project_dir.as_deref());
        if text.trim().is_empty() && files.is_empty() && inline_items.is_empty() {
            return Err("steer content cannot be empty".into());
        }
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
        // Serialize admission with Dim's final drain. A late steer must not
        // create an unread user message that no agent can consume.
        let mut queue = t.line_inputs.lock().map_err(|e| e.to_string())?;
        let Some(inputs) = queue
            .as_mut()
            .filter(|_| !t.cancel.is_cancelled() && t.pending_retry().is_none())
        else {
            return Ok(json!({ "accepted": false, "message": Value::Null }));
        };
        let msg = self.sessions.append_steer(
            session_id,
            &mut user_payload,
            pending_input_id,
            t.project_dir.as_deref(),
        )?;
        let message_id = msg["id"].as_str().unwrap_or("").to_string();

        inputs
            .send(LineCommand::Submit(SteeredInputEntry {
                content: user_payload,
                message_id,
                pending_input_id: pending_input_id.map(String::from),
            }))
            .map_err(|_| "Dim session stopped")?;
        drop(queue);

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

    pub async fn regenerate_turn(
        &self,
        session_id: &str,
        target_message_id: Option<&str>,
    ) -> Result<Value, String> {
        let (receipt, accepted) = oneshot::channel();
        let response = {
            let start = self.sessions.turn_start.lock().map_err(|e| e.to_string())?;
            if self.sessions.has_active_run(session_id) {
                return Err("Cannot retry while a turn is active".into());
            }
            let (input, task_input) = self.sessions.retry_input(session_id, target_message_id)?;
            let payload = if input["role"] == "user" {
                let raw = input["content"].as_str().unwrap_or("");
                serde_json::from_str::<Value>(raw)
                    .ok()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({ "text": raw }))
            } else {
                Value::Null
            };
            self.start_turn(
                start,
                session_id,
                &payload,
                TurnOptions {
                    task_input,
                    ..Default::default()
                },
                Some((&input, receipt)),
            )?
        };
        accepted.await.map_err(|_| "Retry interrupted")??;
        Ok(response)
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        match route {
            "sessions.compact" | "sessions.getContextOccupancy" => {
                let sid = input["sessionId"].as_str().unwrap_or_default();
                Some(
                    self.dim
                        .context(self, sid, route == "sessions.compact")
                        .await,
                )
            }
            "chat.sendMessage" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let content = input.get("content").unwrap_or(&Value::Null);
                let sub_id = input
                    .get("submissionId")
                    .and_then(Value::as_str)
                    .map(String::from);
                Some(self.send_message_with_options(sid, content, Vec::new(), sub_id, None))
            }
            "chat.regenerate" | "chat.retryFromUserMessage" | "sessions.retryMessage" => {
                let sid = input.get("sessionId").and_then(Value::as_str).unwrap_or("");
                let mid = input.get("messageId").and_then(Value::as_str);
                if route == "sessions.retryMessage" {
                    let accepted = mid.is_some() && self.regenerate_turn(sid, mid).await.is_ok();
                    Some(Ok(json!({ "retried": accepted, "accepted": accepted })))
                } else {
                    Some(self.regenerate_turn(sid, mid).await)
                }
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
                            .find(|(_, v)| v.cancellation_id.as_deref() == Some(sub_id))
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
                let resp = input.get("response").cloned().unwrap_or_else(|| json!({}));
                let kind = resp.get("kind").and_then(Value::as_str).unwrap_or("");

                let (approved, remember, response_text, answers, waiting_for_user, cancelled) =
                    match kind {
                        "permission" => {
                            let granted = resp
                                .get("granted")
                                .or_else(|| resp.get("approved"))
                                .or_else(|| resp.get("allow"))
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            let rem = resp
                                .get("remember")
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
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
                            return Some(Ok(
                                json!({"accepted":true,"resumed":false,"handledInline":false}),
                            ));
                        }
                    };

                let decision = ToolInteractionDecision {
                    approved: approved && !cancelled,
                    remember_for_session: remember,
                    response_text,
                    answers,
                    cancelled,
                };
                let resumed = match self.resolve_interaction(input, Some(&resp), decision).await {
                    Ok(ok) => ok,
                    Err(error) => return Some(Err(error)),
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
                let decision = ToolInteractionDecision {
                    approved: false,
                    remember_for_session: false,
                    response_text: None,
                    answers: None,
                    cancelled: true,
                };
                Some(
                    self.resolve_interaction(input, None, decision)
                        .await
                        .map(|dismissed| json!({ "dismissed": dismissed })),
                )
            }
            "sessions.runDetached" => Some(self.handle_sessions_run_detached(input)),
            "runs.cancel" => Some(self.handle_runs_cancel(input)),
            "runs.get" => Some(self.handle_runs_get(input)),
            "runs.list" => Some(self.handle_runs_list()),
            "events.subscribe" => Some(self.handle_events_subscribe(input)),
            _ => None,
        }
    }

    async fn resolve_interaction(
        &self,
        input: &Value,
        response: Option<&Value>,
        decision: ToolInteractionDecision,
    ) -> Result<bool, String> {
        let Some((key, target)) = self.interaction_target(input, response)? else {
            return Ok(false);
        };
        match target {
            InteractionTarget::Permission(tx, _) => Ok(tx.send(decision).is_ok()),
            InteractionTarget::Question(question) => {
                question
                    .respond(&self.pending_interactions, &key, decision)
                    .await
            }
        }
    }

    // Providers can reuse call IDs. Only take the corresponding permission.
    // Dim owns each question until it accepts an answer or cancels the request.
    fn interaction_target(
        &self,
        input: &Value,
        response: Option<&Value>,
    ) -> Result<Option<(String, InteractionTarget)>, String> {
        let sid = input["sessionId"].as_str().unwrap_or_default();
        let message = input["messageId"].as_str().unwrap_or_default();
        let call = input["toolCallId"].as_str().unwrap_or_default();
        let approval = response.and_then(|r| r["permissionRequestId"].as_str());
        if sid.is_empty() || message.is_empty() || call.is_empty() {
            return Ok(None);
        }
        let mut pending = self
            .pending_interactions
            .lock()
            .map_err(|_| "Interaction queue unavailable")?;
        let mut target = None;
        let mut different_session = false;
        for (key, entry) in pending.iter() {
            if entry.tool_call_id != call
                || approval.is_some_and(|id| id != entry.permission_request_id)
            {
                continue;
            }
            if entry.session_id != sid {
                different_session = true;
                continue;
            }
            if message != entry.message_id {
                continue;
            }
            if let Some(reply) = response {
                let kind = reply["kind"].as_str().unwrap_or_default();
                let valid = if entry.question().is_some() {
                    matches!(
                        kind,
                        "question_option" | "question_custom" | "question_other" | "question_skip"
                    )
                } else {
                    kind == "permission"
                        && (reply.get("optionId").is_none() || (entry.acp && approval.is_some()))
                };
                if !valid {
                    return Ok(None);
                }
            }
            if target.replace(key.clone()).is_some() {
                return Ok(None);
            }
        }
        match target {
            Some(key) => {
                if let Some(question) = pending[&key].question() {
                    return Ok(Some((key, InteractionTarget::Question(question.clone()))));
                }
                let entry = pending.remove(&key).unwrap();
                drop(pending);
                self.record_resolved_child_approval(
                    &entry.session_id,
                    &entry.tool_call_id,
                    &entry.permission_request_id,
                );
                Ok(Some((key, entry.target)))
            }
            None if different_session => {
                Err("Native interaction does not belong to this session".into())
            }
            None => Ok(None),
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

        let sent = self.send_message_with_options(
            &sid,
            &json!(prompt),
            Vec::new(),
            None,
            input["maxTurns"].as_u64().filter(|&limit| limit > 0),
        )?;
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

    pub(crate) fn active_acp_message(&self, sid: &str) -> Option<String> {
        let turns = self.active_turns.lock().ok()?;
        let turn = turns.get(sid)?;
        (turn.is_acp && !turn.cancel.is_cancelled()).then(|| turn.first_assistant.clone())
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
    ) -> Option<(String, Vec<Value>, CancellationToken)> {
        self.pending_interactions
            .lock()
            .ok()?
            .iter()
            .find_map(|(key, entry)| {
                let question = entry.question()?;
                (entry.session_id == sid && entry.message_id == assistant).then(|| {
                    (
                        key.clone(),
                        question.batch.clone(),
                        question.cancel.token().clone(),
                    )
                })
            })
    }

    // Match the live waiter as well as the persisted action. A provider may reuse a call ID.
    pub(crate) fn pending_permission(
        &self,
        sid: &str,
        message: &str,
        call: &str,
        request: &str,
    ) -> Option<CancellationToken> {
        self.pending_interactions
            .lock()
            .ok()?
            .values()
            .find_map(|entry| {
                let InteractionTarget::Permission(_, closed) = &entry.target else {
                    return None;
                };
                (entry.session_id == sid
                    && entry.message_id == message
                    && entry.tool_call_id == call
                    && entry.permission_request_id == request)
                    .then(|| closed.token().clone())
            })
    }

    pub(crate) fn answer_remote_permission(
        &self,
        sid: &str,
        message: &str,
        call: &str,
        request: &str,
        approved: bool,
    ) -> bool {
        let input = json!({"sessionId":sid, "messageId":message, "toolCallId":call});
        let response = json!({"kind":"permission", "permissionRequestId":request});
        let Ok(Some((_, InteractionTarget::Permission(tx, _)))) =
            self.interaction_target(&input, Some(&response))
        else {
            return false;
        };
        tx.send(ToolInteractionDecision {
            approved,
            remember_for_session: false,
            response_text: None,
            answers: None,
            cancelled: false,
        })
        .is_ok()
    }

    // Consume only the question we actually showed, even if the provider reuses tool call IDs.
    pub(crate) fn answer_remote_question(&self, sid: &str, key: &str, answers: Vec<Value>) -> bool {
        let question = self.pending_interactions.lock().ok().and_then(|pending| {
            pending
                .get(key)
                .filter(|entry| entry.session_id == sid)?
                .question()
                .cloned()
        });
        let Some(question) = question else {
            return false;
        };
        // Channel admission is synchronous. Dispatch the already parsed answer
        // without blocking the transport's inbound queue on Dim.
        let pending = self.pending_interactions.clone();
        let key = key.to_owned();
        self.tasks.spawn(async move {
            let decision = ToolInteractionDecision {
                approved: true,
                remember_for_session: false,
                response_text: None,
                answers: Some(Value::Array(answers)),
                cancelled: false,
            };
            let _ = question.respond(&pending, &key, decision).await;
        });
        true
    }

    pub fn cancel_session_stream(&self, session_id: &str) -> bool {
        self.cancel_turn(session_id, None)
    }

    pub(crate) fn cancel_turn(&self, session_id: &str, request: Option<&str>) -> bool {
        if let Some(request) = request {
            // A late delegation interrupt must not touch another run's waiters.
            if let Ok(turns) = self.active_turns.lock()
                && let Some(turn) = turns.get(session_id)
                && turn.request_id == request
            {
                turn.cancel.cancel();
                return true;
            }
            return false;
        }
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
            let InteractionTarget::Permission(tx, _) = entry.target else {
                continue;
            };
            let _ = tx.send(ToolInteractionDecision {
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
                    .any(|e| e.session_id == child_session_id && e.question().is_none());
                let key = if want_tid.is_some() || want_pid.is_some() {
                    g.iter()
                        .find(|(k, e)| {
                            e.session_id == child_session_id
                                && e.question().is_none()
                                && want_tid
                                    .is_none_or(|tid| k.as_str() == tid || e.tool_call_id == tid)
                                && want_pid.is_none_or(|pid| e.permission_request_id == pid)
                        })
                        .map(|(k, _)| k.clone())
                } else {
                    g.iter()
                        .find(|(_, e)| e.session_id == child_session_id && e.question().is_none())
                        .map(|(k, _)| k.clone())
                };
                (key.and_then(|k| g.remove(&k)), has_any)
            })
            .unwrap_or((None, false));

        if let Some(entry) = entry_opt
            && let InteractionTarget::Permission(tx, _) = entry.target
        {
            let resolved_tid = entry.tool_call_id.clone();
            let resolved_pid = entry.permission_request_id.clone();
            let send_res = tx.send(ToolInteractionDecision {
                approved,
                remember_for_session: remember,
                response_text: None,
                answers: None,
                cancelled: !approved,
            });
            if send_res.is_ok() {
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

fn write_usage(meta: &mut Value, usage: &TokenUsage, rounds: usize, calls: usize) {
    meta["inputTokens"] = json!(usage.prompt_tokens);
    meta["outputTokens"] = json!(usage.completion_tokens);
    meta["totalTokens"] = json!(usage.prompt_tokens + usage.completion_tokens);
    meta["cachedInputTokens"] = json!(usage.cached_tokens.unwrap_or_default());
    meta["cacheWriteInputTokens"] = json!(usage.cache_write_tokens.unwrap_or_default());
    meta["providerRounds"] = json!(rounds);
    meta["toolCalls"] = json!(calls);
}

impl DesktopTurn {
    fn release(&self) {
        if let Ok(mut turns) = self.active_turns.lock()
            && turns.get(&self.sid).is_some_and(|t| t.request_id == self.turn.request_id)
        {
            turns.remove(&self.sid);
        }
        self.sessions.finish_active_run(&self.turn.request_id);
    }

    fn snapshot(&self, blocks: Vec<Value>) {
        emit_stream_snapshot(
            &self.events,
            &self.turn.request_id,
            &self.sid,
            &self.turn.first_assistant,
            &self.provider_id,
            &self.model_id,
            &self.revision,
            blocks,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn finish(
        &self,
        msg_id: &str,
        final_blocks: Vec<Value>,
        final_status: &str,
        failure_error: Option<&str>,
        usage: TokenUsage,
        provider_rounds: usize,
        total_tool_calls: usize,
        extra_meta: serde_json::Map<String, Value>,
        acp_title: Option<&str>,
    ) {
        let sessions = &self.sessions;
        let events = &self.events;
        let sid = self.sid.as_str();
        let req_id = self.turn.request_id.as_str();
        let provider_id = &self.provider_id;
        let model_id = &self.model_id;
        let completed_at = now_ms();
        let content_serialized =
            serde_json::to_string(&final_blocks).unwrap_or_else(|_| "[]".into());
        let mut final_meta = json!({
            "provider": provider_id,
            "model": model_id,
            "providerId": provider_id,
            "modelId": model_id,
            "requestId": req_id,
            "generationTime": (completed_at - self.started_at).max(0),
            "runOutcome": if failure_error.is_some() { "error" } else { "completed" },
        });
        write_usage(&mut final_meta, &usage, provider_rounds, total_tool_calls);
        final_meta.as_object_mut().unwrap().extend(extra_meta);
        let write_error = sessions
            .update_message_content(msg_id, &content_serialized, final_status, Some(&final_meta))
            .err();
        let failure_error = write_error.as_deref().or(failure_error);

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

        if failure_error.is_none()
            && let Some(title) = acp_title
        {
            let _ = sessions.update_session_title(sid, title);
        }

        if let Ok(mut g) = self.run_records.lock()
            && let Some(rec) = g.get_mut(req_id)
        {
            rec.cursor_seq += 1;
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
            if self
                .run_records
                .lock()
                .map(|g| g.contains_key(req_id))
                .unwrap_or(false)
            {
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

        self.release();

        // Automatically drain the next queued pending input on a fresh task tick once this turn
        // settles cleanly, guaranteeing Turn 1 completion events flush cleanly before Turn 2 starts.
        if failure_error.is_none()
            && final_status != "cancelled"
            && final_meta["runOutcome"] != "cancelled"
        {
            let sessions_next = Arc::clone(sessions);
            let sid_next = sid.to_string();
            let tasks = self.tasks.clone();
            self.tasks.spawn(async move {
                tokio::task::yield_now().await;
                if !tasks.is_closed() {
                    if !matches!(
                        sessions_next.trigger_next_pending_queue_item(&sid_next),
                        Ok(true)
                    ) {
                        // A report can arrive after Dim became idle but before release.
                        sessions_next.notify_reports(&sid_next);
                    }
                }
            });
        }
    }
}

impl DesktopTurn {
    fn acp_tape(&self, entries: Vec<AcpTapeRecord>) {
        for tape in entries {
            let _ = self.sessions.record_tool_tape_entry(
                &self.sid,
                tape.kind,
                &self.turn.request_id,
                &self.turn.first_assistant,
                &tape.tool_call_id,
                &tape.tool_name,
                tape.status,
                tape.duration_ms,
                tape.error_summary.as_deref(),
                tape.summary.as_deref(),
            );
        }
    }

    async fn run_acp(
        self: Arc<Self>,
        runner: AcpTurnRunner,
        pending: Arc<Mutex<HashMap<String, PendingInteractionEntry>>>,
        session: Value,
        content: Value,
        prompt: String,
        first: bool,
    ) {
        let message_id = &self.turn.first_assistant;
        let state = Arc::new(Mutex::new(AcpStreamState::new()));
        let mut request = AcpSessionPromptRequest::new(
            self.sid.clone(),
            resolve_acp_agent_id(
                session["agentId"].as_str().unwrap_or("deepchat"),
                &self.model_id,
            ),
            session["projectDir"].as_str().unwrap_or_default(),
            prompt.clone(),
        );
        request.raw_content = Some(content);
        request.cancel = Some(self.turn.cancel.clone());
        request.require_local_session_exists = true;
        let dest = self.clone();
        let stream = state.clone();
        request.on_event = Some(Arc::new(move |event: AcpSessionEvent| {
            let (snapshot, tapes) = {
                let Ok(mut view) = stream.lock() else { return };
                view.apply_event(&dest.turn.first_assistant, event)
            };
            dest.acp_tape(tapes);
            if let Some(blocks) = snapshot {
                dest.snapshot(blocks)
            }
        }));
        let dest = self.clone();
        let stream = state.clone();
        request.on_permission_request = Some(Arc::new(move |prompt: AcpPermissionPrompt| {
            let (dest, stream, pending) = (dest.clone(), stream.clone(), pending.clone());
            Box::pin(async move {
                await_acp_permission_decision(
                    &pending,
                    &stream,
                    &dest.sessions,
                    &dest.events,
                    &dest.turn.request_id,
                    &dest.sid,
                    &dest.turn.first_assistant,
                    &dest.provider_id,
                    &dest.model_id,
                    &dest.revision,
                    prompt,
                    &dest.turn.cancel,
                )
                .await
            })
        }));

        let result = runner(request).await;
        let status = result
            .as_ref()
            .map_or(AcpPromptStatus::Error, |outcome| outcome.status);
        let (tapes, calls) = state
            .lock()
            .map(|mut view| {
                (
                    view.finalize_open_tool_calls(status),
                    view.tool_call_count(),
                )
            })
            .unwrap_or_default();
        self.acp_tape(tapes);
        let mut extra = serde_json::Map::new();
        let (blocks, status, error) = match result {
            Ok(outcome) => {
                let reply =
                    finalize_acp_outcome_blocks(&state, message_id, self.started_at, &outcome);
                if !outcome.stop_reason.trim().is_empty() {
                    extra.insert("stopReason".into(), json!(outcome.stop_reason));
                }
                if outcome.status == AcpPromptStatus::Completed
                    && reply.1 == "sent"
                    && matches!(
                        outcome.stop_reason.as_str(),
                        "max_tokens" | "max_turn_requests"
                    )
                {
                    extra.insert("truncated".into(), json!(true));
                } else if outcome.status == AcpPromptStatus::Cancelled {
                    extra.insert("runOutcome".into(), json!("cancelled"));
                }
                reply
            }
            Err(error) => {
                let mut blocks = state
                    .lock()
                    .map(|mut view| {
                        view.finish_content_blocks();
                        std::mem::take(&mut view.blocks)
                    })
                    .unwrap_or_default();
                let (summary, detail) = format_concise_acp_error(&error);
                let error = if summary.is_empty() { error } else { summary };
                let mut block = json!({"id":format!("{message_id}-err"),"type":"error",
                    "content":error,"status":"error","timestamp":now_ms()});
                if let Some(detail) = detail {
                    block["extra"] = json!({"diagnosticDetail":detail})
                }
                blocks.push(block);
                (blocks, "error".into(), Some(error))
            }
        };
        self.snapshot(blocks.clone());
        let title = session["title"].as_str().unwrap_or("New Chat");
        let auto_title = (first && matches!(title, "" | "New Chat" | "Untitled" | "Detached Run"))
            .then(|| {
                prompt
                    .lines()
                    .map(str::trim)
                    .find(|s| !s.is_empty())
                    .unwrap_or_default()
                    .chars()
                    .take(48)
                    .collect::<String>()
            })
            .filter(|new| !new.is_empty() && new != title);
        self.finish(
            message_id,
            blocks,
            &status,
            error.as_deref(),
            TokenUsage::default(),
            1,
            calls,
            extra,
            auto_title.as_deref(),
        );
    }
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
                message_id: message_id.into(),
                target: InteractionTarget::permission(tx),
                acp: true,
                permission_request_id: perm_req_id.clone(),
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
        // IDs and option labels are compared verbatim by Dim, including
        // questions submitted directly from a Code Mode child call.
        let id = obj
            .get("id")
            .and_then(Value::as_str)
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
                    .filter(|s| !s.trim().is_empty())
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

/// B05: Separates transport success (`Ok(String)`) from structured operational failure
/// (`ok: false` or `isError: true`) while preserving structured failure details for the LLM
/// and emitting a redacted, non-secret failure summary for Trace Inspector.
fn classify_tool_exec_result(tool_name: &str, res: Result<String, String>) -> ToolExecOutcome {
    match res {
        Ok(out) => {
            if let Some(failure) = serde_json::from_str::<Value>(&out).ok().filter(|v| {
                v.get("ok").and_then(Value::as_bool) == Some(false)
                    || v.get("isError").and_then(Value::as_bool) == Some(true)
            }) {
                let summary = summarize_structured_tool_failure(tool_name, &failure);
                ToolExecOutcome {
                    status: "error",
                    output: tool_text_fallback(&out, failure),
                    is_error: true,
                    tape_error_summary: Some(summary.clone()),
                    tape_summary: Some(summary),
                }
            } else {
                let summary = summarize_tool_result_metadata(tool_name, &out);
                ToolExecOutcome {
                    status: "success",
                    output: out,
                    is_error: false,
                    tape_error_summary: None,
                    tape_summary: Some(summary),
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
            | "recall"
            | "read_session"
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

// Structured MCP answers can repeat an embedded resource or media block.
fn strip_mcp_binary_fields(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(strip_mcp_binary_fields),
        Value::Object(fields) => {
            if matches!(
                fields.get("type").and_then(Value::as_str),
                Some("image" | "audio")
            ) {
                fields.remove("data");
            }
            for key in ["blob", "dataBase64", "imageBase64"] {
                if fields.get(key).is_some_and(Value::is_string) {
                    fields.remove(key);
                }
            }
            fields.values_mut().for_each(strip_mcp_binary_fields);
        }
        _ => {}
    }
}

// Media-only replies and errors can bypass the normal text and image projection.
fn tool_text_fallback(raw: &str, mut value: Value) -> String {
    if value["content"].is_array() || value.get("structuredContent").is_some() {
        strip_mcp_binary_fields(&mut value);
        value.to_string()
    } else {
        raw.to_owned()
    }
}

/// Unpacks tool-returned screenshots (Browser Use `yo_browser_screenshot` and MCP `CallToolResult`
/// image content such as Freefall/CUA `get_window_state`) so:
/// 1. Raw base64 blobs are stripped from UI/SQLite `tool_call.response` text, and
/// 2. Extracted `(mimeType, base64)` frames can be forwarded natively to vision-capable LLMs.
fn extract_tool_result_images(tool_name: &str, raw_output: &str) -> (String, Vec<(String, String)>) {
    let Ok(mut val) = serde_json::from_str::<Value>(raw_output) else {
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

    // MCP can mix a summary, embedded resources and screenshots in one result.
    if let Some(arr) = val.get("content").and_then(Value::as_array) {
        let mut texts: Vec<String> = Vec::new();
        let mut images: Vec<(String, String)> = Vec::new();
        let mut has_body = false;
        for item in arr {
            match item.get("type").and_then(Value::as_str).unwrap_or("") {
                "text" => {
                    if let Some(t) = item.get("text").and_then(Value::as_str) {
                        if !t.trim().is_empty() {
                            has_body = true;
                            texts.push(t.to_string());
                        }
                    }
                }
                "resource" => {
                    // Brave returns the result count as text and each hit as a resource.
                    let resource = &item["resource"];
                    let uri = resource["uri"].as_str().unwrap_or_default();
                    if let Some(text) = resource["text"].as_str().filter(|t| !t.trim().is_empty()) {
                        has_body = true;
                        texts.push(format!("[Resource: {uri}]\n{text}"));
                    } else if resource["blob"].is_string() {
                        texts.push(format!("[Binary Resource: {uri}]"));
                    } else if !uri.is_empty() {
                        texts.push(format!("[Resource: {uri}]"));
                    }
                }
                "resource_link" => {
                    if let Some(uri) = item["uri"].as_str() {
                        let name = item["name"].as_str().unwrap_or_default();
                        texts.push(format!("[Resource: {uri}] {name}"));
                        if let Some(description) = item["description"].as_str() {
                            texts.push(description.to_owned());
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
        // Link labels describe where to look. A structured answer may be the
        // only actual result. Search tools already supply each hit as text.
        if !has_body
            && let Some(answer) = val.get_mut("structuredContent").filter(|v| !v.is_null())
        {
            strip_mcp_binary_fields(answer);
            texts.push(answer.to_string());
        }
        if !images.is_empty() || !texts.is_empty() {
            let text_body = if !texts.is_empty() {
                texts.join("\n")
            } else {
                format!("{tool_name} captured {} screenshot(s).", images.len())
            };
            return (text_body, images);
        }
    }

    (tool_text_fallback(raw_output, val), Vec::new())
}

fn parse_send_message_content(
    raw_content: &Value,
    project_dir: Option<&str>,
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
    let mut inline_items = raw_content
        .get("inlineItems")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let search = raw_content
        .get("search")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut active_skills: Vec<String> = raw_content
        .get("activeSkills")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    // A claimed queue item may have left storage before the move transaction.
    // Apply the same check before a steer can reach the active Dim snapshot.
    if raw_content
        .get("skillProjectDir")
        .is_some_and(|origin| origin.as_str() != project_dir)
    {
        active_skills.clear();
        inline_items.retain(|item| item["type"] != "skill");
    }
    (text, files, inline_items, search, active_skills)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_resource_link_preserves_the_structured_answer() {
        let result = json!({
            "content":[{"type":"resource_link","uri":"docs://order","name":"Order"}],
            "structuredContent":{"total":42, "receipt":{"uri":"docs://receipt","blob":"AAEC"}}
        });
        let (text, images) = extract_tool_result_images("order", &result.to_string());
        assert!(text.contains("docs://order") && text.contains("Order"));
        assert!(text.contains(r#""total":42"#));
        assert!(!text.contains("AAEC") && images.is_empty());
    }

    #[test]
    fn mcp_media_fallbacks_keep_metadata_without_binary_data() {
        let audio = json!({"type":"audio","mimeType":"audio/ogg","data":"AQID"});
        let media = json!({"content":[audio, {"type":"image","data":"BAUG"}]});
        let (text, images) = extract_tool_result_images("listen", &media.to_string());
        assert!(images.is_empty() && text.contains("audio/ogg"));
        assert!(!text.contains("AQID") && !text.contains("BAUG"));

        let result = json!({"structuredContent":{"clip":audio,"total":42}});
        let (text, _) = extract_tool_result_images("listen", &result.to_string());
        assert!(text.contains("42") && !text.contains("AQID"));
        let error = json!({"isError":true,"content":[audio, {"type":"text","text":"retry later"}]});
        let failed = classify_tool_exec_result("listen", Ok(error.to_string()));
        assert!(failed.is_error && failed.output.contains("retry later"));
        assert!(!failed.output.contains("AQID"));
    }

    #[test]
    fn mcp_summary_keeps_search_hits_and_links_without_embedding_binary_payloads() {
        let hit = json!({
            "type": "resource",
            "resource": {"uri": "https://example.org/hit", "text": "Title and excerpt"}
        });
        let result = json!({
            "content": [
                {"type": "text", "text": "Found one result"},
                hit,
                {"type": "resource_link", "uri": "docs://guide", "name": "Guide"},
                {"type": "resource", "resource": {"uri": "docs://data", "blob": "AAEC"}},
                {"type": "image", "mimeType": "image/png", "data": "A".repeat(40)}
            ],
            "structuredContent": {"results": [hit]}
        });
        let (text, images) = extract_tool_result_images("brave_web_search", &result.to_string());
        assert_eq!(text.matches("Title and excerpt").count(), 1);
        assert!(text.starts_with("Found one result"));
        assert!(text.contains("https://example.org/hit") && text.contains("docs://guide"));
        assert!(text.contains("docs://data") && !text.contains("AAEC"));
        assert!(!text.contains("AAAA"));
        assert_eq!(images, vec![("image/png".into(), "A".repeat(40))]);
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
