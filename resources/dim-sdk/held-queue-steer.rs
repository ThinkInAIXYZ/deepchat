    fn held_steer_index(
        &self,
        state: &QueueState,
        head: u64,
        turn: &str,
        input_id: &str,
    ) -> Option<usize> {
        if turn.is_empty()
            || state.turn.as_deref() != Some(turn)
            || state.turn_stopping
            || self.timeline.committed() != head
            || self.dispatcher.sequence() != head
        {
            return None;
        }
        state.entries.iter().position(|entry| {
            entry.id == input_id
                && matches!(entry.kind, EntryKind::Input { mode: InputMode::Queue, released: false })
        })
    }

    pub fn can_steer_held_input(&self, head: u64, turn: &str, input_id: &str) -> bool {
        let state = self.state.lock().unwrap();
        self.check_held_reorder_active().is_ok()
            && self.held_steer_index(&state, head, turn, input_id).is_some()
    }

    /// Release the existing input to Loop with steer semantics. Its immutable
    /// message remains the sole source of user content. Recovery already derives
    /// the effective mode and release state from the persisted input/applied.
    pub fn steer_held_input(
        &self,
        head: u64,
        turn: &str,
        input_id: &str,
        receipt_id: &str,
    ) -> Result<Option<Arc<AgentEvent>>> {
        if input_id.is_empty() || receipt_id.is_empty() || input_id == receipt_id {
            return Err(AgentError::InvalidInput("invalid steer identity".into()));
        }
        let sequence = head.checked_add(1)
            .ok_or_else(|| AgentError::InvalidInput("invalid queue head".into()))?;
        let mut state = self.state.lock().unwrap();
        self.check_held_reorder_active()?;
        let Some(index) = self.held_steer_index(&state, head, turn, input_id) else {
            return Ok(None);
        };
        let kind = EventKind::InputApplied(InputAppliedData {
            input_id: input_id.to_owned(),
            mode: Some(InputMode::Steer),
        });
        let mut moved = false;
        let committed = self.timeline.append_batch_registered(
            vec![EventDraft::new(kind.clone()).with_id(receipt_id)],
            |events| {
                let [event] = events else {
                    return Err(AgentError::fault("InputQueue", "invalid steer batch"));
                };
                if event.sequence != sequence {
                    moved = true;
                    return Err(AgentError::InvalidInput("queue head changed".into()));
                }
                self.check_held_reorder_active()?;
                if event.id != receipt_id || event.kind != kind || event.tags.is_some()
                    || event.parent_call_id.is_some()
                {
                    return Err(AgentError::InvalidInput("invalid steer event".into()));
                }
                Ok(())
            },
        );
        if moved {
            return Ok(None);
        }
        let event = committed?.pop().expect("registered one input/applied");
        state.entries[index].kind = EntryKind::Input { mode: InputMode::Steer, released: true };
        Ok(Some(event))
    }
