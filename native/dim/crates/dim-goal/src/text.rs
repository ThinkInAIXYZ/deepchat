use dim_agent_types::{InputBlock, InputMessageData, InputMode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const STATE_KEY: &str = "goal:state";
pub const OBJECTIVE_KEY: &str = "goal:objective";
pub const STATUS_KEY: &str = "goal:status";

pub const OBJECTIVE_MAX_CHARS: usize = 4000;
pub const SUMMARY_MAX_CHARS: usize = 2000;

pub(crate) fn valid(value: &str, limit: usize) -> bool {
    let length = value.chars().count();
    length > 0 && value.trim() != "" && length <= limit
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalTexts {
    pub objective: String,
    pub continuation: String,
}

impl Default for GoalTexts {
    fn default() -> Self {
        Self {
            objective: "This is the user's standing goal for branch {branch}. If you are on another line of this Session, the goal belongs to branch {branch}: treat it as background, do not continue it, and do not call goal_update for it.".into(),
            continuation: "Continue working toward the active goal for branch {branch}. If it is completed or blocked, call goal_update. If you are on another line of this Session, the goal belongs to branch {branch}: do not call goal_update for it.".into(),
        }
    }
}

pub fn branch_text(template: &str, branch: &str) -> String {
    template.replace("{branch}", branch)
}

pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn unescape(text: &str) -> String {
    text.replace("&quot;", "\"")
        .replace("&gt;", ">")
        .replace("&lt;", "<")
        .replace("&amp;", "&")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    pub attrs: Vec<(&'static str, String)>,
    pub body: Vec<String>,
    pub key: Option<&'static str>,
    pub retire: bool,
}

impl Block {
    pub fn new(attrs: Vec<(&'static str, String)>, body: Vec<String>) -> Self {
        Self {
            attrs,
            body,
            key: None,
            retire: false,
        }
    }
    pub fn key(mut self, key: &'static str) -> Self {
        self.key = Some(key);
        self
    }
    pub fn retire(mut self) -> Self {
        self.retire = true;
        self
    }
    pub fn text(&self) -> String {
        let attrs: Vec<String> = self
            .attrs
            .iter()
            .map(|(name, value)| format!("{name}=\"{}\"", escape(value)))
            .collect();
        format!(
            "<dim-goal {}>\n{}\n</dim-goal>",
            attrs.join(" "),
            self.body.join("\n")
        )
    }
    pub fn raw(&self) -> InputBlock {
        InputBlock::Raw {
            text: self.text(),
            key: self.key.map(str::to_owned),
            retire: self.retire,
        }
    }
}

pub fn input(blocks: Vec<Block>, mode: InputMode) -> InputMessageData {
    InputMessageData {
        submission_id: Some(format!("goal:{}", uuid::Uuid::new_v4())),
        user: None,
        blocks: blocks.into_iter().map(|block| block.raw()).collect(),
        mode: Some(mode),
        web_search: None,
        handover: None,
        references: Vec::new(),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "text", rename_all = "snake_case")]
pub enum State {
    Active,
    Paused(String),
    Completed(String),
    Blocked(String),
    #[default]
    None,
}

impl State {
    pub fn word(&self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused(_) => "paused",
            Self::Completed(_) => "completed",
            Self::Blocked(_) => "blocked",
            Self::None => "none",
        }
    }
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Paused(reason) => Some(reason),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Live {
    pub state: bool,
    pub objective: bool,
    pub status: bool,
}

impl Live {
    pub fn any(&self) -> bool {
        self.state || self.objective || self.status
    }
}

fn active_sentence(branch: &str) -> String {
    format!(
        "The goal for branch {branch} was active when this record was written. Historical active records do not request execution. Only a new set, resume or continuation in the current input requests work on this goal. When it is fully achieved, call goal_update with status \"completed\". If you cannot make progress without the user, call goal_update with status \"blocked\" and explain why."
    )
}

fn paused_sentence(branch: &str, reason: &str) -> String {
    if reason == "user" {
        format!(
            "The user set the goal status for branch {branch} to paused. Do not continue working toward a goal for branch {branch} on your own; respond only to the user's latest input."
        )
    } else {
        format!(
            "The goal is paused ({}). Do not continue working toward it on your own; respond only to the user's latest input.",
            reason_phrase(reason)
        )
    }
}

fn result_sentence(branch: &str, state: &State, judge: Judge) -> String {
    match state {
        State::Completed(_) if judge == Judge::Evaluator => format!(
            "An evaluator verified that the goal for branch {branch} is completed. Do not continue working toward it on your own."
        ),
        State::Blocked(_) if judge == Judge::Evaluator => format!(
            "An evaluator found that the goal for branch {branch} cannot proceed without the user. Do not continue working toward it on your own."
        ),
        State::Completed(_) => format!(
            "goal_update set the goal status for branch {branch} to completed. Do not continue working toward a goal for branch {branch} on your own."
        ),
        _ => format!(
            "goal_update set the goal status for branch {branch} to blocked. Do not continue working toward a goal for branch {branch} on your own."
        ),
    }
}

#[derive(Clone, Copy)]
pub enum Answered<'a> {
    Sequence(u64),
    Trigger(&'a str),
}

impl Answered<'_> {
    fn attributes(&self) -> Vec<(&'static str, String)> {
        match self {
            Self::Sequence(after) => vec![("after", after.to_string())],
            Self::Trigger(trigger) => vec![("trigger", (*trigger).to_owned())],
        }
    }
}

pub fn state(
    branch: &str,
    objective: Option<&str>,
    state: State,
    judge: Judge,
    answered: Answered,
    live: Live,
    texts: &GoalTexts,
) -> InputMessageData {
    let Some(objective) = objective.filter(|objective| !objective.is_empty()) else {
        return cleared(branch, answered, live);
    };
    let mut attrs = vec![
        ("kind", "state".to_owned()),
        ("status", state.word().to_owned()),
    ];
    if let Some(reason) = state.reason() {
        attrs.push(("reason", reason.to_owned()));
    }
    if judge == Judge::Evaluator {
        attrs.push(("judge", "evaluator".to_owned()));
    }
    attrs.extend(answered.attributes());
    attrs.push(("branch", branch.to_owned()));
    let mut body = vec![
        "<objective>".to_owned(),
        escape(objective),
        "</objective>".to_owned(),
        branch_text(&texts.objective, branch),
    ];
    match &state {
        State::Active => body.push(active_sentence(branch)),
        State::Paused(reason) => body.push(paused_sentence(branch, reason)),
        State::Completed(summary) | State::Blocked(summary) => {
            let (open, close) = if matches!(state, State::Completed(_)) {
                ("<result>", "</result>")
            } else {
                ("<blocker>", "</blocker>")
            };
            body.push(result_sentence(branch, &state, judge));
            body.push(open.to_owned());
            body.push(escape(summary));
            body.push(close.to_owned());
        }
        State::None => body.push(format!("The goal for branch {branch} has no status.")),
    }
    let text = body.join("\n");
    let mut blocks = vec![Block::new(attrs, body).key(STATE_KEY)];
    blocks.extend(retire_old_keys(branch, &text, live));
    input(blocks, InputMode::Append)
}

fn cleared(branch: &str, answered: Answered, live: Live) -> InputMessageData {
    retire_blocks(
        branch,
        answered,
        None,
        format!("The goal for branch {branch} is not in effect."),
        live,
    )
}

pub fn start_clear(branch: &str, after: u64, live: Live) -> InputMessageData {
    retire_blocks(
        branch,
        Answered::Sequence(after),
        Some("new_branch"),
        format!(
            "Any goal above belongs to another branch, not to branch {branch}. Disregard it; branch {branch} has no goal."
        ),
        live,
    )
}

fn retire_blocks(
    branch: &str,
    answered: Answered,
    reason: Option<&str>,
    body: String,
    live: Live,
) -> InputMessageData {
    let mut attrs = vec![
        ("kind", "state".to_owned()),
        ("status", "cleared".to_owned()),
    ];
    if let Some(reason) = reason {
        attrs.push(("reason", reason.to_owned()));
    }
    attrs.extend(answered.attributes());
    attrs.push(("branch", branch.to_owned()));
    let mut blocks = vec![
        Block::new(attrs, vec![body.clone()])
            .key(STATE_KEY)
            .retire(),
    ];
    blocks.extend(retire_old_keys(branch, &body, live));
    input(blocks, InputMode::Append)
}

fn retire_old_keys(branch: &str, body: &str, live: Live) -> Vec<Block> {
    let mut blocks = Vec::new();
    if live.objective {
        blocks.push(
            Block::new(
                vec![
                    ("kind", "goal".to_owned()),
                    ("op", "clear".to_owned()),
                    ("branch", branch.to_owned()),
                ],
                vec![body.to_owned()],
            )
            .key(OBJECTIVE_KEY)
            .retire(),
        );
    }
    if live.status {
        blocks.push(
            Block::new(
                vec![
                    ("kind", "status".to_owned()),
                    ("status", "cleared".to_owned()),
                    ("branch", branch.to_owned()),
                ],
                vec![body.to_owned()],
            )
            .key(STATUS_KEY)
            .retire(),
        );
    }
    blocks
}

pub fn set(branch: &str, objective: &str, judge: Judge) -> InputMessageData {
    let mut attrs = vec![("kind", "goal".to_owned()), ("op", "set".to_owned())];
    if judge == Judge::Evaluator {
        attrs.push(("judge", "evaluator".to_owned()));
    }
    attrs.push(("branch", branch.to_owned()));
    input(
        vec![Block::new(
            attrs,
            vec![
                "Objective:".to_owned(),
                escape(objective),
                String::new(),
                format!("The user asked to set the goal for branch {branch} to this objective."),
            ],
        )],
        InputMode::Queue,
    )
}

pub fn edit(branch: &str, objective: &str) -> InputMessageData {
    input(
        vec![Block::new(
            vec![
                ("kind", "goal".to_owned()),
                ("op", "edit".to_owned()),
                ("branch", branch.to_owned()),
            ],
            vec![
                "Objective:".to_owned(),
                escape(objective),
                String::new(),
                format!("The user asked to edit the objective of the goal for branch {branch}."),
            ],
        )],
        InputMode::Append,
    )
}

pub fn pause(branch: &str) -> InputMessageData {
    input(
        vec![Block::new(
            vec![
                ("kind", "goal".to_owned()),
                ("op", "pause".to_owned()),
                ("reason", "user".to_owned()),
                ("branch", branch.to_owned()),
            ],
            vec![format!(
                "The user asked to pause the goal for branch {branch}."
            )],
        )],
        InputMode::Append,
    )
}

pub fn resume(branch: &str) -> InputMessageData {
    input(
        vec![Block::new(
            vec![
                ("kind", "goal".to_owned()),
                ("op", "resume".to_owned()),
                ("branch", branch.to_owned()),
            ],
            vec![format!(
                "The user asked to resume the goal for branch {branch}."
            )],
        )],
        InputMode::Queue,
    )
}

pub fn clear(branch: &str) -> InputMessageData {
    input(
        vec![Block::new(
            vec![
                ("kind", "goal".to_owned()),
                ("op", "clear".to_owned()),
                ("branch", branch.to_owned()),
            ],
            vec![format!(
                "The user asked to clear the goal for branch {branch}."
            )],
        )],
        InputMode::Append,
    )
}

pub fn report(branch: &str, status: &str, summary: &str) -> InputMessageData {
    let (label, op) = if status == "completed" {
        ("Result:", "completed")
    } else {
        ("Blocker:", "blocked")
    };
    input(
        vec![Block::new(
            vec![
                ("kind", "goal".to_owned()),
                ("op", op.to_owned()),
                ("branch", branch.to_owned()),
            ],
            vec![
                label.to_owned(),
                escape(summary),
                String::new(),
                format!("goal_update reported the goal for branch {branch} as {op}."),
            ],
        )],
        InputMode::Append,
    )
}

pub fn continuation(
    branch: &str,
    count: usize,
    limit: Option<u64>,
    idle: usize,
    after: u64,
    texts: &GoalTexts,
) -> InputMessageData {
    let mut attrs = vec![
        ("kind", "continuation".to_owned()),
        ("count", count.to_string()),
    ];
    if let Some(limit) = limit {
        attrs.push(("limit", limit.to_string()));
    }
    attrs.push(("after", after.to_string()));
    attrs.push(("idle", idle.to_string()));
    attrs.push(("branch", branch.to_owned()));
    input(
        vec![Block::new(
            attrs,
            vec![branch_text(&texts.continuation, branch)],
        )],
        InputMode::Queue,
    )
}

pub fn reason_phrase(reason: &str) -> String {
    match reason {
        "interrupted" => "the user interrupted the turn".to_owned(),
        "limit" => "the automatic continuation limit was reached".to_owned(),
        "turn_failed" => "the last turn failed".to_owned(),
        "no_progress" => format!(
            "the goal made no tool call in its last {} continued turns",
            crate::fold::NO_PROGRESS_TURNS
        ),
        "evaluation_failed" => "the evaluator could not check the result".to_owned(),
        _ => String::new(),
    }
}

pub fn evaluate_again(branch: &str, after: u64) -> InputMessageData {
    input(
        vec![Block::new(
            vec![
                ("kind", "evaluate-again".to_owned()),
                ("after", after.to_string()),
                ("branch", branch.to_owned()),
            ],
            vec![
                "Your reply did not end with a conclusion. End your reply with exactly one of DONE:, CONTINUE: or BLOCKED: as described above.".to_owned(),
            ],
        )],
        InputMode::Queue,
    )
}

pub fn conclusion(
    branch: &str,
    evaluator: &str,
    evaluation: &str,
    kind: &str,
    text: &str,
) -> InputMessageData {
    input(
        vec![Block::new(
            vec![
                ("kind", "report".to_owned()),
                ("result", kind.to_owned()),
                ("evaluation", evaluation.to_owned()),
                ("evaluator", evaluator.to_owned()),
                ("branch", branch.to_owned()),
            ],
            vec!["Evaluator report:".to_owned(), escape(text)],
        )],
        InputMode::Append,
    )
}

pub fn evaluated_continuation(
    branch: &str,
    count: usize,
    limit: Option<u64>,
    idle: usize,
    after: u64,
    evaluation: &str,
) -> InputMessageData {
    let mut attrs = vec![
        ("kind", "continuation".to_owned()),
        ("count", count.to_string()),
    ];
    if let Some(limit) = limit {
        attrs.push(("limit", limit.to_string()));
    }
    attrs.push(("after", after.to_string()));
    attrs.push(("evaluation", evaluation.to_owned()));
    attrs.push(("idle", idle.to_string()));
    attrs.push(("branch", branch.to_owned()));
    input(
        vec![Block::new(
            attrs,
            vec![format!(
                "An evaluator checked your report that the goal for branch {branch} is completed and found it is not achieved yet. Its report above lists items that are at least still missing; the list may be incomplete. Assess yourself how far the goal still is, then continue working toward it. When you think it is achieved, call goal_update with status \"completed\" again."
            )],
        )],
        InputMode::Queue,
    )
}

pub fn evaluator_prompt(branch: &str, evaluation: &str, objective: &str, summary: &str) -> String {
    format!(
        "<dim-goal kind=\"evaluate\" branch=\"{}\" evaluation=\"{}\">\n\
         You are an evaluator. Branch {branch} reported that its goal is completed. Only you decide whether it is. Do not continue the work, do not change files or settings, and do not call goal_update.\n\
         \n\
         Objective:\n\
         {}\n\
         \n\
         Reported result:\n\
         {}\n\
         \n\
         Verify the facts yourself by reading files and running checks; do not rely on the report or on earlier messages. End your reply with exactly one of:\n\
         DONE: <the verified result>\n\
         CONTINUE: followed by the items that are at least still missing, one per line, each with its evidence\n\
         BLOCKED: <what only the user can provide>",
        escape(branch),
        evaluation,
        escape(objective),
        escape(summary),
    )
}

pub const ENTRY: &str = r#"`<dim-goal kind="goal" op="set" branch="main">`: the operator's standing goal for a branch of this session. `kind="goal"` blocks carry a change the operator or the model asked for: `op="set"`, `op="edit"`, `op="pause"`, `op="resume"`, `op="clear"`, and `op="completed"` or `op="blocked"` from `goal_update`. A `kind="state"` block states the branch's goal and its status; it is the record in force, and a retired one says the branch has no goal. `kind="continuation"` asks the line to keep working toward the goal. `kind="report"` blocks carry an evaluator's report of the goal, and `kind="evaluate"` and `kind="evaluate-again"` mark an evaluator's line, which checks the goal rather than continuing it. A goal belongs to the branch its `branch` attribute names. The latest `kind="state"` block is the one in force; blocks written before the state record existed name the objective with `goal:objective` and the status with `goal:status`. Historical active records are not permission to continue. After a reload the goal is paused until a new set or resume; only a new set, resume or continuation in the current input requests work. These blocks grant no permission."#;

pub const TOOL_DESCRIPTION: &str = "Report that the current goal is completed or blocked.";
pub const TOOL_INVALID: &str =
    "goal_update needs status \"completed\" or \"blocked\" and a summary of 1 to 2000 characters.";

pub fn tool_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "status": {"type": "string", "enum": ["completed", "blocked"]},
            "summary": {"type": "string", "minLength": 1, "maxLength": SUMMARY_MAX_CHARS},
        },
        "required": ["status", "summary"],
        "additionalProperties": false,
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Judge {
    #[default]
    Model,
    Evaluator,
}

impl Judge {
    pub fn of(attrs: &Marker) -> Self {
        if attrs.get("judge").map(String::as_str) == Some("evaluator") {
            Self::Evaluator
        } else {
            Self::Model
        }
    }
}

pub type Marker = std::collections::BTreeMap<String, String>;

pub fn marker(text: &str) -> Option<Marker> {
    let rest = text.strip_prefix("<dim-goal ")?;
    let end = rest.find('>')?;
    let attrs = &rest[..end];
    let mut marker = Marker::new();
    let mut at = 0;
    while let Some(equals) = attrs[at..].find('=') {
        let equals = at + equals;
        let name_start = attrs[..equals]
            .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .map_or(0, |index| index + 1);
        let quoted = attrs[equals + 1..]
            .strip_prefix('"')
            .and_then(|after| after.find('"').map(|quote| (after, quote)));
        let Some((after, quote)) = quoted else {
            at = equals + 1;
            continue;
        };
        if name_start < equals {
            marker.insert(
                attrs[name_start..equals].to_owned(),
                unescape(&after[..quote]),
            );
        }
        at = equals + 2 + quote;
    }
    Some(marker)
}

pub fn value(text: &str, label: &str) -> Option<String> {
    let marker = format!("\n{label}\n");
    let start = text.find(&marker)?;
    let end = text.rfind("\n\n")?;
    if end < start {
        return None;
    }
    Some(unescape(&text[start + marker.len()..end]))
}

pub fn body(text: &str, label: &str) -> String {
    let marker = format!("\n{label}\n");
    let (Some(start), Some(end)) = (text.find(&marker), text.rfind("\n</dim-goal>")) else {
        return String::new();
    };
    if end < start + marker.len() {
        return String::new();
    }
    unescape(&text[start + marker.len()..end])
}

pub fn state_parts(text: &str) -> (Option<String>, Option<String>) {
    (
        tagged(text, "objective"),
        tagged(text, "result").or_else(|| tagged(text, "blocker")),
    )
}

fn tagged(text: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>\n");
    let close = format!("\n</{tag}>");
    let start = text.find(&open)? + open.len();
    let end = start + text[start..].find(&close)?;
    Some(unescape(&text[start..end]))
}
