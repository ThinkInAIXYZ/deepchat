use super::*;

pub(crate) fn configuration_query(through: Option<u64>) -> TimelineQuery {
    TimelineQuery {
        scope: TimelineQueryScope::Chain,
        from: None,
        through,
        include_publishing: false,
        query: QuerySpec {
            filter: Some(QueryFilter::In {
                value: QueryOperand::Field {
                    path: "kind".into(),
                },
                values: vec![serde_json::json!("context/configured")],
            }),
            select: QuerySelect::Fields {
                fields: vec!["data".into()],
            },
            group_by: vec![],
            pick: Some(QueryPick::Last),
            order_by: vec![],
        },
        page: Some(QueryPage {
            limit: std::num::NonZeroU64::MIN,
            after: None,
        }),
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectoryDisplay {
    pub entry: BranchDirectoryEntry,
    pub purpose: Option<String>,
    pub end: Option<BranchEndData>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdoptedConfiguration {
    pub configuration: Option<ModelConfiguration>,
    pub through: u64,
}

pub(crate) async fn display(tree: &TimelineTree, id: String) -> Result<DirectoryDisplay> {
    let mut entry = tree.line(id)?;
    let mut purpose = None;
    if let (Some(parent), Some(anchor)) = (&entry.info.parent, entry.info.create_anchor) {
        let point = tree
            .read(
                parent.clone(),
                TimelineQuery {
                    scope: TimelineQueryScope::Branch,
                    from: Some(TimelinePosition {
                        branch_id: parent.clone(),
                        sequence: anchor,
                    }),
                    through: Some(anchor),
                    include_publishing: false,
                    query: QuerySpec {
                        filter: None,
                        select: QuerySelect::Fields {
                            fields: vec!["data.prompt".into(), "data.source".into()],
                        },
                        group_by: vec![],
                        pick: None,
                        order_by: vec![],
                    },
                    page: Some(QueryPage {
                        limit: std::num::NonZeroU64::MIN,
                        after: None,
                    }),
                },
            )
            .await?;
        let QueryOutput::Rows { rows } = point.result else {
            unreachable!("branch purpose")
        };
        purpose = rows
            .first()
            .and_then(|row| match &row.values[0] {
                QueryValue::Value { value } => value.as_str(),
                _ => None,
            })
            .map(|text| text.lines().next().unwrap_or_default().trim().to_owned());
        if let Some(row) = rows.first()
            && let QueryValue::Value { value: source } = &row.values[1]
        {
            entry.info.source =
                Some(serde_json::from_value(source.clone()).expect("branch source contract"));
        }
    }
    let end = if let Some(at) = entry.end_event.filter(|at| *at <= entry.head) {
        let result = tree
            .read(
                entry.info.id.clone(),
                TimelineQuery {
                    scope: TimelineQueryScope::Branch,
                    from: Some(TimelinePosition {
                        branch_id: entry.info.id.clone(),
                        sequence: at,
                    }),
                    through: Some(at),
                    include_publishing: false,
                    query: QuerySpec {
                        filter: None,
                        select: QuerySelect::Fields {
                            fields: vec!["data".into()],
                        },
                        group_by: vec![],
                        pick: None,
                        order_by: vec![],
                    },
                    page: Some(QueryPage {
                        limit: std::num::NonZeroU64::MIN,
                        after: None,
                    }),
                },
            )
            .await?;
        let QueryOutput::Rows { rows } = result.result else {
            unreachable!("branch end")
        };
        rows.first().map(|row| {
            let QueryValue::Value { value } = &row.values[0] else {
                unreachable!("branch end data")
            };
            serde_json::from_value(value.clone()).expect("branch end contract")
        })
    } else {
        None
    };
    Ok(DirectoryDisplay {
        entry,
        purpose,
        end,
    })
}

pub(crate) async fn adopted_configuration(
    tree: &TimelineTree,
    id: String,
    through: Option<u64>,
) -> Result<AdoptedConfiguration> {
    let reply = tree.read(id, configuration_query(through)).await?;
    let configuration = configuration_from(reply.result)?;
    Ok(AdoptedConfiguration {
        configuration,
        through: reply.through,
    })
}

pub struct SubmissionMatch {
    row: QueryEvent,
    timeline: Option<Timeline>,
}

impl SubmissionMatch {
    pub async fn published(self) -> Result<QueryEvent> {
        if let Some(timeline) = self.timeline {
            TimelineTree::published(&timeline, self.row.position.sequence).await?;
        }
        Ok(self.row)
    }
}

pub async fn submission(
    tree: &TimelineTree,
    id: &str,
    checked: Option<&mut BTreeMap<String, u64>>,
) -> Result<Option<SubmissionMatch>> {
    const BRANCHES_PER_QUERY: usize = 1024;
    let mut publishing = BTreeMap::new();
    let mut segments = {
        let state = tree.state.lock().unwrap();
        let mut segments = Vec::with_capacity(state.nodes.len() + state.ended.len());
        for node in state.nodes.values() {
            if let Some(Ok(context)) = &*node.ready.borrow() {
                let timeline = context.timeline();
                let segment =
                    dim_agent_runtime::TimelineReadSegment::from_timeline(timeline, None, true)?;
                if !segment.tail.is_empty() {
                    publishing.insert(segment.branch_id.clone(), timeline.clone());
                }
                segments.push(segment);
            }
        }
        for line in state.ended.values() {
            segments.push(dim_agent_runtime::TimelineReadSegment {
                branch_id: line.info.id.clone(),
                from: 1,
                through: line.head,
                stored_through: line.head,
                tail: Vec::new(),
            });
        }
        segments
    };
    if let Some(checked) = checked {
        if checked.is_empty() {
            checked.extend(
                segments
                    .iter()
                    .map(|line| (line.branch_id.clone(), line.through)),
            );
        } else {
            segments.retain_mut(|line| {
                let through = checked.get(&line.branch_id).copied().unwrap_or(0);
                if through >= line.through {
                    return false;
                }
                line.from = through + 1;
                line.tail.retain(|event| event.sequence >= line.from);
                true
            });
        }
    }
    if segments.is_empty() {
        return Ok(None);
    }
    let conditions =
        [("kind", "input/message"), ("data.submission_id", id)].map(|(path, value)| {
            QueryFilter::In {
                value: QueryOperand::Field { path: path.into() },
                values: vec![value.into()],
            }
        });
    let query = QuerySpec {
        filter: Some(QueryFilter::And {
            conditions: conditions.into(),
        }),
        select: QuerySelect::Events,
        group_by: vec![],
        pick: None,
        order_by: vec![],
    };
    let page = QueryPage {
        limit: NonZeroU64::new(2).unwrap(),
        after: None,
    };
    let mut found = None;
    while !segments.is_empty() {
        let batch = segments.split_off(segments.len().saturating_sub(BRANCHES_PER_QUERY));
        let last = batch.last().expect("non-empty branch batch");
        let scope = dim_agent_runtime::TimelineReadScope {
            key: TimelineKey {
                session_id: tree.session_id.clone(),
                branch_id: last.branch_id.clone(),
            },
            through: last.through,
            segments: batch,
        };
        let reply = tree.store.query(&scope, &query, Some(&page)).await?;
        let QueryOutput::Events { events } = reply.result else {
            unreachable!("submission lookup selects events")
        };
        for row in events {
            if found.replace(row).is_some() {
                return Err(AgentError::AmbiguousSubmission(id.into()));
            }
        }
    }
    Ok(found.map(|row| SubmissionMatch {
        timeline: publishing.remove(&row.position.branch_id),
        row,
    }))
}

fn configuration_from(result: QueryOutput) -> Result<Option<ModelConfiguration>> {
    let QueryOutput::Rows { mut rows } = result else {
        unreachable!("configuration selects rows")
    };
    Ok(match rows.pop() {
        Some(row) => {
            let [QueryValue::Value { value }] =
                <[_; 1]>::try_from(row.values).expect("configuration field")
            else {
                return Err(AgentError::fault(
                    "TimelineTree",
                    "missing stored configuration field",
                ));
            };
            let data: ContextConfiguredData = serde_json::from_value(value)
                .map_err(|error| AgentError::fault("TimelineTree", error.to_string()))?;
            Some((*data.settings).clone())
        }
        None => None,
    })
}

pub async fn published_configuration(
    timeline: &Timeline,
    initial: PermissionPolicy,
) -> Result<(Option<ModelConfiguration>, PermissionPolicy)> {
    let through = timeline.sequence();
    let model = timeline.query(configuration_query(Some(through))).await?;
    let permission = crate::permission::PermissionState::recover(
        timeline,
        through,
        false,
        crate::permission::PermissionState {
            version: 0,
            policy: initial,
        },
    )
    .await?;
    Ok((configuration_from(model.result)?, permission.policy))
}

pub async fn stored_configuration(
    ctx: Ctx,
    store: Arc<dyn TimelineStore>,
    session_id: &str,
    initial: PermissionPolicy,
) -> Result<(Option<ModelConfiguration>, PermissionPolicy)> {
    let mut ancestors = stored_default_chain(store.as_ref(), session_id).await?;
    let Some((branch_id, _)) = ancestors.pop() else {
        return Ok((None, initial));
    };
    let timeline = Timeline::restore(
        ctx,
        TimelineKey {
            session_id: session_id.to_owned(),
            branch_id,
        },
        ancestors,
        store,
    )
    .await?;
    published_configuration(&timeline, initial).await
}

pub async fn stored_default_chain(
    store: &dyn TimelineStore,
    session_id: &str,
) -> Result<Vec<(String, u64)>> {
    let branches = store.branches(session_id).await?;
    if branches.is_empty() {
        return Ok(Vec::new());
    }
    let tree = lifecycle::StoredTree { store, session_id };
    let paths = lifecycle::StoredPaths::new(&branches);
    let mut branch_id = ROOT_BRANCH_ID.to_owned();
    if branches.len() > 1
        && let Some((id, _)) = tree.recorded_default(&branches).await?
        && tree.restorable_default(&branches, &id).await?
    {
        let mut child = id.as_str();
        let mut active = true;
        for (parent, _) in paths.ancestors(&id)?.iter().rev() {
            let head = |line: &str| {
                branches
                    .iter()
                    .find(|b| b.info.id == line)
                    .expect("validated path")
                    .sequence
            };
            if tree
                .child_terminal(parent, child, head(parent))
                .await?
                .is_some()
                || tree.lifecycle(child, head(child)).await?.1.is_some()
                || !tree.created(child, head(child)).await?
            {
                active = false;
                break;
            }
            child = parent;
        }
        if active {
            branch_id = id;
        }
    }
    let mut chain = paths.ancestors(&branch_id)?;
    let head = branches
        .iter()
        .find(|b| b.info.id == branch_id)
        .ok_or_else(|| AgentError::Storage("missing default branch".into()))?
        .sequence;
    chain.push((branch_id, head));
    Ok(chain)
}

pub async fn stored_history(
    ctx: Ctx,
    key: TimelineKey,
    store: Arc<dyn TimelineStore>,
) -> Result<Timeline> {
    let ancestors = if key.branch_id == ROOT_BRANCH_ID {
        Vec::new()
    } else {
        let branches = store.branches(&key.session_id).await?;
        lifecycle::StoredPaths::new(&branches).ancestors(&key.branch_id)?
    };
    Timeline::restore(ctx, key, ancestors, store).await
}

#[derive(Clone, Copy)]
pub enum HistorySource<'a> {
    Live(&'a TimelineTree),
    Stored(&'a Timeline),
}

impl HistorySource<'_> {
    pub async fn read(self, branch: &str, query: TimelineQuery) -> Result<TimelineQueryReply> {
        match self {
            Self::Live(tree) => tree.read(branch.into(), query).await,
            Self::Stored(timeline) => timeline.query(query).await,
        }
    }

    pub async fn batch_end(self, branch: &str, sequence: u64) -> Result<()> {
        match self {
            Self::Live(tree) => tree.batch_end(branch.into(), sequence).await,
            Self::Stored(timeline) => timeline.batch_end(sequence).await,
        }
    }

    pub(crate) async fn batch_end_at(self, branch: &str, sequence: u64) -> Result<u64> {
        match self {
            Self::Live(tree) => {
                let head = tree.line(branch.into())?.head;
                tree.page_end(branch.into(), 0, sequence, head).await
            }
            Self::Stored(timeline) => timeline.batch_end_at(sequence).await,
        }
    }
}
