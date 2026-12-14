//! Compare-and-swap of a private timeline copy, separate from model submission.
use super::*;
use dim_app_server::storage::{
    DesktopHistoryBinding, DesktopHistoryIntent, DesktopHistoryReplacement, DesktopHistoryState,
};
use sha2::{Digest, Sha256};
use uuid::Uuid;

const STALE: &str = "The conversation has changed. Refresh it before replacing this turn.";
const BUSY: &str =
    "Wait for the response and any queued messages to finish before replacing this turn.";
const UNSUPPORTED: &str = "Select a completed reply or a sent plain-text message.";

enum ReplacementSelection<'a> {
    Edited { message_id: &'a str, text: &'a str },
    Retry { assistant_id: &'a str },
}

struct PreparedReplacement {
    intent: DesktopHistoryIntent,
    target_head: u64,
}

impl Chat {
    pub(super) async fn history_mutation(
        &self,
        action: ChatAction,
        generation: Option<u64>,
    ) -> ChatResult {
        let generation = generation.ok_or("A conversation generation is required.")?;
        let deadline = tokio::time::Instant::now() + ACTION_TIMEOUT;
        match action {
            ChatAction::ReplaceHistory {
                session_id,
                operation_id,
                expected_head,
                message_id,
                text,
            } => {
                let (product, operation) = history_ids(&session_id, &operation_id)?;
                let _generation = tokio::time::timeout_at(deadline, self.generations.write())
                    .await
                    .map_err(|_| BUSY)?;
                let _mutation = tokio::time::timeout_at(deadline, self.chat_mutations.lock())
                    .await
                    .map_err(|_| BUSY)?;
                let result = tokio::time::timeout_at(deadline, async {
                    let (product, physical) = self
                        .resolve_conversation(&session_id, Some(generation))
                        .await?;
                    let source = DesktopHistoryBinding {
                        physical_id: conversation_uuid(&physical).ok_or(UNAVAILABLE)?,
                        generation,
                    };
                    let selection = match text.as_deref() {
                        Some(text) => ReplacementSelection::Edited {
                            message_id: &message_id,
                            text,
                        },
                        None => ReplacementSelection::Retry {
                            assistant_id: &message_id,
                        },
                    };
                    self.prepare_history_replacement(
                        product,
                        source,
                        operation,
                        expected_head,
                        selection,
                    )
                    .await
                })
                .await;
                let result = match result {
                    Ok(result) => result?,
                    Err(_) => {
                        // A dispatched SQLite write may still finish after the
                        // timeout. Abandon on the same writer before unlocking.
                        self.store
                            .abandon_desktop_history(product, operation)
                            .await
                            .map_err(|_| UNAVAILABLE)?;
                        return Err("Preparation timed out. Check the saved status.");
                    }
                };
                let published = self
                    .store
                    .publish_desktop_history(product, operation, result.target_head)
                    .await
                    .map_err(|_| "Could not confirm publication. Check the saved status.")?;
                let Some(intent) =
                    published.filter(|intent| intent.state == DesktopHistoryState::Published)
                else {
                    self.store
                        .abandon_desktop_history(product, operation)
                        .await
                        .map_err(|_| UNAVAILABLE)?;
                    return Err(STALE);
                };
                self.watches
                    .invalidate_desktop_streams(&result.intent.source.physical_id.to_string());
                replacement_status(operation, Some(&intent))
            }
            ChatAction::SubmitHistoryReplacement {
                session_id,
                operation_id,
                text,
            } => {
                let (product, operation) = history_ids(&session_id, &operation_id)?;
                let _generation = tokio::time::timeout_at(deadline, self.generations.read())
                    .await
                    .map_err(|_| BUSY)?;
                let _mutation = tokio::time::timeout_at(deadline, self.chat_mutations.lock())
                    .await
                    .map_err(|_| BUSY)?;
                self.submit_history_replacement(product, operation, generation, text, deadline)
                    .await
            }
            _ => Err(UNAVAILABLE),
        }
    }

    pub(super) async fn history_replacement_status(
        &self,
        session_id: &str,
        operation_id: &str,
    ) -> ChatResult {
        let (product, operation) = history_ids(session_id, operation_id)?;
        let _generation = self.generations.read().await;
        let intent = self
            .store
            .desktop_history_intent(product, operation)
            .await
            .map_err(|_| UNAVAILABLE)?;
        let mut reply = replacement_status(operation, intent.as_ref())?;
        if let Some(intent) = intent.filter(|intent| intent.state == DesktopHistoryState::Published)
        {
            let binding = self
                .store
                .desktop_history_binding(product)
                .await
                .map_err(|_| UNAVAILABLE)?;
            let session_id = intent.target.to_string();
            if binding.is_some_and(|binding| binding.physical_id == intent.target)
                && self.stored_chat_config(&session_id).await?.is_some()
            {
                let key = TimelineKey {
                    session_id,
                    branch_id: "main".into(),
                };
                let submission = reply["submissionId"].as_str().ok_or(UNAVAILABLE)?;
                let receipt = crate::desktop_receipts::submission_receipt(
                    &*self.store.timeline_store(),
                    &key,
                    submission,
                )
                .await?;
                if receipt["status"] == "accepted" {
                    reply["submissionReceipt"] =
                        json!({ "inputId": receipt["inputId"], "sequence": receipt["sequence"] });
                }
            }
        }
        Ok(reply)
    }

    async fn submit_history_replacement(
        &self,
        product: Uuid,
        operation: Uuid,
        generation: u64,
        text: Option<String>,
        deadline: tokio::time::Instant,
    ) -> ChatResult {
        let (mut runtime, key, head, input) = tokio::time::timeout_at(
            deadline,
            self.prepare_replacement_submission(product, operation, generation, text),
        )
        .await
        .map_err(|_| "Could not check whether the replacement can be sent.")??;
        if !self
            .store
            .claim_desktop_history_submission(product, operation, generation, head)
            .await
            .map_err(|_| UNAVAILABLE)?
        {
            return Err("The replacement cannot be sent again. Check its saved status.");
        }
        // After claiming, keep the gates until the runtime reply has settled
        // even if the caller has received a timeout or disconnected.
        let ack = runtime.call(Method::SubmitHistoryReplacement, json!({
            "sessionId": key.session_id, "branchId": "main", "input": input, "requireIdle": true,
        })).await?;
        let sequence = ack["sequence"].as_u64().ok_or(UNAVAILABLE)?;
        let (_, session) = self.index.session(&key.session_id).ok_or(UNAVAILABLE)?;
        let metadata = session
            .service::<DeepChatInputMetadata>("main")
            .map_err(|_| UNAVAILABLE)?;
        crate::facts::published(&metadata.timeline, sequence)
            .await
            .map_err(|_| UNAVAILABLE)?;
        Ok(Value::Null)
    }

    async fn prepare_replacement_submission(
        &self,
        product: Uuid,
        operation: Uuid,
        generation: u64,
        text: Option<String>,
    ) -> Result<(Runtime, TimelineKey, u64, InputMessageData), &'static str> {
        let (_, session_id) = self
            .resolve_conversation(&product.to_string(), Some(generation))
            .await?;
        self.chat_config(&session_id).await?;
        self.compactions.check_idle(&session_id)?;
        if self.is_product_archived(product)? {
            return Err("Restore this conversation before sending the replacement.");
        }
        let intent = self
            .store
            .desktop_history_intent(product, operation)
            .await
            .map_err(|_| UNAVAILABLE)?
            .filter(|intent| {
                intent.state == DesktopHistoryState::Published
                    && intent.target.to_string() == session_id
                    && intent.source.generation.checked_add(1) == Some(generation)
            })
            .ok_or(STALE)?;
        let metadata = intent.replacement.as_ref().ok_or(UNAVAILABLE)?;
        let store = self.store.timeline_store();
        let text = match (metadata.retry, text) {
            (false, Some(text)) => text,
            (true, None) => {
                let key = TimelineKey {
                    session_id: intent.source.physical_id.to_string(),
                    branch_id: "main".into(),
                };
                let sequence = intent.at.checked_add(1).ok_or(UNAVAILABLE)?;
                let row = desktop_chat_history_id::user_message(
                    &*store,
                    &key,
                    sequence,
                    &metadata.message_id.to_string(),
                )
                .await?
                .filter(|row| row.position.sequence == sequence)
                .ok_or(UNAVAILABLE)?;
                plain_resend_input(&row.event)
                    .ok_or(UNAVAILABLE)?
                    .1
                    .to_owned()
            }
            _ => return Err("The message does not match the published replacement."),
        };
        if !valid_text(&text)
            || <[u8; 32]>::from(Sha256::digest(text.as_bytes())) != metadata.text_digest
        {
            return Err("The message does not match the published replacement.");
        }
        let key = TimelineKey {
            session_id,
            branch_id: "main".into(),
        };
        let expected_head = intent
            .at
            .checked_add(u64::from(intent.at != 0))
            .ok_or(UNAVAILABLE)?;
        if store.head(&key).await.map_err(|_| UNAVAILABLE)? < expected_head {
            return Err(STALE);
        }
        let mut runtime = Runtime::connect(&self.runtime).await?;
        // A read-only context-usage probe or this submit itself may reopen the
        // private copy. Verify that every intervening durable event after the
        // fork cut is strictly a benign restore marker before claiming it.
        let head = self
            .idle_history_head(&mut runtime, &key, expected_head, true, STALE, BUSY)
            .await?;
        let mut input = InputMessageData::text(text, Some(InputMode::Queue));
        input.submission_id = Some(desktop_chat_history_id::submission_id(
            metadata.message_id,
            operation,
        ));
        Ok((runtime, key, head, input))
    }

    /// The caller serializes product operations (generation gate, then
    /// mutation lock). This method never appends an input or calls a model.
    async fn prepare_history_replacement(
        &self,
        product: Uuid,
        source: DesktopHistoryBinding,
        operation: Uuid,
        expected_head: u64,
        selection: ReplacementSelection<'_>,
    ) -> Result<PreparedReplacement, &'static str> {
        let (selection_kind, id) = match &selection {
            ReplacementSelection::Edited { message_id, .. } => ("edit", *message_id),
            ReplacementSelection::Retry { assistant_id } => ("retry", *assistant_id),
        };
        let edited = match selection {
            ReplacementSelection::Edited { text, .. } => Some(text),
            ReplacementSelection::Retry { .. } => None,
        };
        if !valid_activity_field(id)
            || expected_head == 0
            || edited.is_some_and(|text| !valid_text(text))
        {
            return Err(UNSUPPORTED);
        }
        let fingerprint: [u8; 32] = Sha256::digest(
            serde_json::to_vec(&json!([
                source.generation,
                expected_head,
                selection_kind,
                id,
                edited,
            ]))
            .map_err(|_| UNAVAILABLE)?,
        )
        .into();
        if self
            .store
            .desktop_history_intent(product, operation)
            .await
            .map_err(|_| UNAVAILABLE)?
            .is_some()
        {
            return Err("This replacement was already requested. Check its saved status instead.");
        }
        let session_id = source.physical_id.to_string();
        let config = self.chat_config(&session_id).await?;
        self.compactions.check_idle(&session_id)?;
        if self.is_product_archived(product)? {
            return Err("Restore this conversation before replacing a turn.");
        }
        let key = TimelineKey {
            session_id: session_id.clone(),
            branch_id: "main".into(),
        };
        let store = self.store.timeline_store();
        if store.head(&key).await.map_err(|_| UNAVAILABLE)? != expected_head {
            return Err(STALE);
        }
        let row = if edited.is_some() {
            desktop_chat_history_id::user_message(&*store, &key, expected_head, id)
                .await?
                .ok_or(UNSUPPORTED)?
        } else {
            let reply = desktop_chat_retry::event_by_id(&*store, &key, expected_head, id)
                .await?
                .ok_or(UNSUPPORTED)?;
            desktop_chat_retry::reply_turn(&*store, &key, expected_head, &reply, true)
                .await?
                .0
        };
        let (input, text) = plain_resend_input(&row.event).ok_or(UNSUPPORTED)?;
        if !valid_text(text) {
            return Err(UNSUPPORTED);
        }
        let message_id =
            conversation_uuid(desktop_chat_history_id::public_id(input, &row.event.id))
                .ok_or(UNSUPPORTED)?;
        let at = row.position.sequence.checked_sub(1).ok_or(UNSUPPORTED)?;
        store
            .batch_end(&key, at)
            .await
            .map_err(|_| "Cannot replace a message inside an atomic batch.")?;
        let model = model_row(&config.model.provider_id, &config.model.model_id);
        if self
            .model_through(&key, expected_head, model.clone())
            .await?
            != self.model_through(&key, at, model).await?
        {
            return Err(
                "The model changed after this message. Use a new chat draft to preserve the current model.",
            );
        }
        let was_cold = self.index.session(&session_id).is_none();
        let mut runtime = Runtime::connect(&self.runtime).await?;
        let source_head = self
            .idle_history_head(&mut runtime, &key, expected_head, was_cold, STALE, BUSY)
            .await?;
        let intent = self
            .store
            .reserve_desktop_history(
                product,
                operation,
                source,
                source_head,
                at,
                fingerprint,
                Some(DesktopHistoryReplacement {
                    message_id,
                    text_digest: Sha256::digest(edited.unwrap_or(text).as_bytes()).into(),
                    retry: edited.is_none(),
                }),
            )
            .await
            .map_err(|_| UNAVAILABLE)?
            .filter(|intent| intent.state == DesktopHistoryState::Preparing)
            .ok_or(STALE)?;
        let target_head = match self.index.fork_desktop_staging(product, operation).await {
            Ok(head) => head,
            Err(_) => {
                self.store
                    .abandon_desktop_history(product, operation)
                    .await
                    .map_err(|_| UNAVAILABLE)?;
                return Err(
                    "Could not prepare the private history. The original conversation is unchanged.",
                );
            }
        };
        Ok(PreparedReplacement {
            intent,
            target_head,
        })
    }
}

fn history_ids(session: &str, operation: &str) -> Result<(Uuid, Uuid), &'static str> {
    Ok((
        conversation_uuid(session).ok_or("Conversation not found.")?,
        conversation_uuid(operation).ok_or("Invalid replacement identity.")?,
    ))
}

fn replacement_status(operation: Uuid, intent: Option<&DesktopHistoryIntent>) -> ChatResult {
    let mut reply = json!({ "operationId": operation, "status": match intent.map(|intent| &intent.state) {
        None => "unknown", Some(DesktopHistoryState::Preparing) => "preparing",
        Some(DesktopHistoryState::Abandoned) => "abandoned", Some(DesktopHistoryState::Published) => "published",
    }});
    if let Some(intent) = intent.filter(|intent| intent.state == DesktopHistoryState::Published) {
        let replacement = intent.replacement.as_ref().ok_or(UNAVAILABLE)?;
        reply["generation"] = json!(intent.source.generation.checked_add(1).ok_or(UNAVAILABLE)?);
        reply["messageId"] = json!(replacement.message_id);
        reply["submissionId"] = json!(desktop_chat_history_id::submission_id(
            replacement.message_id,
            operation
        ));
        reply["submissionStarted"] = json!(intent.submission_started);
    }
    Ok(reply)
}

fn valid_text(text: &str) -> bool {
    !text.trim().is_empty() && text.trim() != "/compact" && text.len() <= 256 * 1024
}
