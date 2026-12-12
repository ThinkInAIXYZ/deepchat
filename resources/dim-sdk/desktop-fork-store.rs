struct DesktopStagingFork {
    product: uuid::Uuid,
    operation: uuid::Uuid,
    intent: DesktopHistoryIntent,
}

impl DesktopStagingFork {
    fn check(&self, connection: &Connection) -> Result<()> {
        let key = format!(
            "{}/{}",
            desktop_history_key("intent", self.product),
            self.operation
        );
        if self.intent.state != DesktopHistoryState::Preparing
            || self.intent.target == self.intent.source.physical_id
            || self.intent.at > self.intent.source_head
            || desktop_history_read::<DesktopHistoryIntent>(connection, &key)?.as_ref()
                != Some(&self.intent)
            || desktop_history_binding(connection, self.product)?.as_ref()
                != Some(&self.intent.source)
            || desktop_history_head(connection, self.intent.source.physical_id)?
                != Some(self.intent.source_head)
            || desktop_history_read::<uuid::Uuid>(
                connection,
                &desktop_history_key("physical", self.intent.target),
            )? != Some(self.product)
        {
            return Err(error(
                "desktop history preparation no longer owns the reserved fork",
            ));
        }
        Ok(())
    }

    fn head(&self) -> u64 {
        // A nonempty fork appends one SessionForked event to the copied prefix.
        self.intent
            .at
            .saturating_add(u64::from(self.intent.at != 0))
    }
}

fn desktop_staging_head(
    connection: &Connection,
    intent: &DesktopHistoryIntent,
) -> Result<Option<u64>> {
    let target = intent.target.to_string();
    let origin: Option<String> = connection
        .query_row(
            "SELECT origin FROM agent_sessions WHERE session_id = ?1",
            [&target],
            |row| row.get(0),
        )
        .optional()
        .map_err(error)?;
    match origin {
        None => Ok(None),
        Some(origin) if origin == SessionOrigin::Internal.as_str() => {
            desktop_history_head(connection, intent.target)?
                .map(Some)
                .ok_or_else(|| error("desktop staging fork is missing its main branch"))
        }
        Some(_) => Err(error("desktop staging fork is not internal")),
    }
}

fn desktop_staging_has_rows(connection: &Connection, target: &str) -> Result<bool> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM timeline_branches WHERE session_id = ?1) \
             OR EXISTS(SELECT 1 FROM timeline_events WHERE session_id = ?1) \
             OR EXISTS(SELECT 1 FROM timeline_content WHERE session_id = ?1)",
            [target],
            |row| row.get(0),
        )
        .map_err(error)
}

fn copy_desktop_identity_metadata(
    connection: &Connection,
    source: &str,
    target: &str,
) -> Result<()> {
    connection
        .execute(
            "INSERT INTO session_metadata (session_id, revision, title, title_source) \
             SELECT ?2, revision, title, title_source FROM session_metadata WHERE session_id = ?1",
            params![source, target],
        )
        .map_err(error)?;
    connection
        .execute(
            "INSERT INTO session_worktrees (session_id, repository, root, subtree) \
             SELECT ?2, repository, root, subtree FROM session_worktrees WHERE session_id = ?1",
            params![source, target],
        )
        .map_err(error)?;
    Ok(())
}

impl SessionStore {
    pub(crate) async fn desktop_generation_owner(
        &self,
        product: uuid::Uuid,
    ) -> Result<Option<(DesktopHistoryBinding, String, u32)>> {
        self.timeline
            .db
            .run_read(move |db| {
                let tx = db.transaction().map_err(error)?;
                let Some(binding) = desktop_history_binding(&tx, product)? else {
                    return Ok(None);
                };
                let owner: Option<(String, u32)> = tx
                    .query_row(
                        "SELECT owner.agent_id, owner.protocol_version FROM session_owners AS owner \
                         JOIN agent_sessions AS session ON session.session_id = owner.session_id \
                         JOIN agents AS agent ON agent.agent_id = owner.agent_id \
                         WHERE owner.session_id = ?1 AND session.origin = 'client' \
                         AND agent.owner_session_id IS NULL AND owner.protocol_version BETWEEN 1 AND ?2",
                        params![binding.physical_id.to_string(), crate::protocol::PROTOCOL_VERSION],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()
                    .map_err(error)?;
                Ok(owner.map(|(agent, version)| (binding, agent, version)))
            })
            .await
    }

    /// Host-only storage primitive for an AgentIndex-validated fork. The
    /// operation, not the caller, determines the target id and cut. Never
    /// creates a live Session or publishes it in the public catalog.
    pub async fn copy_desktop_staging(
        &self,
        product: uuid::Uuid,
        operation: uuid::Uuid,
        config: &str,
    ) -> Result<u64> {
        let store = self.clone();
        let config = config.to_owned();
        // The blocking copy outlives a cancelled await. Own the same lock
        // until it actually settles so the next attempt cannot overlap it.
        tokio::spawn(async move {
            let _ownership = store.ownership.lock().await;
            let intent = store
                .desktop_history_intent(product, operation)
                .await?
                .ok_or_else(|| error("desktop history preparation was not reserved"))?;
            let source = intent.source.physical_id.to_string();
            let target = intent.target.to_string();
            let staging = DesktopStagingFork {
                product,
                operation,
                intent,
            };
            let head = staging.head();
            store
                .timeline
                .copy_fork_session(&source, &target, staging.intent.at, &config, Some(staging))
                .await?;
            Ok(head)
        })
        .await
        .map_err(error)?
    }
}
