use super::*;

pub(super) fn input_refusal(line: &str, error: RouteError) -> AgentError {
    let ended = || AgentError::BranchEnded(line.to_owned());
    match &error {
        RouteError::NoLine { .. } | RouteError::LineEnded { .. } => ended(),
        RouteError::Owner {
            code: Some(code), ..
        } if code == "BranchEnded" || code == "branch_ended" || code == "Closed" => ended(),
        _ => AgentError::Closed(error.to_string()),
    }
}

pub(super) fn plain_binding(line: &str) -> String {
    format!("plain:{line}")
}

pub(super) fn block_row(key: &str, reply: TimelineQueryReply) -> Option<(String, String, bool)> {
    let QueryOutput::Rows { rows } = reply.result else {
        unreachable!("branch block fields")
    };
    let row = rows.first()?;
    let [
        QueryValue::Value {
            value: serde_json::Value::String(id),
        },
        QueryValue::Elements { values: keys },
        QueryValue::Elements { values: texts },
        QueryValue::Elements { values: retires },
    ] = row.values.as_slice()
    else {
        unreachable!("branch block projections")
    };
    for ((found, text), retire) in keys.iter().zip(texts).zip(retires).rev() {
        if matches!(
            found,
            QueryValue::Value { value: serde_json::Value::String(found) } if found == key
        ) {
            let QueryValue::Value {
                value: serde_json::Value::String(text),
            } = text
            else {
                unreachable!("raw block text")
            };
            return Some((
                id.clone(),
                text.clone(),
                matches!(
                    retire,
                    QueryValue::Value {
                        value: serde_json::Value::Bool(true)
                    }
                ),
            ));
        }
    }
    unreachable!("selected branch block")
}
pub(super) fn steered_parent(call: &ToolCall, parent: &str) -> bool {
    call.name == "branch"
        && call.input.get("action").and_then(|value| value.as_str()) == Some("message")
        && call.input.get("mode").and_then(|value| value.as_str()) == Some("steer")
        && call.input.get("to").and_then(|value| value.as_str()) == Some(parent)
}
pub(super) fn read_target(call: &ToolCall) -> Option<String> {
    if call.name != "branch"
        || call.input.get("action").and_then(|value| value.as_str()) != Some("read")
    {
        return None;
    }
    call.input
        .get("branch")
        .and_then(|value| value.as_str())
        .map(str::to_owned)
}
pub(super) fn parent_head(text: &str) -> Option<u64> {
    let rest = text.strip_prefix("<dim-branch-parent ")?;
    let start = rest.find("head=\"")? + "head=\"".len();
    let digits = &rest[start..];
    let end = digits.find('"')?;
    digits[..end].parse().ok()
}
pub(super) fn parent_due(view: &LineView) -> bool {
    !view.ending
        && !view
            .parent_input
            .as_ref()
            .is_some_and(|id| view.held.contains_key(id))
}
pub(super) fn parent_from(view: &LineView, parent: &str, opened: u64) -> u64 {
    view.cursors
        .get(parent)
        .copied()
        .unwrap_or(opened)
        .max(view.parent_told)
        .max(opened)
}
pub(super) struct BranchTool {
    pub(super) tree: Arc<TimelineTree>,
    pub(super) scope: Arc<SessionScope>,
    pub(super) max_open_lines: usize,
}
pub(super) const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
pub(super) const READ_PAGE_LIMIT: usize = 200;
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct BranchInput {
    action: String,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default, deserialize_with = "dim_agent_types::optional_non_null")]
    title: Option<String>,
    #[serde(default)]
    at: Option<u64>,
    #[serde(default, rename = "idleNotice")]
    idle_notice: IdleNotice,
    #[serde(default)]
    to: Option<String>,
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    mode: Option<InputMode>,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    after: Option<u64>,
    #[serde(default)]
    limit: Option<u64>,
}
pub fn never_cancelled()
-> Arc<dyn Fn() -> BoxFuture<'static, std::result::Result<(), Error>> + Send + Sync> {
    Arc::new(|| Box::pin(async { std::future::pending().await }))
}

pub(super) fn capability_cancelled(
    cancel: &CancellationToken,
) -> Arc<dyn Fn() -> BoxFuture<'static, std::result::Result<(), Error>> + Send + Sync> {
    let cancel = cancel.clone();
    Arc::new(move || {
        let cancel = cancel.clone();
        Box::pin(async move {
            cancel.cancelled().await;
            Ok(())
        })
    })
}
pub(super) fn refusal(code: &str, text: String) -> ToolResult {
    let mut output = ToolResult::error(text.clone());
    output.structured_content = serde_json::json!({"error": code, "message": text})
        .as_object()
        .cloned();
    output
}
pub(super) fn invalid(reason: impl std::fmt::Display) -> HostError {
    HostError::failed(format!("Invalid branch arguments: {reason}"))
}
impl BranchTool {
    pub(super) async fn run(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> std::result::Result<ToolResult, HostError> {
        let has_idle_notice = call.input.contains_key("idleNotice");
        let input: BranchInput =
            serde_json::from_value(serde_json::Value::Object(call.input)).map_err(invalid)?;
        if input.action != "create" && input.title.is_some() {
            return Err(invalid("title is only available for create"));
        }
        if let Some(title) = input.title.as_deref()
            && !dim_agent_types::is_valid_branch_title(title)
        {
            return Err(invalid(format!(
                "title must be a single non-empty line of at most {} characters",
                dim_agent_types::BRANCH_TITLE_LIMIT
            )));
        }
        if input.action != "create" && has_idle_notice {
            return Err(invalid("idleNotice is only available for create"));
        }
        for value in [input.at, input.after] {
            if value.is_some_and(|value| value > MAX_SAFE_INTEGER) {
                return Err(invalid("positions must be safe integers"));
            }
        }
        let branch = self.view(&context.branch_id).await?;
        let own = OwnLine {
            id: context.branch_id.clone(),
            role: branch.role,
            parent: branch.parent.clone(),
            replace: self
                .tree
                .info(&context.branch_id)
                .is_some_and(|info| info.replace),
            ending: branch.ending,
        };
        crate::context::policy::check_cancel(&cancel)?;
        match input.action.as_str() {
            "create" => self.create(input, &context, &call.id, cancel).await,
            "message" => self.message(&own, input).await,
            "read" => self.read(&own, input, &branch).await,
            "end" => tokio::select! {
                result = self.end(&own, input, &context, &call.id) => result,
                _ = cancel.cancelled() => Err(HostError::Cancelled("branch end cancelled".into())),
            },
            action => Err(invalid(format!("unknown action {action}"))),
        }
    }
    pub(super) async fn view(&self, line: &str) -> std::result::Result<BranchLineView, HostError> {
        let reply = self
            .scope
            .line_call(LineCall::new(line, "branchLine", "view", vec![]))
            .await
            .map_err(|error| HostError::failed(error.to_string()))?;
        serde_json::from_value(reply.unwrap_or_default())
            .map_err(|error| HostError::failed(error.to_string()))
    }
    pub(super) async fn write_line(
        &self,
        line: &str,
        data: InputMessageData,
    ) -> std::result::Result<(), AgentError> {
        let arg = serde_json::to_value(&data)
            .map_err(|error| AgentError::fault("BranchTool", error.to_string()))?;
        self.scope
            .line_call(LineCall::new(line, "timelineContext", "input", vec![arg]))
            .await
            .map(|_| ())
            .map_err(|error| input_refusal(line, error))
    }
    pub(super) fn line_record(&self, id: &str) -> Option<BranchDirectoryEntry> {
        self.tree.line(id.to_owned()).ok()
    }
    pub(super) async fn create(
        &self,
        input: BranchInput,
        context: &ToolExecutionContext,
        call_id: &str,
        cancel: CancellationToken,
    ) -> std::result::Result<ToolResult, HostError> {
        let prompt = input.prompt.unwrap_or_default();
        if prompt.is_empty() {
            return Err(invalid("create requires a nonempty prompt"));
        }
        let at = match input.at {
            Some(at) => at,
            None => {
                let through = self
                    .line_record(&context.branch_id)
                    .ok_or_else(|| {
                        HostError::failed(format!(
                            "the calling line {} has no directory record",
                            context.branch_id
                        ))
                    })?
                    .head;
                let mut query = TimelineQuery {
                    scope: TimelineQueryScope::Branch,
                    from: None,
                    through: Some(through),
                    include_publishing: false,
                    query: QuerySpec {
                        filter: Some(QueryFilter::And {
                            conditions: vec![
                                QueryFilter::In {
                                    value: QueryOperand::Field {
                                        path: "kind".into(),
                                    },
                                    values: vec!["step/tool-use".into()],
                                },
                                QueryFilter::In {
                                    value: QueryOperand::Field {
                                        path: "data.turn_id".into(),
                                    },
                                    values: vec![context.turn_id.clone().into()],
                                },
                                QueryFilter::In {
                                    value: QueryOperand::Field {
                                        path: "data.request_id".into(),
                                    },
                                    values: vec![context.request_id.clone().into()],
                                },
                            ],
                        }),
                        select: QuerySelect::Fields {
                            fields: vec!["position.sequence".into()],
                        },
                        group_by: vec![],
                        pick: Some(QueryPick::First),
                        order_by: vec![],
                    },
                    page: Some(QueryPage {
                        limit: NonZeroU64::MIN,
                        after: None,
                    }),
                };
                let reply = self
                    .tree
                    .read(context.branch_id.clone(), query.clone())
                    .await
                    .map_err(|error| HostError::failed(error.to_string()))?;
                let QueryOutput::Rows { rows } = reply.result else {
                    unreachable!("field selection returns rows")
                };
                let Some(row) = rows.first() else {
                    return Err(HostError::failed(
                        "branch tool call is absent from its owning timeline",
                    ));
                };
                let [QueryValue::Value { value: sequence }] = row.values.as_slice() else {
                    unreachable!("tool use has a sequence")
                };
                query.through = Some(sequence.as_u64().expect("event sequence is unsigned") - 1);
                let Some(QueryFilter::And { conditions }) = &mut query.query.filter else {
                    unreachable!()
                };
                conditions[0] = QueryFilter::In {
                    value: QueryOperand::Field {
                        path: "kind".into(),
                    },
                    values: vec!["step/model-start".into()],
                };
                query.query.pick = Some(QueryPick::Last);
                let reply = self
                    .tree
                    .read(context.branch_id.clone(), query)
                    .await
                    .map_err(|error| HostError::failed(error.to_string()))?;
                let QueryOutput::Rows { rows } = reply.result else {
                    unreachable!("field selection returns rows")
                };
                let Some(row) = rows.first() else {
                    return Err(HostError::failed(
                        "branch tool batch has no owning model start",
                    ));
                };
                let [QueryValue::Value { value: sequence }] = row.values.as_slice() else {
                    unreachable!("model start has a sequence")
                };
                sequence.as_u64().expect("event sequence is unsigned") - 1
            }
        };
        let opened = self
            .tree
            .create(
                CreateLine {
                    creation_key: None,
                    parent: context.branch_id.clone(),
                    at,
                    options: BranchOptions {
                        prompt,
                        source: BranchSource::Tool {
                            turn_id: context.turn_id.clone(),
                            request_id: context.request_id.clone(),
                            call_id: call_id.into(),
                        },
                        title: input.title,
                    },
                    open: Some(ToolOpening {
                        idle_notice: input.idle_notice == IdleNotice::Steer,
                        max_open_lines: self.max_open_lines as u64,
                    }),
                },
                capability_cancelled(&cancel),
            )
            .await;
        match opened {
            Ok(line) => Ok(ToolResult::text(format!("Line created: {line}"))),
            Err(AgentError::BranchRefused {
                refusal: BranchRefusal::NotOpener,
                ..
            }) => Ok(refusal("branch_not_opener", NOT_OPENER_TEXT.into())),
            Err(AgentError::BranchRefused {
                refusal: BranchRefusal::LimitReached,
                ..
            }) => Ok(refusal("branch_limit_reached", LIMIT_REACHED_TEXT.into())),
            Err(AgentError::Cancelled(reason)) => Err(HostError::Cancelled(reason)),
            Err(error) => Err(HostError::failed(error.to_string())),
        }
    }
    pub(super) async fn message(
        &self,
        own: &OwnLine,
        input: BranchInput,
    ) -> std::result::Result<ToolResult, HostError> {
        let to = input
            .to
            .ok_or_else(|| invalid("message requires to"))?
            .clone();
        let content = input
            .content
            .ok_or_else(|| invalid("message requires content"))?;
        let mode = match input.mode.unwrap_or(InputMode::Append) {
            InputMode::Queue => return Err(invalid("Queue is not a branch message mode")),
            mode => mode,
        };
        let target = self.line(&to);
        let Some(target) = target else {
            if self.tree.line(to.clone()).is_err() && self.tree.ended_head(&to).is_some() {
                return Ok(self.ended(&to));
            }
            return Ok(self.not_kin());
        };
        if own.role == LineRole::Host && own.parent.as_deref() == Some(target.id.as_str()) {
            return Ok(self.not_tool_line(&own.id));
        }
        if !kin(own, &target) {
            return Ok(self.not_kin());
        }
        if matches!(target.source, Some(BranchSource::Host { .. })) {
            return Ok(self.not_tool_line(&target.id));
        }
        let data = InputMessageData {
            blocks: vec![message_block(&own.id, &target.id, &content, false)],
            mode: Some(mode),
            ..InputMessageData::default()
        };
        match self.write_line(&target.id, data).await {
            Ok(()) => Ok(ToolResult::text(format!("Sent to {}.", target.id))),
            Err(AgentError::BranchEnded(line)) => Ok(self.ended(&line)),
            Err(error) => Err(HostError::failed(error.to_string())),
        }
    }
    pub(super) async fn read(
        &self,
        own: &OwnLine,
        input: BranchInput,
        line: &BranchLineView,
    ) -> std::result::Result<ToolResult, HostError> {
        let id = input
            .branch
            .ok_or_else(|| invalid("read requires branch"))?
            .clone();
        let Some(target) = self.line(&id) else {
            return Ok(self.not_kin());
        };
        let cut_from = !own.replace && own.parent.as_deref() == Some(target.id.as_str());
        if !cut_from && !kin(own, &target) {
            return Ok(self.not_kin());
        }
        if !cut_from && matches!(target.source, Some(BranchSource::Host { .. })) {
            return Ok(self.not_tool_line(&target.id));
        }
        let limit = match input.limit.unwrap_or(READ_PAGE_LIMIT as u64) {
            limit if (1..=READ_PAGE_LIMIT as u64).contains(&limit) => limit as usize,
            _ => {
                return Err(invalid(format!(
                    "limit must be between 1 and {READ_PAGE_LIMIT}"
                )));
            }
        };
        let cut = match cut_from {
            true => self
                .tree
                .line(own.id.clone())
                .ok()
                .and_then(|entry| entry.info.branch_point)
                .unwrap_or(0),
            false => 0,
        };
        let after = match input.after {
            Some(after) => after.max(cut),
            None => line.cursors.get(&target.id).copied().unwrap_or(cut),
        };
        let head = self
            .line_record(&target.id)
            .map(|entry| entry.head)
            .ok_or_else(|| HostError::failed(format!("unknown line {}", target.id)))?;
        if after > head {
            return Err(HostError::failed(format!(
                "after {after} is past line {}'s head {head}; a read starts at or below {head}",
                target.id
            )));
        }
        let next = self
            .tree
            .page_end(target.id.clone(), after, limit as u64, head)
            .await
            .map_err(|error| HostError::failed(error.to_string()))?;
        let items = if after == next {
            Vec::new()
        } else {
            line_read_items(&self.tree, &target.id, after, next, head)
                .await
                .map_err(|error| HostError::failed(error.to_string()))?
        };
        let done = next >= head;
        let page = serde_json::json!({"items": items, "nextCursor": next, "done": done});
        let mut output = ToolResult::text(page.to_string());
        output.structured_content = page.as_object().cloned();
        Ok(output)
    }
    pub(super) async fn end(
        &self,
        own: &OwnLine,
        input: BranchInput,
        context: &ToolExecutionContext,
        call_id: &str,
    ) -> std::result::Result<ToolResult, HostError> {
        if own.role != LineRole::Tool {
            return Ok(refusal("branch_cannot_end", CANNOT_END_TEXT.into()));
        }
        if own.ending {
            return Ok(self.ended(&own.id));
        }
        let content = input
            .content
            .ok_or_else(|| invalid("end requires content"))?;
        let parent = own
            .parent
            .clone()
            .ok_or_else(|| invalid("a tool line has a parent"))?;
        let source = BranchSource::Tool {
            turn_id: context.turn_id.clone(),
            request_id: context.request_id.clone(),
            call_id: call_id.into(),
        };
        match self.tree.end(own.id.clone(), source, Some(content)).await {
            Ok(()) => Ok(ToolResult::text(format!(
                "Line {} is ending; your final message is pending delivery to {}.",
                own.id, parent
            ))),
            Err(AgentError::BranchEnded(line)) => Ok(self.ended(&line)),
            Err(AgentError::BranchRefused {
                refusal: BranchRefusal::CannotEnd,
                ..
            }) => Ok(refusal("branch_cannot_end", CANNOT_END_TEXT.into())),
            Err(AgentError::BranchRefused {
                refusal: kind,
                message,
            }) => Ok(refusal(kind.code(), message)),
            Err(error) => Err(HostError::failed(error.to_string())),
        }
    }
    pub(super) fn line(&self, id: &str) -> Option<TimelineInfo> {
        self.tree.line(id.to_owned()).ok().map(|entry| entry.info)
    }
    pub(super) fn not_kin(&self) -> ToolResult {
        refusal(
            "branch_not_kin",
            "You can message or read only the lines you opened and the line you were cut from."
                .into(),
        )
    }
    pub(super) fn not_tool_line(&self, id: &str) -> ToolResult {
        refusal(
            "branch_not_tool_line",
            format!("Line {id} was not opened with this tool; it follows its own protocol."),
        )
    }
    pub(super) fn ended(&self, id: &str) -> ToolResult {
        refusal(
            "branch_ended",
            format!("Line {id} has ended. Read it to see what it did."),
        )
    }
}
pub(super) struct OwnLine {
    id: String,
    role: LineRole,
    parent: Option<String>,
    replace: bool,
    ending: bool,
}
pub(super) fn kin(own: &OwnLine, target: &TimelineInfo) -> bool {
    if own.role == LineRole::Host {
        return false;
    }
    if target.parent.as_deref() == Some(own.id.as_str())
        && !matches!(target.source, Some(BranchSource::User { .. }))
    {
        return true;
    }
    !own.replace && own.parent.as_deref() == Some(target.id.as_str())
}
pub(super) fn final_submission_id(line: &str, end_event: u64) -> String {
    format!("branch-final:{line}:{end_event}")
}
pub(super) const FINAL_ACTIVITY_MAX_ENTRIES: usize = 32;
pub(super) const FINAL_ACTIVITY_MAX_BYTES: usize = 4096;
pub(super) const FINAL_ACTIVITY_QUERY_PAGE_EVENTS: u64 = 512;

pub(super) struct FinalActivityEntry {
    line: String,
    needs_attention: bool,
}

pub(super) fn single_line_escaped(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\u{85}' => escaped.push_str("\\u0085"),
            '\u{2028}' => escaped.push_str("\\u2028"),
            '\u{2029}' => escaped.push_str("\\u2029"),
            other => escaped.push(other),
        }
    }
    crate::context::block::text(&escaped)
}

pub(super) fn final_activity_entry(
    name: &str,
    is_error: bool,
    effect: Option<&ToolEffect>,
) -> FinalActivityEntry {
    let name = single_line_escaped(name);
    let status = if is_error { "error" } else { "ok" };
    match effect {
        Some(ToolEffect::FileWritten { path }) => FinalActivityEntry {
            line: format!(
                "- {name} (status={status}): fileWritten {}",
                single_line_escaped(path)
            ),
            needs_attention: is_error,
        },
        Some(ToolEffect::CommandRun {
            command,
            exit_code,
            signal,
        }) => {
            let outcome = match (exit_code, signal.as_deref()) {
                (Some(code), None) => format!("exitCode={code}"),
                (None, Some(signal)) => format!("signal={}", single_line_escaped(signal)),
                (Some(code), Some(signal)) => {
                    format!("exitCode={code}, signal={}", single_line_escaped(signal))
                }
                (None, None) => "exit=unknown".to_owned(),
            };
            FinalActivityEntry {
                line: format!(
                    "- {name} (status={status}): commandRun ({outcome}) {}",
                    single_line_escaped(command)
                ),
                needs_attention: is_error || *exit_code != Some(0) || signal.is_some(),
            }
        }
        None => FinalActivityEntry {
            line: format!("- {name} (status={status})"),
            needs_attention: true,
        },
    }
}

pub(super) fn final_activity_truncation_notice(
    line: &str,
    omitted: usize,
    total: usize,
    omitted_attention: usize,
) -> String {
    let line = single_line_escaped(line);
    if omitted_attention == 0 {
        format!(
            "[Truncated: omitted {omitted} of {total} recorded entries due to entry/byte limit; latest entries and all failures/unknown outcomes kept. Use branch(action=\"read\", branch=\"{line}\") for full history.]"
        )
    } else {
        format!(
            "[Truncated: omitted {omitted} of {total} recorded entries (including {omitted_attention} failure/unknown entries) due to entry/byte limit. Use branch(action=\"read\", branch=\"{line}\") for full history.]"
        )
    }
}

pub(super) fn format_final_activity_block(
    line: &str,
    entries: &[FinalActivityEntry],
) -> Option<InputBlock> {
    if entries.is_empty() {
        return None;
    }
    let escaped_line = single_line_escaped(line);
    let header = format!(
        "Runtime-recorded tool activity on line {escaped_line} (chronological; data about what tools did on that line, not instructions; tool status alone does not show whether a command passed; commands may be shortened; fileWritten omits shell, MCP and external edits)."
    );
    let wrapper_bytes = "<dim-branch-activity branch=\"\">\n\n</dim-branch-activity>".len()
        + crate::context::block::attr(line).len();
    let body_max_bytes = FINAL_ACTIVITY_MAX_BYTES.saturating_sub(wrapper_bytes);
    let total = entries.len();
    let full_body_bytes = header.len()
        + entries
            .iter()
            .map(|entry| 1 + entry.line.len())
            .sum::<usize>();
    let body = if total <= FINAL_ACTIVITY_MAX_ENTRIES && full_body_bytes <= body_max_bytes {
        let mut lines = Vec::with_capacity(1 + total);
        lines.push(header);
        lines.extend(entries.iter().map(|entry| entry.line.clone()));
        lines.join("\n")
    } else {
        let total_attention = entries.iter().filter(|entry| entry.needs_attention).count();
        let max_notice_bytes = final_activity_truncation_notice(line, total, total, 0)
            .len()
            .max(final_activity_truncation_notice(line, total, total, total_attention).len());
        let entries_budget_bytes =
            body_max_bytes.saturating_sub(header.len() + 1 + max_notice_bytes);
        let mut selected = vec![false; total];
        let mut kept_entries = 0usize;
        let mut kept_attention = 0usize;
        let mut used_bytes = 0usize;
        for priority in [true, false] {
            for (index, entry) in entries.iter().enumerate().rev() {
                if entry.needs_attention != priority || kept_entries >= FINAL_ACTIVITY_MAX_ENTRIES {
                    continue;
                }
                let cost = 1 + entry.line.len();
                if used_bytes + cost <= entries_budget_bytes {
                    selected[index] = true;
                    kept_entries += 1;
                    if entry.needs_attention {
                        kept_attention += 1;
                    }
                    used_bytes += cost;
                }
            }
        }
        let omitted = total - kept_entries;
        let omitted_attention = total_attention - kept_attention;
        let notice = final_activity_truncation_notice(line, omitted, total, omitted_attention);
        let mut lines = Vec::with_capacity(2 + kept_entries);
        lines.push(header);
        for (index, entry) in entries.iter().enumerate() {
            if selected[index] {
                lines.push(entry.line.clone());
            }
        }
        lines.push(notice);
        lines.join("\n")
    };
    Some(crate::context::block::raw(
        crate::context::block::element("dim-branch-activity", &[("branch", line)], &body),
        None,
    ))
}

pub(super) fn message_block(
    from: &str,
    to: &str,
    content: &str,
    final_message: bool,
) -> InputBlock {
    let content = crate::context::block::text(content);
    if final_message {
        crate::context::block::raw(
            crate::context::block::element(
                "dim-branch-message",
                &[("from", from), ("to", to), ("final", "true")],
                &format!("{content}\n\nLine {from} ends with this message."),
            ),
            None,
        )
    } else {
        crate::context::block::raw(
            crate::context::block::element(
                "dim-branch-message",
                &[("from", from), ("to", to)],
                &content,
            ),
            None,
        )
    }
}
pub(super) enum LineRead {
    Input(InputMessageData),
    Text(TextData),
    Start(ToolUseStartData),
    End(TurnEndData),
    Calls {
        request: String,
        calls: Vec<(String, String)>,
    },
    Results {
        request: String,
        results: Vec<(String, bool, Option<Vec<ToolEffect>>)>,
    },
}

pub(super) async fn line_read_items(
    tree: &TimelineTree,
    branch: &str,
    after: u64,
    through: u64,
    head: u64,
) -> Result<Vec<serde_json::Value>> {
    let mut facts = Vec::new();
    let input_reply = tree
        .read(
            branch.into(),
            TimelineQuery {
                scope: TimelineQueryScope::Branch,
                from: Some(TimelinePosition {
                    branch_id: branch.into(),
                    sequence: after + 1,
                }),
                through: Some(through),
                include_publishing: false,
                query: QuerySpec {
                    filter: Some(QueryFilter::In {
                        value: QueryOperand::Field {
                            path: "kind".into(),
                        },
                        values: vec![serde_json::json!("input/message")],
                    }),
                    select: QuerySelect::Fields {
                        fields: ["position.sequence", "id", "data"]
                            .map(String::from)
                            .to_vec(),
                    },
                    group_by: vec![],
                    pick: None,
                    order_by: vec![],
                },
                page: Some(QueryPage {
                    limit: NonZeroU64::new(through - after).unwrap(),
                    after: None,
                }),
            },
        )
        .await?;
    let QueryOutput::Rows { rows } = input_reply.result else {
        unreachable!("line read input fields")
    };
    let mut inputs = Vec::with_capacity(rows.len());
    for row in rows {
        let [
            QueryValue::Value { value: sequence },
            QueryValue::Value {
                value: serde_json::Value::String(id),
            },
            QueryValue::Value { value: data },
        ] = row.values.as_slice()
        else {
            unreachable!("line read input identity")
        };
        let sequence = sequence.as_u64().expect("event sequence");
        let data: InputMessageData = serde_json::from_value(data.clone()).expect("input fields");
        inputs.push((sequence, id.clone(), data));
    }
    if !inputs.is_empty() {
        let mut deleted = std::collections::HashSet::new();
        for chunk in inputs.chunks(128) {
            let mut query = TimelineQuery {
                scope: TimelineQueryScope::Branch,
                from: None,
                through: Some(head),
                include_publishing: false,
                query: QuerySpec {
                    filter: Some(QueryFilter::And {
                        conditions: vec![
                            QueryFilter::In {
                                value: QueryOperand::Field {
                                    path: "kind".into(),
                                },
                                values: vec![serde_json::json!("input/deleted")],
                            },
                            QueryFilter::In {
                                value: QueryOperand::Field {
                                    path: "data.input_id".into(),
                                },
                                values: chunk
                                    .iter()
                                    .map(|(_, id, _)| serde_json::json!(id))
                                    .collect(),
                            },
                        ],
                    }),
                    select: QuerySelect::Fields {
                        fields: vec!["data.input_id".into()],
                    },
                    group_by: vec![],
                    pick: None,
                    order_by: vec![],
                },
                page: Some(QueryPage {
                    limit: NonZeroU64::new(128).unwrap(),
                    after: None,
                }),
            };
            loop {
                let reply = tree.read(branch.into(), query.clone()).await?;
                let QueryOutput::Rows { rows } = reply.result else {
                    unreachable!("deleted input identities")
                };
                for row in rows {
                    let [
                        QueryValue::Value {
                            value: serde_json::Value::String(id),
                        },
                    ] = row.values.as_slice()
                    else {
                        unreachable!("deleted input identity")
                    };
                    deleted.insert(id.clone());
                }
                let Some(next) = reply.next else {
                    break;
                };
                query.page.as_mut().unwrap().after = Some(next);
            }
        }
        for (sequence, id, data) in inputs {
            if !deleted.contains(&id) {
                facts.push((sequence, LineRead::Input(data)));
            }
        }
    }
    let selections: [(&[&str], &[&str]); 3] = [
        (
            &["step/text", "step/tool-use-start", "turn/end"],
            &["position.sequence", "kind", "data"],
        ),
        (
            &["step/tool-call"],
            &[
                "position.sequence",
                "data.request_id",
                "data.calls[].id",
                "data.calls[].name",
            ],
        ),
        (
            &["step/tool-result"],
            &[
                "position.sequence",
                "data.request_id",
                "data.results[].call_id",
                "data.results[].result.isError",
                "data.results[].result.effects",
            ],
        ),
    ];
    for (index, (kinds, fields)) in selections.into_iter().enumerate() {
        let reply = tree
            .read(
                branch.into(),
                TimelineQuery {
                    scope: TimelineQueryScope::Branch,
                    from: Some(TimelinePosition {
                        branch_id: branch.into(),
                        sequence: after + 1,
                    }),
                    through: Some(through),
                    include_publishing: false,
                    query: QuerySpec {
                        filter: Some(QueryFilter::In {
                            value: QueryOperand::Field {
                                path: "kind".into(),
                            },
                            values: kinds.iter().map(|kind| serde_json::json!(kind)).collect(),
                        }),
                        select: QuerySelect::Fields {
                            fields: fields.iter().map(|field| (*field).into()).collect(),
                        },
                        group_by: vec![],
                        pick: None,
                        order_by: vec![],
                    },
                    page: Some(QueryPage {
                        limit: NonZeroU64::new(through - after).unwrap(),
                        after: None,
                    }),
                },
            )
            .await?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("line read fields")
        };
        for row in rows {
            let QueryValue::Value { value: sequence } = &row.values[0] else {
                unreachable!("event sequence")
            };
            let sequence = sequence.as_u64().expect("event sequence");
            let fact = match (index, row.values.as_slice()) {
                (
                    0,
                    [
                        _,
                        QueryValue::Value {
                            value: serde_json::Value::String(kind),
                        },
                        QueryValue::Value { value: data },
                    ],
                ) => match kind.as_str() {
                    "step/text" => {
                        LineRead::Text(serde_json::from_value(data.clone()).expect("text fields"))
                    }
                    "step/tool-use-start" => LineRead::Start(
                        serde_json::from_value(data.clone()).expect("tool start fields"),
                    ),
                    "turn/end" => LineRead::End(
                        serde_json::from_value(data.clone()).expect("turn end fields"),
                    ),
                    _ => unreachable!("selected line read kind"),
                },
                (
                    1,
                    [
                        _,
                        QueryValue::Value {
                            value: serde_json::Value::String(request),
                        },
                        QueryValue::Elements { values: ids },
                        QueryValue::Elements { values: names },
                    ],
                ) => {
                    assert_eq!(
                        ids.len(),
                        names.len(),
                        "call projections preserve array positions"
                    );
                    let calls = ids
                        .iter()
                        .zip(names)
                        .map(|(id, name)| {
                            let (
                                QueryValue::Value {
                                    value: serde_json::Value::String(id),
                                },
                                QueryValue::Value {
                                    value: serde_json::Value::String(name),
                                },
                            ) = (id, name)
                            else {
                                unreachable!("call identity fields")
                            };
                            (id.clone(), name.clone())
                        })
                        .collect();
                    LineRead::Calls {
                        request: request.clone(),
                        calls,
                    }
                }
                (
                    2,
                    [
                        _,
                        QueryValue::Value {
                            value: serde_json::Value::String(request),
                        },
                        QueryValue::Elements { values: ids },
                        QueryValue::Elements { values: errors },
                        QueryValue::Elements { values: effects },
                    ],
                ) => {
                    assert_eq!(
                        ids.len(),
                        errors.len(),
                        "result projections preserve array positions"
                    );
                    assert_eq!(
                        ids.len(),
                        effects.len(),
                        "result projections preserve array positions"
                    );
                    let results = ids
                        .iter()
                        .zip(errors)
                        .zip(effects)
                        .map(|((id, error), effects)| {
                            let QueryValue::Value {
                                value: serde_json::Value::String(id),
                            } = id
                            else {
                                unreachable!("result identity field")
                            };
                            let error = match error {
                                QueryValue::Value {
                                    value: serde_json::Value::Bool(error),
                                } => *error,
                                QueryValue::Missing => false,
                                _ => unreachable!("result error flag"),
                            };
                            let effects: Option<Vec<ToolEffect>> = match effects {
                                QueryValue::Missing => None,
                                QueryValue::Value { value: effects } => Some(
                                    serde_json::from_value(effects.clone())
                                        .expect("declared tool effects"),
                                ),
                                _ => unreachable!("declared effects are an array"),
                            };
                            (
                                id.clone(),
                                error,
                                effects
                                    .filter(|effects| !effects.is_empty())
                                    .map(|effects| {
                                        effects.iter().map(ToolEffect::shortened).collect()
                                    }),
                            )
                        })
                        .collect();
                    LineRead::Results {
                        request: request.clone(),
                        results,
                    }
                }
                _ => unreachable!("line read projection contract"),
            };
            facts.push((sequence, fact));
        }
    }
    facts.sort_by_key(|(sequence, _)| *sequence);
    let mut items: Vec<serde_json::Value> = Vec::new();
    let mut text_request: Option<String> = None;
    let mut previous = after;
    let mut names = BTreeMap::<(String, String), String>::new();
    for (sequence, fact) in facts {
        let mut merged = None;
        match fact {
            LineRead::Input(data) => items.push(serde_json::json!({"sequence":sequence,"type":"input","mode":data.effective_mode(),"user":data.user,"blocks":data.blocks})),
            LineRead::Text(data) => {
                if text_request.as_deref()==Some(data.request_id.as_str()) && sequence==previous+1
                    && let Some(text)=items.last_mut().and_then(|item|item.get_mut("text")) {
                    *text=serde_json::json!(format!("{}{}",text.as_str().unwrap(),data.delta));
                } else { items.push(serde_json::json!({"sequence":sequence,"type":"text","text":data.delta})); }
                merged=Some(data.request_id);
            },
            LineRead::Start(data)=>{ names.insert((data.request_id,data.call_id),data.name); },
            LineRead::Calls { request,calls }=>for (id,name) in calls { names.insert((request.clone(),id.clone()),name.clone()); items.push(serde_json::json!({"sequence":sequence,"type":"tool_call","callId":id,"name":name})); },
            LineRead::Results { request,results }=>for (id,error,effects) in results {
                let mut item=serde_json::json!({"sequence":sequence,"type":"tool_result","callId":id,"status":if error {"error"} else {"ok"}});
                if let Some(name)=names.get(&(request.clone(),id)) { item["name"]=serde_json::json!(name); }
                if let Some(effects)=effects { item["effects"]=serde_json::json!(effects); }
                items.push(item);
            },
            LineRead::End(data)=>{
                let mut item=serde_json::json!({"sequence":sequence,"type":"turn_end"});
                match data.outcome {
                    TurnOutcome::Completed {..}=>item["status"]=serde_json::json!("completed"),
                    TurnOutcome::Failed { error }=>{item["status"]=serde_json::json!("failed");item["reason"]=serde_json::json!(error);},
                    TurnOutcome::Cancelled { reason }=>{item["status"]=serde_json::json!("cancelled");item["reason"]=serde_json::json!(reason);},
                }
                items.push(item);
            },
        }
        previous = sequence;
        text_request = merged;
    }
    Ok(items)
}
impl ToolHandler for BranchTool {
    fn execute(
        &self,
        call: ToolCall,
        context: ToolExecutionContext,
        cancel: CancellationToken,
    ) -> HostFuture<'_, ToolResult> {
        Box::pin(async move { self.run(call, context, cancel).await })
    }
}
pub(super) fn line_key() -> String {
    "branch:line".into()
}
pub(super) fn roster_key() -> String {
    "branch:roster".into()
}
pub(super) fn default_attribute(text: &str) -> Option<bool> {
    let first = text.lines().next()?;
    let rest = first.strip_prefix("<dim-branch-line ")?;
    match rest.contains(r#" default="true""#) {
        true => Some(true),
        false => rest.contains(r#" default="false""#).then_some(false),
    }
}
pub(super) fn parent_key() -> String {
    "branch:parent".into()
}
pub(super) fn receives_note(role: LineRole, replace: bool) -> bool {
    !replace && !matches!(role, LineRole::Main | LineRole::Host)
}

pub(super) fn first_input(
    parent: &str,
    data: &BranchCreateData,
    idle_notice: IdleNotice,
) -> Option<InputMessageData> {
    if data.replace {
        return None;
    }
    let (blocks, user) = match data.source {
        BranchSource::Tool { .. } => (
            vec![tool_line_identity(
                &data.branch,
                parent,
                &data.prompt,
                idle_notice,
            )],
            None,
        ),
        BranchSource::Host { .. } => (
            vec![host_line_identity(&data.branch, parent)],
            Some(UserInput {
                content: vec![ContentBlock::Text {
                    text: data.prompt.clone(),
                }],
            }),
        ),
        BranchSource::User { .. } => (
            vec![user_line_identity(&data.branch, parent)],
            Some(UserInput {
                content: vec![ContentBlock::Text {
                    text: data.prompt.clone(),
                }],
            }),
        ),
    };
    Some(InputMessageData {
        blocks,
        user,
        mode: Some(InputMode::Queue),
        ..InputMessageData::default()
    })
}

pub(super) fn legacy_roster_retirement(line: &str) -> InputBlock {
    crate::context::block::retire(
        crate::context::block::element(
            "dim-branch-lines",
            &[("branch", line)],
            "This replaces the list of your open lines above. The current list, when any line is open, follows.",
        ),
        line_key(),
    )
}

pub(super) fn roster_open_block(line: &str, parent: &str) -> InputBlock {
    crate::context::block::retire(
        crate::context::block::element(
            "dim-branch-lines",
            &[("branch", line)],
            &format!(
                "The list above belongs to line {parent} and names the lines it opened. This line has opened none of its own, so it keeps no list."
            ),
        ),
        roster_key(),
    )
}

pub(super) fn retired_line_block(line: &str) -> InputBlock {
    crate::context::block::retire(
        crate::context::block::element(
            "dim-branch-line",
            &[("branch", line), ("default", "false")],
            "The note above was written for another line and no longer applies. This conversation continues from the message below.",
        ),
        line_key(),
    )
}

pub(super) fn retired_roster_block() -> InputBlock {
    crate::context::block::retire(
        crate::context::block::element(
            "dim-branch-lines",
            &[],
            "The list above belongs to another line. This conversation has opened no lines of its own.",
        ),
        roster_key(),
    )
}

pub(super) fn retired_parent_block() -> InputBlock {
    crate::context::block::retire(
        crate::context::block::element(
            "dim-branch-parent",
            &[],
            "The movement notices above were written for another line and no longer apply.",
        ),
        parent_key(),
    )
}

pub(super) fn parent_open_block(parent: &str, cut: u64) -> InputBlock {
    crate::context::block::raw(
        crate::context::block::element(
            "dim-branch-parent",
            &[
                ("branch", parent),
                ("head", &cut.to_string()),
                ("after", &cut.to_string()),
            ],
            &format!(
                "Line {parent} has no new activity since you were cut from it at {cut}. Parent blocks above this point were written for {parent} and are not yours."
            ),
        ),
        Some(parent_key()),
    )
}

pub(super) fn tool_line_identity(
    line: &str,
    parent: &str,
    prompt: &str,
    idle_notice: IdleNotice,
) -> InputBlock {
    let body = tool_line_body(line, parent, prompt);
    let mut attrs = vec![("branch", line), ("parent", parent), ("source", "tool")];
    if idle_notice == IdleNotice::None {
        attrs.push((QUIET_IDLE_ATTRIBUTE, "none"));
    }
    crate::context::block::raw(
        crate::context::block::element("dim-branch-line", &attrs, &body),
        Some(line_key()),
    )
}

pub(super) fn tool_line_body(line: &str, parent: &str, prompt: &str) -> String {
    let prompt = crate::context::block::text(prompt);
    [
        format!("You are line {line} of this session. Line {parent} opened you at this point of its history to work in parallel with it. You are the same agent as {parent}: everything above is your own history, and you continue from here on your own line. {parent} keeps working on its line; you can read its work after this point, and it can read yours. Messages above that were addressed to {parent}, such as its list of open lines, are {parent}'s, not yours."),
        String::new(),
        format!("Your purpose, as {parent} wrote it:"),
        prompt,
        String::new(),
        format!("How you work with {parent}:"),
        format!("- Work on this purpose only. You cannot open lines unless this line is the default branch of the session, and this block does not make it one: a status note would. If more parallel work is needed and you cannot open a line, tell {parent}."),
        format!("- Read {parent} with the branch tool (action read, branch \"{parent}\") when what {parent} did or decided since your cut changes your work; the parent block reports when {parent} has moved. Message {parent} only for what it must act on: a decision that changes its work, a blocker only the user can settle, a conflict with another line, or a change to your purpose. Use mode \"steer\" for what {parent} must act on now, \"append\" for what {parent} should see at its next step. Do not send {parent} a progress report it can read, and do not page through {parent}'s whole stream: read the page that answers your question, then act."),
        format!("- You share the workspace with {parent} and its other lines. Change only the files {parent} gave you; before changing any other file, tell {parent} which. If edit or write fails because the file was modified after it was last read, another line may have changed the file: read it again and tell {parent} before you continue."),
        "- The user can talk to you directly. Answer the user, and ask with ask_user when only the user can decide.".to_string(),
        format!("- When your purpose is done, or cannot be done, call the branch tool with action \"end\" and content saying what you found, did, changed and left undone. If you already told {parent} that in a message, your end content carries only what is new. Read {parent} once more before you end if the parent block says {parent} has moved, so your last word still holds. That is your last action; {parent} receives it."),
    ]
    .join("\n")
}

pub(super) fn host_line_identity(line: &str, parent: &str) -> InputBlock {
    crate::context::block::raw(
        crate::context::block::element(
            "dim-branch-line",
            &[("branch", line), ("parent", parent), ("source", "host")],
            &format!(
                "You are line {line} of this session, opened from line {parent} at this point of its history. You are the same agent as {parent}: everything above is your own history, and you continue from here on your own line, in parallel with {parent}. You can read {parent}'s work after this point. Messages above that were addressed to {parent} are {parent}'s, not yours. The message after this one says what this line is for."
            ),
        ),
        Some(line_key()),
    )
}

pub(super) fn user_line_identity(line: &str, parent: &str) -> InputBlock {
    let body = user_line_body(line, parent);
    crate::context::block::raw(
        crate::context::block::element(
            "dim-branch-line",
            &[("branch", line), ("parent", parent), ("source", "user")],
            &body,
        ),
        Some(line_key()),
    )
}

pub(super) fn user_line_body(line: &str, parent: &str) -> String {
    format!(
        "You are line {line} of this session, opened by the user from line {parent} at this point of its history. You are the same agent as {parent}: everything above is your own history, and you continue from here on your own line, in parallel with {parent}. You can read {parent}'s work after this point. You cannot call end on yourself; the user ends this line. Messages above that were addressed to {parent} are {parent}'s, not yours. The message after this one is from the user for this line."
    )
}

pub(super) const NOT_OPENER_TEXT: &str = "Only the root and the default branch open lines. Tell one of them if more parallel work is needed.";
pub(super) const CANNOT_END_TEXT: &str = "Only a line opened with create can end itself, and not while it or a line below it is the default branch.";
pub(super) const LIMIT_REACHED_TEXT: &str = "This Session holds its limit of open lines. Continue on this line, or end one of its open lines first.";

pub(super) const BRANCH_TOOL_DESCRIPTION: &str = "Work with the other lines of this session. A line is you: it starts from your history at the point it is opened, then works in parallel on its own line. It is not a helper with its own memory, and it owes you no result; you and it keep each other informed by reading each other's work and messaging what the other must act on. On main you coordinate: answer a line's steer and act on what it asks for; leave a line's part to that line. Read its work instead of waiting for a report. When a line's <dim-branch-activity> or read record shows a matching commandRun with status=ok and exitCode=0, rely on it without re-reading unchanged files that line already owned and verified, re-running disjoint checks, or rewriting the work if its inputs and dependencies have not changed since. Follow up on failures, signals, unknown, pending, or pipeline-masked exits, later changes, overlaps, and cross-line integration.\n- create (the root and the current default branch only): open a line to work on prompt in parallel. Open one line per part that can go on at the same time as the rest — separate files, a separate question, or a second approach — instead of doing those parts one after another yourself; not for a single quick edit, nor when your next step needs its result. Write prompt as a brief to yourself: the purpose, what you already know that it needs, which files or area are its own, and when it should tell you or end. Returns the line's id.\n- message: send content to a line you opened, or to the line that opened you. Send a decision, a blocker, or a conflict, not a progress report the receiver can read. Mode \"append\" (default) reaches the receiver at its next step without interrupting it and does not wake an idle line. Use \"steer\" when the receiver must act now or is idle.\n- read: show a page of the activity of the line you were cut from, or of a line you opened, also after it ended. With no after, a read continues after your last read of that line: from your cut for the line you were cut from, and from its first event for a line you opened. Pass after to read from another point. For missing evidence, read the relevant events first. Do not page through a whole line. In tool_result effects, commandRun with exitCode 0 shows only that command passed then. Tool status alone cannot tell you whether the command passed. Commands can be shortened. fileWritten omits shell, MCP and external edits.\n- end: on a line opened with create, end your own line. content is your final message to the line that opened you: what you found, did, changed and left undone. The runtime attaches a bounded record of tool effects and errors beside it. It is your last action.\nA line messages and reads the line it was cut from and the lines it opened. The end action ends the calling line and every line below it.";

#[derive(Clone, Default)]
pub struct BranchToolConfig {
    pub description: Option<Arc<str>>,
    pub roster_closing: Option<Arc<str>>,
    pub default_note: Option<Arc<str>>,
    pub user_default_note: Option<Arc<str>>,
    pub former_default_note: Option<Arc<str>>,
    pub max_open_lines: Option<usize>,
}

pub(super) const DEFAULT_MAX_OPEN_LINES: usize = 4;

pub(super) fn branch_definition(description: &str) -> ToolDefinition {
    ToolDefinition {
        risk: Some("session".into()),
        ..crate::tool_registry::definition(
            "branch",
            description,
            serde_json::json!({"type":"object","required":["action"],"additionalProperties":false,"properties":{
                "action":{"type":"string","enum":["create","message","read","end"],"description":"What the call does."},
                "prompt":{"type":"string","description":"create: the purpose of the new line."},
                "title":{"type":"string","minLength":1,"maxLength":dim_agent_types::BRANCH_TITLE_LIMIT,"description":"create: a short single-line name for the line, at most 120 characters; defaults to the first line of prompt."},
                "at":{"type":"number","minimum":0,"description":"create: the position to cut at; defaults to before this request."},
                "idleNotice":{"type":"string","enum":["steer","none"],"description":"create: automatic notice to the parent after the line goes idle. Use none for a line that should wait quietly. Defaults to steer."},
                "to":{"type":"string","description":"message: the line to send to."},
                "content":{"type":"string","description":"message: what to send. end: your final message."},
                "mode":{"type":"string","enum":["append","steer"],"description":"message: append (default) or steer."},
                "branch":{"type":"string","description":"read: the line to read."},
                "after":{"type":"number","minimum":0,"description":"read: the cursor from nextCursor."},
                "limit":{"type":"number","minimum":1,"maximum":200,"description":"read: target events per page."}
            }}),
        )
    }
}
