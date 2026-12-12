//! Move only the held, native text suffix the caller observed. A single stored
//! batch records the source IDs, their order, and new immutable input identities.
use super::*;
use sha2::{Digest, Sha256};

const INVALID_MOVE: &str = "Invalid queue move identity or order.";
const MOVE_RECEIPT_ERROR: &str = "Could not verify the saved queue move.";

pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_:./".contains(&c))
}

pub(in crate::desktop_chat) struct QueueMove<'a> {
    operation: Uuid,
    turn: &'a str,
    expected: &'a [String],
    order: &'a [String],
}

impl<'a> QueueMove<'a> {
    pub(in crate::desktop_chat) fn new(
        operation: &str,
        turn: &'a str,
        expected: &'a [String],
        order: &'a [String],
    ) -> Result<Self, &'static str> {
        let uuid = Uuid::parse_str(operation).map_err(|_| INVALID_MOVE)?;
        let unique = |ids: &[String]| {
            ids.iter().collect::<std::collections::HashSet<_>>().len() == ids.len()
        };
        if uuid.to_string() != operation
            || !valid_id(turn)
            || !(2..=CAPACITY as usize).contains(&expected.len())
            || expected.len() != order.len()
            || expected.first() == order.first()
            || !unique(expected)
            || !unique(order)
            || !expected.iter().all(|id| valid_id(id) && order.contains(id))
        {
            return Err(INVALID_MOVE);
        }
        Ok(Self {
            operation: uuid,
            turn,
            expected,
            order,
        })
    }

    // Slot zero is independent of the request payload, so reusing the operation
    // with a different turn, suffix or order cannot execute it a second time.
    fn deletion(&self, slot: usize) -> String {
        format!("native-queue-move-delete:{}:{slot}", self.operation)
    }

    fn replacement_id(&self, key: &TimelineKey, source: &str) -> String {
        // The source can itself be a prior move. Bind the new submission to its
        // immediate event, physical generation, and turn without storing text.
        let mut digest = Sha256::new();
        digest.update(self.operation.as_bytes());
        for field in [key.session_id.as_str(), self.turn, source] {
            digest.update((field.len() as u64).to_be_bytes());
            digest.update(field.as_bytes());
        }
        let bytes: [u8; 16] = digest.finalize()[..16].try_into().unwrap();
        format!(
            "{}{}",
            crate::queue::DESKTOP_MOVE_PREFIX,
            Uuid::from_bytes(bytes)
        )
    }

    fn replacements(
        &self,
        key: &TimelineKey,
        mut sources: HashMap<String, InputMessageData>,
    ) -> Option<Vec<(String, String, InputMessageData)>> {
        self.order
            .iter()
            .map(|id| {
                let mut input = sources.remove(id)?;
                input.submission_id = Some(self.replacement_id(key, id));
                let slot = self.expected.iter().position(|old| old == id)?;
                Some((id.clone(), self.deletion(slot), input))
            })
            .collect()
    }

    /// None means no anchor, Some(false) means it belongs to a different
    /// request or was copied from an ancestor. Neither can confirm a receipt.
    async fn receipt(
        &self,
        store: &dyn TimelineStore,
        key: &TimelineKey,
        through: u64,
    ) -> Result<Option<bool>, &'static str> {
        if through == 0 {
            return Ok(None);
        }
        let Some(anchor) =
            desktop_chat_retry::event_by_id(store, key, through, &self.deletion(0)).await?
        else {
            return Ok(None);
        };
        let first = anchor.position.sequence;
        let before = first.checked_sub(1).ok_or(MOVE_RECEIPT_ERROR)?;
        let count = self.expected.len();
        let end = before
            .checked_add(2 * count as u64)
            .ok_or(MOVE_RECEIPT_ERROR)?;
        if end > through
            || first <= crate::desktop_receipts::fork_boundary(store, key, through).await?
        {
            return Ok(Some(false));
        }
        if store
            .batch_end_at(key, first)
            .await
            .map_err(|_| MOVE_RECEIPT_ERROR)?
            != end
        {
            return Ok(Some(false));
        }
        store
            .batch_end(key, before)
            .await
            .map_err(|_| MOVE_RECEIPT_ERROR)?;
        let batch = store
            .read(key, first..=end)
            .await
            .map_err(|_| MOVE_RECEIPT_ERROR)?;
        if batch.len() != 2 * count
            || batch.iter().enumerate().any(|(i, row)| {
                row.batch_end != end
                    || row.event.sequence != first + i as u64
                    || row.event.parent_call_id.is_some()
                    || row.event.tags.is_some()
            })
        {
            return Ok(Some(false));
        }
        for (i, source) in self.expected.iter().enumerate() {
            let event = &batch[i].event;
            if event.id != self.deletion(i)
                || !matches!(&event.kind, EventKind::InputDeleted(deleted) if deleted.input_id == *source)
            {
                return Ok(Some(false));
            }
        }
        let boundary = desktop_chat_retry::top_level_events(
            store,
            key,
            1,
            before,
            &["turn/start", "turn/end", "stop/interrupt"],
            Some(QueryPick::Last),
        )
        .await?;
        if !matches!(boundary.as_slice(), [row] if matches!(&row.event.kind, EventKind::TurnStart(start) if start.turn_id == self.turn))
        {
            return Ok(Some(false));
        }
        let Some(sources) =
            native_queue_sources(store, key, before, self.expected, editable_text).await?
        else {
            return Ok(Some(false));
        };
        let expected = self.replacements(key, sources).ok_or(MOVE_RECEIPT_ERROR)?;
        let matches = batch[count..].iter().zip(&expected).all(|(written, (_, _, input))| {
            matches!(&written.event.kind, EventKind::InputMessage(saved) if saved == input)
        });
        Ok(Some(matches))
    }
}

/// These immutable source facts support both live admission and cold receipt
/// verification. Keep auxiliary Electron/import metadata out of native moves.
pub(super) async fn native_queue_sources(
    store: &dyn TimelineStore,
    key: &TimelineKey,
    head: u64,
    ids: &[String],
    valid_text: fn(&str) -> bool,
) -> Result<Option<HashMap<String, InputMessageData>>, &'static str> {
    let Some(mut rows) = desktop_chat_retry::events_by_id(
        store,
        key,
        head,
        ids.iter().map(|id| json!(id)).collect(),
    )
    .await?
    else {
        return Ok(None);
    };
    rows.sort_unstable_by_key(|row| row.position.sequence);
    if rows.len() != ids.len()
        || rows.iter().zip(ids).any(|(row, id)| {
            row.event.id != *id || row.event.parent_call_id.is_some() || row.event.tags.is_some()
        })
    {
        return Ok(None);
    }
    let boundary = crate::desktop_receipts::fork_boundary(store, key, head).await?;
    let mut sources = HashMap::new();
    let mut submissions = Vec::new();
    for row in rows {
        let EventKind::InputMessage(input) = &row.event.kind else {
            return Ok(None);
        };
        if row.position.sequence <= boundary || !queued_text(input).is_some_and(valid_text) {
            return Ok(None);
        }
        submissions.push(json!(input.submission_id));
        sources.insert(row.event.id.clone(), input.clone());
    }
    let metadata = QueryFilter::And {
        conditions: vec![
            kind_filter(&[
                "deepchat/input-representation",
                "deepchat/provider-round-limit",
            ]),
            ids_filter("data.submissionId", submissions),
        ],
    };
    let excluded = QueryFilter::Or {
        conditions: vec![
            kind_filter(&["deepchat/history-begin", "deepchat/session-retired"]),
            metadata,
        ],
    };
    let records = query_rows(store, key, head, excluded, 2 * CAPACITY + 2).await?;
    Ok(records.is_empty().then_some(sources))
}

impl Chat {
    pub(in crate::desktop_chat) async fn queue_move_turn(
        &self,
        store: &dyn TimelineStore,
        key: &TimelineKey,
        head: u64,
        rows: &[Value],
    ) -> Result<Option<String>, &'static str> {
        let mut ids = rows
            .iter()
            .rev()
            .take_while(|row| row["isRemovable"] == true)
            .filter_map(|row| row["id"].as_str().map(str::to_owned))
            .collect::<Vec<_>>();
        if !(2..=CAPACITY as usize).contains(&ids.len()) {
            return Ok(None);
        }
        ids.reverse();
        let Some((queue, turn)) = self.held_queue_turn(key, head).await? else {
            return Ok(None);
        };
        if native_queue_sources(store, key, head, &ids, editable_text)
            .await?
            .is_none()
        {
            return Ok(None);
        }
        Ok(queue
            .can_reorder_held_queue_suffix(head, &turn, &ids)
            .then_some(turn))
    }

    pub(super) async fn held_queue_turn(
        &self,
        key: &TimelineKey,
        head: u64,
    ) -> Result<Option<(Arc<InputQueue>, String)>, &'static str> {
        if key.branch_id != "main"
            || self.compactions.check_idle(&key.session_id).is_err()
            || self.is_archived(&key.session_id).await?
        {
            return Ok(None);
        }
        let Some((owner, session)) = self.index.session(&key.session_id) else {
            return Ok(None);
        };
        if owner.owner.is_some() || !supported_chat(session.config()) || session.is_closing() {
            return Ok(None);
        }
        let metadata = session
            .service::<DeepChatInputMetadata>("main")
            .map_err(|_| UNAVAILABLE)?;
        if crate::queue::has_unsettled_plan(&metadata)
            .await
            .map_err(|_| UNAVAILABLE)?
        {
            return Ok(None);
        }
        let state = session
            .service::<AgentLoop>("main")
            .map_err(|_| UNAVAILABLE)?
            .state();
        let Some(turn) = state.turn_id.filter(|turn| valid_id(turn)) else {
            return Ok(None);
        };
        let publication = session.publication("main").map_err(|_| UNAVAILABLE)?;
        let queue = session
            .service::<InputQueue>("main")
            .map_err(|_| UNAVAILABLE)?;
        Ok((state.phase == LoopPhase::Running
            && publication.sequence() == head
            && publication.failure().is_none()
            && !publication.has_pending())
        .then_some((queue, turn)))
    }

    pub(in crate::desktop_chat) async fn queued_move_status(
        &self,
        session_id: &str,
        plan: &QueueMove<'_>,
    ) -> ChatResult {
        check_main(session_id, "main")?;
        self.chat_config(session_id).await?;
        let store = self.store.timeline_store();
        let key = main_key(session_id);
        let head = store.head(&key).await.map_err(|_| UNAVAILABLE)?;
        let applied = plan.receipt(&*store, &key, head).await? == Some(true);
        Ok(json!({"status": if applied {"applied"} else {"unknown"}}))
    }

    pub(in crate::desktop_chat) async fn move_queued_text(
        &self,
        session_id: &str,
        plan: &QueueMove<'_>,
        cancel: &CancellationToken,
    ) -> ChatResult {
        check_main(session_id, "main")?;
        let _mutation = self.chat_mutations.lock().await;
        self.chat_config(session_id).await?;
        let store = self.store.timeline_store();
        let key = main_key(session_id);
        let durable = store.head(&key).await.map_err(|_| UNAVAILABLE)?;
        let status = |applied| Ok(json!({"status": if applied {"applied"} else {"conflicted"}}));
        if let Some(applied) = plan.receipt(&*store, &key, durable).await? {
            return status(applied);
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
        if head > durable {
            if let Some(applied) = plan.receipt(&*store, &key, head).await? {
                return status(applied);
            }
        }
        let queue = session
            .service::<InputQueue>("main")
            .map_err(|_| UNAVAILABLE)?;
        if head < durable
            || agent_loop.state().phase != LoopPhase::Running
            || !queue.can_reorder_held_queue_suffix(head, plan.turn, plan.expected)
            || crate::queue::has_unsettled_plan(&metadata)
                .await
                .map_err(|_| UNAVAILABLE)?
        {
            return status(false);
        }
        let Some(sources) =
            native_queue_sources(&*store, &key, head, plan.expected, editable_text).await?
        else {
            return status(false);
        };
        let replacements = plan.replacements(&key, sources).ok_or(UNAVAILABLE)?;
        let checks = session
            .session_service::<SubmitChecks>()
            .map_err(|_| UNAVAILABLE)?;
        for (_, _, input) in &replacements {
            input.validate().map_err(|_| UNAVAILABLE)?;
            let decision = checks
                .check(
                    &SubmitCheckRequest {
                        entry: SubmitEntry::Submit,
                        branch_id: "main".into(),
                        user: input.user.clone(),
                        mode: InputMode::Queue,
                    },
                    cancel,
                )
                .await;
            if !matches!(decision, Ok(SubmitDecision::Proceed { blocks, warnings }) if blocks.is_empty() && warnings.is_empty())
            {
                return status(false);
            }
        }
        if cancel.is_cancelled() || session.is_closing() {
            return status(false);
        }
        let Some(added) = queue
            .reorder_held_queue_suffix(head, plan.turn, plan.expected, &replacements)
            .map_err(|_| UNAVAILABLE)?
        else {
            return status(false);
        };
        let last = added.last().ok_or(UNAVAILABLE)?;
        crate::facts::published(&metadata.timeline, last.sequence)
            .await
            .map_err(|_| UNAVAILABLE)?;
        status(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dim_agent_runtime::{MemoryTimelineStore, StoredEvent};
    use dim_agent_types::{InputDeletedData, SessionForkedData, TurnStartData};

    #[tokio::test]
    async fn move_receipts_require_the_local_atomic_batch_and_original_order() {
        let store = MemoryTimelineStore::default();
        let source_ids = ["one".to_owned(), "two".to_owned(), "three".to_owned()];
        let mut order = source_ids.clone();
        order.rotate_left(1);
        let op = Uuid::new_v4().to_string();
        let plan = QueueMove::new(&op, "turn", &source_ids, &order).unwrap();
        let mut other_order = order.clone();
        other_order.swap(1, 2);
        let reordered = QueueMove::new(&op, "turn", &source_ids, &other_order).unwrap();
        let other_turn = QueueMove::new(&op, "later", &source_ids, &order).unwrap();
        for atomic in [true, false] {
            let key = main_key(if atomic { "atomic" } else { "split" });
            store
                .create_session(&key.session_id, &SessionConfig::default())
                .await
                .unwrap();
            let record = |id: String, sequence, kind, batch_end| StoredEvent {
                event: Arc::new(AgentEvent {
                    id,
                    sequence,
                    kind,
                    create_at: 1,
                    tags: None,
                    parent_call_id: None,
                }),
                batch_end,
                trace: None,
            };
            let append = |records| {
                store
                    .append(key.clone(), records, Box::new(|result| result.unwrap()))
                    .unwrap()
            };
            append(vec![record(
                "start".into(),
                1,
                EventKind::TurnStart(TurnStartData {
                    turn_id: "turn".into(),
                }),
                1,
            )]);
            let mut sources = HashMap::new();
            for (slot, source) in source_ids.iter().enumerate() {
                let sequence = 2 + slot as u64;
                let mut input = InputMessageData::text("identical text", Some(InputMode::Queue));
                input.submission_id = Some(submission_id(Uuid::new_v4()));
                sources.insert(source.clone(), input.clone());
                append(vec![record(
                    source.clone(),
                    sequence,
                    EventKind::InputMessage(input),
                    sequence,
                )]);
            }
            let replacements = plan.replacements(&key, sources).unwrap();
            let end = 10;
            let mut batch = Vec::new();
            for (slot, source) in source_ids.iter().enumerate() {
                let sequence = 5 + slot as u64;
                batch.push(record(
                    plan.deletion(slot),
                    sequence,
                    EventKind::InputDeleted(InputDeletedData {
                        input_id: source.clone(),
                    }),
                    if atomic { end } else { sequence },
                ));
            }
            for (slot, (_, _, replacement)) in replacements.into_iter().enumerate() {
                let sequence = 8 + slot as u64;
                batch.push(record(
                    format!("new-{slot}"),
                    sequence,
                    EventKind::InputMessage(replacement),
                    if atomic { end } else { sequence },
                ));
            }
            if atomic {
                append(batch);
            } else {
                for row in batch {
                    append(vec![row]);
                }
            }
            assert_eq!(plan.receipt(&store, &key, end).await.unwrap(), Some(atomic));
            assert_eq!(
                reordered.receipt(&store, &key, end).await.unwrap(),
                Some(false)
            );
            assert_eq!(
                other_turn.receipt(&store, &key, end).await.unwrap(),
                Some(false)
            );
            append(vec![record(
                "copied".into(),
                11,
                EventKind::SessionForked(SessionForkedData {}),
                11,
            )]);
            assert_eq!(plan.receipt(&store, &key, 11).await.unwrap(), Some(false));
        }
    }
}
