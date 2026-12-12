impl AgentIndex {
    /// Restores the active product generation's index entry from a durable
    /// binding, without loading the Session. Repeating this after a lost
    /// publication reply or a cold start does not perform a mutation.
    pub async fn activate_desktop_generation(
        &self,
        product: uuid::Uuid,
    ) -> dim_agent_runtime::Result<crate::storage::DesktopHistoryBinding> {
        let store = self
            .session_store
            .as_ref()
            .ok_or_else(|| AgentError::Closed(product.to_string()))?;
        let (binding, agent_id, version) = store
            .desktop_generation_owner(product)
            .await?
            .ok_or_else(|| AgentError::Closed(product.to_string()))?;
        let id = binding.physical_id.to_string();
        let slot = self.slot(&id);
        let _gate = slot.gate.lock().await;
        if slot.closed.load(Ordering::Acquire) || self.stopping.is_cancelled() {
            return Err(AgentError::Closed(id));
        }
        let mut inner = self.directory.inner.lock().expect("agent index");
        if let Some(reason) = inner.unavailable_sessions.get(&id) {
            return Err(AgentError::Storage(reason.clone()));
        }
        if inner
            .agents
            .get(&agent_id)
            .is_none_or(|entry| entry.host.owner.is_some())
        {
            return Err(AgentError::Closed(id));
        }
        let recorded = (agent_id, version);
        if let Some(existing) = inner.versions.get(&id) {
            if existing != &recorded {
                return Err(AgentError::Storage(
                    "desktop generation owner changed".into(),
                ));
            }
        } else {
            inner.versions.insert(id, recorded);
        }
        Ok(binding)
    }

    /// Checks and materializes a reserved desktop history fork without loading
    /// its target Session. This is an in-process host API, not a generic RPC:
    /// the caller must serialize product mutations and check the source is
    /// idle before reserving its head. Publication has its own durable CAS.
    pub async fn fork_desktop_staging(
        &self,
        product: uuid::Uuid,
        operation: uuid::Uuid,
    ) -> dim_agent_runtime::Result<u64> {
        let store = self
            .session_store
            .as_ref()
            .ok_or_else(|| AgentError::InvalidInput("a fork needs the native store".into()))?;
        let intent = store
            .desktop_history_intent(product, operation)
            .await?
            .filter(|intent| intent.state == crate::storage::DesktopHistoryState::Preparing)
            .ok_or_else(|| {
                AgentError::InvalidInput("desktop history fork was not reserved".into())
            })?;
        let source = intent.source.physical_id.to_string();
        let (_usage, _version, config, record) = self.check_fork(store, &source, intent.at).await?;
        Self::authorize_fork_project(self.settings.clone(), self.stopping.clone(), config.cwd)
            .await?;
        store
            .copy_desktop_staging(product, operation, &record)
            .await
    }

    /// Removes only hidden physical versions of a conversation. The desktop
    /// caller serializes generation changes, checks the active version is
    /// idle, and deletes it through the ordinary path after this succeeds.
    pub async fn delete_inactive_desktop_history(
        &self,
        product: uuid::Uuid,
    ) -> dim_agent_runtime::Result<()> {
        let store = self
            .session_store
            .as_ref()
            .ok_or_else(|| AgentError::Closed(product.to_string()))?;
        for physical in store.abandon_desktop_history_for_deletion(product).await? {
            self.delete(&physical.to_string()).await?;
        }
        Ok(())
    }

    async fn authorize_fork_project(
        settings: Option<Arc<SettingsService>>,
        stopping: CancellationToken,
        cwd: String,
    ) -> dim_agent_runtime::Result<()> {
        if let Some(settings) = settings {
            settings
                .authorize_project(cwd.into(), &stopping)
                .await
                .map_err(|error| AgentError::fault("project authorization", error.to_string()))?;
        }
        Ok(())
    }
}
