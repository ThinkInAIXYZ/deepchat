use crate::{BoxFuture, BranchRecord, Result, SessionConfig, TimelineTrace};
use dim_agent_types::{AgentEvent, RecoverySnapshot};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TimelineKey {
    pub session_id: String,
    pub branch_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TimelineReadScope {
    pub key: TimelineKey,
    pub through: u64,
    pub segments: Vec<TimelineReadSegment>,
}

impl TimelineReadScope {
    pub fn query_binding(&self, query: &crate::QuerySpec) -> Result<String> {
        let intervals: Vec<_> = self
            .segments
            .iter()
            .map(|segment| (&segment.branch_id, segment.from, segment.through))
            .collect();
        serde_json::to_string(&(
            &self.key.session_id,
            &self.key.branch_id,
            self.through,
            intervals,
            query,
        ))
        .map_err(|error| crate::AgentError::InvalidInput(error.to_string()))
    }

    pub fn validate_tails(&self) -> Result<()> {
        for segment in &self.segments {
            if segment.through == 0
                || segment.from > segment.through
                || segment.through <= segment.stored_through
            {
                continue;
            }
            let start = segment.from.max(segment.stored_through.saturating_add(1));
            let mut seen = 0u64;
            for event in &segment.tail {
                if event.sequence < start {
                    continue;
                }
                if event.sequence > segment.through {
                    break;
                }
                if event.sequence != start + seen {
                    return Err(crate::AgentError::Storage(
                        "incomplete Timeline query tail".into(),
                    ));
                }
                seen += 1;
            }
            if seen != segment.through - start + 1 {
                return Err(crate::AgentError::Storage(
                    "incomplete Timeline query tail".into(),
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TimelineReadSegment {
    pub branch_id: String,
    pub from: u64,
    pub through: u64,
    pub stored_through: u64,
    pub tail: Vec<Arc<AgentEvent>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoredEvent {
    pub event: Arc<AgentEvent>,
    pub trace: Option<TimelineTrace>,
    pub batch_end: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoredBranch {
    pub info: BranchRecord,
    pub sequence: u64,
}

pub type PublishCallback = Box<dyn FnOnce(Result<()>) + Send + 'static>;

pub fn evaluate_store_query<S: AsRef<[StoredEvent]>>(
    segments: &[S],
    scope: &TimelineReadScope,
    query: &crate::QuerySpec,
    page: Option<&crate::QueryPage>,
) -> Result<crate::QueryResult> {
    let slices: Vec<&[StoredEvent]> = segments.iter().map(AsRef::as_ref).collect();
    crate::evaluate_timeline_query(&slices, scope, query, page)
}

pub fn validate_branch_title_update(branch_id: &str, title: &str) -> Result<()> {
    if branch_id.is_empty() {
        return Err(crate::AgentError::InvalidInput(
            "branchId must not be empty".into(),
        ));
    }
    if branch_id == dim_agent_types::ROOT_BRANCH_ID {
        return Err(crate::AgentError::InvalidInput(
            "`main` cannot be renamed; session title owns the root session title".into(),
        ));
    }
    if !dim_agent_types::is_valid_branch_title(title) {
        return Err(crate::AgentError::InvalidInput(format!(
            "Branch title must be a single non-empty line of at most {} characters",
            dim_agent_types::BRANCH_TITLE_LIMIT
        )));
    }
    Ok(())
}

pub trait TimelineStore: Send + Sync + 'static {
    fn query<'a>(
        &'a self,
        scope: &'a TimelineReadScope,
        query: &'a crate::QuerySpec,
        page: Option<&'a crate::QueryPage>,
    ) -> BoxFuture<'a, Result<crate::QueryResult>>;

    fn create_session<'a>(
        &'a self,
        session_id: &'a str,
        config: &'a SessionConfig,
    ) -> BoxFuture<'a, Result<()>>;
    fn rollback_session<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, Result<()>>;
    fn release_session<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, Result<()>>;
    fn session_config<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<SessionConfig>>>;
    fn branches<'a>(&'a self, session_id: &'a str) -> BoxFuture<'a, Result<Vec<StoredBranch>>>;
    fn head<'a>(&'a self, key: &'a TimelineKey) -> BoxFuture<'a, Result<u64>>;
    fn append(
        &self,
        key: TimelineKey,
        events: Vec<StoredEvent>,
        publish: PublishCallback,
    ) -> Result<()>;
    fn batch_end<'a>(&'a self, key: &'a TimelineKey, sequence: u64) -> BoxFuture<'a, Result<()>>;
    fn batch_end_at<'a>(
        &'a self,
        key: &'a TimelineKey,
        sequence: u64,
    ) -> BoxFuture<'a, Result<u64>> {
        Box::pin(async move {
            let mut end = sequence;
            loop {
                match self.batch_end(key, end).await {
                    Ok(()) => return Ok(end),
                    Err(crate::AgentError::InvalidInput(_)) => {
                        end = end.checked_add(1).ok_or_else(|| {
                            crate::AgentError::Storage("batch sequence overflow".into())
                        })?
                    }
                    Err(error) => return Err(error),
                }
            }
        })
    }
    fn trace<'a>(
        &'a self,
        key: &'a TimelineKey,
        sequence: u64,
    ) -> BoxFuture<'a, Result<Option<TimelineTrace>>>;
    fn save_snapshot<'a>(
        &'a self,
        _key: &'a TimelineKey,
        _snapshot: RecoverySnapshot,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }
    fn latest_snapshot<'a>(
        &'a self,
        _key: &'a TimelineKey,
        _through: u64,
        _interpreter: &'a str,
    ) -> BoxFuture<'a, Result<Option<RecoverySnapshot>>> {
        Box::pin(async { Ok(None) })
    }
    fn set_branch_title<'a>(
        &'a self,
        _key: &'a TimelineKey,
        _title: &'a str,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async {
            Err(crate::AgentError::Storage(
                "branch title update is unsupported".into(),
            ))
        })
    }
}
