use crate::acp::{AcpPromptOutcome, AcpSessionPromptRequest};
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
use tokio::sync::{broadcast, oneshot};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

pub(crate) mod dim;
pub(crate) use dim::recovery;

const RUN_MESSAGE_MAX_TEXT_BYTES: usize = 128 * 1024;

/// Execute one authorized desktop or MCP tool on behalf of Dim.
pub type ToolExecutorCallback = Arc<
    dyn Fn(
            String,
            String,
            String,
            Value,
        ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send>>
        + Send
        + Sync,
>;

type ToolPolicy = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;
pub type ToolListerCallback = Arc<dyn Fn(&str, &str) -> Vec<ToolDefinition> + Send + Sync>;
pub type MemoryRecallCallback = Arc<
    dyn Fn(
            String,
            String,
            String,
        ) -> Pin<Box<dyn Future<Output = Result<Option<String>, String>> + Send>>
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

pub(crate) struct PendingInteractionEntry {
    pub(crate) session_id: String,
    pub(crate) tool_call_id: String,
    pub(crate) message_id: String,
    pub(crate) target: InteractionTarget,
    pub(crate) acp: bool,
    pub(crate) permission_request_id: String,
}

pub(crate) enum InteractionTarget {
    Permission(
        oneshot::Sender<ToolInteractionDecision>,
        tokio_util::sync::DropGuard,
    ),
    Question(Arc<dim::Question>),
}

impl InteractionTarget {
    pub(crate) fn permission(tx: oneshot::Sender<ToolInteractionDecision>) -> Self {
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
    detached_at: Option<i64>,
    tools: Vec<ToolDefinition>,
    submission_id: Option<String>,
    max_rounds: Option<u64>,
    task_input: Option<TaskInput>,
}

type RetryReceipt = oneshot::Sender<Result<(), String>>;

pub(crate) struct ActiveTurn {
    pub(crate) request_id: String,
    pub(crate) project_dir: Option<String>,
    pub(crate) first_assistant: String,
    pub(crate) is_acp: bool,
    pub(in crate::chat) retry: Option<dim::Retry>,
    // Caller-supplied cancellation handles must not reserve Dim input identities.
    pub(crate) cancellation_id: Option<String>,
    pub(crate) submission_id: Option<String>,
    pub(crate) cancel: CancellationToken,
    pub(in crate::chat) line_inputs: Mutex<Option<tokio::sync::mpsc::UnboundedSender<LineCommand>>>,
}

#[derive(Debug, Clone)]
struct RunRecord {
    run_id: String,
    session_id: String,
    created_at: i64,
    last_message_id: String,
    terminal: Option<(&'static str, i64)>,
    cursor_seq: u64,
    updates: broadcast::Sender<(u64, String, Value)>,
}

impl RunRecord {
    fn publish(&mut self, name: &str, data: &Value) {
        // A consumed steer can move the same Dim turn to a new assistant row.
        if let Some(id) = data["messageId"].as_str()
            && id != self.last_message_id
        {
            self.last_message_id = id.to_owned();
        }
        self.cursor_seq += 1;
        if self.updates.receiver_count() > 0 {
            let _ = self
                .updates
                .send((self.cursor_seq, name.to_owned(), data.clone()));
        }
    }
}

// Shared output destination. Execution state belongs to Dim or the ACP peer.
pub(crate) struct DesktopTurn {
    pub(crate) tasks: TaskTracker,
    pub(crate) sessions: Arc<SessionService>,
    pub(crate) events: CoreEventSink,
    active_turns: Arc<Mutex<HashMap<String, Arc<ActiveTurn>>>>,
    run_records: Arc<Mutex<HashMap<String, RunRecord>>>,
    pub(crate) turn: Arc<ActiveTurn>,
    pub(crate) sid: String,
    pub(crate) provider_id: String,
    pub(crate) model_id: String,
    pub(crate) revision: Arc<AtomicU64>,
    pub(crate) started_at: i64,
}

type ResolvedChildApprovals = Arc<Mutex<HashMap<String, Vec<(String, String)>>>>;
pub(crate) type WorkspaceRootsProvider =
    Arc<dyn Fn(&str, &Path) -> Vec<std::path::PathBuf> + Send + Sync>;

/// Desktop routing and presentation for embedded Dim and external ACP sessions.
pub struct ChatService {
    tasks: TaskTracker,
    pub(crate) dim: Arc<dim::Runtime>,
    sessions: Arc<SessionService>,
    providers: Arc<ProviderCatalogService>,
    events: CoreEventSink,
    ctx: RwLock<Option<Arc<CoreRuntimeContext>>>,
    active_turns: Arc<Mutex<HashMap<String, Arc<ActiveTurn>>>>, // sessionId -> turn
    pending_interactions: Arc<Mutex<HashMap<String, PendingInteractionEntry>>>, // interaction ID -> waiter
    resolved_child_approvals: ResolvedChildApprovals, // sessionId -> [(toolCallId, permReqId)]
    run_records: Arc<Mutex<HashMap<String, RunRecord>>>, // runId -> record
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
        let remembered = Arc::new(Mutex::new(HashMap::new()));
        let run_records = Arc::new(Mutex::new(HashMap::<String, RunRecord>::new()));
        let records = run_records.clone();
        // Mirror only events carrying the detached turn's identity. Dim owns the turn.
        let events: CoreEventSink = Arc::new(move |name, payload| {
            if matches!(
                name.as_str(),
                "chat.stream.updated"
                    | "chat.stream.completed"
                    | "chat.stream.failed"
                    | "runs.turn.failed"
                    | "runs.cancel.requested"
            ) && let Some(id) = payload["requestId"]
                .as_str()
                .or_else(|| payload["runId"].as_str())
                && let Ok(mut runs) = records.lock()
                && let Some(run) = runs.get_mut(id)
            {
                run.publish(&name, &payload);
            }
            events(name, payload);
        });
        let dim = dim::Runtime::new(
            sessions.clone(),
            providers.clone(),
            llm,
            skills.clone(),
            events.clone(),
            remembered.clone(),
            tasks.clone(),
        );
        Self {
            dim,
            tasks,
            sessions,
            providers,
            events,
            ctx: RwLock::new(None),
            active_turns: Arc::new(Mutex::new(HashMap::new())),
            pending_interactions: Arc::new(Mutex::new(HashMap::new())),
            resolved_child_approvals: Arc::new(Mutex::new(HashMap::new())),
            run_records,
            acp_turn_runner: RwLock::new(None),
        }
    }

    pub(crate) fn modality(&self) -> Arc<dim::modality::ModalityFacade> {
        self.dim.modality.clone()
    }

    pub(crate) fn notify_tool_catalog_changed(&self) {
        use dim::ports::DimToolSurface;
        self.dim.ports.tool_surface.notify_catalog_changed();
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

    /// Production wiring for DeepChat's product & MCP tool executor (keeps Dim native
    /// `WorkspaceTools` + `ShellTools` active for `read`/`write`/`edit`/`glob`/`grep`/`exec`/`execute`).
    pub(crate) fn set_product_tool_executor(&self, executor: ToolExecutorCallback) {
        self.dim.ports.tool_surface.set_executor(executor);
    }

    /// Installs a custom/test tool executor override (disables Dim native workspace tools so
    /// scripted mock closures govern tool calls deterministically in unit tests).
    pub fn set_tool_executor(&self, executor: ToolExecutorCallback) {
        self.dim.ports.tool_surface.set_test_executor(executor);
    }

    pub fn set_tool_lister(&self, lister: ToolListerCallback) {
        self.dim.ports.tool_surface.set_lister(lister);
    }

    pub(crate) fn set_mcp(&self, mcp: &Arc<crate::mcp::McpService>) {
        self.dim.ports.tool_surface.set_mcp(Arc::clone(mcp));
    }

    pub fn set_tool_policy_checker(&self, checker: ToolPolicy) {
        self.dim.ports.tool_surface.set_policy(checker);
    }

    pub async fn sync_session_permission_mode(&self, session_id: &str) {
        self.dim.sync_session_permission_mode(session_id).await;
    }

    pub(crate) fn set_workspace_checker(&self, checker: crate::tools::WorkspaceBoundaryChecker) {
        self.dim.ports.tool_surface.set_workspace_checker(checker);
    }

    pub(crate) fn set_workspace_roots_provider(&self, provider: WorkspaceRootsProvider) {
        self.dim
            .ports
            .tool_surface
            .set_workspace_roots_provider(provider);
    }

    pub fn set_memory_recall(&self, callback: MemoryRecallCallback) {
        if let Ok(mut g) = self.dim.ports.context_host.memory_recall.write() {
            *g = Some(callback);
        }
    }

    pub(crate) fn set_ocr_host(&self, host: Arc<dyn dim::ports::DimOcrHost>) {
        self.dim.ports.set_ocr_host(host);
    }

    pub fn set_ocr_extractor(&self, ocr: OcrExtractorCallback) {
        struct ClosureOcrHost(OcrExtractorCallback);
        impl dim::ports::DimOcrHost for ClosureOcrHost {
            fn extract_path<'a>(
                &'a self,
                path: &'a Path,
                cancel: CancellationToken,
            ) -> dim_agent_capabilities::host::HostFuture<'a, String> {
                let path = path.to_path_buf();
                let cb = self.0.clone();
                Box::pin(async move {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => Err(dim_agent_capabilities::host::HostError::Cancelled("OCR cancelled".into())),
                        res = tokio::task::spawn_blocking(move || cb(&path)) => {
                            res.map_err(|e| dim_agent_capabilities::host::HostError::failed(e.to_string()))?
                                .map_err(dim_agent_capabilities::host::HostError::failed)
                        }
                    }
                })
            }
        }
        self.dim.ports.set_ocr_host(Arc::new(ClosureOcrHost(ocr)));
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
        self.start_turn(start, sid, &json!({ "text": text }), options, None)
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
                ..Default::default()
            },
            None,
        )
    }

    fn dim_binding(
        &self,
        session: &Value,
        turn: Arc<ActiveTurn>,
        revision: Arc<AtomicU64>,
        user_text: String,
        input_order: i64,
        options: TurnOptions,
    ) -> Arc<dim::SessionBinding> {
        let sid = session["id"].as_str().unwrap_or_default();
        let agent_id = session["agentId"].as_str().unwrap_or("deepchat");
        let provider = session["providerId"].as_str().unwrap_or_default();
        let model = session["modelId"].as_str().unwrap_or_default();
        let settings = &session["generationSettings"];
        let (caps, effective_params) = self.providers.generation_profile(provider, model, settings);
        let skills = {
            use dim::ports::DimContextHost;
            self.dim
                .ports
                .context_host
                .run_skills(sid, session["projectDir"].as_str())
        };
        let operator = options.task_input.is_none().then_some(user_text);
        let state = dim::Projection::new(turn.first_assistant.clone(), operator, skills);
        let op_id = turn.request_id.clone();
        let cancel = turn.cancel.clone();
        let notifications = self.notifications(session, &turn);
        let live = Arc::new(dim::LiveTurn {
            tasks: self.tasks.clone(),
            notifications,
            turn,
            revision,
            pending_interactions: self.pending_interactions.clone(),
            attention: Default::default(),
            provided_tools: options.tools,
            task_input: options.task_input,
            // The public run contract permits up to 100 provider rounds.
            max_rounds: options.max_rounds.unwrap_or(100),
            state: Mutex::new(state),
            line: Default::default(),
            title_ready: tokio::sync::watch::channel(None).0,
        });
        let parent = session["parentSessionId"].as_str().map(String::from);
        let permission_mode =
            dim::resolve_effective_permission_mode(&self.sessions, sid, parent.as_deref());
        Arc::new(dim::SessionBinding {
            ports: self.dim.ports.clone(),
            sid: sid.into(),
            op_id,
            cancel,
            provider_id: provider.into(),
            model_id: model.into(),
            agent_id: agent_id.into(),
            parent,
            project_dir: session["projectDir"].as_str().map(String::from),
            permission_mode: RwLock::new(permission_mode),
            code_mode: self.sessions.resolve_effective_tool_mode(sid).0 == "code",
            effective_params,
            caps,
            session_system_prompt: settings["systemPrompt"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from),
            input_order,
            panels: Default::default(),
            fatal: Default::default(),
            summary_boundaries: Default::default(),
            live: Some(live),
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
        // Register before the first snapshot or a fast completion can beat the subscriber.
        if let Some(created_at) = options.detached_at {
            self.run_records.lock().unwrap().insert(
                request_id.clone(),
                RunRecord {
                    run_id: request_id.clone(),
                    session_id: session_id.to_owned(),
                    created_at,
                    last_message_id: assistant_msg_id.clone(),
                    terminal: None,
                    cursor_seq: 1,
                    updates: broadcast::channel(16).0,
                },
            );
            (self.events)(
                "runs.created".into(),
                json!({
                    "runId": request_id,
                    "sessionId": session_id,
                    "status": "generating",
                    "createdAt": created_at,
                }),
            );
            (self.events)(
                "runs.turn.accepted".into(),
                json!({
                    "runId": request_id,
                    "sessionId": session_id,
                    "requestId": request_id,
                    "messageId": assistant_msg_id,
                    "acceptedAt": created_at,
                }),
            );
        }
        if prepared.is_some() {
            output.snapshot(Vec::new());
        }
        if let Some(runner) = acp_runner {
            let first = input.is_none() && input_order == 1;
            let pending = self.pending_interactions.clone();
            let content = raw_content.clone();
            self.tasks.spawn(crate::acp_turn::run_acp_turn(
                output, runner, pending, session, content, user_text, first,
            ));
        } else {
            let binding = self.dim_binding(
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
                let result = dim.run(&binding, user_payload, &mut steers).await;
                output.finish_dim(&binding, result, max_rounds, steers);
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
                Some(self.dim.context(sid, route == "sessions.compact").await)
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
                        if let Some(k) = key
                            && let Some(t) = g.remove(&k)
                        {
                            t.cancel.cancel();
                            stopped = true;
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
                if !sub_id.is_empty()
                    && let Ok(mut g) = self.active_turns.lock()
                {
                    let key = g
                        .iter()
                        .find(|(_, v)| v.cancellation_id.as_deref() == Some(sub_id))
                        .map(|(k, _)| k.clone());
                    if let Some(k) = key
                        && let Some(t) = g.remove(&k)
                    {
                        t.cancel.cancel();
                        cancelled = true;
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
        let provider_id = input
            .get("providerId")
            .and_then(Value::as_str)
            .unwrap_or("");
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
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            });
        let disabled_tools: Option<Vec<String>> = input
            .get("disabledAgentTools")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect()
            });
        let _ = self.sessions.apply_detached_run_options(
            &sid,
            sys_prompt,
            active_skills.as_deref(),
            disabled_tools.as_deref(),
        );

        let created_at = now_ms();
        let start = self.sessions.turn_start.lock().map_err(|e| e.to_string())?;
        let sent = self.start_turn(
            start,
            &sid,
            &json!(prompt),
            TurnOptions {
                detached_at: Some(created_at),
                max_rounds: input["maxTurns"].as_u64().filter(|&limit| limit > 0),
                ..Default::default()
            },
            None,
        )?;
        Ok(json!({
            "runId": sent["requestId"],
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
        let record = self
            .run_records
            .lock()
            .map_err(|e| e.to_string())?
            .get(run_id)
            .cloned();
        if let Some((status, _)) = record.as_ref().and_then(|r| r.terminal) {
            return Ok(json!({"runId":run_id, "cancelRequested":false, "status":status}));
        }
        let mut session_id = record
            .as_ref()
            .map(|r| r.session_id.clone())
            .unwrap_or_else(|| run_id.to_string());

        if let Ok(mut g) = self.active_turns.lock() {
            let key = g
                .iter()
                .find(|(sid, v)| {
                    v.request_id == run_id || (record.is_none() && sid.as_str() == run_id)
                })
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
        let terminal = rec_opt.as_ref().and_then(|r| r.terminal);
        let phase = if terminal.is_some() {
            "terminal"
        } else if awaiting {
            "awaiting_interaction"
        } else if rec_opt.is_some() || is_running || status == "generating" {
            "running"
        } else {
            "terminal"
        };

        let page = self.sessions.list_messages_page_through(
            &sid,
            cursor_seq,
            cursor_id,
            limit,
            rec_opt.as_ref().map(|r| r.last_message_id.as_str()),
        )?;
        let raw_msgs = page["messages"].as_array().cloned().unwrap_or_default();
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
            "status": terminal.map_or(status.as_str(), |(status, _)| status),
            "phase": phase,
            "providerId": provider_id,
            "modelId": model_id,
            "createdAt": rec_opt.as_ref().map_or(created_at, |r| r.created_at),
            "updatedAt": terminal.map_or(updated_at, |(_, finished_at)| finished_at),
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
        let run_id = input["runId"].as_str().ok_or("Missing runId")?;
        let runs = self.run_records.lock().map_err(|e| e.to_string())?;
        let record = runs.get(run_id).ok_or("Unknown runId")?;
        let cursor = format!("{}:{}", sanitize_cursor_prefix(run_id), record.cursor_seq);
        Ok(json!({"runId": run_id, "lastCursor": cursor}))
    }

    pub(crate) async fn watch_run(
        &self,
        input: &Value,
        tx: tokio::sync::mpsc::UnboundedSender<Value>,
    ) -> Result<Value, String> {
        let run_id = input["runId"].as_str().ok_or("Missing runId")?;
        let prefix = sanitize_cursor_prefix(run_id);
        let mut resume = input["cursor"].as_str();
        let query = json!({"runId":run_id, "limit":input["messageLimit"]});
        loop {
            // Subscribe before reading the snapshot so a simultaneous completion cannot be lost.
            let (seq, mut updates) = {
                let runs = self.run_records.lock().map_err(|e| e.to_string())?;
                let record = runs.get(run_id).ok_or("Unknown runId")?;
                (record.cursor_seq, record.updates.subscribe())
            };
            let cursor = format!("{prefix}:{seq}");
            let run = self.handle_runs_get(&query)?;
            if resume.take() != Some(cursor.as_str()) {
                tx.send(json!({
                    "event":"runs.snapshot", "runId":run_id, "cursor":cursor,
                    "data":{"cursor":cursor,"run":run},
                }))
                .map_err(|_| "Run stream closed")?;
            }
            if run["phase"] == "terminal" {
                return Ok(json!({"runId":run_id, "lastCursor":cursor}));
            }

            // A lagged reader recovers from the same bounded public snapshot as a reconnect.
            while let Ok((seq, name, data)) = updates.recv().await {
                if name == "runs.snapshot" {
                    break;
                }
                tx.send(json!({
                    "event":name, "runId":run_id, "cursor":format!("{prefix}:{seq}"), "data":data,
                }))
                .map_err(|_| "Run stream closed")?;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn emit_stream_snapshot(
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
    fn release(&self, status: &'static str) {
        if let Ok(mut runs) = self.run_records.lock()
            && let Some(record) = runs.get_mut(&self.turn.request_id)
        {
            record.terminal = Some((status, now_ms()));
            record.publish("runs.snapshot", &Value::Null);
        }
        if let Ok(mut turns) = self.active_turns.lock()
            && turns
                .get(&self.sid)
                .is_some_and(|t| t.request_id == self.turn.request_id)
        {
            turns.remove(&self.sid);
        }
        self.sessions.finish_active_run(&self.turn.request_id);
    }

    pub(crate) fn snapshot(&self, blocks: Vec<Value>) {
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
    pub(crate) fn finish(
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

        self.release(if failure_error.is_some() {
            "error"
        } else {
            "idle"
        });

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
                if !tasks.is_closed()
                    && !matches!(
                        sessions_next.trigger_next_pending_queue_item(&sid_next),
                        Ok(true)
                    )
                {
                    // A report can arrive after Dim became idle but before release.
                    sessions_next.notify_reports(&sid_next);
                }
            });
        }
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
            let size = parsed
                .get("size")
                .and_then(Value::as_str)
                .unwrap_or("default");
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
        _ => {
            let display_name = tool_name.strip_prefix("deepchat_mcp_").unwrap_or(tool_name);
            let mut meta = json!({
                "toolName": tool_name,
                "displayName": display_name,
                "permissionType": if matches!(tool_name, "exec" | "execute") { "command" } else { "write" },
            });
            if matches!(tool_name, "exec" | "execute")
                && let Some(cmd) = parsed.get("command").and_then(Value::as_str)
            {
                meta["command"] = json!(cmd);
            }
            (String::new(), meta)
        }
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
    if val.get("timedOut").and_then(Value::as_bool) == Some(true) || reason == Some("exec_timeout")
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
        if tool_name == "exec"
            && let Some(code) = v.get("exitCode").and_then(Value::as_i64)
        {
            return format!("{tool_name} exited with code {code}");
        }
    }
    format!("{tool_name} succeeded ({} bytes)", raw_output.len())
}

fn is_read_only_tool_call(name: &str, raw_args: &str) -> bool {
    if matches!(
        name,
        "read"
            | "glob"
            | "grep"
            | "read_file"
            | "list_dir"
            | "find_files"
            | "grep_search"
            | "web_fetch"
            | "recall"
            | "read_session"
            | "memory_recall"
            | "memory_search"
            | "query_knowledge"
            | "knowledge_query"
            | "knowledge_search"
            | "skill_list_active"
            | "image_understand"
            | "yo_browser_screenshot"
            | "yo_browser_get_content"
            | "html_render"
            | "html_render_section"
            | "ask_user"
    ) {
        return true;
    }
    if matches!(name, "schedule" | "wait" | "wakeup" | "agent" | "branch")
        && let Ok(v) = serde_json::from_str::<Value>(raw_args)
        && let Some(act) = v.get("action").and_then(Value::as_str)
    {
        return matches!(act, "list" | "get" | "preview" | "inspect");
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
fn extract_tool_result_images(
    tool_name: &str,
    raw_output: &str,
) -> (String, Vec<(String, String)>) {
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
                    if let Some(t) = item.get("text").and_then(Value::as_str)
                        && !t.trim().is_empty()
                    {
                        has_body = true;
                        texts.push(t.to_string());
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
                    if let Some(data) = item
                        .get("data")
                        .and_then(Value::as_str)
                        .filter(|s| s.len() > 32)
                    {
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
        if !has_body && let Some(answer) = val.get_mut("structuredContent").filter(|v| !v.is_null())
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
/// For shell execution tools (`exec` / `exec_command` / `execute`), binds session approval
/// strictly to the SHA-256 hash of the exact command (never bare `"exec"` / `"execute"`),
/// preventing one remembered command from auto-approving unrelated shell commands (#2760).
pub(crate) fn tool_approval_remember_key(tool_name: &str, tool_args: &str) -> String {
    if matches!(tool_name, "exec" | "exec_command" | "execute") {
        let canonical = extract_exec_approval_signature(tool_args);
        let digest = sha256_hex(canonical.trim());
        let prefix = if tool_name == "execute" {
            "execute"
        } else {
            "exec"
        };
        return format!("{prefix}:{digest}");
    }
    if matches!(
        tool_name,
        "schedule" | "wait" | "wakeup" | "image_generate" | "video_generate"
    ) {
        let digest = sha256_hex(tool_args.trim());
        return format!("{tool_name}:{digest}");
    }
    tool_name.to_string()
}

fn extract_exec_approval_signature(tool_args: &str) -> String {
    if let Ok(val) = serde_json::from_str::<Value>(tool_args)
        && let Some(cmd) = val.get("command").and_then(Value::as_str)
    {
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
        assert!(
            tool_approval_remember_key("video_generate", r#"{"prompt":"sunset"}"#)
                .starts_with("video_generate:")
        );

        // Dim's persistent shell tool (`execute`) must also hash the exact command and never
        // collapse to bare `"execute"` or share a remember key across distinct commands.
        let e1 = tool_approval_remember_key("execute", r#"{"command":"ls -la","title":"List"}"#);
        let e1_trimmed =
            tool_approval_remember_key("execute", r#"{"command":"  ls -la  ","title":"Other"}"#);
        let e2 =
            tool_approval_remember_key("execute", r#"{"command":"rm -rf /tmp/foo","title":"Rm"}"#);
        assert!(e1.starts_with("execute:"));
        assert_ne!(e1, "execute");
        assert_eq!(e1.len(), "execute:".len() + 64);
        assert_eq!(e1, e1_trimmed);
        assert_ne!(e1, e2);
        assert_ne!(e1, k1);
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
            &json!({ "cronExpr": "0 9 * * *", "timezone": "Asia/Tokyo", "prompt": "hi" })
                .to_string(),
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
        assert!(
            sum.contains("timed out") || sum.contains("exec_timeout"),
            "summary: {sum}"
        );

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
