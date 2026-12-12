function replace(source, before, after) {
  if (source.split(before).length !== 2) throw new Error('Native desktop fork seam changed')
  return source.replace(before, after)
}

export function patchDesktopForkAgents(source) {
  source = replace(
    source,
    `        let usage = self.acquire(source).await?;
        let session = &usage.session;
        if session.config().collaboration_role == CollaborationRole::Member {`,
    `        let (usage, version, config, record) = self.check_fork(&store, source, at).await?;
        let source = source.to_owned();
        let (id, prepare) = self.prepared(config.cwd.clone(), move |fork| {
            Box::pin(async move { store.fork_session(&source, &fork, at, &record).await })
        });
        let creation = usage
            .host
            .agent
            .create_prepared_session(id.clone(), config, prepare);
        let fork = self
            .admit(&id, &usage.host.agent_id, version, creation)
            .await?;
        self.ctx
            .get()
            .expect("AgentsPlugin apply sets its context")
            .parallel(SessionRestored {
                agent_id: usage.host.agent_id.clone(),
                session_id: id,
            })
            .await?;
        Ok(fork)
    }

    async fn check_fork(
        &self,
        store: &SessionStore,
        source: &str,
        at: u64,
    ) -> dim_agent_runtime::Result<(SessionUse, u32, SessionConfig, String)> {
        let usage = self.acquire(source).await?;
        let session = &usage.session;
        if session.config().collaboration_role == CollaborationRole::Member {`
  )
  source = replace(
    source,
    `        let source = source.to_owned();
        let (id, prepare) = self.prepared(config.cwd.clone(), move |fork| {
            Box::pin(async move { store.fork_session(&source, &fork, at, &record).await })
        });
        let creation = usage
            .host
            .agent
            .create_prepared_session(id.clone(), config, prepare);
        let fork = self
            .admit(&id, &usage.host.agent_id, version, creation)
            .await?;
        self.ctx
            .get()
            .expect("AgentsPlugin apply sets its context")
            .parallel(SessionRestored {
                agent_id: usage.host.agent_id.clone(),
                session_id: id,
            })
            .await?;
        Ok(fork)
    }
    /// \`agent.create\``,
    `        Ok((usage, version, config, record))
    }
    /// \`agent.create\``
  )
  return replace(
    source,
    `        let step = step(id.clone());
        let settings = self.settings.clone();
        let stopping = self.stopping.clone();
        (
            id,
            Box::pin(async move {
                if let Some(settings) = settings {
                    settings
                        .authorize_project(cwd.into(), &stopping)
                        .await
                        .map_err(|error| {
                            AgentError::fault("project authorization", error.to_string())
                        })?;
                }
                step.await
            }),
        )`,
    `        let step = step(id.clone());
        let settings = self.settings.clone();
        let stopping = self.stopping.clone();
        (
            id,
            Box::pin(async move {
                Self::authorize_fork_project(settings, stopping, cwd).await?;
                step.await
            }),
        )`
  )
}

export function patchDesktopForkStore(source) {
  source = replace(
    source,
    `        let (references, arrays) = fork_references(&self.db, source, at).await?;`,
    `        self.copy_fork_session(source, fork, at, config, None)
            .await
    }

    async fn copy_fork_session(
        &self,
        source: &str,
        fork: &str,
        at: u64,
        config: &str,
        staging: Option<DesktopStagingFork>,
    ) -> Result<()> {
        let (references, arrays) = fork_references(&self.db, source, at).await?;`
  )
  source = replace(
    source,
    `                copy_fork(connection, &source, &fork, at, &content, &arrays, &config)`,
    `                copy_fork(connection, &source, &fork, at, &content, &arrays, &config, staging)`
  )
  source = replace(
    source,
    `    config: &str,
) -> Result<()> {
    let copied = copy_fork_rows(connection, source, fork, at, content, arrays, config);`,
    `    config: &str,
    staging: Option<DesktopStagingFork>,
) -> Result<()> {
    // A delayed or repeated worker must never roll back another worker's fork.
    if let Some(staging) = &staging {
        staging.check(connection)?;
        if let Some(head) = desktop_staging_head(connection, &staging.intent)? {
            return (head == staging.head())
                .then_some(())
                .ok_or_else(|| error("desktop staging fork has an unexpected head"));
        }
        // A previous process can have stopped after copying chunks but
        // before making the fork durable. Only this reserved, private ID
        // is cleaned; the source is never closed, truncated or deleted.
        if desktop_staging_has_rows(connection, fork)? {
            drop_session(connection, fork)?;
        }
    }
    let copied = copy_fork_rows(connection, source, fork, at, content, arrays, config, staging);`
  )
  source = replace(
    source,
    `    config: &str,
) -> Result<()> {
    let cut = sql_sequence(at)?;`,
    `    config: &str,
    staging: Option<DesktopStagingFork>,
) -> Result<()> {
    let cut = sql_sequence(at)?;`
  )
  source = replace(
    source,
    `        // A fork is a new Session of the client that forked it, never its
        // source's origin (session classification §3.2).`,
    `        if let Some(staging) = &staging {
            staging.check(tx)?;
        }
        // A public fork is a new Session of the client that forked it. A
        // desktop staging fork stays internal until generation publication.
        let origin = if staging.is_some() {
            SessionOrigin::Internal
        } else {
            SessionOrigin::Client
        };`
  )
  source = replace(
    source,
    `                SessionOrigin::Client.as_str()`,
    `                origin.as_str()`
  )
  return replace(
    source,
    `        super::catalog::initialize_session_catalog(tx, fork)?;
        files::share(tx, source, fork).map_err(error)?;`,
    `        if staging.is_some() {
            copy_desktop_identity_metadata(tx, source, fork)?;
        }
        super::catalog::initialize_session_catalog(tx, fork)?;
        files::share(tx, source, fork).map_err(error)?;`
  )
}
