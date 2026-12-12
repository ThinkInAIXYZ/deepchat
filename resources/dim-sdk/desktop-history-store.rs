// Private desktop generation records in the same database as the timeline.
// These keys are not a SettingsService source and must not enter its public API.
use super::sqlite::DESKTOP_HISTORY_NAMESPACE;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct DesktopHistoryBinding {
    pub physical_id: uuid::Uuid,
    pub generation: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct DesktopHistoryIntent {
    pub source: DesktopHistoryBinding,
    pub source_head: u64,
    pub at: u64,
    pub fingerprint: [u8; 32],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement: Option<DesktopHistoryReplacement>,
    pub target: uuid::Uuid,
    pub state: DesktopHistoryState,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub submission_started: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct DesktopHistoryReplacement {
    pub message_id: uuid::Uuid,
    pub text_digest: [u8; 32],
    #[serde(default)]
    pub retry: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum DesktopHistoryState {
    Preparing,
    Abandoned,
    Published,
}

fn desktop_history_key(kind: &str, id: uuid::Uuid) -> String {
    format!("{DESKTOP_HISTORY_NAMESPACE}/{kind}/{id}")
}

fn desktop_history_read<T: serde::de::DeserializeOwned>(
    connection: &Connection,
    key: &str,
) -> Result<Option<T>> {
    let text: Option<String> = connection
        .query_row(
            "SELECT document FROM settings_documents WHERE source = ?1",
            [key],
            |row| row.get(0),
        )
        .optional()
        .map_err(error)?;
    text.map(|document| serde_json::from_str(&document).map_err(error))
        .transpose()
}

fn desktop_history_write<T: Serialize>(
    connection: &Connection,
    key: &str,
    record: &T,
) -> Result<()> {
    let document = serde_json::to_string(record).map_err(error)?;
    connection.execute(
        "INSERT INTO settings_documents (source, version, document, imported_revision) VALUES (?1, 1, ?2, 'deepchat') \
         ON CONFLICT (source) DO UPDATE SET version = version + 1, document = excluded.document",
        params![key, document],
    ).map_err(error)?;
    Ok(())
}

fn desktop_history_binding(
    connection: &Connection,
    product: uuid::Uuid,
) -> Result<Option<DesktopHistoryBinding>> {
    if desktop_history_read::<uuid::Uuid>(connection, &desktop_history_key("physical", product))?
        .is_some()
    {
        return Ok(None);
    }
    Ok(Some(
        desktop_history_read(connection, &desktop_history_key("product", product))?.unwrap_or(
            DesktopHistoryBinding {
                physical_id: product,
                generation: 0,
            },
        ),
    ))
}

fn desktop_history_head(connection: &Connection, session_id: uuid::Uuid) -> Result<Option<u64>> {
    connection
        .query_row(
            "SELECT branch.sequence FROM timeline_branches AS branch \
             JOIN agent_sessions AS session ON session.session_id = branch.session_id \
             WHERE branch.session_id = ?1 AND branch.branch_id = 'main'",
            [session_id.to_string()],
            |row| read_sequence(row, 0),
        )
        .optional()
        .map_err(error)
}

/// Checks a complete publication chain before selecting anything to remove.
/// Metadata stays in place after deletion, so a partial delete can continue
/// and a private physical ID can never resolve as a new public conversation.
fn desktop_history_cleanup(
    connection: &Connection,
    product: uuid::Uuid,
) -> Result<Vec<uuid::Uuid>> {
    let invalid = || error("invalid native conversation history for deletion");
    let binding = desktop_history_binding(connection, product)?.ok_or_else(invalid)?;
    let intent_key = desktop_history_key("intent", product);
    let prefix = format!("{intent_key}/");
    let mut query = connection
        .prepare(
            "SELECT source, document FROM settings_documents WHERE source >= ?1 AND source < ?2",
        )
        .map_err(error)?;
    let records = query
        .query_map(params![prefix, format!("{intent_key}0")], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(error)?;
    let mut intents = Vec::new();
    let mut targets = BTreeSet::new();
    let mut published = BTreeMap::new();
    for record in records {
        let (key, document) = record.map_err(error)?;
        let operation = key
            .strip_prefix(&prefix)
            .and_then(|id| id.parse::<uuid::Uuid>().ok())
            .ok_or_else(invalid)?;
        if key != format!("{prefix}{operation}") {
            return Err(invalid());
        }
        let intent: DesktopHistoryIntent =
            serde_json::from_str(&document).map_err(|_| invalid())?;
        if intent.target == product
            || intent.at > intent.source_head
            || !targets.insert(intent.target)
            || desktop_history_read::<uuid::Uuid>(
                connection,
                &desktop_history_key("physical", intent.target),
            )? != Some(product)
            || desktop_history_read::<DesktopHistoryBinding>(
                connection,
                &desktop_history_key("product", intent.target),
            )?
            .is_some()
        {
            return Err(invalid());
        }
        if intent.state == DesktopHistoryState::Published {
            let generation = intent
                .source
                .generation
                .checked_add(1)
                .ok_or_else(invalid)?;
            if published.insert(generation, intent.target).is_some() {
                return Err(invalid());
            }
        }
        intents.push((key, intent));
    }
    if u64::try_from(published.len()).ok() != Some(binding.generation) {
        return Err(invalid());
    }
    published.insert(0, product);
    if published.get(&binding.generation) != Some(&binding.physical_id)
        || published.keys().copied().ne(0..=binding.generation)
    {
        return Err(invalid());
    }

    let mut hidden = Vec::new();
    if binding.generation != 0 {
        check_desktop_history_origin(connection, product, SessionOrigin::Client)?;
        hidden.push(product);
    }
    for (_, intent) in &intents {
        if published.get(&intent.source.generation) != Some(&intent.source.physical_id) {
            return Err(invalid());
        }
        let origin = if intent.state == DesktopHistoryState::Published {
            SessionOrigin::Client
        } else {
            SessionOrigin::Internal
        };
        check_desktop_history_origin(connection, intent.target, origin)?;
        if intent.target != binding.physical_id {
            hidden.push(intent.target);
        }
    }
    for (key, mut intent) in intents {
        if intent.state == DesktopHistoryState::Preparing {
            intent.state = DesktopHistoryState::Abandoned;
            desktop_history_write(connection, &key, &intent)?;
        }
    }
    Ok(hidden)
}

fn check_desktop_history_origin(
    connection: &Connection,
    physical: uuid::Uuid,
    expected: SessionOrigin,
) -> Result<()> {
    let row: Option<(String, bool)> = connection
        .query_row(
            "SELECT origin, leader_session_id IS NULL FROM agent_sessions WHERE session_id = ?1",
            [physical.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(error)?;
    // No session row is normal for a partial copy or an interrupted delete.
    if row.is_some_and(|(origin, root)| !root || origin != expected.as_str()) {
        return Err(error("invalid native conversation origin for deletion"));
    }
    Ok(())
}

impl SessionStore {
    pub(crate) async fn abandon_desktop_history_for_deletion(
        &self,
        product: uuid::Uuid,
    ) -> Result<Vec<uuid::Uuid>> {
        // A copy can outlive its caller. Wait behind that copy and keep the
        // same lock through the transaction even if this await is cancelled.
        // A copy that starts after this commit sees Abandoned and cannot write.
        let ownership = self.ownership.clone().lock_owned().await;
        self.timeline
            .db
            .run(move |db| {
                let _ownership = ownership;
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(error)?;
                let hidden = desktop_history_cleanup(&tx, product)?;
                tx.commit().map_err(error)?;
                Ok(hidden)
            })
            .await
    }

    /// Returns None for every privately allocated physical ID, even after
    /// publication. Callers still perform ordinary authorization/existence
    /// checks on the resolved timeline.
    pub async fn desktop_history_binding(
        &self,
        product: uuid::Uuid,
    ) -> Result<Option<DesktopHistoryBinding>> {
        self.timeline
            .db
            .run_read(move |db| {
                let tx = db.transaction().map_err(error)?;
                desktop_history_binding(&tx, product)
            })
            .await
    }

    /// Projects a catalog row onto its current public product identity. A
    /// superseded, failed, or still-preparing physical row never projects.
    pub async fn desktop_history_product(
        &self,
        physical: uuid::Uuid,
    ) -> Result<Option<(uuid::Uuid, u64)>> {
        self.timeline
            .db
            .run_read(move |db| {
                let tx = db.transaction().map_err(error)?;
                let product = desktop_history_read::<uuid::Uuid>(
                    &tx,
                    &desktop_history_key("physical", physical),
                )?
                .unwrap_or(physical);
                Ok(desktop_history_binding(&tx, product)?
                    .filter(|binding| binding.physical_id == physical)
                    .map(|binding| (product, binding.generation)))
            })
            .await
    }

    pub async fn desktop_history_intent(
        &self,
        product: uuid::Uuid,
        operation: uuid::Uuid,
    ) -> Result<Option<DesktopHistoryIntent>> {
        let key = format!("{}/{operation}", desktop_history_key("intent", product));
        self.timeline
            .db
            .run_read(move |db| desktop_history_read(db, &key))
            .await
    }

    /// Reserves exactly one physical ID per operation before any fork can
    /// become durable. A repeat with the same identity reads the original
    /// intent, including its terminal state, without starting any work.
    pub async fn reserve_desktop_history(
        &self,
        product: uuid::Uuid,
        operation: uuid::Uuid,
        source: DesktopHistoryBinding,
        source_head: u64,
        at: u64,
        fingerprint: [u8; 32],
        replacement: Option<DesktopHistoryReplacement>,
    ) -> Result<Option<DesktopHistoryIntent>> {
        if at > source_head {
            return Ok(None);
        }
        let key = format!("{}/{operation}", desktop_history_key("intent", product));
        let storage = self.timeline.db.clone();
        self.timeline
            .db
            .run(move |db| {
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(error)?;
                if let Some(intent) = desktop_history_read::<DesktopHistoryIntent>(&tx, &key)? {
                    return Ok((intent.source == source
                        && intent.source_head == source_head
                        && intent.at == at
                        && intent.fingerprint == fingerprint
                        && intent.replacement == replacement)
                        .then_some(intent));
                }
                if desktop_history_binding(&tx, product)?.as_ref() != Some(&source)
                    || desktop_history_head(&tx, source.physical_id)? != Some(source_head)
                {
                    return Ok(None);
                }
                let target = uuid::Uuid::new_v4();
                let reverse = desktop_history_key("physical", target);
                let occupied: bool = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM agent_sessions WHERE session_id = ?1) \
                 OR EXISTS(SELECT 1 FROM timeline_branches WHERE session_id = ?1) \
                 OR EXISTS(SELECT 1 FROM session_owners WHERE session_id = ?1)",
                        [target.to_string()],
                        |row| row.get(0),
                    )
                    .map_err(error)?;
                if occupied
                    || target == product
                    || desktop_history_read::<uuid::Uuid>(&tx, &reverse)?.is_some()
                    || desktop_history_read::<DesktopHistoryBinding>(
                        &tx,
                        &desktop_history_key("product", target),
                    )?
                    .is_some()
                {
                    return Err(error("desktop history target is already reserved"));
                }
                let intent = DesktopHistoryIntent {
                    source,
                    source_head,
                    at,
                    fingerprint,
                    replacement,
                    target,
                    state: DesktopHistoryState::Preparing,
                    submission_started: false,
                };
                storage.ensure_desktop_history_fence(&tx)?;
                desktop_history_write(&tx, &reverse, &product)?;
                desktop_history_write(&tx, &key, &intent)?;
                tx.commit().map_err(error)?;
                Ok(Some(intent))
            })
            .await
    }

    /// Irreversibly claims the one explicit submission for a published
    /// replacement. A missed acknowledgement or restart may read its receipt,
    /// but must never send the same replacement a second time.
    pub async fn claim_desktop_history_submission(
        &self,
        product: uuid::Uuid,
        operation: uuid::Uuid,
        generation: u64,
        target_head: u64,
    ) -> Result<bool> {
        let key = format!("{}/{operation}", desktop_history_key("intent", product));
        self.timeline
            .db
            .run(move |db| {
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(error)?;
                let Some(mut intent) = desktop_history_read::<DesktopHistoryIntent>(&tx, &key)?
                else {
                    return Ok(false);
                };
                let binding = DesktopHistoryBinding {
                    physical_id: intent.target,
                    generation,
                };
                if intent.state != DesktopHistoryState::Published
                    || intent.replacement.is_none()
                    || intent.submission_started
                    || intent.source.generation.checked_add(1) != Some(generation)
                    || desktop_history_binding(&tx, product)?.as_ref() != Some(&binding)
                    || desktop_history_head(&tx, intent.target)? != Some(target_head)
                {
                    return Ok(false);
                }
                intent.submission_started = true;
                desktop_history_write(&tx, &key, &intent)?;
                tx.commit().map_err(error)?;
                Ok(true)
            })
            .await
    }

    /// Both head comparisons and the generation/receipt update use the same
    /// SQLite transaction as timeline appends. There is no intermediate
    /// state in which the new binding exists without a published receipt.
    pub async fn publish_desktop_history(
        &self,
        product: uuid::Uuid,
        operation: uuid::Uuid,
        target_head: u64,
    ) -> Result<Option<DesktopHistoryIntent>> {
        let key = format!("{}/{operation}", desktop_history_key("intent", product));
        self.timeline.db.run(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate).map_err(error)?;
            let Some(mut intent) = desktop_history_read::<DesktopHistoryIntent>(&tx, &key)? else {
                return Ok(None);
            };
            if intent.state == DesktopHistoryState::Preparing {
                if intent.at.checked_add(u64::from(intent.at != 0)) != Some(target_head)
                    || desktop_history_binding(&tx, product)?.as_ref() != Some(&intent.source)
                    || desktop_history_head(&tx, intent.source.physical_id)? != Some(intent.source_head)
                    || desktop_history_head(&tx, intent.target)? != Some(target_head)
                    || desktop_history_read::<uuid::Uuid>(&tx, &desktop_history_key("physical", intent.target))? != Some(product)
                {
                    return Ok(None);
                }
                let same_owner: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM session_owners AS source JOIN session_owners AS target \
                     ON target.agent_id = source.agent_id AND target.protocol_version = source.protocol_version \
                     WHERE source.session_id = ?1 AND target.session_id = ?2)",
                    params![intent.source.physical_id.to_string(), intent.target.to_string()],
                    |row| row.get(0),
                ).map_err(error)?;
                let is_fork = if intent.at == 0 {
                    true
                } else {
                    tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM timeline_events WHERE session_id = ?1 \
                         AND branch_id = 'main' AND sequence = ?2 AND kind = 'session/forked')",
                        params![intent.target.to_string(), sql_sequence(intent.at + 1)?],
                        |row| row.get::<_, bool>(0),
                    ).map_err(error)?
                };
                if !same_owner || !is_fork {
                    return Ok(None);
                }
                if tx.execute(
                    "UPDATE agent_sessions SET origin = ?2 WHERE session_id = ?1 AND origin = ?3",
                    params![intent.target.to_string(), SessionOrigin::Client.as_str(), SessionOrigin::Internal.as_str()],
                ).map_err(error)? != 1 {
                    return Ok(None);
                }
                let generation = intent.source.generation.checked_add(1).ok_or_else(|| error("desktop history generation exhausted"))?;
                let binding = DesktopHistoryBinding { physical_id: intent.target, generation };
                intent.state = DesktopHistoryState::Published;
                desktop_history_write(&tx, &desktop_history_key("product", product), &binding)?;
                desktop_history_write(&tx, &key, &intent)?;
                tx.commit().map_err(error)?;
            }
            Ok(Some(intent))
        }).await
    }

    /// Abandoning an unconfirmed preparation never changes the binding. Its
    /// physical ID remains private even if a delayed fork finishes later.
    pub async fn abandon_desktop_history(
        &self,
        product: uuid::Uuid,
        operation: uuid::Uuid,
    ) -> Result<Option<DesktopHistoryIntent>> {
        let key = format!("{}/{operation}", desktop_history_key("intent", product));
        self.timeline
            .db
            .run(move |db| {
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(error)?;
                let Some(mut intent) = desktop_history_read::<DesktopHistoryIntent>(&tx, &key)?
                else {
                    return Ok(None);
                };
                if intent.state == DesktopHistoryState::Preparing {
                    intent.state = DesktopHistoryState::Abandoned;
                    desktop_history_write(&tx, &key, &intent)?;
                    tx.commit().map_err(error)?;
                }
                Ok(Some(intent))
            })
            .await
    }
}
