//! External ACP turn execution, streaming block projection, and permission mapping.
//!
//! Separated from `chat.rs` so `ChatService` remains a clean facade routing default
//! conversations to the embedded Dim harness and external ACP agents here.

use crate::acp::{
    AcpPermissionDecision, AcpPermissionOption, AcpPermissionPrompt, AcpPromptOutcome,
    AcpPromptStatus, AcpSessionEvent, AcpSessionPromptRequest, compose_acp_error_summary,
    format_concise_acp_error,
};
use crate::chat::{
    AcpTurnRunner, DesktopTurn, InteractionTarget, PendingInteractionEntry,
    ToolInteractionDecision, emit_stream_snapshot,
};
use crate::llm::TokenUsage;
use crate::schema::now_ms;
use crate::sessions::{CoreEventSink, SessionService};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

fn record_acp_tape(dest: &DesktopTurn, entries: Vec<AcpTapeRecord>) {
    for tape in entries {
        let _ = dest.sessions.record_tool_tape_entry(
            &dest.sid,
            tape.kind,
            &dest.turn.request_id,
            &dest.turn.first_assistant,
            &tape.tool_call_id,
            &tape.tool_name,
            tape.status,
            tape.duration_ms,
            tape.error_summary.as_deref(),
            tape.summary.as_deref(),
        );
    }
}

pub(crate) async fn run_acp_turn(
    dest: Arc<DesktopTurn>,
    runner: AcpTurnRunner,
    pending: Arc<Mutex<HashMap<String, PendingInteractionEntry>>>,
    session: Value,
    content: Value,
    prompt: String,
    first: bool,
) {
    let message_id = &dest.turn.first_assistant;
    let state = Arc::new(Mutex::new(AcpStreamState::new()));
    let mut request = AcpSessionPromptRequest::new(
        dest.sid.clone(),
        resolve_acp_agent_id(
            session["agentId"].as_str().unwrap_or("deepchat"),
            &dest.model_id,
        ),
        session["projectDir"].as_str().unwrap_or_default(),
        prompt.clone(),
    );
    request.raw_content = Some(content);
    request.cancel = Some(dest.turn.cancel.clone());
    request.require_local_session_exists = true;
    let ev_dest = dest.clone();
    let stream = state.clone();
    request.on_event = Some(Arc::new(move |event: AcpSessionEvent| {
        let (snapshot, tapes) = {
            let Ok(mut view) = stream.lock() else { return };
            view.apply_event(&ev_dest.turn.first_assistant, event)
        };
        record_acp_tape(&ev_dest, tapes);
        if let Some(blocks) = snapshot {
            ev_dest.snapshot(blocks)
        }
    }));
    let perm_dest = dest.clone();
    let stream = state.clone();
    request.on_permission_request = Some(Arc::new(move |prompt: AcpPermissionPrompt| {
        let (perm_dest, stream, pending) = (perm_dest.clone(), stream.clone(), pending.clone());
        Box::pin(async move {
            await_acp_permission_decision(
                &pending,
                &stream,
                &perm_dest.sessions,
                &perm_dest.events,
                &perm_dest.turn.request_id,
                &perm_dest.sid,
                &perm_dest.turn.first_assistant,
                &perm_dest.provider_id,
                &perm_dest.model_id,
                &perm_dest.revision,
                prompt,
                &perm_dest.turn.cancel,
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
    record_acp_tape(&dest, tapes);
    let mut extra = serde_json::Map::new();
    let (blocks, status, error) = match result {
        Ok(outcome) => {
            let reply = finalize_acp_outcome_blocks(&state, message_id, dest.started_at, &outcome);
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
    dest.snapshot(blocks.clone());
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
    dest.finish(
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

pub(crate) struct AcpStreamState {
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
                            out_preview.clone().or_else(|| {
                                Some(format!("ACP tool `{}` failed", tracked.tool_name))
                            })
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
                        if let Some(blk) = self.blocks.get_mut(tracked.block_idx) {
                            blk["status"] = json!("unconfirmed");
                            if let Some(obj) = blk.as_object_mut() {
                                let ex =
                                    obj.entry("extra".to_string()).or_insert_with(|| json!({}));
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
    if let Some(locs) = locations
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
    {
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
            let (err_msg, detail) = format_acp_outcome_error(outcome, "ACP prompt was cancelled");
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
    let (tool_params, content_omitted) = prompt.display_arguments();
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
            "acpContentOmitted": content_omitted,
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

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(
            t_comp_dup.is_empty(),
            "duplicate terminal update must not emit second tape"
        );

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

        st.apply_event(
            "m1",
            AcpSessionEvent::MessageChunk {
                text: "Here is the answer.".into(),
            },
        );
        let dangling = st.finalize_open_tool_calls(AcpPromptStatus::Completed);
        assert_eq!(
            dangling.len(),
            2,
            "only pending & in_progress should be finalized as unconfirmed"
        );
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

        assert!(st.blocks.iter().any(|b| {
            b["type"] == "content"
                && b["content"]
                    .as_str()
                    .unwrap_or("")
                    .contains("Here is the answer.")
        }));

        let mut st_cancel = AcpStreamState::new();
        st_cancel.apply_event(
            "m2",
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
        let cancel_tapes = st_cancel.finalize_open_tool_calls(AcpPromptStatus::Cancelled);
        assert_eq!(cancel_tapes.len(), 1);
        assert_eq!(cancel_tapes[0].status, "cancelled");
        assert_eq!(st_cancel.blocks[0]["status"], "cancelled");

        let dir = std::env::temp_dir().join(format!("deepchat-a25-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let storage =
            Arc::new(deepchat_storage::StorageRuntime::start_in_process(dir.clone()).unwrap());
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
            .update_message_content(
                &mid,
                &serde_json::to_string(&st.blocks).unwrap(),
                "sent",
                None,
            )
            .unwrap();
        let reloaded = sessions.get_message(&mid).unwrap().unwrap();
        let rblks: Vec<Value> =
            serde_json::from_str(reloaded["content"].as_str().unwrap()).unwrap();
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
        let make_outcome =
            |status: AcpPromptStatus, stop_reason: &str, text: &str| AcpPromptOutcome {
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
            };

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
        assert_eq!(
            trunc1.pointer("/extra/stopReason"),
            Some(&json!("max_tokens"))
        );
        assert_eq!(trunc1.pointer("/extra/canContinue"), Some(&json!(true)));

        let dir = std::env::temp_dir().join(format!("deepchat-a26-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let storage =
            Arc::new(deepchat_storage::StorageRuntime::start_in_process(dir.clone()).unwrap());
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
        let rblks: Vec<Value> =
            serde_json::from_str(reloaded["content"].as_str().unwrap()).unwrap();
        let r_trunc = rblks
            .iter()
            .find(|b| b.get("action_type").and_then(Value::as_str) == Some("output_truncated"))
            .expect("output_truncated block must persist across reload");
        assert_eq!(r_trunc["status"], "warning");
        assert_eq!(
            r_trunc.pointer("/extra/stopReason"),
            Some(&json!("max_tokens"))
        );
        let _ = std::fs::remove_dir_all(&dir);

        let st2 = Arc::new(Mutex::new(AcpStreamState::new()));
        st2.lock().unwrap().append_chunk("m2", "Step 1 done");
        let (blks2, status2, err2) = finalize_acp_outcome_blocks(
            &st2,
            "m2",
            1000,
            &make_outcome(
                AcpPromptStatus::Completed,
                "max_turn_requests",
                "Step 1 done",
            ),
        );
        assert_eq!(status2, "sent");
        assert!(err2.is_none());
        let trunc2 = blks2
            .iter()
            .find(|b| b.get("action_type").and_then(Value::as_str) == Some("output_truncated"))
            .unwrap();
        assert_eq!(
            trunc2.pointer("/extra/stopReason"),
            Some(&json!("max_turn_requests"))
        );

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
}
