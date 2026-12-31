use super::{
    WorkspaceTools,
    background::{
        AdoptRefusal, AdoptRequest, BackgroundExec, StopReport, adopt_target as adopt_background,
        stop_remote_without_wait,
    },
    files::{disconnected_command_message, env_offline_result, env_unknown_result},
};
use crate::{
    environment::{
        MountTarget, RemoteEnvError, RemotePlatformClient, RemoteShellStatus, resolve_remote_path,
    },
    host::{HostError, ToolExecutionContext},
    host_platform::{
        HostInfo, HostPlatform, HostPlatformError, Os, ShellEdition, ShellKind, ShellStatus,
        SpawnConfine, SpawnReply, SpawnRequest, SpawnStdin, StderrSink, StdoutSink, TaskFailure,
        TaskRequest, WaitReply, WaitRequest, WaitStatus,
    },
    tool_registry::definition,
};
use dim_agent_types::*;
use rutis::host::CtxHost;
use serde_json::{Value, json};
use std::sync::Arc;
use std::{
    path::{Component, Path, PathBuf},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

use crate::host_platform::command::{CommandExit, Settled};
use crate::host_platform::output::OUTPUT_FILE_BYTE_LIMIT;
const DEFAULT_WAIT_TIME: Duration = Duration::from_millis(30_000);
const DEFAULT_EXEC_TIMEOUT_MS: u64 = 300_000;
const MIN_EXEC_TIMEOUT_MS: u64 = 1_000;
const MAX_EXEC_TIMEOUT_MS: u64 = 3_600_000;
const DESCRIPTION_CHARS: usize = 200;

pub fn definition_for(platform: &HostInfo) -> ToolDefinition {
    let env_line = format!(
        "Environment: {}/{}",
        platform.os.node_platform(),
        platform.arch
    );
    let mut definition = definition(
        "exec",
        &format!(
            "{env_line}\n\nExecute a command using the shell shown in the environment context. stdout and stderr are merged. Long-running commands automatically move to background.\n\n- Use read, write, and edit for known-path text file operations. Read an existing file before editing it, and derive edit replacements from the latest read result.\n- Do not use shell commands, Python, or sed for ordinary text editing when a dedicated file tool can perform the operation. Use exec for project scripts, data processing, and commands that require shell semantics.\n- Prefer scoped rg/grep/find searches when the target area is known. Avoid scanning /, home, node_modules, .git, dist, build, target, and cache directories.\n- Set timeoutMs when a command has an expected upper bound. Use a narrow timeout for searches and one-shot checks; use the default only when the command duration is uncertain.\n- exec refuses POSIX shell background markers such as `&`. Set runInBackground: true for tasks that don't need immediate results. For intentional long-running background processes such as dev servers, also set timeoutMs: -1.\n- Do not pipe commands into tail/head: exec already captures and previews long output, piping hides live output in the background, and an unguarded pipe masks the command's real exit code.\n- Use wait tool to wait a result. Do not run sleep to wait a result."
        ),
        json!({
            "type": "object",
            "properties": {
                "command": {"type": "string", "description": "Shell command to execute."},
                "title": {"type": "string", "minLength": 1, "description": "A 2-5 word noun phrase naming what the command does, such as \"CLI check\" or \"Diff review\", with a capitalized first word; for other languages use a short single-line label, capitalizing the first word where it applies. Shown in the background task list; separate from the command."},
                "cwd": {"type": "string", "description": "Working directory. Defaults to session cwd."},
                "runInBackground": {
                    "type": "boolean",
                    "description": "Run in background. Completion notification will be sent automatically."
                },
                "timeoutMs": {
                    "type": "number",
                    "description": "Optional timeout in milliseconds. Estimate how long this command should be allowed to run. If omitted, the command times out after 300000 ms. Negative values disable the total timeout only when runInBackground is true; foreground negative values use the default timeout."
                },
                "env": {
                    "type": "string",
                    "description": "Optional execution environment ID when multiple environments are available in this session. Defaults to the session default environment."
                },
            },
            "required": ["command", "title"]
        }),
    );
    definition.risk = Some("execute_process".into());
    definition
}

pub(super) fn stop_definition() -> ToolDefinition {
    let mut tool = definition(
        "exec_stop",
        "Stop a detached exec command on this branch by the Task ID exec returned. Waits for process cleanup and returns its terminal {task_id, status, result} as JSON. An already-ended command keeps its existing result. Only status cancelled confirms cancellation; a failed status must not be treated as stopped. Collaboration agentId/sessionId values are not exec task IDs.",
        json!({"type":"object","required":["taskId"],"additionalProperties":false,"properties":{"taskId":{"type":"string","minLength":1,"description":"Task ID copied exactly from the detached exec result."}}}),
    );
    tool.risk = Some("session".into());
    tool
}

pub(super) async fn stop(
    background: &Arc<BackgroundExec>,
    call: &ToolCall,
    cancel: &CancellationToken,
) -> Result<ToolResult, HostError> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Input {
        task_id: String,
    }
    let input: Input = match serde_json::from_value(Value::Object(call.input.clone())) {
        Ok(input) => input,
        Err(error) => {
            return Ok(failed(
                format!("exec_stop requires the taskId returned by exec: {error}"),
                "exec_invalid_request",
            ));
        }
    };
    if input.task_id.is_empty() {
        return Ok(failed(
            "exec_stop taskId must not be empty.",
            "exec_invalid_request",
        ));
    }
    crate::context::policy::check_cancel(cancel)?;
    let owner = background.clone();
    match owner.stop(input.task_id).await {
        Ok(ended) => Ok(ToolResult {
            is_error: (ended.status == ExecStatus::Failed).then_some(true),
            ..ToolResult::text(
                serde_json::to_string(&ended).expect("exec terminal contains JSON data"),
            )
        }),
        Err(super::background::TaskError::Read(error)) => Err(HostError::from_agent(error)),
        Err(super::background::TaskError::Unknown) => Ok(failed(
            "Command is not a task of this branch. Use the Task ID returned by exec on this branch; use agent for Collaboration members. No command was stopped.",
            "exec_task_unknown",
        )),
        Err(super::background::TaskError::EnvOffline { target }) => Ok(MountTarget::parse(&target)
            .map(|parsed| env_offline_result(&parsed))
            .unwrap_or_else(|_| {
                failed(format!("Environment `{target}` is offline."), "env_offline")
            })),
        Err(super::background::TaskError::Closed) => Err(HostError::Cancelled(
            dim_agent_runtime::CAPABILITY_RELOADING.into(),
        )),
        Err(super::background::TaskError::Running) => Ok(failed(
            "The stop was requested; the command is still running because the owner has not confirmed its release. It is not stopped yet. Call exec_stop again to read its result once it has ended; if the shell cleans it up first, you receive a failure notice.",
            "exec_task_running",
        )),
    }
}

fn local_confine(tools: &WorkspaceTools, branch_id: &str) -> SpawnConfine {
    if tools.platform.has_strict_boundary() {
        return SpawnConfine::Settings;
    }
    let full_access =
        dim_agent_runtime::line_owner::<crate::permission::Permission>(&tools.scope, branch_id)
            .ok()
            .is_some_and(|permission| {
                permission.state().policy.preset == PermissionPreset::FullAccess
            });
    if full_access {
        SpawnConfine::Unsandboxed
    } else {
        SpawnConfine::Settings
    }
}

fn failed(message: impl Into<String>, code: &str) -> ToolResult {
    ToolResult {
        structured_content: Some(object(json!({ "code": code }))),
        ..ToolResult::error(message)
    }
}

fn ran(mut result: ToolResult, command: &str, exit: Option<CommandExit>) -> ToolResult {
    result.effects = Some(vec![ToolEffect::CommandRun {
        command: command.to_owned(),
        exit_code: exit.as_ref().and_then(|status| status.code),
        signal: exit.and_then(|status| status.signal),
    }]);
    result
}

fn cancelled_result() -> ToolResult {
    ToolResult::error("Tool execution cancelled.")
}

fn object(value: Value) -> JsonObject {
    let Value::Object(map) = value else {
        unreachable!("literal object")
    };
    map
}

struct Input {
    command: String,
    title: Option<String>,
    cwd: Option<String>,
    run_in_background: bool,
    timeout_ms: u64,
    disable_timeout: bool,
}

fn parse(input: &JsonObject) -> Result<Input, (String, &'static str)> {
    let removed: Vec<&str> = ["action", "processId", "yieldTimeMs", "sandbox"]
        .into_iter()
        .filter(|field| input.contains_key(*field))
        .collect();
    if !removed.is_empty() {
        return Err((
            format!(
                "exec accepts command, title, cwd, runInBackground and timeoutMs; a negative timeoutMs disables the background timeout. Remove {}.",
                removed.join(", ")
            ),
            "exec_invalid_request",
        ));
    }
    let timeout = input.get("timeoutMs");
    if let Some(value) = timeout {
        let number = value.as_f64();
        let valid = number.is_some_and(|number| {
            (number.is_finite() && number < 0.0)
                || (number.fract() == 0.0
                    && number >= MIN_EXEC_TIMEOUT_MS as f64
                    && number <= MAX_EXEC_TIMEOUT_MS as f64)
        });
        if !valid {
            return Err((
                format!(
                    "exec timeoutMs must be negative to disable background timeout, or an integer between {MIN_EXEC_TIMEOUT_MS} and {MAX_EXEC_TIMEOUT_MS}."
                ),
                "exec_invalid_timeout",
            ));
        }
    }
    let command = match input.get("command") {
        Some(Value::Array(_)) => {
            return Err((
                "exec requires a non-empty command string. Array format is no longer accepted; pass a single command string.".into(),
                "invalid_input",
            ));
        }
        Some(Value::String(command)) if !command.is_empty() => command.clone(),
        _ => {
            return Err((
                "exec requires a non-empty command string.".into(),
                "invalid_input",
            ));
        }
    };
    let title = match input.get("title") {
        None => None,
        Some(Value::String(title))
            if !title.trim().is_empty()
                && !title.contains(['\r', '\n', '\u{0085}', '\u{2028}', '\u{2029}']) =>
        {
            Some(title.clone())
        }
        _ => {
            return Err((
                "exec title must be a nonblank single-line string.".into(),
                "exec_invalid_request",
            ));
        }
    };
    let negative = timeout
        .and_then(Value::as_f64)
        .is_some_and(|value| value < 0.0);
    Ok(Input {
        command,
        title,
        cwd: input.get("cwd").and_then(Value::as_str).map(String::from),
        run_in_background: input.get("runInBackground") == Some(&Value::Bool(true)),
        timeout_ms: match timeout.and_then(Value::as_f64) {
            Some(value) if value >= 0.0 => value as u64,
            _ => DEFAULT_EXEC_TIMEOUT_MS,
        },
        disable_timeout: negative,
    })
}

fn background_marker(script: &str, edition: ShellEdition) -> Option<BackgroundMarker> {
    let kind = edition.kind();
    if kind != ShellKind::Posix {
        return None;
    }
    readings(edition)
        .iter()
        .find_map(|reading| scan_marker(script, *reading))
}

fn scan_marker(script: &str, reading: ShellReading) -> Option<BackgroundMarker> {
    let mut scan = ShellScan::new(script, reading);
    scan.text(None);
    match scan.marker {
        Some(marker) => Some(marker),
        None if scan.unclosed => quote_only_marker(script, reading),
        None => None,
    }
}

#[derive(Clone, Copy)]
struct BackgroundMarker {
    index: usize,
    token: &'static str,
}

impl BackgroundMarker {
    fn position(&self, script: &str) -> (usize, usize) {
        let before: String = script.chars().take(self.index).collect();
        let line = before.matches('\n').count() + 1;
        let column = before.chars().rev().take_while(|ch| *ch != '\n').count() + 1;
        (line, column)
    }
}

fn marker_at(chars: &[char], at: usize) -> &'static str {
    match (chars.get(at), chars.get(at + 1)) {
        (Some('|'), _) => "|&",
        (_, Some('!')) => "&!",
        (_, Some('|')) => "&|",
        _ => "&",
    }
}

fn readings(edition: ShellEdition) -> &'static [ShellReading] {
    match edition {
        ShellEdition::Bash | ShellEdition::GitBash => &[BASH],
        ShellEdition::Zsh => &[ZSH],
        ShellEdition::Dash => &[DASH],
        ShellEdition::Ksh => &[KSH],
        ShellEdition::Sh => &[BASH, DASH],
        ShellEdition::Pwsh | ShellEdition::WindowsPowershell | ShellEdition::Cmd => &[],
    }
}

#[derive(Clone, Copy)]
struct ShellReading {
    arithmetic_command: bool,
    pipe_ampersand: bool,
    amp_redirect: bool,
    joined_delimiter: bool,
    joins_operators: bool,
    ansi_c_quote: bool,
}

const BASH: ShellReading = ShellReading {
    arithmetic_command: true,
    pipe_ampersand: true,
    amp_redirect: true,
    joined_delimiter: true,
    joins_operators: true,
    ansi_c_quote: true,
};
const ZSH: ShellReading = ShellReading {
    arithmetic_command: true,
    pipe_ampersand: true,
    amp_redirect: true,
    joined_delimiter: true,
    joins_operators: false,
    ansi_c_quote: true,
};
const DASH: ShellReading = ShellReading {
    arithmetic_command: false,
    pipe_ampersand: false,
    amp_redirect: false,
    joined_delimiter: false,
    joins_operators: true,
    ansi_c_quote: false,
};
const KSH: ShellReading = ShellReading {
    arithmetic_command: true,
    pipe_ampersand: false,
    amp_redirect: false,
    joined_delimiter: false,
    joins_operators: false,
    ansi_c_quote: true,
};

fn quote_only_marker(script: &str, reading: ShellReading) -> Option<BackgroundMarker> {
    let chars: Vec<char> = script.chars().collect();
    let (mut single, mut double) = (false, false);
    let mut found = None;
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '$' && chars.get(i + 1) == Some(&'\'') && reading.ansi_c_quote && !double {
            i += 2;
            while let Some(inner) = chars.get(i) {
                i += 1;
                match inner {
                    '\\' => i += 1,
                    '\'' => break,
                    _ => {}
                }
            }
            continue;
        }
        if ch == '\'' && !double {
            single.toggle();
        } else if ch == '"' && !single {
            double.toggle();
        } else if ch == '&' && !single && !double {
            let next = chars.get(i + 1).copied();
            let previous = i.checked_sub(1).map(|index| chars[index]);
            if next == Some('&') {
                i += 2;
                continue;
            }
            let redirect = reading.amp_redirect && next == Some('>');
            if previous != Some('&') && !redirect && previous != Some('>') {
                found = Some(BackgroundMarker {
                    index: i,
                    token: marker_at(&chars, i),
                });
            }
        }
        i += 1;
    }
    found
}

const HEAVY_SEARCH_COMMANDS: [&str; 7] = ["rg", "grep", "ag", "find", "fd", "tree", "du"];

const SHELL_SCAN_DEPTH: usize = 64;

struct Heredoc {
    delimiter: String,
    strip_tabs: bool,
    expand: bool,
}

struct ShellScan {
    chars: Vec<char>,
    index: usize,
    marker: Option<BackgroundMarker>,
    unclosed: bool,
    heredocs: Vec<Heredoc>,
    depth: usize,
    reading: ShellReading,
    join: bool,
}

impl ShellScan {
    fn new(script: &str, reading: ShellReading) -> Self {
        Self {
            chars: script.chars().collect(),
            index: 0,
            marker: None,
            unclosed: false,
            heredocs: Vec::new(),
            depth: 0,
            reading,
            join: false,
        }
    }

    fn at(&self, offset: usize) -> Option<usize> {
        let mut index = self.index;
        let mut left = offset;
        loop {
            let ch = *self.chars.get(index)?;
            if self.join
                && ch == '\\'
                && self.chars.get(index + 1) == Some(&'\n')
                && self.backslashes_before(index) % 2 == 1
            {
                index += 2;
                continue;
            }
            if left == 0 {
                return Some(index);
            }
            left -= 1;
            index += 1;
        }
    }

    fn backslashes_before(&self, index: usize) -> usize {
        self.chars[..=index]
            .iter()
            .rev()
            .take_while(|ch| **ch == '\\')
            .count()
    }

    fn peek(&self, offset: usize) -> Option<char> {
        self.at(offset).map(|index| self.chars[index])
    }

    fn skip(&mut self, count: usize) {
        self.index = self.at(count).unwrap_or(self.chars.len());
    }

    fn mark(&mut self, at: usize) {
        if self.marker.is_none() {
            self.marker = Some(BackgroundMarker {
                index: at,
                token: marker_at(&self.chars, at),
            });
        }
    }

    fn enter(&mut self) -> bool {
        if self.depth == SHELL_SCAN_DEPTH {
            self.unclosed = true;
            self.skip(self.chars.len());
            return false;
        }
        self.depth += 1;
        true
    }

    fn text(&mut self, close: Option<char>) {
        if !self.enter() {
            return;
        }
        let joins = self.join || self.reading.joins_operators;
        let joined = std::mem::replace(&mut self.join, joins);
        let mut done = false;
        let mut word_start = true;
        let mut parens = 0_usize;
        while !done {
            let Some(ch) = self.peek(0) else { break };
            match ch {
                '\n' => {
                    self.skip(1);
                    word_start = true;
                    self.read_heredocs();
                }
                ' ' | '\t' => {
                    self.skip(1);
                    word_start = true;
                }
                '#' if word_start => self.comment(),
                '\\' => {
                    self.skip(2);
                    word_start = false;
                }
                '\'' => {
                    self.single_quoted();
                    word_start = false;
                }
                '"' => {
                    self.skip(1);
                    self.double_quoted();
                    word_start = false;
                }
                '`' => {
                    self.skip(1);
                    if close == Some('`') {
                        done = true;
                    } else {
                        self.text(Some('`'));
                    }
                    word_start = false;
                }
                '$' if self.peek(1) == Some('\'') && self.reading.ansi_c_quote => {
                    self.ansi_c_quoted();
                    word_start = false;
                }
                '$' => {
                    self.dollar();
                    word_start = false;
                }
                '(' => {
                    if self.peek(1) == Some('(') && word_start && self.reading.arithmetic_command {
                        self.arithmetic(2);
                    } else {
                        self.skip(1);
                        parens += 1;
                    }
                    word_start = true;
                }
                ')' if parens > 0 => {
                    parens -= 1;
                    self.skip(1);
                    word_start = false;
                }
                ')' if close == Some(')') => {
                    self.skip(1);
                    done = true;
                }
                '}' if close == Some('}') => {
                    self.skip(1);
                    done = true;
                }
                ')' => {
                    self.skip(1);
                    word_start = false;
                }
                '<' if self.peek(1) == Some('<') && self.peek(2) != Some('<') => {
                    self.heredoc_opener();
                    word_start = false;
                }
                '<' if self.peek(1) == Some('<') => {
                    self.skip(3);
                    word_start = false;
                }
                '<' if self.peek(1) == Some('&') => {
                    self.skip(2);
                    word_start = false;
                }
                '<' if self.peek(1) == Some('(') => {
                    self.skip(2);
                    self.text(Some(')'));
                    word_start = false;
                }
                '>' if self.peek(1) == Some('&') => {
                    self.skip(2);
                    word_start = false;
                }
                '>' if self.peek(1) == Some('(') => {
                    self.skip(2);
                    self.text(Some(')'));
                    word_start = false;
                }
                '<' | '>' => {
                    self.skip(1);
                    word_start = false;
                }
                '|' => {
                    if self.peek(1) == Some('&') && !self.reading.pipe_ampersand {
                        self.mark(self.index);
                        self.skip(2);
                    } else {
                        let width = if matches!(self.peek(1), Some('&') | Some('|')) {
                            2
                        } else {
                            1
                        };
                        self.skip(width);
                    }
                    word_start = true;
                }
                ';' => {
                    let width = if self.peek(1) == Some(';') && self.peek(2) == Some('&') {
                        3
                    } else if matches!(self.peek(1), Some(';') | Some('&')) {
                        2
                    } else {
                        1
                    };
                    self.skip(width);
                    word_start = true;
                }
                '&' => {
                    let redirect = self.reading.amp_redirect && self.peek(1) == Some('>');
                    let width = if self.peek(1) == Some('&') {
                        2
                    } else if redirect {
                        if self.peek(2) == Some('>') { 3 } else { 2 }
                    } else {
                        self.mark(self.index);
                        1
                    };
                    self.skip(width);
                    word_start = true;
                }
                _ => {
                    self.skip(1);
                    word_start = false;
                }
            }
        }
        if !done && close.is_some() {
            self.unclosed = true;
        }
        self.join = joined;
        self.depth -= 1;
    }

    fn comment(&mut self) {
        while let Some(ch) = self.chars.get(self.index) {
            if *ch == '\n' {
                return;
            }
            self.index += 1;
        }
    }

    fn ansi_c_quoted(&mut self) {
        self.skip(2);
        loop {
            let Some(ch) = self.peek(0) else {
                self.unclosed = true;
                return;
            };
            self.skip(1);
            match ch {
                '\\' => self.skip(1),
                '\'' => return,
                _ => {}
            }
        }
    }

    fn single_quoted(&mut self) {
        self.index += 1;
        loop {
            let Some(ch) = self.chars.get(self.index) else {
                self.unclosed = true;
                return;
            };
            self.index += 1;
            if *ch == '\'' {
                return;
            }
        }
    }

    fn double_quoted(&mut self) {
        let joined = std::mem::replace(&mut self.join, true);
        self.double_quoted_inner();
        self.join = joined;
    }

    fn double_quoted_inner(&mut self) {
        loop {
            let Some(ch) = self.peek(0) else {
                self.unclosed = true;
                return;
            };
            match ch {
                '\\' => self.skip(2),
                '"' => {
                    self.skip(1);
                    return;
                }
                '`' => {
                    self.skip(1);
                    self.text(Some('`'));
                }
                '$' => self.dollar(),
                _ => self.skip(1),
            }
        }
    }
    fn arithmetic(&mut self, opener: usize) {
        let start = self.index;
        let joined = std::mem::replace(&mut self.join, true);
        let end = self.arithmetic_end(opener);
        self.join = joined;
        if let Some(end) = end {
            self.index = end;
            return;
        }
        self.index = start;
        self.nested(opener);
    }

    fn arithmetic_end(&mut self, opener: usize) -> Option<usize> {
        if !self.enter() {
            return Some(self.index);
        }
        self.skip(opener);
        let mut parens = 0_usize;
        let end = loop {
            let Some(ch) = self.peek(0) else {
                self.unclosed = true;
                break Some(self.index);
            };
            match ch {
                '(' => {
                    parens += 1;
                    self.skip(1);
                }
                ')' if parens == 0 && self.peek(1) == Some(')') => {
                    self.skip(2);
                    break Some(self.index);
                }
                ')' if parens == 0 => {
                    self.index -= opener;
                    break None;
                }
                ')' => {
                    parens -= 1;
                    self.skip(1);
                }
                '$' => self.dollar(),
                '`' => {
                    self.skip(1);
                    self.text(Some('`'));
                }
                _ => self.skip(1),
            }
        };
        self.depth -= 1;
        end
    }

    fn nested(&mut self, opener: usize) {
        self.skip(opener - 1);
        self.text(Some(')'));
    }

    fn parameter(&mut self) {
        let joined = std::mem::replace(&mut self.join, true);
        self.parameter_inner();
        self.join = joined;
    }

    fn parameter_inner(&mut self) {
        if matches!(
            self.peek(2),
            Some(' ') | Some('\t') | Some('\n') | Some('|')
        ) {
            self.skip(2);
            self.text(Some('}'));
            return;
        }
        if !self.enter() {
            return;
        }
        self.skip(2);
        let mut braces = 0_usize;
        loop {
            let Some(ch) = self.peek(0) else {
                self.unclosed = true;
                break;
            };
            match ch {
                '\\' => self.skip(2),
                '{' => {
                    braces += 1;
                    self.skip(1);
                }
                '}' if braces == 0 => {
                    self.skip(1);
                    break;
                }
                '}' => {
                    braces -= 1;
                    self.skip(1);
                }
                '"' => {
                    self.skip(1);
                    self.double_quoted();
                }
                '\'' => self.single_quoted(),
                '$' if self.peek(1) == Some('\'') && self.reading.ansi_c_quote => {
                    self.ansi_c_quoted();
                }
                '$' => self.dollar(),
                '`' => {
                    self.skip(1);
                    self.text(Some('`'));
                }
                _ => self.skip(1),
            }
        }
        self.depth -= 1;
    }

    fn dollar(&mut self) {
        match (self.peek(1), self.peek(2)) {
            (Some('('), Some('(')) => self.arithmetic(3),
            (Some('('), _) => {
                self.skip(2);
                self.text(Some(')'));
            }
            (Some('{'), _) => self.parameter(),
            _ => self.skip(1),
        }
    }

    fn heredoc_opener(&mut self) {
        let joined = std::mem::replace(&mut self.join, true);
        self.heredoc_opener_inner();
        self.join = joined;
    }

    fn heredoc_opener_inner(&mut self) {
        self.skip(2);
        let strip_tabs = self.peek(0) == Some('-');
        if strip_tabs {
            self.skip(1);
        }
        while matches!(self.peek(0), Some(' ') | Some('\t')) {
            self.skip(1);
        }
        let mut delimiter = String::new();
        let mut expand = true;
        while let Some(ch) = self.peek(0) {
            match ch {
                '\'' | '"' => {
                    expand = false;
                    self.skip(1);
                    while let Some(inner) = self.peek(0) {
                        self.skip(1);
                        if inner == ch {
                            break;
                        }
                        delimiter.push(inner);
                    }
                }
                '\\' => {
                    expand = false;
                    self.skip(1);
                    if let Some(inner) = self.peek(0) {
                        delimiter.push(inner);
                        self.skip(1);
                    }
                }
                ch if ch.is_whitespace()
                    || matches!(ch, ';' | '|' | '&' | '<' | '>' | '(' | ')') =>
                {
                    break;
                }
                ch => {
                    delimiter.push(ch);
                    self.skip(1);
                }
            }
        }
        self.heredocs.push(Heredoc {
            delimiter,
            strip_tabs,
            expand,
        });
    }

    fn read_heredocs(&mut self) {
        while !self.heredocs.is_empty() {
            let heredoc = self.heredocs.remove(0);
            let mut body = String::new();
            let mut origin = Vec::new();
            loop {
                let start = self.index;
                let Some((first, terminated)) = self.physical_line() else {
                    self.unclosed = true;
                    break;
                };
                let strip = if heredoc.strip_tabs {
                    first.len() - first.trim_start_matches('\t').len()
                } else {
                    0
                };
                let mut logical = first[strip..].to_owned();
                let mut origin_of_line: Vec<usize> = (0..first.len())
                    .map(|offset| start + offset)
                    .skip(strip)
                    .collect();
                let mut joined = false;
                let mut last_terminated = terminated;
                while heredoc.expand && last_terminated && ends_in_continuation(&logical) {
                    logical.pop();
                    origin_of_line.pop();
                    let next_start = self.index;
                    let Some((next, terminated)) = self.physical_line() else {
                        last_terminated = false;
                        break;
                    };
                    logical.push_str(&next);
                    origin_of_line.extend((0..next.len()).map(|offset| next_start + offset));
                    joined = true;
                    last_terminated = terminated;
                }
                if logical == heredoc.delimiter && (!joined || self.reading.joined_delimiter) {
                    break;
                }
                body.push_str(&logical);
                body.push('\n');
                origin.extend(origin_of_line);
                origin.push(start);
                if !last_terminated {
                    self.unclosed = true;
                    break;
                }
            }
            if heredoc.expand {
                let mut inner = ShellScan::new(&body, self.reading);
                inner.expansions();
                if let Some(marker) = inner.marker {
                    let at = origin.get(marker.index).copied().unwrap_or(marker.index);
                    self.mark(at);
                }
                self.unclosed |= inner.unclosed;
            }
        }
    }

    fn physical_line(&mut self) -> Option<(String, bool)> {
        if self.index >= self.chars.len() {
            return None;
        }
        let start = self.index;
        let mut end = start;
        while end < self.chars.len() && self.chars[end] != '\n' {
            end += 1;
        }
        let line: String = self.chars[start..end].iter().collect();
        let terminated = end < self.chars.len();
        self.index = if terminated { end + 1 } else { end };
        Some((line, terminated))
    }

    fn expansions(&mut self) {
        self.join = true;
        while let Some(ch) = self.peek(0) {
            match ch {
                '\\' => self.skip(2),
                '$' => self.dollar(),
                '`' => {
                    self.skip(1);
                    self.text(Some('`'));
                }
                _ => self.skip(1),
            }
        }
    }
}

fn ends_in_continuation(line: &str) -> bool {
    line.bytes().rev().take_while(|byte| *byte == b'\\').count() % 2 == 1
}

const HIGH_COST_BASENAMES: [&str; 5] = ["node_modules", ".git", "dist", "build", "target"];

fn check_heavy_search(command: &str, cwd: &str, home: &str) -> Option<ToolResult> {
    let words = tokenize_shell_command(command);
    let first = words.first()?;
    let family = first
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(first)
        .to_lowercase();
    if !HEAVY_SEARCH_COMMANDS.contains(&family.as_str()) {
        return None;
    }
    if has_unquoted_command_substitution(command) {
        return Some(failed(
            format!(
                "Refusing {family} command with command substitution. Use a literal scoped path or grep/glob tool."
            ),
            "exec_dynamic_search_refused",
        ));
    }
    scan_targets(&family, &words[1..])
        .into_iter()
        .find(|target| high_cost_target(target, cwd, home))
        .map(|target| {
            failed(
                format!(
                    "Refusing high-cost {family} scan over \"{target}\". Use a scoped project path or grep/glob tool."
                ),
                "exec_high_cost_target_refused",
            )
        })
}

fn scan_targets(family: &str, args: &[String]) -> Vec<String> {
    if family == "find" {
        return find_starting_points(args);
    }
    let Some(mut reading) = reading(family) else {
        return vec![];
    };
    if family == "rg" && args.iter().any(|arg| arg == "--files") {
        reading.shape = Shape::Paths;
    }
    reading.targets(args)
}

#[derive(Clone, Copy)]
enum Shape {
    Pattern,
    Paths,
}

#[derive(Clone, Copy, PartialEq)]
enum Named {
    Pattern,
    Path,
    Other,
}

struct Reading {
    shape: Shape,
    valued: &'static [(&'static str, Named)],
}

enum Taken<'a> {
    Flag,
    Attached(&'a str, Named),
    Next(Named),
    Operand,
}

impl Reading {
    fn targets(&self, args: &[String]) -> Vec<String> {
        let mut operands: Vec<&str> = vec![];
        let mut named: Vec<&str> = vec![];
        let mut pattern_named = false;
        let mut index = 0;
        while index < args.len() {
            let word = args[index].as_str();
            index += 1;
            let (value, role) = match self.take(word) {
                Taken::Operand => {
                    operands.push(word);
                    continue;
                }
                Taken::Flag => continue,
                Taken::Attached(value, role) => (value, role),
                Taken::Next(role) => match args.get(index) {
                    Some(value) => {
                        index += 1;
                        (value.as_str(), role)
                    }
                    None => continue,
                },
            };
            match role {
                Named::Pattern => pattern_named = true,
                Named::Path => named.push(value),
                Named::Other => {}
            }
        }
        let scanned = match (self.shape, pattern_named) {
            (Shape::Pattern, false) => operands.get(1..).unwrap_or_default(),
            (Shape::Pattern, true) | (Shape::Paths, _) => &operands[..],
        };
        scanned
            .iter()
            .chain(named.iter())
            .map(|word| (*word).to_owned())
            .collect()
    }

    fn take<'a>(&self, word: &'a str) -> Taken<'a> {
        if let Some(long) = word.strip_prefix("--") {
            let (name, attached) = match long.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (long, None),
            };
            return match self.valued.iter().find(|(spelling, _)| *spelling == name) {
                Some((_, role)) => match attached {
                    Some(value) => Taken::Attached(value, *role),
                    None => Taken::Next(*role),
                },
                None => Taken::Flag,
            };
        }
        let Some(cluster) = word.strip_prefix('-') else {
            return Taken::Operand;
        };
        for (offset, letter) in cluster.char_indices() {
            let end = offset + letter.len_utf8();
            let short = &cluster[offset..end];
            if let Some((_, role)) = self.valued.iter().find(|(spelling, _)| *spelling == short) {
                return match cluster[end..].is_empty() {
                    true => Taken::Next(*role),
                    false => Taken::Attached(&cluster[end..], *role),
                };
            }
        }
        Taken::Flag
    }
}

fn reading(family: &str) -> Option<Reading> {
    let reading = match family {
        "grep" => Reading {
            shape: Shape::Pattern,
            valued: &[
                ("e", Named::Pattern),
                ("regexp", Named::Pattern),
                ("f", Named::Pattern),
                ("file", Named::Pattern),
                ("A", Named::Other),
                ("after-context", Named::Other),
                ("B", Named::Other),
                ("before-context", Named::Other),
                ("C", Named::Other),
                ("context", Named::Other),
                ("D", Named::Other),
                ("devices", Named::Other),
                ("d", Named::Other),
                ("directories", Named::Other),
                ("m", Named::Other),
                ("max-count", Named::Other),
                ("exclude", Named::Other),
                ("exclude-dir", Named::Other),
                ("exclude-from", Named::Other),
                ("include", Named::Other),
                ("include-dir", Named::Other),
                ("binary-files", Named::Other),
                ("label", Named::Other),
                ("group-separator", Named::Other),
            ],
        },
        "ag" => Reading {
            shape: Shape::Pattern,
            valued: &[
                ("E", Named::Other),
                ("extension", Named::Other),
                ("G", Named::Other),
                ("file-search-regex", Named::Other),
                ("g", Named::Other),
                ("filename-pattern", Named::Other),
                ("m", Named::Other),
                ("max-count", Named::Other),
                ("W", Named::Other),
                ("width", Named::Other),
                ("P", Named::Other),
                ("pager", Named::Other),
                ("I", Named::Other),
                ("ignore", Named::Other),
                ("ignore-dir", Named::Other),
                ("X", Named::Other),
                ("invert-file-search-regex", Named::Other),
                ("workers", Named::Other),
                ("depth", Named::Other),
                ("agrc", Named::Other),
            ],
        },
        "rg" => Reading {
            shape: Shape::Pattern,
            valued: &[
                ("e", Named::Pattern),
                ("regexp", Named::Pattern),
                ("f", Named::Pattern),
                ("file", Named::Pattern),
                ("g", Named::Other),
                ("glob", Named::Other),
                ("iglob", Named::Other),
                ("ignore-file", Named::Other),
                ("pre", Named::Other),
                ("pre-glob", Named::Other),
                ("E", Named::Other),
                ("encoding", Named::Other),
                ("engine", Named::Other),
                ("m", Named::Other),
                ("max-count", Named::Other),
                ("j", Named::Other),
                ("threads", Named::Other),
                ("d", Named::Other),
                ("max-depth", Named::Other),
                ("t", Named::Other),
                ("type", Named::Other),
                ("T", Named::Other),
                ("type-not", Named::Other),
                ("type-add", Named::Other),
                ("type-clear", Named::Other),
                ("A", Named::Other),
                ("after-context", Named::Other),
                ("B", Named::Other),
                ("before-context", Named::Other),
                ("C", Named::Other),
                ("context", Named::Other),
                ("context-separator", Named::Other),
                ("field-context-separator", Named::Other),
                ("field-match-separator", Named::Other),
                ("colors", Named::Other),
                ("hostname-bin", Named::Other),
                ("hyperlink-format", Named::Other),
                ("M", Named::Other),
                ("max-columns", Named::Other),
                ("path-separator", Named::Other),
                ("r", Named::Other),
                ("replace", Named::Other),
                ("sort", Named::Other),
                ("sortr", Named::Other),
            ],
        },
        "fd" => Reading {
            shape: Shape::Pattern,
            valued: &[
                ("and", Named::Other),
                ("d", Named::Other),
                ("max-depth", Named::Other),
                ("min-depth", Named::Other),
                ("exact-depth", Named::Other),
                ("t", Named::Other),
                ("type", Named::Other),
                ("e", Named::Other),
                ("extension", Named::Other),
                ("E", Named::Other),
                ("exclude", Named::Other),
                ("ignore-contain", Named::Other),
                ("ignore-file", Named::Other),
                ("c", Named::Other),
                ("color", Named::Other),
                ("j", Named::Other),
                ("threads", Named::Other),
                ("S", Named::Other),
                ("size", Named::Other),
                ("changed-within", Named::Other),
                ("changed-before", Named::Other),
                ("o", Named::Other),
                ("owner", Named::Other),
                ("C", Named::Other),
                ("base-directory", Named::Other),
                ("path-separator", Named::Other),
                ("format", Named::Other),
                ("x", Named::Other),
                ("exec", Named::Other),
                ("X", Named::Other),
                ("exec-batch", Named::Other),
                ("batch-size", Named::Other),
                ("max-results", Named::Other),
                ("search-path", Named::Path),
            ],
        },
        "tree" => Reading {
            shape: Shape::Paths,
            valued: &[
                ("H", Named::Other),
                ("L", Named::Other),
                ("P", Named::Other),
                ("I", Named::Other),
                ("o", Named::Other),
                ("T", Named::Other),
                ("gitfile", Named::Other),
                ("hintro", Named::Other),
                ("houtro", Named::Other),
                ("sort", Named::Other),
                ("filelimit", Named::Other),
                ("charset", Named::Other),
                ("timefmt", Named::Other),
                ("scheme", Named::Other),
                ("authority", Named::Other),
                ("compress", Named::Other),
                ("infofile", Named::Other),
            ],
        },
        "du" => Reading {
            shape: Shape::Paths,
            valued: &[
                ("B", Named::Other),
                ("block-size", Named::Other),
                ("d", Named::Other),
                ("max-depth", Named::Other),
                ("t", Named::Other),
                ("threshold", Named::Other),
                ("I", Named::Other),
                ("exclude", Named::Other),
                ("exclude-from", Named::Other),
                ("X", Named::Other),
                ("files0-from", Named::Other),
                ("time", Named::Other),
                ("time-style", Named::Other),
            ],
        },
        _ => return None,
    };
    Some(reading)
}

fn find_starting_points(args: &[String]) -> Vec<String> {
    let points: Vec<String> = args
        .iter()
        .skip_while(|token| {
            matches!(
                token.as_str(),
                "-H" | "-L" | "-P" | "-D" | "-E" | "-X" | "-d" | "-s" | "-x" | "-f"
            ) || (token.starts_with("-O") && token.len() > 2)
        })
        .take_while(|token| !token.starts_with(['-', '(', ')', '!']))
        .cloned()
        .collect();
    if points.is_empty() {
        vec![".".into()]
    } else {
        points
    }
}

fn tokenize_shell_command(command: &str) -> Vec<String> {
    let mut tokens = vec![];
    let mut current = String::new();
    let (mut single, mut double) = (false, false);
    let mut target = false;
    for ch in command.chars() {
        if ch == '\'' && !double {
            single.toggle();
            continue;
        }
        if ch == '"' && !single {
            double.toggle();
            continue;
        }
        if single || double {
            current.push(ch);
            continue;
        }
        match ch {
            '<' | '>' => {
                if !current.chars().all(|c| c.is_ascii_digit()) {
                    end_word(&mut tokens, &mut current, &mut target);
                }
                current.clear();
                target = true;
            }
            ch if ch.is_whitespace() => {
                if !current.is_empty() {
                    end_word(&mut tokens, &mut current, &mut target);
                }
            }
            ';' | '|' | '&' => break,
            _ => current.push(ch),
        }
    }
    end_word(&mut tokens, &mut current, &mut target);
    tokens
}

fn end_word(tokens: &mut Vec<String>, word: &mut String, target: &mut bool) {
    let redirected = std::mem::take(target);
    if !redirected && !word.is_empty() {
        tokens.push(std::mem::take(word));
    }
    word.clear();
}

fn has_unquoted_command_substitution(command: &str) -> bool {
    let chars: Vec<char> = command.chars().collect();
    let (mut single, mut double) = (false, false);
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\' && !single {
            i += 2;
            continue;
        }
        if ch == '\'' && !double {
            single.toggle();
        } else if ch == '"' && !single {
            double.toggle();
        } else if !single && (ch == '`' || (ch == '$' && chars.get(i + 1) == Some(&'('))) {
            return true;
        }
        i += 1;
    }
    false
}

fn strip_trailing_slash(value: &str) -> &str {
    if value == "/" {
        value
    } else {
        value.trim_end_matches('/')
    }
}

fn collapse_slashes(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    for ch in value.chars() {
        if !(ch == '/' && output.ends_with('/')) {
            output.push(ch);
        }
    }
    output
}

fn high_cost_target(raw: &str, cwd: &str, home: &str) -> bool {
    let target = strip_trailing_slash(raw);
    if target == "/" || target == "~" {
        return true;
    }
    if target == "." || target == "./" {
        return false;
    }
    let normalized = target.replace('\\', "/");
    if normalized
        .split('/')
        .any(|part| HIGH_COST_BASENAMES.contains(&part))
    {
        return true;
    }
    let resolved = if target == "~" {
        home.to_owned()
    } else if let Some(rest) = target.strip_prefix("~/") {
        collapse_slashes(&format!("{home}/{rest}"))
    } else if target.starts_with('/') {
        let stripped = strip_trailing_slash(target);
        if stripped.is_empty() { "/" } else { stripped }.to_owned()
    } else {
        let joined = collapse_slashes(&format!("{cwd}/{target}"));
        let stripped = strip_trailing_slash(&joined);
        if stripped.is_empty() { cwd } else { stripped }.to_owned()
    };
    if resolved == "/" || resolved == home {
        return true;
    }
    strip_trailing_slash(&resolved)
        .split('/')
        .rfind(|part| !part.is_empty())
        .is_some_and(|base| HIGH_COST_BASENAMES.contains(&base))
}

fn resolve_cwd(value: &str, cwd: &Path, home: &Path, os: Os) -> PathBuf {
    let expanded = if value == "~" {
        home.to_owned()
    } else if let Some(rest) = value
        .strip_prefix("~/")
        .or_else(|| value.strip_prefix("~\\"))
    {
        home.join(rest)
    } else if os == Os::Windows {
        PathBuf::from(correct_windows_path(value))
    } else {
        PathBuf::from(value)
    };
    let mut resolved = PathBuf::new();
    for component in cwd.join(expanded).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            other => resolved.push(other),
        }
    }
    resolved
}

fn correct_windows_path(value: &str) -> String {
    let drive = |letter: char| letter.is_ascii_alphabetic();
    if let Some(rest) = value.strip_prefix("/cygdrive/") {
        let mut chars = rest.chars();
        if let Some(letter) = chars.next().filter(|letter| drive(*letter)) {
            let tail = chars.as_str();
            if tail.is_empty() || tail.starts_with('/') {
                let tail = tail.trim_prefix('/');
                return format!(
                    "{}:\\{}",
                    letter.to_ascii_uppercase(),
                    tail.replace('/', "\\")
                );
            }
        }
    }
    let bytes = value.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && drive(bytes[1] as char) && bytes[2] == b':' {
        return format!("{}{}", &value[1..3], value[3..].replace('/', "\\"));
    }
    value.to_owned()
}

fn is_remote_env(env: Option<&str>) -> bool {
    env.is_some_and(|env| !env.is_empty() && env != crate::environment::LOCAL_TARGET)
}

fn settled_from_reply(env: Option<&str>, reply: &WaitReply) -> (Settled, Option<CommandExit>) {
    let remote = is_remote_env(env);
    let settled = Settled {
        output_path: reply
            .text
            .is_none()
            .then(|| reply.output_path.clone())
            .flatten()
            .filter(|path| {
                !path.is_empty()
                    && (remote
                        || path.starts_with(crate::host::BLOB_REF_PREFIX)
                        || Path::new(path).exists())
            }),
        output_bytes: reply.output_bytes,
        truncated: reply.output_truncated,
        preview: reply.preview.clone(),
        preview_truncated: reply.preview_truncated,
        inline: reply.text.clone().unwrap_or_default(),
        failure: reply.failure.clone(),
    };
    let exit = (reply.exit_code.is_some() || reply.signal.is_some()).then(|| CommandExit {
        code: reply.exit_code,
        signal: reply.signal.clone(),
    });
    (settled, exit)
}

pub(super) fn background_result(
    task_id: &str,
    env: Option<&str>,
    reply: &WaitReply,
) -> (ExecStatus, ToolResult) {
    let (settled, exit) = settled_from_reply(env, reply);
    let (status, summary, name) = match reply.status {
        WaitStatus::Cancelled => (
            ExecStatus::Cancelled,
            "Command cancelled by user.".to_owned(),
            "cancelled",
        ),
        WaitStatus::TimedOut => (
            ExecStatus::Failed,
            "Command timed out.".to_owned(),
            "timed_out",
        ),
        _ if settled.failure.is_some() => {
            let failure = settled.failure.as_ref().expect("guarded");
            let summary = match (failure, &exit) {
                (TaskFailure::OutputWriteFailed { message }, _) => {
                    format!("exec output offload failed: {message}")
                }
                (TaskFailure::CommandFailed | TaskFailure::UnknownExit, Some(exit)) => {
                    exit_failure_summary(exit)
                }
                _ => failure.to_string(),
            };
            (ExecStatus::Failed, summary, "failed")
        }
        WaitStatus::Exited | WaitStatus::Signaled => match &exit {
            Some(exit) if exit.success() => (
                ExecStatus::Completed,
                "Command completed.".to_owned(),
                "completed",
            ),
            Some(exit) => (ExecStatus::Failed, exit_failure_summary(exit), "failed"),
            None => (
                ExecStatus::Failed,
                "Command failed without an exit code.".to_owned(),
                "failed",
            ),
        },
        WaitStatus::Failed | WaitStatus::Running => (
            ExecStatus::Failed,
            reply.failure.as_ref().map_or_else(
                || "Command failed without an exit code.".to_owned(),
                ToString::to_string,
            ),
            "failed",
        ),
    };
    let note = match (&settled.failure, &exit) {
        (None, Some(exit)) if !exit.success() => reply
            .failure_note
            .clone()
            .unwrap_or_else(|| summary.clone()),
        _ => summary.clone(),
    };
    let mut structured = object(json!({
        "type": "finished",
        "status": name,
        "taskId": task_id,
        "outputBytes": settled.output_bytes,
        "outputTruncated": settled.truncated,
        "preview": settled.preview.clone(),
        "previewTruncated": settled.preview_truncated,
        "timedOut": name == "timed_out",
        "summary": summary,
    }));
    if let Some(path) = &settled.output_path {
        structured.insert("outputPath".into(), path.clone().into());
    }
    if let Some(env) = env {
        structured.insert("env".into(), env.into());
    }
    insert_exit(&mut structured, exit.as_ref());
    let result = ToolResult {
        structured_content: Some(structured),
        is_error: (status != ExecStatus::Completed).then_some(true),
        ..ToolResult::text(settled_content(env, &settled, Some(&note)))
    };
    (status, result)
}

fn insert_exit(structured: &mut JsonObject, exit: Option<&CommandExit>) {
    let Some(status) = exit else { return };
    if let Some(code) = status.code {
        structured.insert("exitCode".into(), code.into());
    }
    if let Some(signal) = &status.signal {
        structured.insert("signal".into(), signal.clone().into());
    }
}

fn exit_failure_summary(status: &CommandExit) -> String {
    if let Some(code) = status.code {
        return format!("Command exited with code {code}.");
    }
    match &status.signal {
        Some(signal) => format!("Command terminated by signal {signal}."),
        None => "Command failed without an exit code.".into(),
    }
}

fn file_backed_content(
    env: Option<&str>,
    path: &str,
    bytes: u64,
    truncated: bool,
    preview: &str,
    note: Option<&str>,
) -> String {
    let mut lines = Vec::new();
    if let Some(env) = env {
        lines.push(format!("Env: {env}"));
    }
    lines.push(format!("Output saved to: {path}"));
    lines.push(format!("Output bytes: {bytes}"));
    if truncated {
        lines.push(format!(
            "Output file truncated at {OUTPUT_FILE_BYTE_LIMIT} bytes."
        ));
    }
    if let Some(note) = note {
        lines.push(note.into());
    }
    lines.extend(["".into(), "Preview:".into(), preview.into()]);
    lines.join("\n")
}

fn append_note(content: &str, note: Option<&str>) -> String {
    match note {
        None => content.into(),
        Some(note) if content.is_empty() => note.into(),
        Some(note) => format!("{content}\n\n{note}"),
    }
}

fn settled_content(env: Option<&str>, settled: &Settled, note: Option<&str>) -> String {
    match &settled.output_path {
        Some(path) => file_backed_content(
            env,
            path,
            settled.output_bytes,
            settled.truncated,
            &settled.preview,
            note,
        ),
        None => {
            let body = if settled.inline.is_empty() {
                settled.preview.as_str()
            } else {
                settled.inline.as_str()
            };
            append_note(body, note)
        }
    }
}

fn running_content(
    env: Option<&str>,
    reason: &str,
    task_id: &str,
    output_path: &str,
    preview: &str,
) -> String {
    let mut lines = vec![reason.to_owned(), format!("Task ID: {task_id}")];
    if let Some(env) = env {
        lines.push(format!("Env: {env}"));
    }
    lines.push(format!("Output: {output_path}"));
    lines.push(
        "Await completion with wait({\"taskId\":\"<Task ID>\"}) or stop with exec_stop({\"taskId\":\"<Task ID>\"}); this is not a Collaboration agentId."
            .to_owned(),
    );
    lines.push(String::new());
    lines.push("Preview:".to_owned());
    lines.push(preview.to_owned());
    lines.join("\n")
}

fn offload_failed(reason: &str) -> ToolResult {
    failed(
        format!("exec output offload failed: {reason}"),
        "exec_output_offload_failed",
    )
}

fn offload_failed_after_disconnect(
    reason: &str,
    target: &MountTarget,
    on_demand: bool,
) -> ToolResult {
    ToolResult {
        structured_content: Some(object(json!({
            "code": "env_offline",
            "env": target.as_str(),
        }))),
        ..ToolResult::error(format!(
            "exec output offload failed: {reason}\n{}",
            disconnected_command_message(target, on_demand)
        ))
    }
}

fn stop_unconfirmed_message(target: &MountTarget) -> String {
    format!(
        "The command in environment `{target}` was not confirmed to stop. It may still be running, and its outcome is unknown. Check before repeating it."
    )
}

fn stop_unconfirmed_result(target: &MountTarget) -> ToolResult {
    failed(stop_unconfirmed_message(target), "exec_stop_unconfirmed")
}

fn offload_failed_after_unconfirmed_stop(reason: &str, target: &MountTarget) -> ToolResult {
    let mut result = offload_failed(reason);
    if let ToolContent::Text(text) = &mut result.content {
        text.push('\n');
        text.push_str(&stop_unconfirmed_message(target));
    }
    result
}

fn wait_failed(reason: &str) -> ToolResult {
    failed(format!("exec wait failed: {reason}"), "exec_wait_failed")
}

fn wait_failed_after_disconnect(reason: &str, target: &MountTarget, on_demand: bool) -> ToolResult {
    ToolResult {
        structured_content: Some(object(json!({
            "code": "env_offline",
            "env": target.as_str(),
        }))),
        ..ToolResult::error(format!(
            "exec wait failed: {reason}\n{}",
            disconnected_command_message(target, on_demand)
        ))
    }
}

fn wait_failed_after_unconfirmed_stop(reason: &str, target: &MountTarget) -> ToolResult {
    let mut result = wait_failed(reason);
    if let ToolContent::Text(text) = &mut result.content {
        text.push('\n');
        text.push_str(&stop_unconfirmed_message(target));
    }
    result
}

pub(crate) fn disconnected_result(target: &MountTarget, on_demand: bool) -> ToolResult {
    ToolResult {
        structured_content: Some(object(json!({
            "code": "env_offline",
            "env": target.as_str(),
        }))),
        ..ToolResult::error(disconnected_command_message(target, on_demand))
    }
}

pub(super) fn disconnected_background_result(
    target: &MountTarget,
    on_demand: bool,
    task_id: &str,
    output_path: &str,
) -> (ExecStatus, ToolResult) {
    let summary = disconnected_command_message(target, on_demand);
    let content = format!("{summary}\nTask ID: {task_id}\nOutput: {output_path}");
    let structured = object(json!({
        "type": "finished",
        "status": "failed",
        "taskId": task_id,
        "outputPath": output_path,
        "env": target.as_str(),
    }));
    (
        ExecStatus::Failed,
        ToolResult {
            structured_content: Some(structured),
            ..ToolResult::error(content)
        },
    )
}

pub(super) fn recovered_result(env: Option<&str>, task_id: &str, output_path: &str) -> ToolResult {
    let mut fields = object(json!({
        "type": "finished",
        "status": "failed",
        "taskId": task_id,
        "outputPath": output_path,
    }));
    if let Some(env) = env {
        fields.insert("env".into(), env.into());
    }
    let message = match env {
        Some(env) => format!(
            "Env: {env}\nBackground task {task_id} did not survive a restart of its owner; its final result is unknown. Output so far: {output_path}."
        ),
        None => format!(
            "Background task {task_id} did not survive a restart of its owner; its final result is unknown. Output so far: {output_path}."
        ),
    };
    ToolResult {
        structured_content: Some(fields),
        ..ToolResult::error(message)
    }
}

struct Call<'a> {
    task_id: String,
    command: &'a str,
    title: Option<&'a str>,
    cwd: String,
    timeout_ms: i64,
}
impl Call<'_> {
    fn structured(&self, fields: Value) -> JsonObject {
        let mut structured = object(json!({
            "taskId": self.task_id,
            "command": self.command,
            "cwd": self.cwd,
            "chunkId": self.task_id,
        }));
        structured.extend(object(fields));
        structured
    }
}

pub(super) async fn execute(
    tools: &WorkspaceTools,
    background: &Arc<BackgroundExec>,
    call: &ToolCall,
    context: &ToolExecutionContext,
    cancel: CancellationToken,
) -> Result<ToolResult, HostError> {
    let cancelled = || HostError::Cancelled("Tool execution cancelled.".into());
    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    let input = match parse(&call.input) {
        Ok(input) => input,
        Err((message, code)) => return Ok(failed(message, code)),
    };
    let resolved_env = match tools.resolve_env_checked(&call.input, context.env_cwd.as_deref()) {
        Ok(resolved) => resolved,
        Err(denied) => return Ok(*denied),
    };
    if !resolved_env.target.is_local() {
        return execute_remote(
            tools,
            background,
            call,
            context,
            &input,
            &resolved_env.target,
            &resolved_env.cwd,
            resolved_env.on_demand,
            cancel,
        )
        .await;
    }
    let session_cwd = PathBuf::from(&resolved_env.cwd);
    let platform = &tools.platform;
    let info = &tools.host;
    let cwd = match &input.cwd {
        Some(value) => resolve_cwd(value, &session_cwd, Path::new(&info.home), info.os),
        None => session_cwd.clone(),
    };
    let boundary = match tools.ctx.get::<crate::file_storage::FileStorage>() {
        Some(storage) => crate::file_storage::verify_pinned_boundary(&storage)
            .map_err(|error| HostError::failed(error.to_string()))?,
        None => None,
    };
    if let Some(boundary) = &boundary {
        for candidate in [&session_cwd, &cwd] {
            let canonical = std::fs::canonicalize(candidate)
                .ok()
                .or_else(|| crate::host_platform::canonical_prefix(candidate.clone()).ok());
            if !canonical.is_some_and(|resolved| {
                boundary
                    .write_space()
                    .any(|root| resolved.starts_with(root))
            }) {
                return Ok(failed(
                    format!(
                        "Working directory is outside the configured workspace roots: {}",
                        candidate.display()
                    ),
                    "outside_file_roots",
                ));
            }
        }
    }
    let shell = match platform.exec_shell().await {
        ShellStatus::Available(shell) => shell,
        ShellStatus::Unavailable { code, reason } => {
            return Ok(failed(
                format!(
                    "exec shell is unavailable ({code}): {reason} Fix exec-shell.json and retry."
                ),
                "exec_shell_unavailable",
            ));
        }
    };
    if let Some(marker) = background_marker(&input.command, shell.edition) {
        let (line, column) = marker.position(&input.command);
        let token = marker.token;
        return Ok(failed(
            format!(
                "exec manages background tasks; remove shell background markers such as & and set runInBackground to true when the result can be handled later. The {token} at line {line}, column {column} starts a background job."
            ),
            "exec_invalid_request",
        ));
    }
    let cwd_text = cwd.to_string_lossy().into_owned();
    if let Some(refused) = check_heavy_search(&input.command, &cwd_text, &info.home) {
        return Ok(refused);
    }
    let host_task_id = format!("exec-{}", uuid::Uuid::new_v4());
    let run_in_background = input.run_in_background && !tools.member;
    let effective_timeout =
        (!(input.disable_timeout && run_in_background)).then_some(input.timeout_ms);
    let request = Call {
        task_id: host_task_id.clone(),
        command: &input.command,
        title: input.title.as_deref(),
        cwd: cwd_text,
        timeout_ms: effective_timeout.map_or(-1, |timeout| timeout as i64),
    };
    let mut roots = match tools.ctx.get_at(&tools.facts) {
        Some(facts) => facts.0.workspace_roots(&cwd, cancel.clone()).await?,
        None => vec![tools.cwd.clone()],
    };
    if let Some(boundary) = &boundary {
        roots.retain(|root| {
            let canonical = std::fs::canonicalize(root)
                .ok()
                .or_else(|| crate::host_platform::canonical_prefix(root.clone()).ok());
            canonical.is_some_and(|resolved| {
                boundary
                    .write_space()
                    .any(|allowed| resolved.starts_with(allowed))
            })
        });
        if roots.is_empty() {
            roots.push(cwd.clone());
        }
    }
    let confine = local_confine(tools, &context.branch_id);
    let grants = match confine {
        SpawnConfine::Settings => tools.local_sandbox_grants(cancel.clone()).await?,
        SpawnConfine::Unsandboxed | SpawnConfine::None => Vec::new(),
    };
    let spawn = match platform
        .spawn(
            SpawnRequest {
                task_id: host_task_id,
                command: input.command.clone(),
                cwd: request.cwd.clone(),
                workspace: session_cwd.to_string_lossy().into_owned(),
                roots: roots
                    .iter()
                    .map(|root| root.to_string_lossy().into_owned())
                    .collect(),
                grants,
                output_dir: tools.output_dir.to_string_lossy().into_owned(),
                timeout_ms: effective_timeout,
                confine,
                program: None,
                args: Vec::new(),
                stdin: SpawnStdin::Null,
                stdout: StdoutSink::Capture,
                stderr: StderrSink::Merge,
                env: Default::default(),
                remove_env_prefixes: Vec::new(),
                temp_scope: Some(tools.session_id.clone()),
            },
            never_cancelled(),
        )
        .await
    {
        Ok(spawn) => spawn,
        Err(error) => return Ok(spawn_failed(error)),
    };
    let (result, exit) = run_process(
        tools,
        background,
        call,
        context,
        &request,
        spawn,
        run_in_background,
        cancel,
    )
    .await?;
    Ok(ran(result, request.command, exit))
}

#[expect(
    clippy::too_many_arguments,
    reason = "one parameter per input a process run carries"
)]
async fn run_process(
    tools: &WorkspaceTools,
    background: &Arc<BackgroundExec>,
    call: &ToolCall,
    context: &ToolExecutionContext,
    request: &Call<'_>,
    spawn: SpawnReply,
    run_in_background: bool,
    cancel: CancellationToken,
) -> Result<(ToolResult, Option<CommandExit>), HostError> {
    let platform = &tools.platform;
    let host_task_id = spawn.task_id;
    let output_path = spawn.output_path.expect("a captured stdout names its path");
    let local_env = tools
        .show_env_attribution(&MountTarget::Local)
        .then_some(crate::environment::LOCAL_TARGET);
    if run_in_background {
        return hand_off(
            platform,
            background,
            local_env,
            call,
            context,
            request,
            &host_task_id,
            &output_path,
            None,
            true,
            &cancel,
        )
        .await;
    }
    let timeout = (!tools.member).then_some(DEFAULT_WAIT_TIME.as_millis() as u64);
    let waited = platform
        .wait(
            WaitRequest {
                task_id: host_task_id.clone(),
                timeout_ms: timeout,
            },
            cancelled_fn(&cancel),
        )
        .await;
    let reply = match waited {
        Ok(reply) if reply.status == WaitStatus::Running => {
            return hand_off(
                platform,
                background,
                local_env,
                call,
                context,
                request,
                &host_task_id,
                &output_path,
                Some(reply),
                false,
                &cancel,
            )
            .await;
        }
        Ok(reply) => reply,
        Err(HostPlatformError::Cancelled) => {
            let uses_blob_store = tools.owner.as_ref().is_some_and(|owner| {
                AsRef::<dyn crate::host::SessionFilesService>::as_ref(&**owner).uses_blob_store()
            });
            return cancel_foreground(platform, local_env, &host_task_id, uses_blob_store).await;
        }
        Err(error) => {
            stop_and_settle(platform, &host_task_id).await;
            return Ok((
                failed(format!("exec wait failed: {error}"), "exec_wait_failed"),
                None,
            ));
        }
    };
    finish_foreground(
        tools,
        platform,
        local_env,
        request,
        &host_task_id,
        reply,
        &cancel,
    )
    .await
}

fn foreground_result(
    env: Option<&str>,
    request: &Call<'_>,
    reply: &WaitReply,
) -> (ToolResult, Option<CommandExit>) {
    let (settled, exit) = settled_from_reply(env, reply);
    let completed = reply.status == WaitStatus::Exited
        && exit.as_ref().is_some_and(CommandExit::success)
        && settled.failure.is_none();
    if let Some(TaskFailure::OutputWriteFailed { message }) = &settled.failure {
        let note = format!("exec output offload failed: {message}");
        let mut result = failed(note.clone(), "exec_output_offload_failed");
        result.content = ToolContent::Text(settled_content(env, &settled, Some(&note)));
        return (result, None);
    }
    if reply.status == WaitStatus::Cancelled {
        return (
            ToolResult::error(settled_content(env, &settled, Some("Command cancelled."))),
            None,
        );
    }
    if reply.status == WaitStatus::TimedOut {
        let mut fields = json!({
            "type": "finished",
            "status": "timed_out",
            "outputBytes": settled.output_bytes,
            "outputTruncated": settled.truncated,
            "wallTimeMs": reply.duration_ms,
            "timeoutMs": request.timeout_ms,
            "timedOut": true,
        });
        if let Some(path) = &settled.output_path {
            fields["outputPath"] = path.clone().into();
        }
        if let Some(env) = env {
            fields["env"] = env.into();
        }
        return (
            ToolResult {
                structured_content: Some(request.structured(fields)),
                ..ToolResult::error(settled_content(env, &settled, Some("Command timed out.")))
            },
            None,
        );
    }
    let note = (!completed).then(|| {
        let base = match &exit {
            Some(exit) => exit_failure_summary(exit),
            None => settled.failure.as_ref().map_or_else(
                || "Command failed without an exit code.".to_owned(),
                ToString::to_string,
            ),
        };
        match &reply.failure_note {
            Some(hint) => format!("{base}\n\n{hint}"),
            None => base,
        }
    });
    let mut fields = object(json!({
        "type": "finished",
        "status": if completed { "completed" } else { "failed" },
        "outputBytes": settled.output_bytes,
        "outputTruncated": settled.truncated,
        "wallTimeMs": reply.duration_ms,
        "timeoutMs": request.timeout_ms,
    }));
    if let Some(path) = &settled.output_path {
        fields.insert("outputPath".into(), path.clone().into());
    }
    if let Some(env) = env {
        fields.insert("env".into(), env.into());
    }
    insert_exit(&mut fields, exit.as_ref());
    (
        ToolResult {
            content: ToolContent::Text(settled_content(env, &settled, note.as_deref())),
            is_error: (!completed).then_some(true),
            structured_content: Some(request.structured(Value::Object(fields))),
            ..ToolResult::default()
        },
        exit,
    )
}

async fn finish_foreground(
    tools: &WorkspaceTools,
    platform: &HostPlatform,
    env: Option<&str>,
    request: &Call<'_>,
    host_task_id: &str,
    mut reply: WaitReply,
    cancel: &CancellationToken,
) -> Result<(ToolResult, Option<CommandExit>), HostError> {
    let mut local_spill = None;
    if let Some(owner) = tools.owner.as_ref().filter(|owner| {
        AsRef::<dyn crate::host::SessionFilesService>::as_ref(&***owner).uses_blob_store()
    }) && let Some(local_path) = reply.output_path.clone().filter(|path| !path.is_empty())
    {
        if reply.text.is_none() && Path::new(&local_path).exists() {
            local_spill = Some(local_path.clone());
            match AsRef::<dyn crate::host::SessionFilesService>::as_ref(&**owner)
                .store_output(
                    tools.session_id.clone(),
                    format!("{host_task_id}.log"),
                    PathBuf::from(&local_path),
                    cancel.clone(),
                )
                .await
            {
                Ok(Some(blob_ref)) => {
                    reply.output_path = Some(blob_ref);
                }
                Ok(None) => {
                    local_spill = None;
                }
                Err(error) => {
                    reply.output_path = None;
                    reply.failure = Some(TaskFailure::OutputWriteFailed {
                        message: error.to_string(),
                    });
                }
            }
        } else if reply.text.is_none() {
            reply.output_path = None;
        }
    }
    let result = foreground_result(env, request, &reply);
    let _ = platform
        .settle(TaskRequest {
            task_id: host_task_id.to_owned(),
        })
        .await;
    if let Some(local_path) = local_spill {
        let _ = tokio::fs::remove_file(local_path).await;
    }
    Ok(result)
}

async fn cancel_foreground(
    platform: &HostPlatform,
    env: Option<&str>,
    host_task_id: &str,
    uses_blob_store: bool,
) -> Result<(ToolResult, Option<CommandExit>), HostError> {
    let killed = platform
        .kill(TaskRequest {
            task_id: host_task_id.to_owned(),
        })
        .await;
    let reply = platform
        .wait(
            WaitRequest {
                task_id: host_task_id.to_owned(),
                timeout_ms: None,
            },
            never_cancelled(),
        )
        .await
        .ok();
    let mut local_spill = None;
    let result = match (killed, reply) {
        (Err(error), _) => failed(
            format!("Command could not be terminated: {error}"),
            "exec_terminate_failed",
        ),
        (_, Some(mut reply)) => {
            if uses_blob_store
                && let Some(local_path) = reply.output_path.take().filter(|path| !path.is_empty())
            {
                local_spill = Some(local_path);
            }
            let (settled, _) = settled_from_reply(env, &reply);
            ToolResult::error(settled_content(env, &settled, Some("Command cancelled.")))
        }
        (_, None) => cancelled_result(),
    };
    let _ = platform
        .settle(TaskRequest {
            task_id: host_task_id.to_owned(),
        })
        .await;
    if let Some(local_path) = local_spill {
        let _ = tokio::fs::remove_file(local_path).await;
    }
    Ok((result, None))
}

#[expect(
    clippy::too_many_arguments,
    reason = "one parameter per input a handoff carries"
)]
async fn hand_off(
    platform: &HostPlatform,
    background: &Arc<BackgroundExec>,
    env: Option<&str>,
    call: &ToolCall,
    context: &ToolExecutionContext,
    request: &Call<'_>,
    host_task_id: &str,
    output_path: &str,
    reply: Option<WaitReply>,
    immediate: bool,
    cancel: &CancellationToken,
) -> Result<(ToolResult, Option<CommandExit>), HostError> {
    let retained = match platform
        .retain_output(TaskRequest {
            task_id: host_task_id.to_owned(),
        })
        .await
    {
        Ok(path) => path.output_path,
        Err(error) => {
            stop_and_settle(platform, host_task_id).await;
            return Ok((offload_failed(&error.to_string()), None));
        }
    };
    #[cfg(feature = "testing")]
    super::background::testing::pause_retain(request.command).await;
    if cancel.is_cancelled() {
        stop_and_settle(platform, host_task_id).await;
        return Ok((cancelled_result(), None));
    }
    let started = adopt_background(
        background,
        AdoptRequest {
            turn_id: context.turn_id.clone(),
            request_id: context.request_id.clone(),
            call_id: call.id.clone(),
            task_id: request.task_id.clone(),
            host_task_id: host_task_id.to_owned(),
            description: request
                .command
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(DESCRIPTION_CHARS)
                .collect(),
            title: request.title.map(String::from),
            output_path: retained.clone(),
            env: env.map(str::to_owned),
        },
        MountTarget::Local,
        false,
        None,
    )
    .await;
    let _ = output_path;
    let adopted = match started {
        Ok(adopted) => adopted,
        Err(AdoptRefusal::Disconnected) => {
            return Ok((
                start_failed(
                    "the execution host is not connected",
                    StopReport::Unconfirmed,
                    &MountTarget::Local,
                    false,
                ),
                None,
            ));
        }
        Err(AdoptRefusal::Closing { stop }) => {
            return Ok((
                start_failed("the branch is closing", stop, &MountTarget::Local, false),
                None,
            ));
        }
        Err(AdoptRefusal::Timeline { reason, stop }) => {
            return Ok((
                start_failed(&reason, stop, &MountTarget::Local, false),
                None,
            ));
        }
    };
    let task_id = adopted.task_id;
    let recorded_output = adopted.output_path;
    let preview = match platform
        .tail(TaskRequest {
            task_id: host_task_id.to_owned(),
        })
        .await
    {
        Ok(tail) => tail.text,
        Err(_) => reply
            .as_ref()
            .map(|reply| reply.preview.clone())
            .unwrap_or_default(),
    };
    let wall = reply.as_ref().map(|reply| reply.duration_ms).unwrap_or(0);
    let mut structured = request.structured(json!({
        "type": "running",
        "status": "running",
        "outputPath": recorded_output,
        "wallTimeMs": wall,
        "timeoutMs": request.timeout_ms,
        "notification": "completion-will-be-sent",
    }));
    if let Some(env) = env {
        structured.insert("env".into(), env.into());
    }
    structured.insert("taskId".into(), task_id.clone().into());
    structured.insert("chunkId".into(), task_id.clone().into());
    let reason = if immediate {
        structured.insert("runInBackground".into(), true.into());
        "Command started in background.".to_owned()
    } else {
        format!(
            "Command still running after {}ms.",
            DEFAULT_WAIT_TIME.as_millis()
        )
    };
    Ok((
        ToolResult {
            structured_content: Some(structured),
            ..ToolResult::text(running_content(
                env,
                &reason,
                &task_id,
                &recorded_output,
                &preview,
            ))
        },
        None,
    ))
}

fn cancelled_fn(token: &CancellationToken) -> crate::host::CancelledFn {
    let token = token.clone();
    std::sync::Arc::new(move || {
        let token = token.clone();
        Box::pin(async move {
            token.cancelled().await;
            Ok(())
        })
    })
}

fn never_cancelled() -> crate::host::CancelledFn {
    let token = CancellationToken::new();
    std::sync::Arc::new(move || {
        let token = token.clone();
        Box::pin(async move {
            token.cancelled().await;
            Ok(())
        })
    })
}

async fn stop_and_settle(platform: &HostPlatform, host_task_id: &str) {
    let _ = platform
        .kill(TaskRequest {
            task_id: host_task_id.to_owned(),
        })
        .await;
    let _ = platform
        .wait(
            WaitRequest {
                task_id: host_task_id.to_owned(),
                timeout_ms: None,
            },
            never_cancelled(),
        )
        .await;
    let _ = platform
        .settle(TaskRequest {
            task_id: host_task_id.to_owned(),
        })
        .await;
}

fn spawn_failed(error: HostPlatformError) -> ToolResult {
    let (code, message) = match error {
        HostPlatformError::ExecShellConfigInvalid(reason)
        | HostPlatformError::ExecShellUnavailable(reason) => ("exec_shell_unavailable", reason),
        HostPlatformError::IsolationConfigInvalid(reason) => ("isolation_config_invalid", reason),
        HostPlatformError::IsolationUnavailable(reason) => ("isolation_unavailable", reason),
        HostPlatformError::Invalid(reason) => ("exec_invalid_request", reason),
        HostPlatformError::TaskExists => {
            ("task_exists", "Execution task already exists".to_owned())
        }
        HostPlatformError::Cancelled => ("cancelled", "Tool execution cancelled.".to_owned()),
        other => ("exec_invalid_request", other.to_string()),
    };
    failed(message, code)
}
pub(crate) fn start_failed(
    reason: &str,
    stop: StopReport,
    target: &MountTarget,
    on_demand: bool,
) -> ToolResult {
    let outcome = match stop {
        StopReport::Disconnected => return disconnected_result(target, on_demand),
        StopReport::Stopped => "The command was stopped; retry it.",
        StopReport::Ended => "The command ended; check its result before deciding to repeat it.",
        StopReport::Unconfirmed => {
            "The stop was not confirmed; the command may still be running. Check before repeating it."
        }
    };
    failed(
        format!("Background task could not be registered: {reason}. {outcome}"),
        "background_start_failed",
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "remote execution forwards the parsed call, target, and background supervisor"
)]
async fn execute_remote(
    tools: &WorkspaceTools,
    background: &Arc<BackgroundExec>,
    call: &ToolCall,
    context: &ToolExecutionContext,
    input: &Input,
    target: &MountTarget,
    env_cwd: &str,
    on_demand: bool,
    cancel: CancellationToken,
) -> Result<ToolResult, HostError> {
    let remote = match RemotePlatformClient::resolve(&tools.ctx, target) {
        Ok(remote) => remote,
        Err(_) if on_demand => return Ok(env_unknown_result(target)),
        Err(_) => return Ok(env_offline_result(target)),
    };
    let info = match remote.info().await {
        Ok(info) => info,
        Err(RemoteEnvError::Offline { .. }) if on_demand => {
            return Ok(env_unknown_result(target));
        }
        Err(RemoteEnvError::Offline { .. }) => return Ok(env_offline_result(target)),
        Err(RemoteEnvError::Cancelled) => {
            return Err(HostError::Cancelled("Tool execution cancelled.".into()));
        }
        Err(error) => return Ok(failed(error.to_string(), "remote_exec_failed")),
    };
    let shell = match info.exec_shell {
        RemoteShellStatus::Available(shell) => shell,
        RemoteShellStatus::Unavailable { code, reason } => {
            return Ok(failed(
                format!("exec shell is unavailable ({code}) on {target}: {reason}"),
                "exec_shell_unavailable",
            ));
        }
    };
    if let Some(marker) = background_marker(&input.command, shell.edition) {
        let (line, column) = marker.position(&input.command);
        let token = marker.token;
        return Ok(failed(
            format!(
                "exec manages background tasks; remove shell background markers such as & and set runInBackground to true when the result can be handled later. The {token} at line {line}, column {column} starts a background job."
            ),
            "exec_invalid_request",
        ));
    }
    let cwd_text = match &input.cwd {
        Some(value) => match resolve_remote_path(env_cwd, &info.home, value) {
            Ok(path) => path,
            Err(message) => return Ok(failed(message, "exec_invalid_request")),
        },
        None => env_cwd.to_owned(),
    };
    if let Some(refused) = check_heavy_search(&input.command, &cwd_text, &info.home) {
        return Ok(refused);
    }
    let host_task_id = format!("exec-{}", uuid::Uuid::new_v4());
    let run_in_background = input.run_in_background && !tools.member;
    let effective_timeout =
        (!(input.disable_timeout && run_in_background)).then_some(input.timeout_ms);
    let output_dir = format!(
        "{}/.dim/exec/{}",
        info.home.trim_end_matches('/'),
        tools.session_id
    );
    let request = Call {
        task_id: host_task_id.clone(),
        command: &input.command,
        title: input.title.as_deref(),
        cwd: cwd_text.clone(),
        timeout_ms: effective_timeout.map_or(-1, |timeout| timeout as i64),
    };
    let spawn = match remote
        .spawn(&SpawnRequest {
            task_id: host_task_id.clone(),
            command: input.command.clone(),
            cwd: cwd_text,
            workspace: env_cwd.to_owned(),
            roots: vec![env_cwd.to_owned()],
            grants: Vec::new(),
            output_dir,
            timeout_ms: effective_timeout,
            confine: SpawnConfine::Settings,
            program: None,
            args: Vec::new(),
            stdin: SpawnStdin::Null,
            stdout: StdoutSink::Capture,
            stderr: StderrSink::Merge,
            env: Default::default(),
            remove_env_prefixes: Vec::new(),
            temp_scope: None,
        })
        .await
    {
        Ok(spawn) => spawn,
        Err(RemoteEnvError::Offline { .. }) if on_demand => {
            return Ok(env_unknown_result(target));
        }
        Err(RemoteEnvError::Offline { .. }) => return Ok(env_offline_result(target)),
        Err(RemoteEnvError::Cancelled) => {
            return Err(HostError::Cancelled("Tool execution cancelled.".into()));
        }
        Err(error) => return Ok(failed(error.to_string(), "remote_exec_failed")),
    };
    let (mut result, exit) = if run_in_background {
        hand_off_remote(
            &remote,
            target,
            background,
            call,
            context,
            &request,
            &spawn.task_id,
            None,
            true,
            on_demand,
            &cancel,
        )
        .await?
    } else {
        let timeout = (!tools.member).then_some(DEFAULT_WAIT_TIME.as_millis() as u64);
        match remote
            .wait(
                &WaitRequest {
                    task_id: spawn.task_id.clone(),
                    timeout_ms: timeout,
                },
                Some(cancel.clone()),
            )
            .await
        {
            Ok(reply) if reply.status == WaitStatus::Running => {
                hand_off_remote(
                    &remote,
                    target,
                    background,
                    call,
                    context,
                    &request,
                    &spawn.task_id,
                    Some(reply),
                    false,
                    on_demand,
                    &cancel,
                )
                .await?
            }
            Ok(reply) if matches!(reply.failure, Some(TaskFailure::OwnerUnloaded)) => {
                let _ = remote.settle(spawn.task_id).await;
                (disconnected_result(target, on_demand), None)
            }
            Ok(reply) => {
                finish_remote_foreground(&remote, target, &request, &spawn.task_id, reply).await
            }
            Err(RemoteEnvError::Cancelled) => {
                cancel_remote_foreground(&remote, target, &request, &spawn.task_id, on_demand).await
            }
            Err(error) if error.is_disconnected() => (disconnected_result(target, on_demand), None),
            Err(error) => {
                let stop = stop_remote_without_wait(&remote, &spawn.task_id).await;
                let result = match stop {
                    StopReport::Disconnected => {
                        wait_failed_after_disconnect(&error.to_string(), target, on_demand)
                    }
                    StopReport::Unconfirmed => {
                        wait_failed_after_unconfirmed_stop(&error.to_string(), target)
                    }
                    StopReport::Stopped | StopReport::Ended => wait_failed(&error.to_string()),
                };
                (result, None)
            }
        }
    };
    if let Some(fields) = result.structured_content.as_mut() {
        fields.insert("env".into(), target.as_str().into());
    }
    Ok(ran(result, request.command, exit))
}

async fn finish_remote_foreground(
    remote: &RemotePlatformClient,
    target: &MountTarget,
    request: &Call<'_>,
    host_task_id: &str,
    reply: WaitReply,
) -> (ToolResult, Option<CommandExit>) {
    let result = foreground_result(Some(target.as_str()), request, &reply);
    let _ = remote.settle(host_task_id.to_owned()).await;
    result
}

async fn cancel_remote_foreground(
    remote: &RemotePlatformClient,
    target: &MountTarget,
    request: &Call<'_>,
    host_task_id: &str,
    on_demand: bool,
) -> (ToolResult, Option<CommandExit>) {
    let killed = remote.kill(host_task_id.to_owned()).await;
    if let Err(error) = killed {
        let settled = remote.settle(host_task_id.to_owned()).await;
        let result = if error.is_disconnected()
            || settled.as_ref().is_err_and(RemoteEnvError::is_disconnected)
        {
            disconnected_result(target, on_demand)
        } else {
            stop_unconfirmed_result(target)
        };
        return (result, None);
    }
    let waited = remote
        .wait(
            &WaitRequest {
                task_id: host_task_id.to_owned(),
                timeout_ms: None,
            },
            None,
        )
        .await;
    let settled = remote.settle(host_task_id.to_owned()).await;
    match waited {
        Ok(reply) if matches!(reply.failure, Some(TaskFailure::OwnerUnloaded)) => {
            (disconnected_result(target, on_demand), None)
        }
        Ok(reply)
            if reply.status == WaitStatus::Running
                || (reply.status == WaitStatus::Failed
                    && matches!(reply.failure, Some(TaskFailure::TerminateFailed { .. }))) =>
        {
            let result = if settled.as_ref().is_err_and(RemoteEnvError::is_disconnected) {
                disconnected_result(target, on_demand)
            } else {
                stop_unconfirmed_result(target)
            };
            (result, None)
        }
        Ok(reply) if reply.status == WaitStatus::Cancelled => {
            let env = Some(target.as_str());
            let (settled, _) = settled_from_reply(env, &reply);
            (
                ToolResult::error(settled_content(env, &settled, Some("Command cancelled."))),
                None,
            )
        }
        Ok(reply) => foreground_result(Some(target.as_str()), request, &reply),
        Err(error)
            if error.is_disconnected()
                || settled.as_ref().is_err_and(RemoteEnvError::is_disconnected) =>
        {
            (disconnected_result(target, on_demand), None)
        }
        Err(_) => (stop_unconfirmed_result(target), None),
    }
}

async fn cancel_after_retention(
    remote: &RemotePlatformClient,
    target: &MountTarget,
    host_task_id: &str,
    on_demand: bool,
) -> ToolResult {
    let stop = stop_remote_without_wait(remote, host_task_id).await;
    match stop {
        StopReport::Disconnected => disconnected_result(target, on_demand),
        StopReport::Stopped => cancelled_result(),
        _ => stop_unconfirmed_result(target),
    }
}

#[cfg(feature = "testing")]
pub async fn cancel_after_retention_for_test(
    target: MountTarget,
    dispatch: Arc<dyn rutis_bridge::session::HostDispatch>,
) -> (String, Option<Value>) {
    let remote = RemotePlatformClient::from_dispatch(target.clone(), dispatch);
    let result = cancel_after_retention(&remote, &target, "task", false).await;
    let text = match &result.content {
        ToolContent::Text(text) => text.clone(),
        ToolContent::Blocks(_) => String::new(),
    };
    (text, result.structured_content.map(Value::Object))
}

#[expect(
    clippy::too_many_arguments,
    reason = "one parameter per input a remote handoff carries"
)]
async fn hand_off_remote(
    remote: &RemotePlatformClient,
    target: &MountTarget,
    background: &Arc<BackgroundExec>,
    call: &ToolCall,
    context: &ToolExecutionContext,
    request: &Call<'_>,
    host_task_id: &str,
    reply: Option<WaitReply>,
    immediate: bool,
    on_demand: bool,
    cancel: &CancellationToken,
) -> Result<(ToolResult, Option<CommandExit>), HostError> {
    let retained = match remote.retain_output(host_task_id.to_owned()).await {
        Ok(path) => path.output_path,
        Err(error) => {
            let stop = stop_remote_without_wait(remote, host_task_id).await;
            return Ok((
                match stop {
                    _ if error.is_disconnected() => disconnected_result(target, on_demand),
                    StopReport::Disconnected => {
                        offload_failed_after_disconnect(&error.to_string(), target, on_demand)
                    }
                    StopReport::Unconfirmed => {
                        offload_failed_after_unconfirmed_stop(&error.to_string(), target)
                    }
                    _ => offload_failed(&error.to_string()),
                },
                None,
            ));
        }
    };
    #[cfg(feature = "testing")]
    super::background::testing::pause_retain(request.command).await;
    if cancel.is_cancelled() {
        return Ok((
            cancel_after_retention(remote, target, host_task_id, on_demand).await,
            None,
        ));
    }
    let started = adopt_background(
        background,
        AdoptRequest {
            turn_id: context.turn_id.clone(),
            request_id: context.request_id.clone(),
            call_id: call.id.clone(),
            task_id: request.task_id.clone(),
            host_task_id: host_task_id.to_owned(),
            description: request
                .command
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(DESCRIPTION_CHARS)
                .collect(),
            title: request.title.map(String::from),
            output_path: retained.clone(),
            env: Some(target.as_str().to_owned()),
        },
        target.clone(),
        on_demand,
        Some(remote.clone()),
    )
    .await;
    let task_id = match started {
        Ok(adopted) => adopted.task_id,
        Err(AdoptRefusal::Disconnected) => {
            return Ok((disconnected_result(target, on_demand), None));
        }
        Err(AdoptRefusal::Closing { stop }) => {
            return Ok((
                start_failed("the branch is closing", stop, target, on_demand),
                None,
            ));
        }
        Err(AdoptRefusal::Timeline { reason, stop }) => {
            return Ok((start_failed(&reason, stop, target, on_demand), None));
        }
    };
    let preview = match remote.tail(host_task_id.to_owned()).await {
        Ok(tail) => tail.text,
        Err(_) => reply
            .as_ref()
            .map(|reply| reply.preview.clone())
            .unwrap_or_default(),
    };
    let wall = reply.as_ref().map(|reply| reply.duration_ms).unwrap_or(0);
    let mut structured = request.structured(json!({
        "type": "running",
        "status": "running",
        "outputPath": retained,
        "wallTimeMs": wall,
        "timeoutMs": request.timeout_ms,
        "notification": "completion-will-be-sent",
        "env": target.as_str(),
    }));
    structured.insert("taskId".into(), task_id.clone().into());
    structured.insert("chunkId".into(), task_id.clone().into());
    let reason = if immediate {
        structured.insert("runInBackground".into(), true.into());
        "Command started in background.".to_owned()
    } else {
        format!(
            "Command still running after {}ms.",
            DEFAULT_WAIT_TIME.as_millis()
        )
    };
    Ok((
        ToolResult {
            structured_content: Some(structured),
            ..ToolResult::text(running_content(
                Some(target.as_str()),
                &reason,
                &task_id,
                &retained,
                &preview,
            ))
        },
        None,
    ))
}

#[cfg(test)]
const ALWAYS_REFUSED: &[&str] = &[
    "sleep 5 &",
    "sleep 5 & echo done",
    "sleep 5 & sleep 6; wait",
    "for i in 1 2; do sleep 1 & done; wait",
    "nohup python3 app.py &",
    "( sleep 5 & )",
    "{ sleep 5 & }",
    "cat <<'EOF'\nx\nEOF\nsleep 5 &",
    "# a & b\nsleep 5 &",
    "cmd1 && cmd2 &",
    "cmd 2>&1 &",
    "cat <<'EOF' | wc -l\na & b\nEOF\nsleep 5 &",
    "echo $((1&1)) &",
    "x=$(echo a & echo b)",
    "x=`echo a & echo b`",
    "sleep 5 & # start it\nwait",
    "python3 - <<'PY' &\nimport time\nPY",
    "echo \"$(sleep 5 &)\"",
    "echo \"`sleep 5 &`\"",
    "x=\"${v:-$(sleep 5 &)}\"",
    "cat <<EOF\n$(sleep 5 &)\nEOF",
    "echo \"$(sleep 5 > /dev/null &)\"",
    "python3 -c \"print(\"x\")\" ; sleep 5 &",
    "((sleep 5 &) )",
    "echo $((sleep 5 &) )",
    "((true) && (sleep 5 &))",
    "echo ${ sleep 5 & }",
    "echo ${| sleep 5 & }",
    "sleep 5 &!",
    "sleep 5 &|",
    "echo \"$((true) )\"; sleep 5 &",
    "echo \"$((true) )\" \"a & b\"; sleep 5 &",
    "cat <<EOF\nabc\\\\\nEOF\nsleep 5 &\nEOF",
    "cat <<'EOF'\nabc\\\nEOF\nsleep 5 &\nEOF",
    "cat <<EOF\nabc\\\nEOF\n'\nEOF\nsleep 5 &\necho '",
    "echo \"$\\\n(sleep 5 &)\"",
    "echo \"${v:-$\\\n(sleep 5 &)}\"",
    "# note \\\nsleep 5 &",
    "/bin/sle\\\nep 5 &",
    "cat <<EOF \\\\\nEOF\nsleep 5 &\nx=1\nEOF",
    "echo \"a\\\\\n\" ; sleep 5 & echo \"b\" \"\"",
    "echo ${v:-a\\\\\n} ; sleep 5 & echo }",
];

#[cfg(test)]
const BY_EDITION: &[(&str, [bool; 6])] = &[
    (
        "cat <<true\ntr\\\nue\nsleep 5 &\ntrue",
        [true, true, true, true, false, false],
    ),
    (
        "cat <<-true\n\ttr\\\nue\nsleep 5 &\ntrue",
        [true, true, true, true, false, false],
    ),
    (
        "echo $'a\\' ' & sleep 5 &",
        [true, true, true, true, false, true],
    ),
    ("(( sleep 5 & ))", [false, false, false, true, true, false]),
    ("(( a & b ))", [false, false, false, true, true, false]),
    ("(( (1 & 2) ))", [false, false, false, true, true, false]),
    (
        "sleep 5 &\\\n& echo hi",
        [false, false, true, false, false, true],
    ),
    (
        "echo \"$\\\n(sleep 5 &)\"",
        [true, true, true, true, true, true],
    ),
    (
        "echo \"${v:-$\\\n(sleep 5 &)}\"",
        [true, true, true, true, true, true],
    ),
    (
        "cat <\\\n<EOF\n'\nEOF\nsleep 5 &\necho '",
        [true, true, false, true, true, false],
    ),
    (
        "echo $'it\\'s & fine'",
        [false, false, false, true, true, false],
    ),
    (
        "echo ${v:-$'a\\'b'} & sleep 5 &",
        [true, true, true, true, false, true],
    ),
    ("sleep 5 |& cat", [false, false, false, true, true, true]),
    (
        "sleep 5 &> /dev/null",
        [false, false, false, true, true, true],
    ),
    (
        "sleep 5 &>> /dev/null",
        [false, false, false, true, true, true],
    ),
];

#[cfg(test)]
const INERT: &[&str] = &[
    "# a & b",
    "echo hi # a & b",
    "echo hi; # a & b",
    "python3 - <<'PY'\nmask = a & b\nprint(mask)\nPY",
    "cat <<EOF\na & b\nEOF",
    "cat <<-EOF\n\ta & b\n\tEOF",
    "cat <<\\EOF\na & b\nEOF",
    "cat <<EOF\nabc\\\nEOF\n'\nEOF",
    "cat <<'true'\ntr\\\nue\n(sleep 5 &)\ntrue",
    "cat <<\"EOF\"\na & b\nEOF",
    "cat <<A <<B\nx & y\nA\na & b\nB",
    "v=$(cat <<'EOF'\na & b\nEOF\n)",
    "cat <<'EOF' | wc -l\na & b\nEOF",
    "cat <<EOF\n# a & b\nEOF",
    "cat <<'EOF'\n$(sleep 5 &)\nEOF",
    "cat <<\"EOF\"\n$(sleep 5 &)\nEOF",
    "cat <<\\EOF\n$(sleep 5 &)\nEOF",
    "cat <<EOF\n$(echo 'a & b')\nEOF",
    "while read -r l; do echo \"$l\"; done <<'EOF'\na & b\nEOF",
    "cat <<'EOF' > out.txt\na & b\nEOF",
    "x=`cat <<'EOF'\na & b\nEOF\n`",
    "echo $(( 6 & 3 ))",
    "v=$(( (n & 1) + 2 ))",
    "echo $(( (1 & 2) ))",
    "${v/&/-}",
    "echo a \\& b",
    "# don't do this & that\nls",
    "echo \"a & b\"",
    "echo 'a & b'",
    "python3 -c \"print('a & b')\"",
    "python3 -c \"print(\\\"a & b\\\")\"",
    "x=$(grep 'a & b' file.txt)",
    "x=`grep \"a & b\" file.txt`",
    "echo \"$(python3 - <<'PY'\nprint(1 & 2)\nPY\n)\"",
    "echo $(echo \"a & b\")",
    "echo \"$((true) )\" \"a & b\"",
    "echo ${v:-$(echo 'a & b')}",
    "case x in a) echo 1 ;& b) echo 2 ;; esac",
    "case x in a) echo 1 ;;& b) echo 2 ;; esac",
    "exec 3<&0",
    "cat <&3",
    "cmd 2>&1",
    "cmd1 && cmd2",
    "cmd1 || cmd2",
    "cat <<-EOF\n\t$(echo 'a & b')\n\tEOF",
];

#[cfg(test)]
const EDITIONS: &[ShellEdition] = &[
    ShellEdition::Bash,
    ShellEdition::GitBash,
    ShellEdition::Zsh,
    ShellEdition::Sh,
    ShellEdition::Dash,
    ShellEdition::Ksh,
];

#[cfg(test)]
fn refuses(script: &str, edition: ShellEdition) -> bool {
    background_marker(script, edition).is_some()
}

#[cfg(test)]
#[test]
fn the_shell_decides_which_ampersands_start_a_background_job() {
    for edition in EDITIONS {
        for script in INERT {
            assert!(
                !refuses(script, *edition),
                "{edition:?} accepts: {script:?}"
            );
        }
        for script in ALWAYS_REFUSED {
            assert!(refuses(script, *edition), "{edition:?} refuses: {script:?}");
        }
    }
    for (script, verdicts) in BY_EDITION {
        for (edition, refused) in EDITIONS.iter().zip(verdicts) {
            assert_eq!(
                refuses(script, *edition),
                *refused,
                "{edition:?} on {script:?}"
            );
        }
    }
    for script in [
        "echo \"$((true) )\"; sleep 5 &",
        "echo \"$((true) )\" \"a & b\"; sleep 5 &",
        "echo \"$((true) )\" \"a & b\"",
    ] {
        for edition in EDITIONS {
            for reading in readings(*edition) {
                let mut scan = ShellScan::new(script, *reading);
                scan.text(None);
                assert!(
                    !scan.unclosed,
                    "{edition:?} reads the arithmetic rewind to the end: {script:?}"
                );
            }
        }
    }
}

#[cfg(test)]
#[test]
fn an_unreadable_command_keeps_the_quote_only_verdict() {
    for (script, refused) in [
        ("echo \"a & b", false),
        ("echo 'a & b", false),
        ("echo $(echo 'a & b'", false),
        ("cat <<'EOF'\na & b", true),
        ("x=$(sleep 5 &", true),
        ("echo ${v &", true),
        ("x=`sleep 5 &", true),
    ] {
        assert_eq!(refuses(script, ShellEdition::Bash), refused, "{script:?}");
    }
}

#[cfg(test)]
#[test]
fn every_inert_script_leaves_the_scan_at_the_top_level() {
    for script in INERT {
        for edition in EDITIONS {
            assert!(
                refuses(&format!("{script}\nsleep 5 &"), *edition),
                "{edition:?} still accepts after a marker: {script:?}"
            );
        }
    }
    for (script, verdicts) in BY_EDITION {
        for (edition, refused) in EDITIONS.iter().zip(verdicts) {
            if *refused {
                continue;
            }
            assert!(
                refuses(&format!("{script}\nsleep 5 &"), *edition)
                    || REJECTS_THE_LINE
                        .iter()
                        .any(|(row, rejected)| row == script && rejected == edition),
                "{edition:?} still accepts after a marker: {script:?}"
            );
        }
    }
    for (row, edition) in REJECTS_THE_LINE {
        let listed = BY_EDITION.iter().any(|(script, verdicts)| {
            script == row
                && EDITIONS
                    .iter()
                    .zip(verdicts)
                    .any(|(candidate, refused)| candidate == edition && !*refused)
        });
        assert!(
            listed,
            "{edition:?} does not accept {row:?}: remove the entry from REJECTS_THE_LINE"
        );
        assert!(
            !refuses(&format!("{row}\nsleep 5 &"), *edition),
            "{edition:?} already refuses {row:?} with a marker: remove the entry from REJECTS_THE_LINE"
        );
    }
}

#[cfg(test)]
const REJECTS_THE_LINE: &[(&str, ShellEdition)] = &[
    ("echo $'a\\' ' & sleep 5 &", ShellEdition::Dash),
    ("echo ${v:-$'a\\'b'} & sleep 5 &", ShellEdition::Dash),
];

#[cfg(test)]
#[test]
fn the_refusal_names_the_marker_that_decided() {
    for (script, edition, token, line, column) in [
        ("sleep 5 &", ShellEdition::Bash, "&", 1, 9),
        ("sleep 5 &! ", ShellEdition::Bash, "&!", 1, 9),
        ("sleep 5 &|", ShellEdition::Bash, "&|", 1, 9),
        ("sleep 5 |& cat", ShellEdition::Ksh, "|&", 1, 9),
        ("echo hi\nsleep 5 &", ShellEdition::Bash, "&", 2, 9),
        (
            "cat <<EOF\n$(sleep 5 &)\nEOF",
            ShellEdition::Bash,
            "&",
            2,
            11,
        ),
        ("cat <<'EOF'\na & b", ShellEdition::Bash, "&", 2, 3),
    ] {
        let marker = background_marker(script, edition)
            .unwrap_or_else(|| panic!("{edition:?} refuses {script:?}"));
        assert_eq!(marker.token, token, "{script:?}");
        assert_eq!(marker.position(script), (line, column), "{script:?}");
    }
}

#[cfg(test)]
fn sample_call() -> Call<'static> {
    Call {
        task_id: "exec-test-1".into(),
        command: "run-big-command",
        title: Some("Run big command"),
        cwd: "/srv/worker-a".into(),
        timeout_ms: 300_000,
    }
}

#[cfg(test)]
fn offloaded_reply(
    status: WaitStatus,
    exit_code: Option<i32>,
    output_path: Option<String>,
) -> WaitReply {
    WaitReply {
        status,
        text: None,
        exit_code,
        signal: None,
        duration_ms: 42,
        output_path,
        output_bytes: 42_000,
        output_truncated: false,
        preview: "preview-head\npreview-tail".into(),
        preview_truncated: true,
        failure: None,
        failure_note: None,
    }
}

#[cfg(test)]
fn result_text(result: &ToolResult) -> &str {
    match &result.content {
        ToolContent::Text(text) => text.as_str(),
        ToolContent::Blocks(_) => panic!("expected text tool result"),
    }
}

#[cfg(test)]
#[test]
fn remote_offloaded_reply_keeps_absent_output_path_and_preview() {
    let absent_path = format!(
        "/nonexistent-remote-host-{}/home/.dim/exec/session-1/exec-test-1.log",
        uuid::Uuid::new_v4()
    );
    assert!(!Path::new(&absent_path).exists());
    let call = sample_call();
    let env = Some("worker-a");

    let (ok_result, ok_exit) = foreground_result(
        env,
        &call,
        &offloaded_reply(WaitStatus::Exited, Some(0), Some(absent_path.clone())),
    );
    assert!(ok_result.is_error.is_none());
    assert_eq!(ok_exit.and_then(|exit| exit.code), Some(0));
    assert_eq!(
        result_text(&ok_result),
        format!(
            "Env: worker-a\nOutput saved to: {absent_path}\nOutput bytes: 42000\n\nPreview:\npreview-head\npreview-tail"
        )
    );
    let ok_fields = ok_result.structured_content.as_ref().unwrap();
    assert_eq!(ok_fields["outputPath"], absent_path);
    assert_eq!(ok_fields["env"], "worker-a");

    let (fail_result, fail_exit) = foreground_result(
        env,
        &call,
        &offloaded_reply(WaitStatus::Exited, Some(1), Some(absent_path.clone())),
    );
    assert_eq!(fail_result.is_error, Some(true));
    assert_eq!(fail_exit.and_then(|exit| exit.code), Some(1));
    assert_eq!(
        result_text(&fail_result),
        format!(
            "Env: worker-a\nOutput saved to: {absent_path}\nOutput bytes: 42000\nCommand exited with code 1.\n\nPreview:\npreview-head\npreview-tail"
        )
    );
    assert_eq!(
        fail_result.structured_content.as_ref().unwrap()["outputPath"],
        absent_path
    );

    let mut truncated_timeout =
        offloaded_reply(WaitStatus::TimedOut, None, Some(absent_path.clone()));
    truncated_timeout.output_truncated = true;
    let (timeout_result, _) = foreground_result(env, &call, &truncated_timeout);
    assert_eq!(timeout_result.is_error, Some(true));
    assert_eq!(
        result_text(&timeout_result),
        format!(
            "Env: worker-a\nOutput saved to: {absent_path}\nOutput bytes: 42000\nOutput file truncated at {OUTPUT_FILE_BYTE_LIMIT} bytes.\nCommand timed out.\n\nPreview:\npreview-head\npreview-tail"
        )
    );
    assert_eq!(
        timeout_result.structured_content.as_ref().unwrap()["outputPath"],
        absent_path
    );

    let (cancel_result, _) = foreground_result(
        env,
        &call,
        &offloaded_reply(WaitStatus::Cancelled, None, Some(absent_path.clone())),
    );
    assert_eq!(cancel_result.is_error, Some(true));
    assert_eq!(
        result_text(&cancel_result),
        format!(
            "Env: worker-a\nOutput saved to: {absent_path}\nOutput bytes: 42000\nCommand cancelled.\n\nPreview:\npreview-head\npreview-tail"
        )
    );

    for (status, exit_code, expected_status, expected_note) in [
        (
            WaitStatus::Exited,
            Some(0),
            ExecStatus::Completed,
            "Command completed.",
        ),
        (
            WaitStatus::Exited,
            Some(1),
            ExecStatus::Failed,
            "Command exited with code 1.",
        ),
        (
            WaitStatus::TimedOut,
            None,
            ExecStatus::Failed,
            "Command timed out.",
        ),
        (
            WaitStatus::Cancelled,
            None,
            ExecStatus::Cancelled,
            "Command cancelled by user.",
        ),
    ] {
        let (exec_status, bg_result) = background_result(
            "exec-bg-1",
            env,
            &offloaded_reply(status, exit_code, Some(absent_path.clone())),
        );
        assert_eq!(exec_status, expected_status);
        assert_eq!(
            result_text(&bg_result),
            format!(
                "Env: worker-a\nOutput saved to: {absent_path}\nOutput bytes: 42000\n{expected_note}\n\nPreview:\npreview-head\npreview-tail"
            )
        );
        let fields = bg_result.structured_content.as_ref().unwrap();
        assert_eq!(fields["outputPath"], absent_path);
        assert_eq!(fields["env"], "worker-a");
    }

    let (empty_path_result, _) = foreground_result(
        env,
        &call,
        &offloaded_reply(WaitStatus::Exited, Some(0), Some(String::new())),
    );
    assert_eq!(
        result_text(&empty_path_result),
        "preview-head\npreview-tail"
    );
    assert!(
        !empty_path_result
            .structured_content
            .as_ref()
            .unwrap()
            .contains_key("outputPath")
    );
}

#[cfg(test)]
#[test]
fn local_missing_output_file_falls_back_to_preview_and_existing_file_keeps_format() {
    let missing_path = std::env::temp_dir()
        .join(format!("dim-missing-exec-{}.log", uuid::Uuid::new_v4()))
        .to_string_lossy()
        .into_owned();
    assert!(!Path::new(&missing_path).exists());
    let call = sample_call();

    for env in [None, Some(crate::environment::LOCAL_TARGET)] {
        let (ok_result, _) = foreground_result(
            env,
            &call,
            &offloaded_reply(WaitStatus::Exited, Some(0), Some(missing_path.clone())),
        );
        assert!(ok_result.is_error.is_none());
        assert_eq!(result_text(&ok_result), "preview-head\npreview-tail");
        assert!(
            !ok_result
                .structured_content
                .as_ref()
                .unwrap()
                .contains_key("outputPath")
        );

        let (fail_result, _) = foreground_result(
            env,
            &call,
            &offloaded_reply(WaitStatus::Exited, Some(2), Some(missing_path.clone())),
        );
        assert_eq!(fail_result.is_error, Some(true));
        assert_eq!(
            result_text(&fail_result),
            "preview-head\npreview-tail\n\nCommand exited with code 2."
        );
        assert!(
            !fail_result
                .structured_content
                .as_ref()
                .unwrap()
                .contains_key("outputPath")
        );

        let (bg_status, bg_result) = background_result(
            "exec-bg-local",
            env,
            &offloaded_reply(WaitStatus::Exited, Some(0), Some(missing_path.clone())),
        );
        assert_eq!(bg_status, ExecStatus::Completed);
        assert_eq!(
            result_text(&bg_result),
            "preview-head\npreview-tail\n\nCommand completed."
        );
        assert!(
            !bg_result
                .structured_content
                .as_ref()
                .unwrap()
                .contains_key("outputPath")
        );
    }

    let existing_file =
        std::env::temp_dir().join(format!("dim-existing-exec-{}.log", uuid::Uuid::new_v4()));
    std::fs::write(&existing_file, "full output\n").unwrap();
    let existing_path = existing_file.to_string_lossy().into_owned();

    let (legacy_local, _) = foreground_result(
        None,
        &call,
        &offloaded_reply(WaitStatus::Exited, Some(0), Some(existing_path.clone())),
    );
    assert_eq!(
        result_text(&legacy_local),
        format!(
            "Output saved to: {existing_path}\nOutput bytes: 42000\n\nPreview:\npreview-head\npreview-tail"
        )
    );
    assert_eq!(
        legacy_local.structured_content.as_ref().unwrap()["outputPath"],
        existing_path
    );

    let (attributed_local, _) = foreground_result(
        Some(crate::environment::LOCAL_TARGET),
        &call,
        &offloaded_reply(WaitStatus::Exited, Some(0), Some(existing_path.clone())),
    );
    assert_eq!(
        result_text(&attributed_local),
        format!(
            "Env: local\nOutput saved to: {existing_path}\nOutput bytes: 42000\n\nPreview:\npreview-head\npreview-tail"
        )
    );
    assert_eq!(
        attributed_local.structured_content.as_ref().unwrap()["outputPath"],
        existing_path
    );

    let _ = std::fs::remove_file(&existing_file);

    let inline_reply = WaitReply {
        status: WaitStatus::Exited,
        text: Some("inline-output\n".into()),
        exit_code: Some(0),
        signal: None,
        duration_ms: 10,
        output_path: Some(existing_path),
        output_bytes: 14,
        output_truncated: false,
        preview: "inline-output\n".into(),
        preview_truncated: false,
        failure: None,
        failure_note: None,
    };
    let (inline_local, _) = foreground_result(None, &call, &inline_reply);
    assert_eq!(result_text(&inline_local), "inline-output\n");
    assert!(
        !inline_local
            .structured_content
            .as_ref()
            .unwrap()
            .contains_key("outputPath")
    );

    let empty_inline_reply = WaitReply {
        text: Some(String::new()),
        exit_code: Some(1),
        output_bytes: 0,
        preview: String::new(),
        ..inline_reply
    };
    let (empty_inline_fail, _) = foreground_result(None, &call, &empty_inline_reply);
    assert_eq!(
        result_text(&empty_inline_fail),
        "Command exited with code 1."
    );
}

#[cfg(test)]
#[test]
fn start_failure_text_matches_the_stop_report() {
    let local = MountTarget::Local;
    let stopped = start_failed("the branch is closing", StopReport::Stopped, &local, false);
    assert_eq!(
        result_text(&stopped),
        "Background task could not be registered: the branch is closing. The command was stopped; retry it."
    );

    let ended = start_failed("the branch is closing", StopReport::Ended, &local, false);
    assert!(result_text(&ended).contains("The command ended"));
    assert!(result_text(&ended).contains("check its result before deciding to repeat it"));
    assert!(!result_text(&ended).contains("was stopped"));
    assert!(!result_text(&ended).contains("retry"));

    let unconfirmed = start_failed(
        "the branch is closing",
        StopReport::Unconfirmed,
        &local,
        false,
    );
    assert!(result_text(&unconfirmed).contains("may still be running"));
    assert!(!result_text(&unconfirmed).contains("was stopped"));
    assert!(!result_text(&unconfirmed).contains("retry"));

    let remote = MountTarget::remote("race").unwrap();
    let disconnected = start_failed(
        "the branch is closing",
        StopReport::Disconnected,
        &remote,
        false,
    );
    let text = result_text(&disconnected);
    assert!(text.contains("Environment `race`"));
    assert!(text.contains("its outcome is unknown"));
    assert!(text.contains("check the result before deciding to repeat it"));
    assert!(!text.contains("was stopped"));
    assert!(!text.contains("retry"));
    assert_eq!(
        disconnected.structured_content.as_ref().unwrap()["code"],
        "env_offline"
    );
}

#[cfg(test)]
fn assert_cleanup_disconnect_names_the_environment(reason: &str) {
    let remote = MountTarget::remote("race").unwrap();
    let result = start_failed(reason, StopReport::Disconnected, &remote, false);
    let text = result_text(&result);
    assert!(text.contains("Environment `race`"), "{text}");
    assert!(text.contains("its outcome is unknown"), "{text}");
    assert!(
        text.contains("check the result before deciding to repeat it"),
        "{text}"
    );
    assert!(!text.contains("was stopped"), "{text}");
}

#[cfg(test)]
#[test]
fn closing_cleanup_disconnect_keeps_the_environment() {
    assert_cleanup_disconnect_names_the_environment("the branch is closing");
}

#[cfg(test)]
#[test]
fn timeline_cleanup_disconnect_keeps_the_environment() {
    assert_cleanup_disconnect_names_the_environment("the timeline write failed");
}
