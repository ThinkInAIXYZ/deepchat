use super::{CreateLine, TimelineTree};
use dim_agent_runtime::{
    BoxFuture, BranchDirectory, BranchDirectoryEntry, BranchOptions, Result, Session, TimelineInfo,
};
use dim_agent_types::BranchSource;

pub fn tree(session: &Session) -> Result<std::sync::Arc<TimelineTree>> {
    session.session_service::<TimelineTree>()
}

pub trait SessionTreeExt {
    fn branch(
        &self,
        parent: String,
        at: u64,
        options: BranchOptions,
    ) -> BoxFuture<'_, Result<String>>;
    fn branch_with_admission(
        &self,
        parent: String,
        at: u64,
        options: BranchOptions,
        admission: tokio_util::sync::CancellationToken,
    ) -> BoxFuture<'_, Result<String>>;
    fn branches(&self) -> Vec<TimelineInfo>;
    fn directory(&self) -> Vec<BranchDirectoryEntry>;
    fn complete_directory(&self) -> BranchDirectory;
    fn default_and_directory(&self) -> (String, Vec<BranchDirectoryEntry>);
    fn default_branch(&self) -> Result<String>;
    fn end_branch(&self, line: &str, source: BranchSource) -> BoxFuture<'_, Result<()>>;
    fn set_default_branch(&self, line: &str, source: BranchSource)
    -> BoxFuture<'_, Result<String>>;
}

impl SessionTreeExt for Session {
    fn branch(
        &self,
        parent: String,
        at: u64,
        options: BranchOptions,
    ) -> BoxFuture<'_, Result<String>> {
        self.branch_with_admission(
            parent,
            at,
            options,
            tokio_util::sync::CancellationToken::new(),
        )
    }
    fn branch_with_admission(
        &self,
        parent: String,
        at: u64,
        options: BranchOptions,
        admission: tokio_util::sync::CancellationToken,
    ) -> BoxFuture<'_, Result<String>> {
        Box::pin(async move {
            let cancelled = std::sync::Arc::new(move || {
                let admission = admission.clone();
                let future: BoxFuture<'static, std::result::Result<(), rutis::Error>> =
                    Box::pin(async move {
                        admission.cancelled().await;
                        Ok(())
                    });
                future
            });
            tree(self)?
                .create(
                    CreateLine {
                        creation_key: None,
                        parent,
                        at,
                        options,
                        open: None,
                    },
                    cancelled,
                )
                .await
        })
    }
    fn branches(&self) -> Vec<TimelineInfo> {
        self.complete_directory()
            .lines
            .into_iter()
            .filter(|entry| entry.state != dim_agent_runtime::BranchDirectoryState::Ended)
            .map(|entry| entry.info)
            .collect()
    }
    fn directory(&self) -> Vec<BranchDirectoryEntry> {
        self.complete_directory().lines
    }
    fn complete_directory(&self) -> BranchDirectory {
        tree(self)
            .map(|tree| tree.directory())
            .unwrap_or(BranchDirectory {
                default: String::new(),
                lines: vec![],
            })
    }
    fn default_and_directory(&self) -> (String, Vec<BranchDirectoryEntry>) {
        let directory = self.complete_directory();
        (directory.default, directory.lines)
    }
    fn default_branch(&self) -> Result<String> {
        Ok(self.complete_directory().default)
    }
    fn end_branch(&self, line: &str, source: BranchSource) -> BoxFuture<'_, Result<()>> {
        let line = line.to_owned();
        Box::pin(async move { tree(self)?.end(line, source, None).await })
    }
    fn set_default_branch(
        &self,
        line: &str,
        source: BranchSource,
    ) -> BoxFuture<'_, Result<String>> {
        let line = line.to_owned();
        Box::pin(async move { tree(self)?.set_default(line, source).await })
    }
}

pub trait TreeTestExt {
    fn line_query(
        &self,
        line: String,
        query: dim_agent_runtime::TimelineQuery,
    ) -> BoxFuture<'_, Result<dim_agent_runtime::TimelineQueryReply>>;
    fn line_page(
        &self,
        line: String,
        after: u64,
        limit: usize,
        through: u64,
    ) -> BoxFuture<'_, Result<Vec<std::sync::Arc<dim_agent_types::AgentEvent>>>>;
    fn line_end_with_final(
        &self,
        line: String,
        source: BranchSource,
        final_message: Option<String>,
    ) -> BoxFuture<'_, Result<()>>;
    fn line_create(
        &self,
        parent: String,
        at: u64,
        options: BranchOptions,
        cancelled: std::sync::Arc<
            dyn Fn() -> BoxFuture<'static, std::result::Result<(), rutis::Error>> + Send + Sync,
        >,
    ) -> BoxFuture<'_, Result<String>>;
    fn line_end(&self, line: String, source: BranchSource) -> BoxFuture<'_, Result<()>>;
    fn list(&self) -> Vec<TimelineInfo>;
    fn info(&self, line: String) -> Result<TimelineInfo>;
    fn head(&self, line: &str) -> Option<u64>;
    fn default_branch(&self) -> Result<String>;
    fn set_default_branch(
        &self,
        line: String,
        source: BranchSource,
    ) -> BoxFuture<'_, Result<String>>;
}

impl TreeTestExt for TimelineTree {
    fn line_query(
        &self,
        line: String,
        query: dim_agent_runtime::TimelineQuery,
    ) -> BoxFuture<'_, Result<dim_agent_runtime::TimelineQueryReply>> {
        Box::pin(async move { self.read(line, query).await })
    }
    fn line_page(
        &self,
        line: String,
        after: u64,
        limit: usize,
        through: u64,
    ) -> BoxFuture<'_, Result<Vec<std::sync::Arc<dim_agent_types::AgentEvent>>>> {
        Box::pin(async move {
            let query = dim_agent_runtime::TimelineQuery {
                scope: dim_agent_runtime::TimelineQueryScope::Branch,
                from: Some(dim_agent_types::TimelinePosition {
                    branch_id: line.clone(),
                    sequence: after.saturating_add(1),
                }),
                through: Some(through),
                include_publishing: false,
                query: dim_agent_runtime::QuerySpec {
                    filter: None,
                    select: dim_agent_runtime::QuerySelect::Events,
                    group_by: vec![],
                    pick: None,
                    order_by: vec![],
                },
                page: Some(dim_agent_runtime::QueryPage {
                    limit: std::num::NonZeroU64::new(limit as u64)
                        .unwrap_or(std::num::NonZeroU64::MIN),
                    after: None,
                }),
            };
            let reply = self.read(line, query).await?;
            let dim_agent_runtime::QueryOutput::Events { events } = reply.result else {
                unreachable!("an event read answers events")
            };
            Ok(events.into_iter().map(|row| row.event).collect())
        })
    }
    fn line_end_with_final(
        &self,
        line: String,
        source: BranchSource,
        final_message: Option<String>,
    ) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move { TimelineTree::end(self, line, source, final_message).await })
    }
    fn line_create(
        &self,
        parent: String,
        at: u64,
        options: BranchOptions,
        cancelled: std::sync::Arc<
            dyn Fn() -> BoxFuture<'static, std::result::Result<(), rutis::Error>> + Send + Sync,
        >,
    ) -> BoxFuture<'_, Result<String>> {
        Box::pin(async move {
            TimelineTree::create(
                self,
                CreateLine {
                    creation_key: None,
                    parent,
                    at,
                    options,
                    open: None,
                },
                cancelled,
            )
            .await
        })
    }
    fn line_end(&self, line: String, source: BranchSource) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move { TimelineTree::end(self, line, source, None).await })
    }
    fn list(&self) -> Vec<TimelineInfo> {
        self.directory().lines.into_iter().map(|e| e.info).collect()
    }
    fn info(&self, line: String) -> Result<TimelineInfo> {
        Ok(self.line(line)?.info)
    }
    fn head(&self, line: &str) -> Option<u64> {
        self.line(line.to_owned()).ok().map(|entry| entry.head)
    }
    fn default_branch(&self) -> Result<String> {
        Ok(self.directory().default)
    }
    fn set_default_branch(
        &self,
        line: String,
        source: BranchSource,
    ) -> BoxFuture<'_, Result<String>> {
        Box::pin(async move { TimelineTree::set_default(self, line, source).await })
    }
}
