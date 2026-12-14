// Product-level project membership is independent of a physical session's execution cwd.
impl SessionStore {
    pub async fn desktop_unassigned_projects(
        &self,
        products: Vec<uuid::Uuid>,
    ) -> Result<BTreeSet<uuid::Uuid>> {
        self.timeline
            .db
            .run_read(move |db| {
                let mut query = db
                    .prepare(
                        "SELECT ids.value FROM json_each(?1) ids JOIN settings_documents d
                 ON d.source = ?2 || ids.value WHERE d.document = 'true'",
                    )
                    .map_err(error)?;
                let ids = serde_json::to_string(&products).map_err(error)?;
                let rows = query
                    .query_map(
                        params![ids, format!("{DESKTOP_HISTORY_NAMESPACE}/unassigned/")],
                        |row| row.get::<_, String>(0),
                    )
                    .map_err(error)?;
                rows.map(|row| row.map_err(error)?.parse().map_err(error))
                    .collect()
            })
            .await
    }

    pub async fn removed_desktop_workspaces(
        &self,
        ids: Vec<uuid::Uuid>,
    ) -> Result<Vec<uuid::Uuid>> {
        self.timeline
            .db
            .run_read(move |db| {
                let tx = db.transaction().map_err(error)?;
                let mut removed = Vec::new();
                for id in ids {
                    if desktop_history_read::<String>(
                        &tx,
                        &desktop_history_key("removed-workspace", id),
                    )?
                    .is_some()
                    {
                        removed.push(id);
                    }
                }
                Ok(removed)
            })
            .await
    }

    pub async fn detach_desktop_project(
        &self,
        workspace: uuid::Uuid,
        path: String,
        public_agents: Vec<String>,
        eligible: fn(&SessionConfig) -> bool,
    ) -> Result<()> {
        let storage = self.timeline.db.clone();
        self.timeline
            .db
            .run(move |db| {
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(error)?;
                let receipt = desktop_history_key("removed-workspace", workspace);
                if let Some(previous) = desktop_history_read::<String>(&tx, &receipt)? {
                    return if previous == path {
                        Ok(())
                    } else {
                        Err(error("Workspace removal does not match the original path"))
                    };
                }
                let joins = desktop_history_visibility_joins("c.session_id");
                let visible = desktop_history_visible_sql("c.session_id");
                let sql = format!("SELECT COALESCE(json_extract(dr.document,'$'), c.session_id), s.config
                    FROM session_catalog c JOIN agent_sessions s ON s.session_id=c.session_id
                    JOIN session_owners o ON o.session_id=s.session_id
                    JOIN timeline_branches b ON b.session_id=s.session_id AND b.branch_id='main'
                    {joins} WHERE ({visible}) AND c.cwd=?1 AND s.origin NOT IN ('internal','acp','automation')
                    AND o.protocol_version<=?2 AND o.agent_id IN (SELECT value FROM json_each(?3))");
                storage.ensure_desktop_history_fence(&tx)?;
                {
                    let mut query = tx.prepare(&sql).map_err(error)?;
                    let agents = serde_json::to_string(&public_agents).map_err(error)?;
                    let rows = query.query_map(params![path, crate::protocol::PROTOCOL_VERSION, agents], |row| {
                        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                    }).map_err(error)?;
                    let mut products = Vec::new();
                    for row in rows {
                        let (id, config) = row.map_err(error)?;
                        if let Ok(product) = uuid::Uuid::parse_str(&id)
                            && let Ok(config) = serde_json::from_str::<SessionConfig>(&config)
                            && config.cwd == path && eligible(&config) {
                            products.push(product);
                        }
                    }
                    drop(query);
                    for id in products {
                        desktop_history_write(&tx, &desktop_history_key("unassigned", id), &true)?;
                    }
                }
                desktop_history_write(&tx, &receipt, &path)?;
                tx.commit().map_err(error)
            })
            .await
    }
}
