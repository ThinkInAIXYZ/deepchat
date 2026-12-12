//! Release an existing native input to the running turn. The operation receipt
//! denotes admission. Only Loop's independent input/consumed enters history.
use super::*;
use queue_move::{native_queue_sources, valid_id};

pub(in crate::desktop_chat) struct QueueSteer<'a> {
    receipt_id: String,
    turn: &'a str,
    input_id: String,
}

fn steerable_text(text: &str) -> bool {
    let trimmed = text.trim();
    text.len() <= QUEUED_TEXT_BYTES && !trimmed.is_empty() && trimmed != "/compact"
}

impl<'a> QueueSteer<'a> {
    pub(in crate::desktop_chat) fn new(
        operation: &str,
        turn: &'a str,
        input: &str,
    ) -> Result<Self, &'static str> {
        const INVALID: &str = "Invalid queue steer identity.";
        let uuid = Uuid::parse_str(operation).map_err(|_| INVALID)?;
        if uuid.to_string() != operation || !valid_id(turn) || !valid_id(input) {
            return Err(INVALID);
        }
        Ok(Self {
            receipt_id: format!("native-queue-steer:{uuid}"),
            turn,
            input_id: input.to_owned(),
        })
    }

    async fn receipt(
        &self,
        store: &dyn TimelineStore,
        key: &TimelineKey,
        head: u64,
    ) -> Result<Option<bool>, &'static str> {
        if head == 0 {
            return Ok(None);
        }
        let Some(row) = desktop_chat_retry::event_by_id(store, key, head, &self.receipt_id).await?
        else {
            return Ok(None);
        };
        let at = row.position.sequence;
        if at < 2
            || row.event.sequence != at
            || row.event.tags.is_some()
            || row.event.parent_call_id.is_some()
            || !matches!(&row.event.kind, EventKind::InputApplied(data) if data.mode == Some(InputMode::Steer) && data.input_id == self.input_id)
            || at <= crate::desktop_receipts::fork_boundary(store, key, head).await?
            || store.batch_end_at(key, at).await.map_err(|_| UNAVAILABLE)? != at
        {
            return Ok(Some(false));
        }
        let before = at - 1;
        store
            .batch_end(key, before)
            .await
            .map_err(|_| UNAVAILABLE)?;
        let boundary = desktop_chat_retry::top_level_events(
            store,
            key,
            1,
            before,
            &["turn/start", "turn/end", "stop/interrupt"],
            Some(QueryPick::Last),
        )
        .await?;
        if !matches!(boundary.as_slice(), [event] if matches!(&event.event.kind, EventKind::TurnStart(data) if data.turn_id == self.turn))
        {
            return Ok(Some(false));
        }
        Ok(Some(
            native_queue_sources(
                store,
                key,
                before,
                std::slice::from_ref(&self.input_id),
                steerable_text,
            )
            .await?
            .is_some(),
        ))
    }
}

impl Chat {
    pub(in crate::desktop_chat) async fn steerable_queue_rows(
        &self,
        store: &dyn TimelineStore,
        key: &TimelineKey,
        head: u64,
        rows: &[Value],
    ) -> Result<Option<(String, Vec<String>)>, &'static str> {
        let mut held: Vec<String> = rows
            .iter()
            .filter(|row| row["isRemovable"] == true)
            .filter_map(|row| {
                row["id"]
                    .as_str()
                    .filter(|id| valid_id(id))
                    .map(str::to_owned)
            })
            .collect();
        if held.is_empty() {
            return Ok(None);
        }
        let Some((queue, turn)) = self.held_queue_turn(key, head).await? else {
            return Ok(None);
        };
        held.retain(|id| queue.can_steer_held_input(head, &turn, id));
        if held.is_empty() {
            return Ok(None);
        }
        if native_queue_sources(store, key, head, &held, steerable_text)
            .await?
            .is_some()
        {
            return Ok(Some((turn, held)));
        }
        if held.len() == 1 {
            return Ok(None);
        }
        // Only a mixed queue needs per-row source checks.
        let mut eligible = Vec::new();
        for id in held {
            if native_queue_sources(store, key, head, std::slice::from_ref(&id), steerable_text)
                .await?
                .is_some()
            {
                eligible.push(id);
            }
        }
        Ok((!eligible.is_empty()).then_some((turn, eligible)))
    }

    pub(in crate::desktop_chat) async fn queued_steer_status(
        &self,
        session_id: &str,
        plan: &QueueSteer<'_>,
    ) -> ChatResult {
        check_main(session_id, "main")?;
        self.chat_config(session_id).await?;
        let store = self.store.timeline_store();
        let key = main_key(session_id);
        let head = store.head(&key).await.map_err(|_| UNAVAILABLE)?;
        let accepted = plan.receipt(&*store, &key, head).await? == Some(true);
        Ok(json!({"status": if accepted { "accepted" } else { "unknown" }}))
    }

    pub(in crate::desktop_chat) async fn steer_queued_text(
        &self,
        session_id: &str,
        plan: &QueueSteer<'_>,
        cancel: &CancellationToken,
    ) -> ChatResult {
        check_main(session_id, "main")?;
        let _mutation = self.chat_mutations.lock().await;
        self.chat_config(session_id).await?;
        let store = self.store.timeline_store();
        let key = main_key(session_id);
        let durable = store.head(&key).await.map_err(|_| UNAVAILABLE)?;
        let status =
            |accepted| Ok(json!({"status": if accepted { "accepted" } else { "conflicted" }}));
        if let Some(accepted) = plan.receipt(&*store, &key, durable).await? {
            return status(accepted);
        }
        if self.is_archived(session_id).await? || self.compactions.check_idle(session_id).is_err() {
            return status(false);
        }
        let Some((owner, session)) = self.index.session(session_id) else {
            return status(false);
        };
        if owner.owner.is_some() || !supported_chat(session.config()) || session.is_closing() {
            return status(false);
        }
        let metadata = session
            .service::<DeepChatInputMetadata>("main")
            .map_err(|_| UNAVAILABLE)?;
        let _lane = metadata.lane.lock().await;
        let head = metadata.timeline.committed();
        let agent_loop = session
            .service::<AgentLoop>("main")
            .map_err(|_| UNAVAILABLE)?;
        agent_loop
            .wait_dispatched(head)
            .await
            .map_err(|_| UNAVAILABLE)?;
        crate::facts::published(&metadata.timeline, head)
            .await
            .map_err(|_| UNAVAILABLE)?;
        if head > durable
            && let Some(accepted) = plan.receipt(&*store, &key, head).await?
        {
            return status(accepted);
        }
        let queue = session
            .service::<InputQueue>("main")
            .map_err(|_| UNAVAILABLE)?;
        let state = agent_loop.state();
        if head < durable
            || state.phase != LoopPhase::Running
            || state.turn_id.as_deref() != Some(plan.turn)
            || !queue.can_steer_held_input(head, plan.turn, &plan.input_id)
            || crate::queue::has_unsettled_plan(&metadata)
                .await
                .map_err(|_| UNAVAILABLE)?
        {
            return status(false);
        }
        let Some(mut inputs) = native_queue_sources(
            &*store,
            &key,
            head,
            std::slice::from_ref(&plan.input_id),
            steerable_text,
        )
        .await?
        else {
            return status(false);
        };
        let input = inputs.remove(&plan.input_id).ok_or(UNAVAILABLE)?;
        input.validate().map_err(|_| UNAVAILABLE)?;
        let checks = session
            .session_service::<SubmitChecks>()
            .map_err(|_| UNAVAILABLE)?;
        let decision = checks
            .check(
                &SubmitCheckRequest {
                    entry: SubmitEntry::Steer,
                    branch_id: "main".into(),
                    user: input.user,
                    mode: InputMode::Steer,
                },
                cancel,
            )
            .await;
        // A hook may require additional context or warnings. This plain-text
        // release preserves the input, so it cannot silently discard either.
        if !matches!(decision, Ok(SubmitDecision::Proceed { blocks, warnings }) if blocks.is_empty() && warnings.is_empty())
            || cancel.is_cancelled()
            || session.is_closing()
        {
            return status(false);
        }
        let Some(event) = queue
            .steer_held_input(head, plan.turn, &plan.input_id, &plan.receipt_id)
            .map_err(|_| UNAVAILABLE)?
        else {
            return status(false);
        };
        crate::facts::published(&metadata.timeline, event.sequence)
            .await
            .map_err(|_| UNAVAILABLE)?;
        status(true)
    }
}
