use dim_agent_capabilities::{
    agent_loop::external_agent::{QuestionAnswer, QuestionItem},
    host::session_broadcast::AttentionSource,
    host::{
        CancelledFn, HostError, HostFuture, ToolConcurrency, ToolExecutionContext,
        call_until_cancelled,
    },
    methods::{Interruption, MethodCall, MethodDecl, RpcError, SessionMethods, params},
    timeline_tree::TimelineTree,
    tool_registry::{
        ToolCallPublication, ToolContribution, ToolHandler, ToolRegistry, definition,
        live::ToolLive,
    },
};
use dim_agent_runtime::{AgentBuilder, CAPABILITY_RELOADING, Names, SessionConfig, SessionScope};
use dim_agent_types::{PendingRequestSummary, ToolCall, ToolDefinition, ToolResult, ToolSource};
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex},
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

const TOOL: &str = "ask_user";
const NAMESPACE: &str = "session.question";
const RESPOND: &str = "session.question.respond";
const PENDING: &str = "session.question.pending";

mod pending;

const MAX_QUESTIONS: usize = 4;
const OPTIONS: std::ops::RangeInclusive<usize> = 2..=6;
const MAX_HEADER_CHARS: usize = 40;
const MAX_DECLINE_REASON_BYTES: usize = 4 * 1024;

const DECLINED: &str = "User declined to answer. Proceed without these answers.";
const NON_INTERACTIVE: &str =
    "No one is available to answer questions in this session. Proceed without asking.";
const CANCELLED: &str = "The question was cancelled before the user answered.";

pub fn install(builder: &mut AgentBuilder) {
    builder.catalog_mut().register_shared_instance(
        dim_agent_runtime::names::name_of::<Questions>(),
        dim_agent_runtime::SESSION_GROUP,
    );
    builder.require_feature(
        dim_agent_runtime::Feature::new("Questions").session("Questions", |names| {
            Ok(Box::new(QuestionsPlugin::new(names)?))
        }),
    );
}

struct Question {
    id: String,
    question: String,
    labels: Vec<String>,
    multi_select: bool,
    allow_custom: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    questions: Vec<QuestionInput>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct QuestionInput {
    id: Option<String>,
    header: Option<String>,
    question: String,
    options: Vec<OptionInput>,
    #[serde(default)]
    multi_select: bool,
    #[serde(default = "allowed")]
    allow_custom: bool,
}
fn allowed() -> bool {
    true
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OptionInput {
    label: String,
    #[serde(rename = "description")]
    _description: Option<String>,
}

fn parse(input: serde_json::Map<String, Value>) -> Result<Vec<Question>, String> {
    let input: Input =
        serde_json::from_value(Value::Object(input)).map_err(|error| error.to_string())?;
    if !(1..=MAX_QUESTIONS).contains(&input.questions.len()) {
        return Err(format!(
            "questions must hold 1 to {MAX_QUESTIONS} questions"
        ));
    }
    let mut ids = HashSet::new();
    input
        .questions
        .into_iter()
        .enumerate()
        .map(|(index, question)| {
            let id = question.id.unwrap_or_else(|| (index + 1).to_string());
            if id.is_empty() || !ids.insert(id.clone()) {
                return Err(format!("question id {id:?} is empty or not unique"));
            }
            if question
                .header
                .is_some_and(|header| header.chars().count() > MAX_HEADER_CHARS)
            {
                return Err(format!(
                    "header of question {id} exceeds {MAX_HEADER_CHARS} characters"
                ));
            }
            if question.question.trim().is_empty() {
                return Err(format!("question {id} has no text"));
            }
            if !OPTIONS.contains(&question.options.len()) {
                return Err(format!(
                    "question {id} must offer {} to {} options",
                    OPTIONS.start(),
                    OPTIONS.end()
                ));
            }
            let mut labels = Vec::with_capacity(question.options.len());
            for option in question.options {
                if option.label.trim().is_empty() || labels.contains(&option.label) {
                    return Err(format!(
                        "option labels of question {id} must be non-empty and unique"
                    ));
                }
                labels.push(option.label);
            }
            Ok(Question {
                id,
                question: question.question,
                labels,
                multi_select: question.multi_select,
                allow_custom: question.allow_custom,
            })
        })
        .collect()
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Answer {
    question_id: String,
    selected: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    custom: Option<String>,
}

#[derive(Serialize)]
struct Answered {
    answers: Vec<Answer>,
    declined: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(skip)]
    is_error: bool,
}

fn check(questions: &[Question], mut answers: Vec<Answer>) -> Result<Vec<Answer>, String> {
    if let Some(unknown) = answers
        .iter()
        .find(|answer| !questions.iter().any(|q| q.id == answer.question_id))
    {
        return Err(format!("unknown question id {:?}", unknown.question_id));
    }
    questions
        .iter()
        .map(|question| {
            let id = &question.id;
            let mut matching = answers.iter().filter(|answer| answer.question_id == *id);
            if matching.next().is_none() || matching.next().is_some() {
                return Err(format!("question {id} needs exactly one answer"));
            }
            let index = answers
                .iter()
                .position(|answer| answer.question_id == *id)
                .expect("one answer");
            let answer = answers.swap_remove(index);
            let mut seen = HashSet::new();
            if let Some(label) = answer
                .selected
                .iter()
                .find(|label| !question.labels.contains(label) || !seen.insert(*label))
            {
                return Err(format!(
                    "{label:?} is not an option of question {id} or is selected twice"
                ));
            }
            match &answer.custom {
                Some(_) if !question.allow_custom => {
                    return Err(format!("question {id} does not accept a custom answer"));
                }
                Some(custom) if custom.trim().is_empty() => {
                    return Err(format!("the custom answer of question {id} is empty"));
                }
                _ => {}
            }
            let chosen = answer.selected.len() + usize::from(answer.custom.is_some());
            if chosen == 0 {
                return Err(format!("question {id} has no answer"));
            }
            if chosen > 1 && !question.multi_select {
                return Err(format!("question {id} takes a single answer"));
            }
            Ok(answer)
        })
        .collect()
}

fn result(questions: &[Question], answered: Answered) -> ToolResult {
    let is_error = answered.is_error.then_some(true);
    let Ok(Value::Object(structured)) = serde_json::to_value(&answered) else {
        unreachable!("Answered serializes to an object")
    };
    let content = if answered.declined {
        answered.reason.unwrap_or_else(|| DECLINED.to_owned())
    } else {
        let mut text = String::from("User answered:");
        for (index, (question, answer)) in questions.iter().zip(&answered.answers).enumerate() {
            let chosen: Vec<_> = answer
                .selected
                .iter()
                .cloned()
                .chain(
                    answer
                        .custom
                        .iter()
                        .map(|custom| format!("(custom) {custom}")),
                )
                .collect();
            text.push_str(&format!(
                "\n{}. {}\n   -> {}",
                index + 1,
                question.question,
                chosen.join(", ")
            ));
        }
        text
    };
    ToolResult {
        structured_content: Some(structured),
        is_error,
        ..ToolResult::text(content)
    }
}

struct Waiter {
    id: u64,
    started_at: u64,
    publication: Option<ToolCallPublication>,
    questions: Arc<[Question]>,
    sender: oneshot::Sender<Answered>,
}

#[derive(Default)]
struct Waiters {
    closed: bool,
    next_id: u64,
    table: HashMap<(String, String, String), Waiter>,
}

impl Waiters {
    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn remove_matching(&mut self, key: &(String, String, String), id: u64) -> Option<Waiter> {
        if self.table.get(key).is_some_and(|waiter| waiter.id == id) {
            self.table.remove(key)
        } else {
            None
        }
    }
}

struct QuestionWaiter {
    attention: AttentionSource,
    live: Option<Arc<ToolLive>>,
    publication_task: Option<tokio::task::JoinHandle<()>>,
    key: (String, String, String),
    id: u64,
    questions: Arc<[Question]>,
    answer: oneshot::Receiver<Answered>,
    waiters: Arc<Mutex<Waiters>>,
}

impl QuestionWaiter {
    async fn wait(mut self, cancel: CancellationToken) -> Result<ToolResult, HostError> {
        let answered = tokio::select! {
            biased;
            answered = &mut self.answer => answered,
            _ = cancel.cancelled() => {
                let removed = {
                    let mut waiters = self.waiters.lock().unwrap();
                    waiters.remove_matching(&self.key, self.id).map(|_| {
                        self.live.as_ref().map(|live| {
                            live.waiting_deferred(
                                &self.key.0,
                                &self.key.1,
                                &self.key.2,
                                false,
                            )
                        })
                    })
                };
                if let Some(update) = removed {
                    if let Some(update) = update {
                        update.emit();
                    }
                    self.attention.changed();
                    return Err(HostError::Cancelled(CANCELLED.into()));
                }
                (&mut self.answer).await
            }
        };
        let answered = answered.map_err(|_| HostError::Cancelled(CAPABILITY_RELOADING.into()))?;
        Ok(result(&self.questions, answered))
    }
}

impl Drop for QuestionWaiter {
    fn drop(&mut self) {
        if let Some(task) = &self.publication_task {
            task.abort();
        }
        let removed = {
            let mut waiters = self.waiters.lock().unwrap();
            waiters.remove_matching(&self.key, self.id).map(|_| {
                self.live
                    .as_ref()
                    .map(|live| live.waiting_deferred(&self.key.0, &self.key.1, &self.key.2, false))
            })
        };
        if let Some(update) = removed {
            if let Some(update) = update {
                update.emit();
            }
            self.attention.changed();
        }
    }
}

pub struct Questions {
    attention: AttentionSource,
    live: Option<Arc<ToolLive>>,
    config: Arc<SessionConfig>,
    waiters: Arc<Mutex<Waiters>>,
}

impl dim_agent_runtime::PublicService for Questions {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AskQuestionsRequest {
    pub branch_id: String,
    pub request_id: String,
    pub call_id: String,
    pub questions: Vec<QuestionItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AskQuestionsReply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answers: Option<Vec<QuestionAnswer>>,
    #[serde(default)]
    pub declined: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_error: Option<bool>,
    pub result_text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "code", rename_all = "snake_case", deny_unknown_fields)]
pub enum AskQuestionsError {
    InvalidInput { message: String },
    NonInteractive { message: String },
    Cancelled { message: String },
    Closed { message: String },
}

impl std::fmt::Display for AskQuestionsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInput { message }
            | Self::NonInteractive { message }
            | Self::Cancelled { message }
            | Self::Closed { message } => f.write_str(message),
        }
    }
}

impl std::error::Error for AskQuestionsError {}

#[rutis::service]
impl Questions {
    pub fn pending_summary(&self) -> PendingRequestSummary {
        let waiters = self.waiters.lock().unwrap();
        PendingRequestSummary::from_start_times(waiters.published().map(|(_, time)| time))
    }

    pub fn pending_by_branch(&self) -> BTreeMap<String, PendingRequestSummary> {
        let waiters = self.waiters.lock().unwrap();
        let mut branches = BTreeMap::<String, PendingRequestSummary>::new();
        for (branch, time) in waiters.published() {
            branches.entry(branch.to_owned()).or_default().include(time);
        }
        branches
    }

    pub async fn ask_interactive(
        &self,
        request: AskQuestionsRequest,
        cancelled: CancelledFn,
    ) -> Result<AskQuestionsReply, AskQuestionsError> {
        let cancel = CancellationToken::new();
        let _dropped = cancel.clone().drop_guard();
        call_until_cancelled(
            cancelled,
            cancel.clone(),
            self.ask_interactive_inner(request, &cancel),
        )
        .await
    }
}

pub struct InteractiveQuestionWaiter {
    attention: AttentionSource,
    live: Option<Arc<ToolLive>>,
    waiters: Arc<Mutex<Waiters>>,
    key: (String, String, String),
    id: u64,
    questions: Arc<[Question]>,
    answer: Option<oneshot::Receiver<Answered>>,
}

impl InteractiveQuestionWaiter {
    pub fn notify_published(&self) {
        let update = {
            let waiters = self.waiters.lock().unwrap();
            if waiters.closed
                || !waiters
                    .table
                    .get(&self.key)
                    .is_some_and(|waiter| waiter.id == self.id)
            {
                return;
            }
            self.live
                .as_ref()
                .map(|live| live.waiting_deferred(&self.key.0, &self.key.1, &self.key.2, true))
        };
        if let Some(update) = update {
            update.emit();
        }
        self.attention.changed();
    }

    pub async fn wait(
        mut self,
        cancel: &CancellationToken,
    ) -> Result<AskQuestionsReply, AskQuestionsError> {
        let mut answer = self.answer.take().expect("waiter awaited once");
        let answered = tokio::select! {
            biased;
            answered = &mut answer => answered,
            _ = cancel.cancelled() => {
                let removed = {
                    let mut waiters = self.waiters.lock().unwrap();
                    waiters.remove_matching(&self.key, self.id).map(|_| {
                        self.live.as_ref().map(|live| {
                            live.waiting_deferred(
                                &self.key.0,
                                &self.key.1,
                                &self.key.2,
                                false,
                            )
                        })
                    })
                };
                if let Some(update) = removed {
                    if let Some(update) = update {
                        update.emit();
                    }
                    self.attention.changed();
                    return Err(AskQuestionsError::Cancelled {
                        message: CANCELLED.into(),
                    });
                }
                answer.await
            }
        };
        let answered = answered.map_err(|_| AskQuestionsError::Closed {
            message: CAPABILITY_RELOADING.into(),
        })?;
        let declined = answered.declined;
        let mapped_answers = (!declined).then(|| {
            answered
                .answers
                .iter()
                .map(|item| QuestionAnswer {
                    question_id: item.question_id.clone(),
                    selected: item.selected.clone(),
                    custom: item.custom.clone(),
                })
                .collect()
        });
        let rendered = result(&self.questions, answered);
        let is_error = rendered.is_error;
        let result_text = match rendered.content {
            dim_agent_types::ToolContent::Text(text) => text,
            dim_agent_types::ToolContent::Blocks(blocks) => blocks
                .into_iter()
                .filter_map(|block| match block {
                    dim_agent_types::ToolContentBlock::Text { text } => Some(text),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n"),
        };
        Ok(AskQuestionsReply {
            answers: mapped_answers,
            declined,
            is_error,
            result_text,
        })
    }
}

impl Drop for InteractiveQuestionWaiter {
    fn drop(&mut self) {
        let removed = {
            let mut waiters = self.waiters.lock().unwrap();
            waiters.remove_matching(&self.key, self.id).map(|_| {
                self.live
                    .as_ref()
                    .map(|live| live.waiting_deferred(&self.key.0, &self.key.1, &self.key.2, false))
            })
        };
        if let Some(update) = removed {
            if let Some(update) = update {
                update.emit();
            }
            self.attention.changed();
        }
    }
}

pub fn register_interactive_question(
    questions: &Questions,
    request: AskQuestionsRequest,
) -> Result<InteractiveQuestionWaiter, AskQuestionsError> {
    questions.register_interactive(request)
}

impl Questions {
    fn register_interactive(
        &self,
        request: AskQuestionsRequest,
    ) -> Result<InteractiveQuestionWaiter, AskQuestionsError> {
        let Value::Object(input) = serde_json::to_value(json!({ "questions": request.questions }))
            .map_err(|error| AskQuestionsError::InvalidInput {
                message: error.to_string(),
            })?
        else {
            return Err(AskQuestionsError::InvalidInput {
                message: "questions input must be an object".into(),
            });
        };
        let questions: Arc<[Question]> = parse(input)
            .map_err(|reason| AskQuestionsError::InvalidInput {
                message: format!("Invalid ask_user input: {reason}"),
            })?
            .into();
        if !self.config.interactive {
            return Err(AskQuestionsError::NonInteractive {
                message: NON_INTERACTIVE.into(),
            });
        }
        let key = (request.branch_id, request.request_id, request.call_id);
        let (sender, answer) = oneshot::channel();
        let id = {
            let mut waiters = self.waiters.lock().unwrap();
            if waiters.closed {
                return Err(AskQuestionsError::Closed {
                    message: CAPABILITY_RELOADING.into(),
                });
            }
            if waiters.table.contains_key(&key) {
                return Err(AskQuestionsError::InvalidInput {
                    message: format!("Invalid ask_user input: duplicate call id {}", key.2),
                });
            }
            let id = waiters.next_id();
            waiters.table.insert(
                key.clone(),
                Waiter {
                    id,
                    started_at: dim_agent_runtime::core::unix_millis(),
                    publication: None,
                    questions: questions.clone(),
                    sender,
                },
            );
            id
        };
        Ok(InteractiveQuestionWaiter {
            attention: self.attention.clone(),
            live: self.live.clone(),
            waiters: self.waiters.clone(),
            key,
            id,
            questions,
            answer: Some(answer),
        })
    }

    async fn ask_interactive_inner(
        &self,
        request: AskQuestionsRequest,
        cancel: &CancellationToken,
    ) -> Result<AskQuestionsReply, AskQuestionsError> {
        if cancel.is_cancelled() {
            return Err(AskQuestionsError::Cancelled {
                message: CANCELLED.into(),
            });
        }
        let waiter = self.register_interactive(request)?;
        waiter.notify_published();
        waiter.wait(cancel).await
    }
}

impl Waiters {
    fn published(&self) -> impl Iterator<Item = (&str, u64)> {
        self.table
            .iter()
            .filter(|(_, waiter)| {
                waiter
                    .publication
                    .as_ref()
                    .is_none_or(ToolCallPublication::is_published)
            })
            .map(|((branch, _, _), waiter)| (branch.as_str(), waiter.started_at))
    }
}

impl Questions {
    fn register(
        &self,
        call: &ToolCall,
        context: &ToolExecutionContext,
        publication: Option<ToolCallPublication>,
    ) -> Result<QuestionWaiter, String> {
        let questions: Arc<[Question]> = parse(call.input.clone())
            .map_err(|reason| format!("Invalid ask_user input: {reason}"))?
            .into();
        if !self.config.interactive {
            return Err(NON_INTERACTIVE.to_owned());
        }
        let key = (
            context.branch_id.clone(),
            context.request_id.clone(),
            call.id.clone(),
        );
        let (sender, answer) = oneshot::channel();
        let live = self.live.clone();
        let immediately_published = publication
            .as_ref()
            .is_none_or(ToolCallPublication::is_published);
        let (id, initial_update) = {
            let mut waiters = self.waiters.lock().unwrap();
            if waiters.closed {
                return Err(CAPABILITY_RELOADING.to_owned());
            }
            if waiters.table.contains_key(&key) {
                return Err(format!(
                    "Invalid ask_user input: duplicate call id {}",
                    key.2
                ));
            }
            let id = waiters.next_id();
            waiters.table.insert(
                key.clone(),
                Waiter {
                    id,
                    started_at: dim_agent_runtime::core::unix_millis(),
                    publication: publication.clone(),
                    questions: questions.clone(),
                    sender,
                },
            );
            let update = immediately_published
                .then(|| {
                    live.as_ref()
                        .map(|live| live.waiting_deferred(&key.0, &key.1, &key.2, true))
                })
                .flatten();
            (id, update)
        };
        let publication_task = match publication {
            Some(batch) if !immediately_published => {
                let attention = self.attention.clone();
                let live = live.clone();
                let waiters = self.waiters.clone();
                let key = key.clone();
                Some(tokio::spawn(async move {
                    if batch.published().await {
                        let update = {
                            let waiters = waiters.lock().unwrap();
                            if waiters.closed
                                || !waiters
                                    .table
                                    .get(&key)
                                    .is_some_and(|waiter| waiter.id == id)
                            {
                                return;
                            }
                            live.as_ref()
                                .map(|live| live.waiting_deferred(&key.0, &key.1, &key.2, true))
                        };
                        if let Some(update) = update {
                            update.emit();
                        }
                        attention.changed();
                    }
                }))
            }
            _ => {
                if let Some(update) = initial_update {
                    update.emit();
                }
                self.attention.changed();
                None
            }
        };
        Ok(QuestionWaiter {
            attention: self.attention.clone(),
            live,
            publication_task,
            key,
            id,
            questions,
            answer,
            waiters: self.waiters.clone(),
        })
    }
    async fn ask(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
        publication: Option<ToolCallPublication>,
    ) -> Result<ToolResult, HostError> {
        if cancel.is_cancelled() {
            return Err(HostError::Cancelled(CANCELLED.into()));
        }
        match self.register(&call, &context, publication) {
            Ok(waiter) => waiter.wait(cancel).await,
            Err(reason) if reason == CAPABILITY_RELOADING => {
                Err(HostError::Cancelled(CAPABILITY_RELOADING.into()))
            }
            Err(reason) => Ok(ToolResult::error(reason)),
        }
    }

    fn respond(&self, value: Value) -> Result<Value, RpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Params {
            #[serde(rename = "sessionId")]
            _session_id: String,
            branch_id: String,
            request_id: String,
            call_id: String,
            answers: Option<Vec<Answer>>,
            #[serde(default)]
            declined: bool,
            reason: Option<String>,
            is_error: Option<bool>,
        }
        let p: Params = params(value)?;
        let answers = match (p.answers, p.declined) {
            (Some(_), true) => {
                return Err(RpcError::invalid("answers cannot be sent with declined"));
            }
            (None, false) => return Err(RpcError::invalid("answers or declined is required")),
            (answers, _) => answers,
        };
        if !p.declined {
            if p.reason.is_some() {
                return Err(RpcError::invalid(
                    "reason is only allowed when declined is true",
                ));
            }
            if p.is_error.is_some() {
                return Err(RpcError::invalid(
                    "isError is only allowed when declined is true",
                ));
            }
        }
        if let Some(reason) = &p.reason {
            if reason.trim().is_empty() {
                return Err(RpcError::invalid("reason must not be empty"));
            }
            if reason.len() > MAX_DECLINE_REASON_BYTES {
                return Err(RpcError::invalid(format!(
                    "reason exceeds {MAX_DECLINE_REASON_BYTES} bytes"
                )));
            }
        }
        let reason = p.reason;
        let is_error = p.is_error.unwrap_or(false);
        let (waiter, update) = {
            let mut waiters = self.waiters.lock().unwrap();
            let key = (p.branch_id, p.request_id, p.call_id);
            let waiter = waiters.table.get(&key).ok_or_else(|| {
                RpcError::app(
                    -32000,
                    "question_not_pending",
                    "No ask_user call is waiting for this answer",
                )
            })?;
            let answered = match answers {
                Some(answers) => Answered {
                    answers: check(&waiter.questions, answers).map_err(RpcError::invalid)?,
                    declined: false,
                    reason: None,
                    is_error: false,
                },
                None => Answered {
                    answers: Vec::new(),
                    declined: true,
                    reason,
                    is_error,
                },
            };
            let waiter = waiters.table.remove(&key).expect("checked entry");
            let update = self
                .live
                .as_ref()
                .map(|live| live.waiting_deferred(&key.0, &key.1, &key.2, false));
            ((waiter, answered), update)
        };
        if let Some(update) = update {
            update.emit();
        }
        self.attention.changed();
        let _ = waiter.0.sender.send(waiter.1);
        Ok(json!({}))
    }
}

struct AskUser(Arc<Questions>);
impl ToolHandler for AskUser {
    fn concurrency(&self, _: &ToolCall) -> ToolConcurrency {
        ToolConcurrency::Concurrent
    }
    fn execute(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        self.execute_in_batch(call, context, cancel, Some(ToolCallPublication::default()))
    }
    fn execute_in_batch(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
        publication: Option<ToolCallPublication>,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(self.0.ask(call, context, cancel, publication))
    }
}

fn ask_user_definition() -> ToolDefinition {
    let option = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["label"],
        "properties": {
            "label": {"type": "string", "description": "The answer as the user sees and picks it; unique in the question."},
            "description": {"type": "string", "description": "Optional short explanation of the option."}
        }
    });
    let question = json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["question", "options"],
        "properties": {
            "id": {"type": "string", "description": "Optional id, unique in this call. Default: the question's position, \"1\", \"2\", ..."},
            "header": {"type": "string", "maxLength": MAX_HEADER_CHARS, "description": "Optional short label shown above the question."},
            "question": {"type": "string", "description": "The question, as one complete sentence."},
            "options": {"type": "array", "minItems": OPTIONS.start(), "maxItems": OPTIONS.end(), "items": option},
            "multiSelect": {"type": "boolean", "description": "Whether the user may pick several options. Default: false."},
            "allowCustom": {"type": "boolean", "description": "Whether the user may type an answer of their own. Default: true."}
        }
    });
    let mut definition = definition(
        TOOL,
        "Ask the user one or more multiple-choice questions and wait for the answers. Use it when a decision or a fact only the user can provide blocks the work. The user may pick options, type their own answer where allowed, or decline; the result says which.",
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["questions"],
            "properties": {
                "questions": {"type": "array", "minItems": 1, "maxItems": MAX_QUESTIONS, "items": question}
            }
        }),
    );
    definition.source = ToolSource::Extension;
    definition.risk = Some("session".into());
    definition
}

pub struct QuestionsPlugin {
    identity: Key<dim_agent_runtime::SessionScope>,
    questions: Key<Questions>,
    config: Key<SessionScope>,
    tools: Key<ToolRegistry>,
    methods: Key<SessionMethods>,
    tree: Key<TimelineTree>,
    live: Option<Key<ToolLive>>,
}
impl QuestionsPlugin {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            questions: names.key()?,
            identity: names.key()?,
            config: names.key()?,
            tools: names.key()?,
            methods: names.key()?,
            tree: names.key()?,
            live: names
                .registered::<ToolLive>()
                .then(|| names.key::<ToolLive>())
                .transpose()?,
        })
    }
}
impl DynPlugin for QuestionsPlugin {
    fn name(&self) -> &str {
        "Questions"
    }
    fn injects(&self) -> Vec<TypeKey> {
        let mut deps = vec![
            self.identity.erase(),
            self.config.erase(),
            self.tools.erase(),
            self.methods.erase(),
            self.tree.erase(),
        ];
        if let Some(live) = &self.live {
            deps.push(live.erase());
        }
        deps
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let scope = ctx.require_at(&self.config)?;
            let config = Arc::new(
                scope
                    .describe()
                    .map_err(|error| {
                        rutis::Error::msg(format!("Session description unavailable: {error}"))
                    })?
                    .config,
            );
            let tools = ctx.require_at(&self.tools)?;
            let methods = ctx.require_at(&self.methods)?;
            let tree = ctx.require_at(&self.tree)?;
            let live = self
                .live
                .as_ref()
                .map(|key| ctx.require_at(key))
                .transpose()?;
            let questions = Arc::new(Questions {
                attention: AttentionSource::new(ctx, &ctx.require_at(&self.identity)?.session_id()),
                live,
                config,
                waiters: Arc::new(Mutex::default()),
            });
            let owner = questions.clone();
            ctx.effect(move || async move {
                let (drained, updates) = {
                    let mut waiters = owner.waiters.lock().unwrap();
                    waiters.closed = true;
                    let drained: Vec<_> = waiters.table.drain().collect();
                    let keys: Vec<_> = drained.iter().map(|(key, _)| key.clone()).collect();
                    let updates = owner
                        .live
                        .as_ref()
                        .map(|live| live.clear_waiting_deferred(&keys))
                        .unwrap_or_default();
                    (drained, updates)
                };
                for update in updates {
                    update.emit();
                }
                let changed = !drained.is_empty();
                drop(drained);
                if changed {
                    owner.attention.changed();
                }
                Ok(())
            })?;
            ctx.provide_at(self.questions.clone(), questions.clone())?;
            ToolRegistry::register_contribution(
                &tools,
                ctx,
                ToolContribution {
                    definition: ask_user_definition(),
                    handler: Arc::new(AskUser(questions.clone())),
                },
            )?;
            SessionMethods::register_handler(
                &methods,
                ctx,
                NAMESPACE,
                vec![
                    MethodDecl::new(RESPOND, true, Interruption::Report),
                    MethodDecl::new(PENDING, false, Interruption::Report),
                ],
                Arc::new(move |call, cancel, _| {
                    let MethodCall {
                        method,
                        params: value,
                        ..
                    } = call;
                    let questions = questions.clone();
                    let tree = tree.clone();
                    Box::pin(async move {
                        match method.as_str() {
                            RESPOND => questions.respond(value),
                            PENDING => pending::read(&tree, value, &cancel).await,
                            _ => Err(RpcError::unknown_method()),
                        }
                    })
                }),
            )?;
            Ok(Effect::Done)
        })
    }
}
