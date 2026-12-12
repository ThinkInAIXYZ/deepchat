// Private desktop generation records in the same database as the timeline.
// These keys are not a SettingsService source and must not enter its public API.
const DESKTOP_HISTORY_NAMESPACE: &str = "deepchat/internal/history-v1";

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
    pub target: uuid::Uuid,
    pub state: DesktopHistoryState,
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

impl SessionStore {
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
    ) -> Result<Option<DesktopHistoryIntent>> {
        if at > source_head {
            return Ok(None);
        }
        let key = format!("{}/{operation}", desktop_history_key("intent", product));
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
                        && intent.fingerprint == fingerprint)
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
                    target,
                    state: DesktopHistoryState::Preparing,
                };
                desktop_history_write(&tx, &reverse, &product)?;
                desktop_history_write(&tx, &key, &intent)?;
                tx.commit().map_err(error)?;
                Ok(Some(intent))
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
