    const HELD_QUEUE_REORDER_LIMIT: usize = 10;

    fn check_held_reorder_active(&self) -> Result<()> {
        if let Some(error) = self.dispatcher.failure() {
            return Err(error);
        }
        if self.lifecycle.is_cancelled() || self.branch_phase.phase() != BranchPhase::Active {
            return Err(AgentError::Closed("InputQueue".into()));
        }
        Ok(())
    }

    fn matches_held_queue_suffix(
        &self,
        state: &QueueState,
        expected_head: u64,
        expected_turn_id: &str,
        expected_suffix: &[String],
    ) -> bool {
        (2..=Self::HELD_QUEUE_REORDER_LIMIT).contains(&expected_suffix.len())
            && !expected_turn_id.is_empty()
            && self.dispatcher.sequence() == expected_head
            && self.timeline.committed() == expected_head
            && state.turn.as_deref() == Some(expected_turn_id)
            && !state.turn_stopping
            && state.entries.len() >= expected_suffix.len()
            && state
                .entries
                .iter()
                .rev()
                .zip(expected_suffix.iter().rev())
                .all(|(entry, id)| {
                    &entry.id == id
                        && matches!(
                            entry.kind,
                            EntryKind::Input { mode: InputMode::Queue, released: false }
                        )
                })
    }

    /// Tests whether this exact held suffix is still eligible at the given
    /// head and turn. A later mutation always repeats the check under lock.
    pub fn can_reorder_held_queue_suffix(
        &self,
        expected_head: u64,
        expected_turn_id: &str,
        expected_suffix: &[String],
    ) -> bool {
        let state = self.state.lock().unwrap();
        self.check_held_reorder_active().is_ok()
            && self.matches_held_queue_suffix(
                &state, expected_head, expected_turn_id, expected_suffix,
            )
    }

    /// Reorders the minimum affected suffix of held Queue inputs in one timeline
    /// batch. The host must verify each replacement against its stored source,
    /// admit it, and wait for dispatch through the same committed head under its
    /// input lane. `replacements` are (source ID, deletion event ID, new input)
    /// in the desired order. A conflict writes nothing; a successful return is
    /// committed, not necessarily published.
    pub fn reorder_held_queue_suffix(
        &self,
        expected_head: u64,
        expected_turn_id: &str,
        expected_suffix: &[String],
        replacements: &[(String, String, InputMessageData)],
    ) -> Result<Option<Vec<Arc<AgentEvent>>>> {
        let invalid = || AgentError::InvalidInput("invalid held queue reorder".into());
        let len = expected_suffix.len();
        if !(2..=Self::HELD_QUEUE_REORDER_LIMIT).contains(&len)
            || replacements.len() != len
            || expected_turn_id.is_empty()
            || expected_suffix[0] == replacements[0].0
        {
            return Err(invalid());
        }
        let mut event_ids = std::collections::HashSet::new();
        let mut deletions = HashMap::new();
        let mut submissions = std::collections::HashSet::new();
        for source in expected_suffix {
            if source.is_empty() || !event_ids.insert(source.as_str()) {
                return Err(invalid());
            }
        }
        let mut additions = Vec::with_capacity(len);
        for (source, deletion_id, input) in replacements {
            input
                .validate()
                .map_err(|reason| AgentError::InvalidInput(reason.into()))?;
            if !expected_suffix.contains(source)
                || deletions.insert(source, deletion_id).is_some()
                || deletion_id.is_empty()
                || !event_ids.insert(deletion_id.as_str())
                || input.effective_mode() != InputMode::Queue
                || input.handover.is_some()
                || !input.blocks.is_empty()
                || !input
                    .submission_id
                    .as_deref()
                    .is_some_and(|id| !id.is_empty() && submissions.insert(id))
                || !matches!(
                    input.user.as_ref().map(|user| user.content.as_slice()),
                    Some([ContentBlock::Text { text }]) if !text.trim().is_empty()
                )
            {
                return Err(invalid());
            }
            additions.push(EventKind::InputMessage(input.clone()));
        }
        expected_head.checked_add(2 * len as u64).ok_or_else(invalid)?;
        let state = self.state.lock().unwrap();
        self.check_held_reorder_active()?;
        if !self.matches_held_queue_suffix(&state, expected_head, expected_turn_id, expected_suffix) {
            return Ok(None);
        }
        let removed = expected_suffix
            .iter()
            .map(|source| {
                (
                    deletions[source],
                    EventKind::InputDeleted(InputDeletedData {
                        input_id: source.clone(),
                    }),
                )
            })
            .collect::<Vec<_>>();
        let drafts = removed
            .iter()
            .map(|(id, kind)| EventDraft::new(kind.clone()).with_id(id.as_str()))
            .chain(additions.iter().cloned().map(EventDraft::new))
            .collect();
        let mut moved = false;
        let committed = self.timeline.append_batch_registered(drafts, |events| {
            let Some(first) = events.first() else {
                return Err(invalid());
            };
            // Check again under the commit lock: another writer may have
            // reserved a later sequence without dispatch changing yet.
            if first.sequence != expected_head + 1 {
                moved = true;
                return Err(AgentError::InvalidInput("queue head changed".into()));
            }
            self.check_held_reorder_active()?;
            let mut added_ids = std::collections::HashSet::new();
            if events.len() != 2 * len
                || events.iter().enumerate().any(|(index, event)| {
                    event.sequence != first.sequence + index as u64
                        || event.parent_call_id.is_some()
                        || event.tags.is_some()
                })
                || events[..len]
                    .iter()
                    .zip(&removed)
                    .any(|(event, (id, kind))| &event.id != *id || &event.kind != kind)
                || events[len..].iter().zip(&additions).any(|(event, kind)| {
                    event.id.is_empty()
                        || event_ids.contains(event.id.as_str())
                        || !added_ids.insert(event.id.as_str())
                        || &event.kind != kind
                })
            {
                return Err(invalid());
            }
            Ok(())
        });
        if moved {
            return Ok(None);
        }
        Ok(Some(committed?.split_off(len)))
    }
