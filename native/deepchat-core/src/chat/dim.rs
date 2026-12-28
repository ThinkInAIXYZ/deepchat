//! One physical Dim session per desktop run. Logical history, credentials and
//! product capabilities stay in DeepChat. Never replay an interrupted run.
use super::*;
use crate::providers::{EffectiveGenerationParams, ModelCapabilities};
use crate::sessions::ConversationHistory;
use capabilities::{
    defaults::{self, adapters::DefaultPrepareModelPlugin},
    history::HistoryRenderer,
    host::*,
    model_provider::ModelProviderPlugin,
    permission::PermissionRules,
};
use dim_agent_capabilities as capabilities;
use dim_agent_runtime as runtime;
use dim_agent_types as types;
use dim_codemode::RUN_JS_TOOL;
use runtime::{Agent, AgentBuilder, AgentConfig, Feature, SessionConfig, TimelineStoreBinding};
use rutis::{
    Ctx,
    host::{BoxFuture, CtxHost, DynPlugin, Effect},
};
use rutis_loader::{Layer, LoaderOptions, LoaderPlugin};
use types::{EventKind, InputMessageData, InputMode, TurnOutcome};

mod model;
mod timeline;
mod tools;

pub(super) struct Product {
    pub sessions: Arc<SessionService>,
    pub events: CoreEventSink,
    pub llm: Arc<NativeLlmEngine>,
    pub turn: Arc<ActiveTurn>,
    pub revision: Arc<AtomicU64>,
    pub sid: String,
    pub provider_id: String,
    pub model_id: String,
    pub agent_id: String,
    pub project_dir: Option<String>,
    pub permission_mode: String,
    pub pending_interactions: Arc<Mutex<HashMap<String, PendingInteractionEntry>>>,
    pub remembered_tools: Arc<Mutex<HashMap<String, HashSet<String>>>>,
    pub tool_executor: Option<ToolExecutorCallback>,
    pub tool_lister: Option<ToolListerCallback>,
    pub tool_policy_checker: Option<ToolPolicy>,
    pub code_mode: bool,
    pub provided_tools: Vec<ToolDefinition>,
    pub effective_params: EffectiveGenerationParams,
    pub caps: ModelCapabilities,
    pub memory_recall: Option<MemoryRecallCallback>,
    pub session_system_prompt: Option<String>,
    pub system_prompt_builder: Option<SystemPromptBuilder>,
    pub ocr_extractor: Option<OcrExtractorCallback>,
    pub max_rounds: Option<u64>,
    pub history: tokio::sync::Mutex<History>,
    pub state: Mutex<Projection>,
    pub fatal: std::sync::OnceLock<String>,
    pub line: std::sync::OnceLock<std::sync::Weak<runtime::Line>>,
}

pub(super) struct History {
    source: ConversationHistory,
    resolved: Option<Vec<ChatMessageInput>>,
}

impl History {
    pub fn new(source: ConversationHistory) -> Self {
        Self {
            source,
            resolved: None,
        }
    }

    fn messages(&mut self, product: &Product) -> &[ChatMessageInput] {
        self.resolved.get_or_insert_with(|| {
            self.source
                .messages(product.caps.vision, product.ocr_extractor.as_ref())
        })
    }
}

#[derive(Default)]
pub(super) struct Projection {
    pub message_id: String,
    pub blocks: Vec<Value>,
    pub usage: crate::llm::TokenUsage,
    pub rounds: usize,
    pub calls: usize,
    pub facts: Vec<Value>,
    steers: Vec<ChatMessageInput>,
    rejections: HashMap<String, String>,
    outcome: Option<TurnOutcome>,
    allowed: HashSet<String>,
    pending: HashMap<String, PendingCall>,
    call_index: usize,
    step: usize,
    seen_calls: HashSet<String>,
}

struct PendingCall {
    index: usize,
    call: types::ToolCall,
    parent: Option<String>,
}

impl Projection {
    pub fn new(message_id: String) -> Self {
        Self {
            message_id,
            ..Default::default()
        }
    }
}

impl Product {
    fn snapshot(&self, message_id: &str, blocks: Vec<Value>) {
        emit_stream_snapshot(
            &self.events,
            &self.turn.request_id,
            &self.sid,
            message_id,
            &self.provider_id,
            &self.model_id,
            &self.revision,
            blocks,
        );
    }

    fn fail(&self, error: String) -> HostError {
        self.fatal.get_or_init(|| error.clone());
        self.turn.cancel.cancel();
        HostError::failed(error)
    }

    pub async fn run(self: &Arc<Self>, input: Value) -> Result<TurnOutcome, String> {
        let root = Ctx::root_with_sink(
            tokio::runtime::Handle::current(),
            Arc::new(|_| {
                eprintln!("[deepchat-core] Dim runtime reported a plugin error");
            }),
        );
        let result = match self.assemble(&root).await {
            Ok(agent) => {
                let result = self.submit(&agent, input).await;
                let closed = agent.close().await.map_err(|e| e.to_string());
                result.and_then(|outcome| closed.map(|()| outcome))
            }
            Err(error) => Err(error),
        };
        let shutdown = root.shutdown().await.map_err(|e| e.to_string());
        if let Some(error) = self.fatal.get() {
            return Err(error.clone());
        }
        if self.turn.cancel.is_cancelled() {
            return Ok(TurnOutcome::Cancelled {
                reason: "Stopped".into(),
            });
        }
        result.and_then(|outcome| shutdown.map(|()| outcome))
    }

    async fn assemble(self: &Arc<Self>, root: &Ctx) -> Result<Agent, String> {
        let mut builder = AgentBuilder::new(AgentConfig {
            name: self.agent_id.clone(),
            model: types::ModelId {
                provider_id: self.provider_id.clone(),
                model_id: self.model_id.clone(),
            },
            system_prompt: self.session_system_prompt.clone().unwrap_or_default(),
        });
        capabilities::register_names(&mut builder);
        builder
            .timeline_store(TimelineStoreBinding::new(Arc::new(timeline::Store::new(
                self.clone(),
            ))))
            .session_value(Arc::new(HistoryRenderer::default()))
            .process_value(Arc::new(ModelHost(Arc::new(model::Transport(
                self.clone(),
            )))))
            .session_value(Arc::new(PrepareContextHost(self.clone())))
            .session_value(Arc::new(ContextModelHost(None)))
            .session_value(Arc::new(CompactionStrategyHost(None)))
            .session_value(Arc::new(PermissionRules::empty()))
            .require_feature(
                Feature::new("PrepareModelHost").session("PrepareModelHost", |names| {
                    Ok(Box::new(DefaultPrepareModelPlugin::new(names)?))
                }),
            );
        defaults::tool_host(&mut builder, self.clone());
        capabilities::prompt::sources::install_fixed(&mut builder, Arc::new(EmptyPrompt), None);
        defaults::install_with_prompt_capability_no_branch(&mut builder, ModelProviderPlugin::new);

        if self.code_mode && self.code_enabled() {
            // Product tools share a transcript and a single approval surface.
            // Queue concurrent JS child calls in Dim before product dispatch.
            dim_codemode::install_required_with_config(
                &mut builder,
                dim_codemode::CodeModeConfig {
                    max_parallel_calls: 1,
                    ..Default::default()
                },
            );
        }

        // Load only in-process Rust parts. No external module resolver or shell tools.
        let mut modules = runtime::Modules::new();
        let anchor = Arc::new(std::sync::OnceLock::new());
        let slot = anchor.clone();
        let name = runtime::register_part(&mut modules, builder.catalog(), move |_| {
            Ok(Box::new(Anchor(slot.clone())))
        })
        .map_err(|e| e.to_string())?;
        let mut rows = builder
            .plugin_rows(&mut modules)
            .await
            .map_err(|e| e.to_string())?
            .rows;
        let session = builder
            .install(&mut modules, [])
            .await
            .map_err(|e| e.to_string())?;
        rows.push(builder.agent_row([json!({"id":name,"name":name}), session]));
        let plugin = LoaderPlugin::new(
            modules,
            LoaderOptions {
                catalog: builder.catalog().clone(),
                ..Default::default()
            },
        );
        let loader = plugin.handle();
        (&root.plugin(plugin)).await.map_err(|e| e.to_string())?;
        let layer = serde_json::from_value(json!([{"insert":rows}])).map_err(|e| e.to_string())?;
        let report = loader
            .reconcile(vec![Layer::new("deepchat", layer)], None)
            .await
            .map_err(|e| e.to_string())?;
        if !report.issues.is_empty() || !report.failures.is_empty() {
            return Err(format!(
                "Dim assembly failed: {:?} {:?}",
                report.issues, report.failures
            ));
        }
        loader
            .create_instance(root, runtime::AGENT_GROUP)
            .await
            .map_err(|e| e.to_string())?;
        Ok(builder.build(loader, anchor.get().ok_or("Dim agent did not load")?))
    }

    async fn submit(&self, agent: &Agent, input: Value) -> Result<TurnOutcome, String> {
        let mut config = SessionConfig {
            tools: None,
            cwd: self.project_dir.clone().unwrap_or_else(|| ".".into()),
            ..Default::default()
        };
        config.model.provider_id = self.provider_id.clone();
        config.model.model_id = self.model_id.clone();
        // Only product tools are mounted. Product permission checks must run
        // against live session state, even when consent was previously granted.
        config.permission_policy.allowed_tools =
            self.definitions().into_iter().map(|d| d.name).collect();
        if self.code_mode {
            config.tool_mode = types::ToolMode::Codemode;
            config
                .permission_policy
                .allowed_tools
                .push(RUN_JS_TOOL.into());
        }
        let session = agent
            .create_session(
                config,
                runtime::CreateSessionOptions::default().id(&self.turn.request_id),
            )
            .await
            .map_err(|e| e.to_string())?;
        let line = Arc::new(
            session
                .line(types::ROOT_BRANCH_ID)
                .map_err(|e| e.to_string())?,
        );
        self.line
            .set(Arc::downgrade(&line))
            .map_err(|_| "Dim line already mounted")?;
        let context = line.context();
        let mut limit = self.max_rounds;
        let mut content = input;
        let mut submission = self
            .turn
            .submission_id
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| self.turn.request_id.clone());
        loop {
            if self.turn.cancel.is_cancelled() {
                return Ok(TurnOutcome::Cancelled {
                    reason: "Stopped".into(),
                });
            }
            submit_input(&line, submission, content, InputMode::Queue, limit.take()).await?;
            let head = tokio::select! {
                result = context.idle() => result,
                _ = self.turn.cancel.cancelled() => {
                    context.stop("Stopped".into()).await.map_err(|e| e.to_string())?;
                    context.idle().await
                }
            }
            .map_err(|e| e.to_string())?;
            context
                .wait_published(head)
                .await
                .map_err(|e| e.to_string())?;
            let outcome = self
                .state
                .lock()
                .unwrap()
                .outcome
                .take()
                .ok_or("Dim stopped without a turn outcome")?;
            if !matches!(outcome, TurnOutcome::Completed { .. }) || self.turn.cancel.is_cancelled()
            {
                return Ok(outcome);
            }
            let Some((id, next)) = self.take_steer(true)? else {
                return Ok(outcome);
            };
            submission = id;
            content = next;
        }
    }
}

struct Anchor(Arc<std::sync::OnceLock<Ctx>>);

impl DynPlugin for Anchor {
    fn name(&self) -> &str {
        "DeepChatAgent"
    }

    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            self.0.get_or_init(|| ctx.clone());
            Ok(Effect::Done)
        })
    }
}

impl Product {
    fn take_steer(&self, idle: bool) -> Result<Option<(String, Value)>, String> {
        let mut pending = self.turn.steered_inputs.lock().unwrap();
        let Some(steered) = pending.as_mut().map(std::mem::take) else {
            return Ok(None);
        };
        if steered.is_empty() {
            if idle {
                *pending = None;
            }
            return Ok(None);
        }
        drop(pending);
        let mut state = self.state.lock().unwrap();
        let mut updated = Vec::new();
        let mut meta = json!({"provider":self.provider_id, "model":self.model_id,
            "providerId":self.provider_id,"modelId":self.model_id,"requestId":self.turn.request_id});
        meta["dimTimeline"] = Value::Array(std::mem::take(&mut state.facts));
        self.sessions.update_message_content(
            &state.message_id,
            &json!(state.blocks).to_string(),
            "sent",
            Some(&meta),
        )?;
        if let Some(settled) = self.sessions.get_message(&state.message_id)? {
            updated.push(settled);
        }
        let mut text = Vec::new();
        let mut files = Vec::new();
        let mut inline_items = Vec::new();
        let mut skills = Vec::new();
        let mut search = false;
        let id = steered[0].message_id.clone();
        for entry in steered {
            let (message, attachments, items, use_search, active) =
                parse_send_message_content(&entry.content);
            text.push(message);
            files.extend(attachments);
            skills.extend(active);
            skills.extend(
                items
                    .iter()
                    .filter(|item| item["type"] == "skill")
                    .filter_map(|item| {
                        item.get("skillName")
                            .or_else(|| item.get("name"))
                            .and_then(Value::as_str)
                            .map(String::from)
                    }),
            );
            inline_items.extend(items);
            search |= use_search;
            if let Some(msg) = self.sessions.update_message_metadata(
                &entry.message_id,
                &json!({"inputReceipt":{"mode":"steer","readAt":now_ms()}}),
            )? {
                updated.push(msg);
            }
            if let Some(item) = entry.pending_input_id {
                self.sessions.mark_pending_input_consumed(
                    &self.sid,
                    &item,
                    Some(&entry.message_id),
                );
            }
        }
        if !skills.is_empty() {
            self.sessions.activate_skills(&self.sid, &skills)?;
        }
        let content = json!({"text":text.join("\n"),"files":files,"inlineItems":inline_items,
            "activeSkills":skills, "links":[], "search":search, "think":false});
        let row = json!({"content":content.to_string()});
        if let Some(input) =
            build_user_history_message(&row, self.caps.vision, self.ocr_extractor.as_ref())
        {
            state.steers.push(input);
        }
        meta["dimTimeline"] = json!([]);
        let assistant =
            self.sessions
                .append_message(&self.sid, "assistant", "[]", "pending", &meta)?;
        state.message_id = assistant["id"]
            .as_str()
            .ok_or("Missing steer assistant ID")?
            .to_string();
        state.blocks.clear();
        updated.push(assistant);
        let message_id = state.message_id.clone();
        drop(state);
        (self.events)(
            "sessions.messages.changed".into(),
            json!({
                "sessionId":self.sid,"messages":updated,"version":now_ms()
            }),
        );
        self.snapshot(&message_id, Vec::new());
        Ok(Some((id, content)))
    }
}

async fn submit_input(
    line: &runtime::Line,
    submission: String,
    content: Value,
    mode: InputMode,
    max_rounds: Option<u64>,
) -> Result<(), String> {
    let representation = types::ExtensionEvent::new(
        "deepchat",
        "input-representation",
        json!({"submissionId":submission, "content":content}),
    )
    .map_err(|e| e.to_string())?;
    line.timeline()
        .append(EventKind::Extension(representation).into())
        .map_err(|e| e.to_string())?;
    if let Some(limit) = max_rounds {
        let fact = types::ExtensionEvent::new(
            "deepchat",
            "provider-round-limit",
            json!({"submissionId":submission,"limit":limit}),
        )
        .map_err(|e| e.to_string())?;
        line.timeline()
            .append(EventKind::Extension(fact).into())
            .map_err(|e| e.to_string())?;
    }
    let text = content["text"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("[Attachment]");
    let mut data = InputMessageData::text(text, Some(mode));
    data.submission_id = Some(submission);
    line.context()
        .input(data)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}
