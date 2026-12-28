use super::*;
use runtime::{
    AgentError, BoxFuture, MemoryTimelineStore, PublishCallback, QueryPage, QueryResult, QuerySpec,
    Result, StoredBranch, StoredEvent, TimelineKey, TimelineReadScope, TimelineStore,
    TimelineTrace,
};

// The interpreter needs its complete live stream. Persist only causal receipts
// and the desktop projections, never full requests, credentials or binary inputs.
pub(super) struct Store {
    memory: MemoryTimelineStore,
    product: Arc<Product>,
}

impl Store {
    pub fn new(product: Arc<Product>) -> Self {
        Self {
            memory: MemoryTimelineStore::default(),
            product,
        }
    }
}

impl TimelineStore for Store {
    fn query<'a>(
        &'a self,
        scope: &'a TimelineReadScope,
        query: &'a QuerySpec,
        page: Option<&'a QueryPage>,
    ) -> BoxFuture<'a, Result<QueryResult>> {
        self.memory.query(scope, query, page)
    }
    fn create_session<'a>(
        &'a self,
        id: &'a str,
        config: &'a SessionConfig,
    ) -> BoxFuture<'a, Result<()>> {
        self.memory.create_session(id, config)
    }
    fn rollback_session<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<()>> {
        self.memory.rollback_session(id)
    }
    fn release_session<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<()>> {
        self.memory.release_session(id)
    }
    fn session_config<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Option<SessionConfig>>> {
        self.memory.session_config(id)
    }
    fn branches<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Vec<StoredBranch>>> {
        self.memory.branches(id)
    }
    fn head<'a>(&'a self, key: &'a TimelineKey) -> BoxFuture<'a, Result<u64>> {
        self.memory.head(key)
    }
    fn batch_end<'a>(&'a self, key: &'a TimelineKey, sequence: u64) -> BoxFuture<'a, Result<()>> {
        self.memory.batch_end(key, sequence)
    }
    fn batch_end_at<'a>(
        &'a self,
        key: &'a TimelineKey,
        sequence: u64,
    ) -> BoxFuture<'a, Result<u64>> {
        self.memory.batch_end_at(key, sequence)
    }
    fn trace<'a>(
        &'a self,
        key: &'a TimelineKey,
        sequence: u64,
    ) -> BoxFuture<'a, Result<Option<TimelineTrace>>> {
        self.memory.trace(key, sequence)
    }
    fn append(
        &self,
        key: TimelineKey,
        records: Vec<StoredEvent>,
        publish: PublishCallback,
    ) -> Result<()> {
        let events: Vec<_> = records.iter().map(|record| record.event.clone()).collect();
        let product = self.product.clone();
        self.memory.append(
            key,
            records,
            Box::new(move |result| {
                publish(result.and_then(|()| {
                    product.project(&events).map_err(|error| {
                        product.fail(error.clone());
                        AgentError::Storage(error)
                    })
                }));
            }),
        )
    }
}

impl Product {
    fn project(&self, events: &[Arc<types::AgentEvent>]) -> std::result::Result<(), String> {
        let mut state = self.state.lock().unwrap();
        let previous = state.facts.len();
        let mut changed = false;
        for event in events {
            let kind = &event.kind;
            match kind {
                EventKind::ModelCall(_) => {
                    state.step += 1;
                    state.call_index = 0;
                }
                EventKind::Text(d) | EventKind::Thinking(d) => {
                    state.delta(&d.delta, matches!(kind, EventKind::Thinking(_)));
                    changed = true;
                    continue;
                }
                EventKind::ModelOutputEnd(_) => {
                    state.close_delta();
                    changed = true;
                }
                EventKind::ModelUsage(data) => {
                    state.usage.prompt_tokens += data.usage.prompt_tokens as u64;
                    state.usage.completion_tokens += data.usage.completion_tokens as u64;
                    *state.usage.cached_tokens.get_or_insert(0) +=
                        data.usage.cache_read_tokens.unwrap_or_default() as u64;
                    *state.usage.cache_write_tokens.get_or_insert(0) +=
                        data.usage.cache_write_tokens.unwrap_or_default() as u64;
                }
                EventKind::ToolCall(data) => {
                    for call in &data.calls {
                        let tc = tools::payload(call);
                        self.sessions.record_tool_tape_entry(
                            &self.sid,
                            "tool_call",
                            &self.turn.request_id,
                            &state.message_id,
                            &call.id,
                            &call.name,
                            "dispatched",
                            None,
                            None,
                            Some(&summarize_tool_dispatch_metadata(&call.name, &tc.arguments)),
                        )?;
                        let index = state.call_index;
                        state.call_index += 1;
                        state.pending.insert(
                            call.id.clone(),
                            PendingCall {
                                index,
                                call: call.clone(),
                                parent: event.parent_call_id.clone(),
                            },
                        );
                        state.calls += 1;
                    }
                }
                EventKind::ToolResult(data) => {
                    for result in &data.results {
                        // Dim executes run_js itself and can reject other
                        // calls during binding, before entering the host.
                        if let Some(PendingCall {
                            index,
                            call,
                            parent,
                        }) = state.pending.remove(&result.call_id)
                        {
                            let tc = tools::payload(&call);
                            let unavailable =
                                (self.code_mode && parent.is_none() && call.name != RUN_JS_TOOL)
                                    || !state.allowed.contains(
                                        &crate::tools::canonicalize_tool_name(&call.name),
                                    );
                            let response = if unavailable {
                                let rejection = self.unavailable(&call.name);
                                state.rejections.insert(call.id.clone(), rejection.clone());
                                rejection
                            } else {
                                model::tool_text(&result.result.content)
                            };
                            let status = if self.turn.cancel.is_cancelled() {
                                "cancelled"
                            } else if unavailable || result.result.is_error == Some(true) {
                                "error"
                            } else {
                                "success"
                            };
                            self.sessions.record_tool_tape_entry(
                                &self.sid,
                                "tool_result",
                                &self.turn.request_id,
                                &state.message_id,
                                &tc.id,
                                &tc.name,
                                status,
                                None,
                                (status == "error").then_some("Dim tool failed"),
                                (status == "success").then_some("Dim tool completed"),
                            )?;
                            let id = format!(
                                "{}-tc-{}-{}",
                                state.message_id,
                                state.step.saturating_sub(1),
                                index
                            );
                            let mut payload = json!({"id":tc.id,"name":tc.name,"params":tc.arguments,"response":response});
                            if let Some(parent) = parent {
                                payload["parentCallId"] = json!(parent);
                            }
                            state.blocks.push(json!({"id":id,"type":"tool_call","timestamp":now_ms(),"status":status,
                                "tool_call":payload}));
                            changed = true;
                        }
                    }
                }
                EventKind::TurnEnd(end) => {
                    state.close_delta();
                    state.outcome = Some(end.outcome.clone());
                }
                EventKind::InputMessage(_)
                | EventKind::InputConsumed(_)
                | EventKind::TurnStart(_)
                | EventKind::ToolStart(_)
                | EventKind::ToolCompleted(_) => {}
                EventKind::StopInterrupt(_) if self.turn.cancel.is_cancelled() => {}
                EventKind::Extension(e)
                    if matches!(
                        e.key(),
                        "deepchat/input-representation" | "deepchat/provider-round-limit"
                    ) => {}
                _ => continue,
            }
            state
                .facts
                .push(json!({"sequence":event.sequence,"event":kind.key(),"id":event.id}));
        }
        if previous != state.facts.len() {
            self.sessions.record_dim_progress(
                &state.message_id,
                &self.turn.request_id,
                &state.facts,
            )?;
        }
        if changed {
            let id = state.message_id.clone();
            let blocks = state.blocks.clone();
            drop(state);
            self.snapshot(&id, blocks);
        }
        Ok(())
    }
}

impl Projection {
    fn close_delta(&mut self) {
        if let Some(block) = self.blocks.last_mut()
            && block["status"] == "loading"
        {
            block["status"] = json!("success");
        }
    }

    fn delta(&mut self, text: &str, reasoning: bool) {
        if text.is_empty() {
            return;
        }
        let now = now_ms();
        let kind = if reasoning {
            "reasoning_content"
        } else {
            "content"
        };
        if let Some(block) = self.blocks.last_mut()
            && block["type"] == kind
            && block["status"] == "loading"
        {
            if let Value::String(s) = &mut block["content"] {
                s.push_str(text);
            }
            if reasoning {
                block["reasoning_time"]["end"] = json!(now);
            }
            return;
        }
        self.close_delta();
        let id = format!(
            "{}-{kind}-{}-{}",
            self.message_id,
            self.step,
            self.blocks.len()
        );
        let mut block =
            json!({"id":id,"type":kind,"status":"loading","content":text,"timestamp":now});
        if reasoning {
            block["reasoning_time"] = json!({"start":now,"end":now});
        }
        self.blocks.push(block);
    }
}
