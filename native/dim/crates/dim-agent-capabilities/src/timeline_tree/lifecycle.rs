use super::*;

#[derive(Clone)]
struct SettledExec {
    is_error: bool,
    exit_code: Option<i32>,
    signal: Option<String>,
}

struct DefaultPublication {
    tree: Arc<TimelineTree>,
    _operations: tokio::sync::OwnedMutexGuard<()>,
}

impl Drop for DefaultPublication {
    fn drop(&mut self) {
        self.tree.state.lock().unwrap().publishing_default = None;
    }
}

pub(super) struct StoredTree<'a> {
    pub(super) store: &'a dyn TimelineStore,
    pub(super) session_id: &'a str,
}

impl TimelineTree {
    fn stored(&self) -> StoredTree<'_> {
        StoredTree {
            store: self.store.as_ref(),
            session_id: &self.session_id,
        }
    }

    pub(super) fn create_failed(
        info: &TimelineInfo,
        error: &AgentError,
        phase: CreationPhase,
    ) -> BranchCreateFailedData {
        let branch = info.id.clone();
        let create_event = info.create_anchor.expect("child creation anchor");
        let operation = matches!(
            info.source,
            Some(BranchSource::Host { .. } | BranchSource::User { .. })
        );
        match error {
            AgentError::Cancelled(_) | AgentError::Closed(_) => BranchCreateFailedData::Cancelled {
                branch,
                create_event,
                reason: if operation && matches!(phase, CreationPhase::SessionClosing) {
                    BRANCH_CREATE_SESSION_CLOSED
                } else {
                    "branch creation cancelled"
                }
                .into(),
            },
            _ => BranchCreateFailedData::Failed {
                branch,
                create_event,
                error: if operation && matches!(phase, CreationPhase::Recovery) {
                    BRANCH_CREATE_RESTARTED
                } else {
                    "branch creation failed"
                }
                .into(),
            },
        }
    }
    pub(super) fn log_create_settled(
        &self,
        info: &TimelineInfo,
        parent: &str,
        error: &AgentError,
        failure: &BranchCreateFailedData,
    ) {
        let cancelled = matches!(failure, BranchCreateFailedData::Cancelled { .. });
        let create_event = info.create_anchor.expect("child creation anchor");
        match (&info.source, cancelled) {
            (
                Some(BranchSource::Host { operation_id } | BranchSource::User { operation_id }),
                true,
            ) if failure.retryable() => tracing::error!(
                session_id = %self.session_id,
                branch = %info.id,
                parent,
                operation_id,
                create_event,
                %error,
                reason = BRANCH_CREATE_SESSION_CLOSED,
                "branch creation cancelled"
            ),
            (
                Some(BranchSource::Tool {
                    turn_id,
                    request_id,
                    call_id,
                }),
                false,
            ) => tracing::error!(
                session_id = %self.session_id,
                branch = %info.id,
                parent,
                turn_id,
                request_id,
                call_id,
                create_event,
                %error,
                "branch creation failed"
            ),
            (
                Some(BranchSource::Tool {
                    turn_id,
                    request_id,
                    call_id,
                }),
                true,
            ) => tracing::info!(
                session_id = %self.session_id,
                branch = %info.id,
                parent,
                turn_id,
                request_id,
                call_id,
                create_event,
                %error,
                "branch creation cancelled"
            ),
            (
                Some(BranchSource::Host { operation_id } | BranchSource::User { operation_id }),
                false,
            ) => tracing::error!(
                session_id = %self.session_id,
                branch = %info.id,
                parent,
                operation_id,
                create_event,
                %error,
                "branch creation failed"
            ),
            (
                Some(BranchSource::Host { operation_id } | BranchSource::User { operation_id }),
                true,
            ) => tracing::info!(
                session_id = %self.session_id,
                branch = %info.id,
                parent,
                operation_id,
                create_event,
                %error,
                "branch creation cancelled"
            ),
            (None, false) => tracing::error!(
                session_id = %self.session_id,
                branch = %info.id,
                parent,
                create_event,
                %error,
                "branch creation failed"
            ),
            (None, true) => tracing::info!(
                session_id = %self.session_id,
                branch = %info.id,
                parent,
                create_event,
                %error,
                "branch creation cancelled"
            ),
        }
    }
    pub(super) fn record_create_failed(
        &self,
        info: &TimelineInfo,
        error: &AgentError,
        phase: CreationPhase,
    ) -> Result<()> {
        let parent = info.parent.as_deref().expect("failed child has parent");
        let failure = Self::create_failed(info, error, phase);
        self.log_create_settled(info, parent, error, &failure);
        let parent = self
            .owned_context(parent)
            .ok_or_else(|| AgentError::UnknownBranch(parent.into()))?;
        parent
            .timeline()
            .append(EventKind::BranchCreateFailed(failure).into())?;
        Ok(())
    }
    pub(super) fn complete_end(
        &self,
        info: &TimelineInfo,
        end_event: u64,
        data: BranchEndData,
    ) -> Result<()> {
        let Some(parent) = info.parent.as_deref() else {
            return Ok(());
        };
        let parent = self
            .owned_context(parent)
            .ok_or_else(|| AgentError::UnknownBranch(parent.into()))?;
        parent
            .timeline()
            .append(
                EventKind::BranchEnded(BranchEndedData {
                    branch: info.id.clone(),
                    end_event,
                    source: data.source,
                    ancestor: data.ancestor,
                })
                .into(),
            )
            .map(|_| ())
    }
    pub(super) async fn forked_at(&self, head: u64) -> Result<Option<u64>> {
        let reply = self
            .store
            .query(
                &self.stored().scope(ROOT_BRANCH_ID, 1, head),
                &QuerySpec {
                    filter: Some(QueryFilter::In {
                        value: QueryOperand::Field {
                            path: "kind".into(),
                        },
                        values: vec!["session/forked".into()],
                    }),
                    select: QuerySelect::Fields {
                        fields: vec!["position.sequence".into()],
                    },
                    group_by: vec![],
                    pick: Some(QueryPick::Last),
                    order_by: vec![],
                },
                Some(&QueryPage {
                    limit: NonZeroU64::MIN,
                    after: None,
                }),
            )
            .await?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("fork fact positions")
        };
        Ok(rows.into_iter().next().map(|row| {
            let [QueryValue::Value { value }] =
                <[_; 1]>::try_from(row.values).expect("one fork fact position")
            else {
                unreachable!("fork fact position")
            };
            value.as_u64().expect("event sequence is unsigned")
        }))
    }
    pub(super) async fn end_copied(&self, info: &TimelineInfo, head: u64) -> Result<EndedLine> {
        let head = self
            .append_stored(
                &info.id,
                head,
                EventKind::BranchEnd(BranchEndData {
                    source: BranchSource::Host {
                        operation_id: "session.fork".into(),
                    },
                    ancestor: None,
                    final_message: None,
                }),
            )
            .await?;
        self.step_finished().await;
        let Some((end_event, data)) = self.own_end(&info.id, head).await? else {
            return Err(AgentError::fault(
                "TimelineTree",
                "the fork's end was not stored",
            ));
        };
        self.complete_end(info, end_event, data)?;
        Ok(EndedLine {
            head,
            info: info.clone(),
            end_event: Some(end_event),
        })
    }
}

impl StoredTree<'_> {
    pub(super) async fn child_terminal(
        &self,
        parent: &str,
        child: &str,
        head: u64,
    ) -> Result<Option<ChildTerminal>> {
        let reply = self
            .store
            .query(
                &self.scope(parent, 1, head),
                &QuerySpec {
                    filter: Some(QueryFilter::And {
                        conditions: vec![
                            QueryFilter::In {
                                value: QueryOperand::Field {
                                    path: "kind".into(),
                                },
                                values: vec!["branch/create-failed".into(), "branch/ended".into()],
                            },
                            QueryFilter::In {
                                value: QueryOperand::Field {
                                    path: "data.branch".into(),
                                },
                                values: vec![child.into()],
                            },
                            QueryFilter::TextCandidate {
                                field: "data".into(),
                                partition_by: vec![],
                                terms: vec![child.into()],
                            },
                        ],
                    }),
                    select: QuerySelect::Fields {
                        fields: vec!["kind".into(), "data.endEvent".into()],
                    },
                    group_by: vec![],
                    pick: Some(QueryPick::Last),
                    order_by: vec![],
                },
                Some(&QueryPage {
                    limit: NonZeroU64::MIN,
                    after: None,
                }),
            )
            .await?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("child terminal fields")
        };
        Ok(rows.into_iter().next().map(|row| {
            let [QueryValue::Value { value: kind }, end_event] =
                <[_; 2]>::try_from(row.values).expect("child terminal fields")
            else {
                unreachable!("child terminal kind")
            };
            if kind == "branch/ended" {
                let QueryValue::Value { value: end_event } = end_event else {
                    unreachable!("ended child position")
                };
                ChildTerminal::Ended(end_event.as_u64().expect("ended child sequence"))
            } else {
                ChildTerminal::CreateFailed
            }
        }))
    }

    pub(super) fn scope(
        &self,
        branch: &str,
        from: u64,
        through: u64,
    ) -> dim_agent_runtime::TimelineReadScope {
        dim_agent_runtime::TimelineReadScope {
            key: TimelineKey {
                session_id: self.session_id.to_owned(),
                branch_id: branch.into(),
            },
            through,
            segments: vec![dim_agent_runtime::TimelineReadSegment {
                branch_id: branch.into(),
                from,
                through,
                stored_through: through,
                tail: vec![],
            }],
        }
    }
}

impl TimelineTree {
    pub(super) fn stored_descendants(
        id: &str,
        stored: &BTreeMap<String, StoredBranch>,
    ) -> Vec<String> {
        let mut children: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for branch in stored.values() {
            if let Some(parent) = branch.info.parent.as_deref() {
                children.entry(parent).or_default().push(&branch.info.id);
            }
        }
        let mut found = Vec::new();
        let mut pending = vec![(id, 0usize)];
        while let Some((parent, depth)) = pending.pop() {
            for child in children.get(parent).into_iter().flatten() {
                found.push(((*child).to_owned(), depth + 1));
                pending.push((child, depth + 1));
            }
        }
        found.sort_by_key(|found| std::cmp::Reverse(found.1));
        found.into_iter().map(|(id, _)| id).collect()
    }
    pub(super) async fn complete_stored_ends(
        &self,
        line: &TimelineInfo,
        stored: &mut BTreeMap<String, StoredBranch>,
    ) -> Result<()> {
        for id in Self::stored_descendants(&line.id, stored) {
            let parent = stored[&id]
                .info
                .parent
                .clone()
                .expect("a stored descendant has a parent");
            let ended = matches!(
                self.stored()
                    .child_terminal(&parent, &id, stored[&parent].sequence)
                    .await?,
                Some(ChildTerminal::Ended(_))
            );
            self.step_finished().await;
            if ended {
                continue;
            }
            let head = stored[&id].sequence;
            let own_end = self.own_end(&id, head).await?;
            self.step_finished().await;
            let Some((end_event, data)) = own_end else {
                continue;
            };
            let head = crate::agent_loop::input_queue::settle_stored_line(
                &self.store,
                &self.session_id,
                &id,
                stored[&id].sequence,
            )
            .await?;
            self.step_finished().await;
            stored
                .get_mut(&id)
                .expect("the descendant is stored")
                .sequence = head;
            let parent_head = stored[&parent].sequence;
            let head = self
                .append_stored(
                    &parent,
                    parent_head,
                    EventKind::BranchEnded(BranchEndedData {
                        branch: id.clone(),
                        end_event,
                        source: data.source,
                        ancestor: data.ancestor,
                    }),
                )
                .await?;
            self.step_finished().await;
            stored
                .get_mut(&parent)
                .expect("the parent is stored")
                .sequence = head;
        }
        Ok(())
    }
    pub(super) async fn append_stored(
        &self,
        branch: &str,
        head: u64,
        kind: EventKind,
    ) -> Result<u64> {
        let key = TimelineKey {
            session_id: self.session_id.clone(),
            branch_id: branch.into(),
        };
        let sequence = head + 1;
        let event = Arc::new(AgentEvent {
            id: uuid::Uuid::now_v7().to_string(),
            sequence,
            create_at: dim_agent_runtime::core::unix_millis(),
            tags: None,
            parent_call_id: None,
            kind,
        });
        let (published, wait) = oneshot::channel();
        self.store.append(
            key,
            vec![StoredEvent {
                event,
                trace: None,
                batch_end: sequence,
            }],
            Box::new(move |result| {
                let _ = published.send(result);
            }),
        )?;
        wait.await.expect("the store publishes each append once")?;
        Ok(sequence)
    }
    pub(super) fn settle_failed(
        &self,
        info: &TimelineInfo,
        error: AgentError,
        phase: CreationPhase,
    ) -> AgentError {
        match self.record_create_failed(info, &error, phase) {
            Ok(()) => error,
            Err(record_error) => {
                self.state
                    .lock()
                    .unwrap()
                    .cleanup_errors
                    .push(record_error.clone());
                error.with_cleanup(record_error)
            }
        }
    }
}

impl StoredTree<'_> {
    pub(super) async fn created(&self, branch: &str, head: u64) -> Result<bool> {
        let scope = self.scope(branch, 1, head);
        let reply = self
            .store
            .query(
                &scope,
                &QuerySpec {
                    filter: Some(QueryFilter::And {
                        conditions: vec![
                            QueryFilter::In {
                                value: QueryOperand::Field {
                                    path: "kind".into(),
                                },
                                values: vec!["input/message".into()],
                            },
                            QueryFilter::Or {
                                conditions: vec![
                                    QueryFilter::In {
                                        value: QueryOperand::Field {
                                            path: "data.mode".into(),
                                        },
                                        values: vec!["queue".into()],
                                    },
                                    QueryFilter::And {
                                        conditions: vec![
                                            QueryFilter::Not {
                                                condition: Box::new(QueryFilter::Present {
                                                    value: QueryOperand::Field {
                                                        path: "data.mode".into(),
                                                    },
                                                }),
                                            },
                                            QueryFilter::Present {
                                                value: QueryOperand::Field {
                                                    path: "data.user.content".into(),
                                                },
                                            },
                                        ],
                                    },
                                ],
                            },
                            QueryFilter::Exists {
                                condition: Box::new(QueryFilter::And {
                                    conditions: vec![
                                        QueryFilter::In {
                                            value: QueryOperand::Field {
                                                path: "kind".into(),
                                            },
                                            values: vec!["branch/start".into()],
                                        },
                                        QueryFilter::Compare {
                                            left: QueryOperand::Field {
                                                path: "position.sequence".into(),
                                            },
                                            comparison: QueryComparison::Lt,
                                            right: QueryOperand::Outer {
                                                path: "position.sequence".into(),
                                            },
                                        },
                                    ],
                                }),
                            },
                        ],
                    }),
                    select: QuerySelect::Exists,
                    group_by: vec![],
                    pick: None,
                    order_by: vec![],
                },
                None,
            )
            .await?;
        let QueryOutput::Exists { exists } = reply.result else {
            unreachable!("existence selection returns a boolean")
        };
        Ok(exists)
    }
}

impl TimelineTree {
    pub(super) fn new(
        factory: Arc<TimelineFactory>,
        store: Arc<dyn TimelineStore>,
        session_id: String,
        ctx: Ctx,
    ) -> Arc<Self> {
        Arc::new_cyclic(|weak| Self {
            weak: weak.clone(),
            state: Mutex::new(TreeState {
                nodes: BTreeMap::new(),
                ended: BTreeMap::new(),
                pending: BTreeMap::new(),
                undelivered: BTreeMap::new(),
                default: ROOT_BRANCH_ID.into(),
                default_from: None,
                publishing_default: None,
                closing: false,
                cleanup_errors: Vec::new(),
                admitting: 0,
            }),
            factory,
            store,
            session_id,
            ctx,
            reporter: OnceLock::new(),
            cancel: CancellationToken::new(),
            builds: TaskTracker::new(),
            close_result: watch::channel(None).0,
            close_task: Mutex::new(None),
            close_started: AtomicBool::new(false),
            end_notify: tokio::sync::Notify::new(),
            default_moved: watch::channel(0).0,
            #[cfg(feature = "testing")]
            default_hold: Mutex::default(),
            retry: tokio::sync::Mutex::new(()),
            operations: Arc::new(tokio::sync::Mutex::new(())),
            settling: TaskTracker::new(),
            admitted: tokio::sync::Notify::new(),
        })
    }
    pub(super) fn owned_context(&self, id: &str) -> Option<Arc<BranchRuntime>> {
        self.state
            .lock()
            .unwrap()
            .nodes
            .get(id)
            .and_then(|node| node.context.clone())
    }
    pub(super) fn reserve(
        &self,
        state: &mut TreeState,
        info: TimelineInfo,
        idle_notice: IdleNotice,
        replacement: Option<InputMessageData>,
    ) -> Result<ReadyWait> {
        if state.closing {
            return Err(AgentError::Closed("TimelineTree".into()));
        }
        if state.nodes.contains_key(&info.id) {
            return Err(AgentError::InvalidInput(
                "branch identity is already occupied".into(),
            ));
        }
        let (ready, receiver) = watch::channel(None);
        let (turn_end, _) = watch::channel(0);
        state.nodes.insert(
            info.id.clone(),
            Node {
                info,
                opening_idle_notice: idle_notice,
                context: None,
                ready,
                turn_end,
                replacement,
                started: false,
                owed: VecDeque::new(),
                writer: None,
            },
        );
        Ok(receiver)
    }
    pub(super) fn launch(
        &self,
        state: &mut TreeState,
        id: String,
        ancestors: Vec<(String, u64)>,
        validate: Option<(Timeline, u64)>,
        opening: Opening,
    ) {
        let node = state.nodes.get_mut(&id).expect("reserved branch");
        node.started = true;
        let ready = node.ready.clone();
        let info = node.info.clone();
        let parent_ready = info.parent.as_ref().map(|parent| {
            state
                .nodes
                .get(parent)
                .expect("owned parent")
                .ready
                .subscribe()
        });
        let owner = self.weak.upgrade().expect("tree owns branch creation");
        self.builds.spawn(async move {
            let mut acquired = None;
            let mut cleanup_failure = None;
            let mut started = false;
            let mut outcome = AssertUnwindSafe(async {
                if let Some(parent_ready) = parent_ready {
                    tokio::select! {
                        result = Self::await_branch(parent_ready) => { result?; }
                        _ = owner.cancel.cancelled() => {
                            return Err(AgentError::Cancelled("branch creation".into()));
                        }
                    }
                }
                if let Some((timeline, through)) = &validate {
                    let validation = tokio::time::timeout(
                        owner.factory.startup_timeout(),
                        crate::history::validate_context_boundary_at(timeline, *through),
                    );
                    let boundary = tokio::select! {
                        result = validation =>
                            result.map_err(|_| {
                                AgentError::Build(
                                    "branch opening timed out during boundary validation".into(),
                                )
                            })??,
                        _ = owner.cancel.cancelled() => return Err(AgentError::Cancelled("branch creation".into())),
                    };
                    boundary.map_err(AgentError::InvalidInput)?;
                }
                let built = owner
                    .factory
                    .build(id.clone(), ancestors, owner.cancel.child_token())
                    .await;
                let context = match built {
                    Err(error) => {
                        cleanup_failure = error.cleanup.clone();
                        return Err(error.into());
                    }
                    Ok(context) => context,
                };
                acquired = Some(context.clone());
                owner
                    .state
                    .lock()
                    .unwrap()
                    .nodes
                    .get_mut(&id)
                    .expect("building branch")
                    .context = Some(context.clone());
                let kind = match &opening {
                    Opening::Start { start, .. } if start.parent.is_some() => OpeningKind::Child,
                    Opening::Start { .. } => OpeningKind::Root,
                    Opening::Resume => OpeningKind::Resume,
                };
                let (opening, mut first) = match opening {
                    Opening::Start { start, first } => (EventKind::BranchStart(start), first),
                    Opening::Resume => (EventKind::BranchResume(BranchResumeData {}), None),
                };
                let mut batch = vec![opening.into()];
                if let (Some(parent), Some((timeline, cut))) = (&info.parent, &validate) {
                    let live = tokio::time::timeout(owner.factory.startup_timeout(), async {
                        let mut notes = (false, false, false);
                        if first.is_some() {
                            let roster = owner
                                .keyed_live(parent, timeline, *cut, &roster_key())
                                .await?;
                            let above =
                                owner.keyed_live(parent, timeline, *cut, &parent_key()).await?;
                            let line = info.replace
                                && owner
                                    .keyed_live(parent, timeline, *cut, &line_key())
                                    .await?;
                            notes = (line, roster, above);
                        }
                        inherit_operator_appends(timeline, *cut, &mut batch).await?;
                        Ok::<_, AgentError>(notes)
                    });
                    let (line, roster, above) = tokio::select! {
                        result = live =>
                            result.map_err(|_| {
                                AgentError::Build(
                                    "branch opening timed out during parent read".into(),
                                )
                            })??,
                        _ = owner.cancel.cancelled() => return Err(AgentError::Cancelled("branch creation".into())),
                    };
                    if let Some(input) = first.as_mut() {
                        if info.replace {
                            let mut retired = Vec::new();
                            if line {
                                retired.push(retired_line_block(&info.id));
                            }
                            if roster {
                                retired.push(retired_roster_block());
                            }
                            if above {
                                retired.push(retired_parent_block());
                            }
                            input.blocks.splice(0..0, retired);
                        } else {
                            if roster {
                                input.blocks.push(roster_open_block(&info.id, parent));
                            }
                            if above {
                                input.blocks.push(parent_open_block(parent, *cut));
                            }
                        }
                    }
                }
                let opened = context.timeline().append_batch(batch)?;
                tokio::select! {
                    result = context.finish_opening(
                        opened.last().expect("opening event").sequence,
                        owner.factory.startup_timeout(),
                        kind,
                    ) => result?,
                    _ = owner.cancel.cancelled() =>
                        return Err(AgentError::Cancelled("branch creation".into())),
                }
                if let Some(first) = first {
                    context.face().input(first).await?;
                    started = true;
                }
                if owner.cancel.is_cancelled() {
                    return Err(AgentError::Cancelled("branch creation".into()));
                }
                Ok(context)
            })
            .catch_unwind()
            .await
            .unwrap_or_else(|panic| {
                Err(AgentError::fault(
                    "TimelineTree build",
                    crate::host::panic_message(panic),
                ))
            });
            if let Ok(branch) = &outcome {
                let state = owner.state.lock().unwrap();
                if !state.closing {
                    if let Some(context) = &acquired {
                        context.activate();
                    }
                    ready.send_replace(Some(Ok(branch.clone())));
                    return;
                }
                drop(state);
                outcome = Err(AgentError::Cancelled("branch creation".into()));
            }
            let phase = if owner.factory.session_closing() {
                CreationPhase::SessionClosing
            } else {
                CreationPhase::Running
            };
            if let (Err(error), Some(context)) = (&outcome, acquired) {
                let cleanup = AssertUnwindSafe(async { context.close().await })
                    .catch_unwind()
                    .await
                    .unwrap_or_else(|panic| {
                        Err(AgentError::fault(
                            "TimelineTree rollback",
                            crate::host::panic_message(panic),
                        ))
                    });
                if let Err(cleanup) = cleanup {
                    cleanup_failure = Some(cleanup.clone());
                    outcome = Err(error.clone().with_cleanup(cleanup));
                }
            }
            if info.parent.is_some()
                && !started
                && let Err(error) = &outcome
            {
                outcome = Err(owner.settle_failed(&info, error.clone(), phase));
            }
            let mut state = owner.state.lock().unwrap();
            if let Some(error) = cleanup_failure {
                state.cleanup_errors.push(error);
            }
            state.nodes.remove(&id);
            ready.send_replace(Some(outcome));
        });
    }
    pub(super) async fn page(
        &self,
        id: &str,
        after: u64,
        limit: usize,
        through: u64,
    ) -> Result<Vec<Arc<AgentEvent>>> {
        let head = self
            .head(id)
            .ok_or_else(|| AgentError::UnknownBranch(id.into()))?;
        if through > head {
            return Err(AgentError::InvalidInput(format!(
                "future timeline sequence {through}"
            )));
        }
        if through <= after {
            return Ok(Vec::new());
        }
        if let Some(context) = self.owned_context(id) {
            if after > 0 {
                context.timeline().batch_end(after).await?;
            }
            context.timeline().batch_end(through).await?;
            return open_page(context.timeline(), after, limit, through).await;
        }
        let key = TimelineKey {
            session_id: self.session_id.clone(),
            branch_id: id.into(),
        };
        if after > 0 {
            self.store.batch_end(&key, after).await?;
        }
        self.store.batch_end(&key, through).await?;
        if limit == 0 {
            return Ok(Vec::new());
        }
        let target = after
            .saturating_add(u64::try_from(limit).unwrap_or(u64::MAX))
            .min(through);
        let end = self.store.batch_end_at(&key, target).await?;
        if end < target || end > through {
            return Err(AgentError::Storage(
                "invalid Timeline batch boundary".into(),
            ));
        }
        let count = end
            .checked_sub(after)
            .and_then(NonZeroU64::new)
            .expect("a page keeps one fact");
        let scope = self.stored().scope(id, after + 1, end);
        let reply = self
            .store
            .query(
                &scope,
                &QuerySpec {
                    filter: None,
                    select: QuerySelect::Events,
                    group_by: vec![],
                    pick: None,
                    order_by: vec![],
                },
                Some(&QueryPage {
                    limit: count,
                    after: None,
                }),
            )
            .await?;
        let QueryOutput::Events { events } = reply.result else {
            unreachable!("event selection returns events")
        };
        contiguous_page(events, after, end)
    }
    pub(super) async fn query(
        &self,
        id: &str,
        query: TimelineQuery,
    ) -> Result<dim_agent_runtime::TimelineQueryReply> {
        if query.scope == TimelineQueryScope::Chain && query.include_publishing {
            return Err(AgentError::InvalidInput(
                "a tree chain query stops at the published head".into(),
            ));
        }
        if let Some(context) = self.owned_context(id) {
            return context.timeline().query(query).await;
        }
        let head = self
            .ended_head(id)
            .ok_or_else(|| AgentError::UnknownBranch(id.into()))?;
        query.query.validate(query.page.as_ref())?;
        if query.through.is_none() && query.page.as_ref().is_some_and(|page| page.after.is_some()) {
            return Err(AgentError::InvalidInput(
                "continued queries require the original through".into(),
            ));
        }
        let through = query.through.unwrap_or(head);
        if through > head {
            return Err(AgentError::InvalidInput(format!(
                "future timeline sequence {through}"
            )));
        }
        let mut scope = self.stored().scope(id, 1, through);
        if query.scope == TimelineQueryScope::Chain {
            let state = self.state.lock().unwrap();
            let mut info = &state.ended.get(id).expect("the line ended").info;
            let mut ancestors = Vec::new();
            while let Some(parent) = &info.parent {
                let cut = info
                    .branch_point
                    .expect("a child records its inherited cut");
                if cut > 0 {
                    ancestors.extend(self.stored().scope(parent, 1, cut).segments);
                }
                info = state
                    .nodes
                    .get(parent)
                    .map(|node| &node.info)
                    .or_else(|| state.ended.get(parent).map(|line| &line.info))
                    .expect("the directory retains each ancestor");
            }
            ancestors.reverse();
            ancestors.extend(scope.segments);
            scope.segments = ancestors;
        }
        if let Some(from) = query.from {
            let index = scope
                .segments
                .iter()
                .position(|segment| segment.branch_id == from.branch_id)
                .ok_or_else(|| {
                    AgentError::InvalidInput("query start is outside its branch scope".into())
                })?;
            if from.sequence == 0 || from.sequence > scope.segments[index].through {
                return Err(AgentError::InvalidInput(
                    "query start is outside its sequence range".into(),
                ));
            }
            scope.segments.drain(..index);
            scope.segments[0].from = from.sequence;
        }
        let result = self
            .store
            .query(&scope, &query.query, query.page.as_ref())
            .await?;
        Ok(dim_agent_runtime::TimelineQueryReply {
            through,
            result: result.result,
            next: result.next,
        })
    }
    pub(super) async fn batch_end_of(&self, id: &str, sequence: u64) -> Result<()> {
        if let Some(context) = self.owned_context(id) {
            return context.timeline().batch_end(sequence).await;
        }
        if self.ended_head(id).is_none() {
            return Err(AgentError::UnknownBranch(id.into()));
        }
        let key = TimelineKey {
            session_id: self.session_id.clone(),
            branch_id: id.into(),
        };
        self.store.batch_end(&key, sequence).await
    }
    pub(super) async fn activity_after(&self, id: &str, from: u64, through: u64) -> Result<bool> {
        if through <= from {
            return Ok(false);
        }
        let scope = self.stored().scope(id, from + 1, through);
        let reply = self
            .store
            .query(
                &scope,
                &QuerySpec {
                    filter: Some(QueryFilter::Or {
                        conditions: vec![
                            QueryFilter::In {
                                value: QueryOperand::Field {
                                    path: "kind".into(),
                                },
                                values: vec!["step/tool-use".into()],
                            },
                            QueryFilter::And {
                                conditions: vec![
                                    QueryFilter::In {
                                        value: QueryOperand::Field {
                                            path: "kind".into(),
                                        },
                                        values: vec!["input/message".into()],
                                    },
                                    QueryFilter::Present {
                                        value: QueryOperand::Field {
                                            path: "data.user.content".into(),
                                        },
                                    },
                                ],
                            },
                        ],
                    }),
                    select: QuerySelect::Exists,
                    group_by: vec![],
                    pick: None,
                    order_by: vec![],
                },
                None,
            )
            .await?;
        let QueryOutput::Exists { exists } = reply.result else {
            unreachable!("existence selection returns a boolean")
        };
        Ok(exists)
    }
    pub(super) async fn keyed_live(
        &self,
        parent: &str,
        timeline: &Timeline,
        cut: u64,
        key: &str,
    ) -> Result<bool> {
        let mut chain = timeline.ancestors();
        chain.push((parent.to_owned(), cut));
        let skip_root = key == parent_key();
        for (line, through) in chain.into_iter().rev() {
            if self.info(&line).is_none() || (skip_root && line == ROOT_BRANCH_ID) {
                continue;
            }
            let scope = self.stored().scope(&line, 1, through);
            let reply = self
                .store
                .query(
                    &scope,
                    &QuerySpec {
                        filter: Some(QueryFilter::And {
                            conditions: vec![
                                QueryFilter::In {
                                    value: QueryOperand::Field {
                                        path: "kind".into(),
                                    },
                                    values: vec!["input/message".into()],
                                },
                                QueryFilter::Any {
                                    field: "data.blocks".into(),
                                    condition: Box::new(QueryFilter::In {
                                        value: QueryOperand::Element { path: "key".into() },
                                        values: vec![key.into()],
                                    }),
                                },
                            ],
                        }),
                        select: QuerySelect::Fields {
                            fields: vec!["data.blocks[].key".into(), "data.blocks[].retire".into()],
                        },
                        group_by: vec![],
                        pick: Some(QueryPick::Last),
                        order_by: vec![],
                    },
                    Some(&QueryPage {
                        limit: NonZeroU64::MIN,
                        after: None,
                    }),
                )
                .await?;
            let QueryOutput::Rows { rows } = reply.result else {
                unreachable!("field selection returns rows")
            };
            if let Some(row) = rows.first() {
                let [
                    QueryValue::Elements { values: keys },
                    QueryValue::Elements { values: retires },
                ] = row.values.as_slice()
                else {
                    unreachable!("input block projections retain array positions")
                };
                for (found, retire) in keys.iter().zip(retires).rev() {
                    let selected = match found {
                        QueryValue::Value { value } => value.as_str() == Some(key),
                        _ => false,
                    };
                    if selected {
                        return Ok(!matches!(
                            retire,
                            QueryValue::Value {
                                value: serde_json::Value::Bool(true)
                            }
                        ));
                    }
                }
                unreachable!("selected input has a matching keyed block");
            }
        }
        Ok(false)
    }
    pub(super) fn head(&self, id: &str) -> Option<u64> {
        if let Some(ended) = self.state.lock().unwrap().ended.get(id) {
            return Some(ended.head);
        }
        self.owned_context(id)
            .map(|context| context.timeline().sequence())
    }
    pub(super) fn turn_ends(&self, id: &str) -> Option<watch::Receiver<u64>> {
        self.state
            .lock()
            .unwrap()
            .nodes
            .get(id)
            .map(|node| node.turn_end.subscribe())
    }
}

impl StoredTree<'_> {
    pub(super) async fn lifecycle(
        &self,
        branch: &str,
        head: u64,
    ) -> Result<(Option<u64>, Option<u64>)> {
        let result = self
            .store
            .query(
                &self.scope(branch, 1, head),
                &QuerySpec {
                    filter: Some(QueryFilter::In {
                        value: QueryOperand::Field {
                            path: "kind".into(),
                        },
                        values: vec!["branch/start".into(), "branch/end".into()],
                    }),
                    select: QuerySelect::Fields {
                        fields: vec!["kind".into(), "position.sequence".into()],
                    },
                    group_by: vec!["kind".into()],
                    pick: Some(QueryPick::Last),
                    order_by: vec![],
                },
                Some(&QueryPage {
                    limit: NonZeroU64::new(2).unwrap(),
                    after: None,
                }),
            )
            .await?;
        let QueryOutput::Rows { rows } = result.result else {
            unreachable!("branch lifecycle positions")
        };
        let mut opening = None;
        let mut ending = None;
        for row in rows {
            let [
                QueryValue::Value { value: kind },
                QueryValue::Value { value: position },
            ] = <[_; 2]>::try_from(row.values).expect("lifecycle fields")
            else {
                unreachable!("lifecycle position")
            };
            let position = position.as_u64().expect("lifecycle sequence");
            if kind == "branch/end" {
                ending = Some(position);
            } else {
                opening = Some(position);
            }
        }
        Ok((opening, ending))
    }
}

impl TimelineTree {
    pub(super) async fn own_end(
        &self,
        branch: &str,
        head: u64,
    ) -> Result<Option<(u64, BranchEndData)>> {
        let scope = self.stored().scope(branch, 1, head);
        let reply = self
            .store
            .query(
                &scope,
                &QuerySpec {
                    filter: Some(QueryFilter::In {
                        value: QueryOperand::Field {
                            path: "kind".into(),
                        },
                        values: vec!["branch/end".into()],
                    }),
                    select: QuerySelect::Fields {
                        fields: vec!["position.sequence".into(), "data".into()],
                    },
                    group_by: vec![],
                    pick: Some(QueryPick::Last),
                    order_by: vec![],
                },
                Some(&QueryPage {
                    limit: NonZeroU64::MIN,
                    after: None,
                }),
            )
            .await?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("field selection returns rows")
        };
        Ok(rows.into_iter().next().map(|row| {
            let [
                QueryValue::Value { value: sequence },
                QueryValue::Value { value: data },
            ] = row.values.as_slice()
            else {
                unreachable!("branch end has a sequence and data")
            };
            (
                sequence.as_u64().expect("event sequence is unsigned"),
                serde_json::from_value(data.clone())
                    .expect("branch end follows its event contract"),
            )
        }))
    }
}

impl StoredTree<'_> {
    pub(super) async fn creation_source(
        &self,
        parent: &str,
        child: &str,
        anchor: u64,
    ) -> Result<Option<BranchSource>> {
        let scope = self.scope(parent, anchor, anchor);
        let reply = self
            .store
            .query(
                &scope,
                &QuerySpec {
                    filter: Some(QueryFilter::And {
                        conditions: vec![
                            QueryFilter::In {
                                value: QueryOperand::Field {
                                    path: "kind".into(),
                                },
                                values: vec!["branch/create".into()],
                            },
                            QueryFilter::In {
                                value: QueryOperand::Field {
                                    path: "data.branch".into(),
                                },
                                values: vec![child.into()],
                            },
                        ],
                    }),
                    select: QuerySelect::Fields {
                        fields: vec!["data.source".into()],
                    },
                    group_by: vec![],
                    pick: None,
                    order_by: vec![],
                },
                Some(&QueryPage {
                    limit: NonZeroU64::MIN,
                    after: None,
                }),
            )
            .await?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("field selection returns rows")
        };
        Ok(rows.into_iter().next().map(|row| {
            let [QueryValue::Value { value: source }] = row.values.as_slice() else {
                unreachable!("branch create has a source")
            };
            serde_json::from_value(source.clone())
                .expect("branch source follows its event contract")
        }))
    }
}

impl TimelineTree {
    pub(super) async fn recorded_title(&self, parent: &str, at: u64) -> Result<String> {
        let reply = self
            .store
            .query(
                &self.stored().scope(parent, at, at),
                &QuerySpec {
                    filter: None,
                    select: QuerySelect::Fields {
                        fields: vec!["data.title".into(), "data.prompt".into()],
                    },
                    group_by: vec![],
                    pick: None,
                    order_by: vec![],
                },
                Some(&QueryPage {
                    limit: NonZeroU64::MIN,
                    after: None,
                }),
            )
            .await?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("field selection returns rows")
        };
        let Some(row) = rows.into_iter().next() else {
            return Err(AgentError::Storage(format!(
                "line {parent} holds no branch/create at {at}"
            )));
        };
        let [title, prompt] = row.values.as_slice() else {
            return Err(AgentError::Storage(format!(
                "branch/create at {at} on {parent} carries no title and prompt"
            )));
        };
        let title = match title {
            QueryValue::Missing => None,
            QueryValue::Value {
                value: serde_json::Value::String(title),
            } => Some(title.as_str()),
            QueryValue::Value {
                value: serde_json::Value::Null,
            } => None,
            _ => {
                return Err(AgentError::Storage(format!(
                    "branch/create at {at} on {parent} carries a non-string title"
                )));
            }
        };
        let QueryValue::Value {
            value: serde_json::Value::String(prompt),
        } = prompt
        else {
            return Err(AgentError::Storage(format!(
                "branch/create at {at} on {parent} carries no prompt"
            )));
        };
        Ok(dim_agent_types::branch_title(title, prompt))
    }
    pub(super) async fn ensure_title(&self, info: &mut TimelineInfo) -> Result<()> {
        if info.title.is_none()
            && let Some(parent) = info.parent.clone()
        {
            let at = info
                .create_anchor
                .expect("validated child creation position");
            info.title = Some(self.recorded_title(&parent, at).await?);
            self.step_finished().await;
        }
        Ok(())
    }
    pub(super) fn ended_head(&self, id: &str) -> Option<u64> {
        self.state
            .lock()
            .unwrap()
            .ended
            .get(id)
            .map(|ended| ended.head)
    }
    pub(super) fn info(&self, id: &str) -> Option<TimelineInfo> {
        let state = self.state.lock().unwrap();
        state
            .nodes
            .get(id)
            .map(|node| node.info.clone())
            .or_else(|| state.ended.get(id).map(|ended| ended.info.clone()))
    }
    pub(super) async fn end_with_final(
        &self,
        id: &str,
        source: BranchSource,
        final_message: Option<String>,
    ) -> Result<()> {
        let _operations = self.operations.lock().await;
        let context = self.end_admission(id)?;
        let data = BranchEndData {
            source,
            ancestor: None,
            final_message,
        };
        let appended = context.end(data.clone());
        if let Err(AgentError::BranchEnded(_) | AgentError::Closed(_)) = &appended
            && self.undelivered(id)
        {
            drop(_operations);
            let owner = self
                .weak
                .upgrade()
                .ok_or_else(|| AgentError::Closed("TimelineTree".into()))?;
            let admitted = self.admit()?;
            let line = id.to_owned();
            let (answer, wait) = oneshot::channel();
            self.settling.spawn(async move {
                let _ = answer.send(owner.retry_undelivered(&line).await);
            });
            drop(admitted);
            return wait
                .await
                .map_err(|_| AgentError::Closed("TimelineTree settling".into()))?;
        }
        appended?;
        drop(_operations);
        loop {
            let notified = self.end_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let state = self.state.lock().unwrap();
                if let Some(undelivered) = state.undelivered.get(id) {
                    return Err(undelivered.error.clone());
                }
                if state.ended.contains_key(id) || state.pending.contains_key(id) {
                    return Ok(());
                }
                if state.closing {
                    return Err(AgentError::Closed("TimelineTree".into()));
                }
            }
            tokio::select! {
                _ = notified => {}
                _ = self.cancel.cancelled() => {
                    return Err(AgentError::Closed("TimelineTree".into()));
                }
            }
        }
    }
    pub(super) fn end_admission(&self, id: &str) -> Result<Arc<BranchRuntime>> {
        let state = self.state.lock().unwrap();
        if state.closing {
            return Err(AgentError::Closed("TimelineTree".into()));
        }
        if id == ROOT_BRANCH_ID {
            return Err(AgentError::InvalidInput(
                "`main` cannot end; closing the Session is not an end".into(),
            ));
        }
        if state.ended.contains_key(id) {
            return Err(AgentError::BranchEnded(id.into()));
        }
        let node = state
            .nodes
            .get(id)
            .ok_or_else(|| AgentError::UnknownBranch(id.into()))?;
        if !matches!(&*node.ready.borrow(), Some(Ok(_))) {
            return Err(AgentError::UnknownBranch(id.into()));
        }
        if state.default == id || Self::protects(&state, id) {
            return Err(AgentError::refused(
                BranchRefusal::CannotEnd,
                format!("line {id} is the default branch or an ancestor of it"),
            ));
        }
        node.context
            .clone()
            .ok_or_else(|| AgentError::UnknownBranch(id.into()))
    }
    pub(super) fn admit_open(state: &TreeState, opener: &str, max_open_lines: usize) -> Result<()> {
        if !Self::can_open(state, opener) {
            return Err(AgentError::refused(
                BranchRefusal::NotOpener,
                format!("line {opener} is not the root or the default branch"),
            ));
        }
        if Self::counted_tool_lines(state) >= max_open_lines {
            return Err(AgentError::refused(
                BranchRefusal::LimitReached,
                format!("the Session holds {max_open_lines} open tool lines"),
            ));
        }
        Ok(())
    }
    pub(super) fn can_open(state: &TreeState, line: &str) -> bool {
        line == ROOT_BRANCH_ID || line == state.default.as_str()
    }
    pub(super) fn counted_tool_lines(state: &TreeState) -> usize {
        state
            .nodes
            .iter()
            .filter(|(id, node)| {
                matches!(node.info.source, Some(BranchSource::Tool { .. }))
                    && id.as_str() != state.default.as_str()
                    && !Self::protects(state, id)
            })
            .count()
    }
    pub(super) fn protects(state: &TreeState, id: &str) -> bool {
        let mut above = state
            .nodes
            .get(&state.default)
            .and_then(|node| node.info.parent.clone());
        while let Some(line) = above {
            if line == id {
                return true;
            }
            above = state
                .nodes
                .get(&line)
                .and_then(|node| node.info.parent.clone());
        }
        false
    }
    pub(super) fn selectable(&self, state: &TreeState, id: &str) -> Result<()> {
        let Some(node) = state.nodes.get(id) else {
            return match state.ended.get(id) {
                Some(_) => Err(AgentError::BranchEnded(id.into())),
                None => Err(AgentError::UnknownBranch(id.into())),
            };
        };
        if !matches!(&*node.ready.borrow(), Some(Ok(_))) {
            return Err(AgentError::UnknownBranch(id.into()));
        }
        match &node.info.source {
            None => Ok(()),
            Some(BranchSource::Tool { .. } | BranchSource::User { .. }) => Ok(()),
            Some(BranchSource::Host { .. }) => Err(AgentError::refused(
                BranchRefusal::NotSelectable,
                format!("line {id} is not a conversation line"),
            )),
        }
        .inspect(|_| ())
    }
    pub(super) async fn set_default_branch(
        &self,
        id: &str,
        source: BranchSource,
        only_from: Option<&str>,
    ) -> Result<String> {
        let operations = self.operations.clone().lock_owned().await;
        let owner = self
            .weak
            .upgrade()
            .ok_or_else(|| AgentError::Closed("TimelineTree".into()))?;
        let admitted = self.admit()?;
        if let Some(from) = only_from {
            let current = self.directory().default;
            if current != from {
                return Ok(current);
            }
        }
        let (timeline, sequence, change) = {
            let mut state = self.state.lock().unwrap();
            if state.default == id {
                return Err(AgentError::refused(
                    BranchRefusal::AlreadyDefault,
                    format!("line {id} is already the default branch"),
                ));
            }
            self.selectable(&state, id)?;
            self.protected_chain(&state, id)?;
            let root = state
                .nodes
                .get(ROOT_BRANCH_ID)
                .and_then(|node| node.context.clone())
                .ok_or_else(|| AgentError::UnknownBranch(ROOT_BRANCH_ID.into()))?;
            let change = DefaultMove {
                from: (state.default != ROOT_BRANCH_ID).then(|| state.default.clone()),
                to: id.to_owned(),
            };
            let data = BranchDefaultData {
                branch: change.to.clone(),
                from: change.from.clone(),
                source,
            };
            let timeline = root.timeline().clone();
            let sequence = timeline
                .append(EventKind::BranchDefault(data).into())?
                .sequence;
            state.publishing_default = Some((sequence, change.clone()));
            (timeline, sequence, change)
        };
        let publication = DefaultPublication {
            tree: owner,
            _operations: operations,
        };
        let (answer, wait) = oneshot::channel();
        self.settling.spawn(async move {
            let result = Self::published(&timeline, sequence).await;
            let mut notes = Vec::new();
            if result.is_ok() {
                #[cfg(feature = "testing")]
                testing::default_published(&publication.tree, sequence).await;
                notes = publication.tree.apply_default(change.clone());
            }
            drop(publication);
            join_all(notes).await;
            let _ = answer.send(result.map(|()| change.to));
        });
        drop(admitted);
        wait.await
            .map_err(|_| AgentError::Closed("TimelineTree settling".into()))?
    }
    pub(super) async fn rename_branch(
        &self,
        id: &str,
        title: &str,
    ) -> Result<BranchDirectoryEntry> {
        dim_agent_runtime::validate_branch_title_update(id, title)?;
        let _operations = self.operations.lock().await;
        let _admitted = self.admit()?;
        {
            let state = self.state.lock().unwrap();
            let exists = state.ended.contains_key(id)
                || state
                    .nodes
                    .get(id)
                    .is_some_and(|node| matches!(&*node.ready.borrow(), Some(Ok(_))));
            if !exists {
                return Err(AgentError::UnknownBranch(id.to_owned()));
            }
        }
        let key = TimelineKey {
            session_id: self.session_id.clone(),
            branch_id: id.to_owned(),
        };
        self.store.set_branch_title(&key, title).await?;
        {
            let mut state = self.state.lock().unwrap();
            if let Some(node) = state.nodes.get_mut(id) {
                node.info.title = Some(title.to_owned());
            } else if let Some(ended) = state.ended.get_mut(id) {
                ended.info.title = Some(title.to_owned());
            } else {
                return Err(AgentError::UnknownBranch(id.to_owned()));
            }
        }
        let entry = self.line(id.to_owned())?;
        crate::host::session_broadcast::notify(
            &self.ctx,
            &self.session_id,
            crate::host::session_broadcast::SessionNotice {
                source: BRANCH_TITLE_NOTICE_SOURCE.into(),
                kind: BRANCH_TITLE_NOTICE_KIND.into(),
                data: serde_json::to_value(BranchTitleNotice {
                    branch_id: id.to_owned(),
                    title: title.to_owned(),
                })
                .expect("branch title notice is JSON"),
            },
        );
        Ok(entry)
    }
    pub(super) fn admit(&self) -> Result<Admission<'_>> {
        let mut state = self.state.lock().unwrap();
        if state.closing {
            return Err(AgentError::Closed("TimelineTree".into()));
        }
        state.admitting += 1;
        drop(state);
        Ok(Admission { tree: self })
    }
    pub(super) async fn settled_admissions(&self) {
        loop {
            let admitted = self.admitted.notified();
            tokio::pin!(admitted);
            admitted.as_mut().enable();
            if self.state.lock().unwrap().admitting == 0 {
                return;
            }
            admitted.await;
        }
    }
    pub(super) async fn published(timeline: &Timeline, sequence: u64) -> Result<()> {
        timeline.published(sequence).await.map_err(AgentError::from)
    }
    pub(super) fn register_writer(&self, id: &str, writer: MoveWriter) {
        if let Some(node) = self.state.lock().unwrap().nodes.get_mut(id) {
            node.writer = Some(writer);
        }
    }
    fn apply_default(&self, change: DefaultMove) -> Vec<impl Future<Output = ()> + use<>> {
        let mut notes = Vec::new();
        let mut state = self.state.lock().unwrap();
        state.default = change.to.clone();
        state.default_from = change.from.clone();
        for line in change.from.iter().chain([&change.to]) {
            if line != ROOT_BRANCH_ID
                && let Some(node) = state.nodes.get_mut(line)
            {
                let mut done = None;
                if let Some(writer) = &node.writer
                    && let Some(context) = &node.context
                    && !node.info.replace
                    && !writer.stop.is_cancelled()
                    && writer.branch.phase() == dim_agent_runtime::BranchPhase::Active
                    && writer.scope.phase() == dim_agent_runtime::SessionPhase::Active
                {
                    let writer = writer.clone();
                    let timeline = context.timeline().clone();
                    let (send, wait) = oneshot::channel();
                    done = Some(send);
                    notes.push(async move {
                        tokio::select! {
                            _ = async {
                                if let Ok(sequence) = wait.await {
                                    let _ = timeline.published(sequence).await;
                                }
                            } => {}
                            _ = writer.stop.cancelled() => {}
                            _ = writer.branch.closing() => {}
                            _ = writer.session.closing() => {}
                        }
                    });
                }
                node.owed.push_back((change.clone(), done));
            }
        }
        drop(state);
        self.default_moved.send_modify(|epoch| *epoch += 1);
        notes
    }
    pub(super) fn next_move(&self, id: &str) -> Option<OwedMove> {
        let mut state = self.state.lock().unwrap();
        state.nodes.get_mut(id)?.owed.pop_front()
    }
    pub(super) fn protected_chain(&self, state: &TreeState, id: &str) -> Result<()> {
        let mut line = Some(id.to_owned());
        while let Some(current) = line {
            let ending = state
                .nodes
                .get(&current)
                .and_then(|node| node.context.as_ref())
                .is_some_and(|context| context.ended());
            if state.ended.contains_key(&current) || ending {
                return Err(AgentError::refused(
                    BranchRefusal::Protected,
                    format!("line {current} is ending or ended"),
                ));
            }
            line = state
                .nodes
                .get(&current)
                .and_then(|node| node.info.parent.clone());
        }
        Ok(())
    }
    pub(super) fn on_end(self: &Arc<Self>, id: &str, sequence: u64, data: BranchEndData) {
        if data.ancestor.is_some() {
            return;
        }
        let context = self
            .state
            .lock()
            .unwrap()
            .nodes
            .get(id)
            .and_then(|node| node.context.clone());
        let running = context
            .and_then(|context| context.face().state().ok())
            .is_some_and(|status| status.running);
        if running && matches!(data.source, BranchSource::Tool { .. }) {
            self.state
                .lock()
                .unwrap()
                .pending
                .insert(id.into(), PendingEnd { sequence, data });
            self.end_notify.notify_waiters();
            return;
        }
        self.close_ended(id, sequence, data);
    }
    pub(super) fn on_turn_end(self: &Arc<Self>, id: &str, sequence: u64) {
        let pending = {
            let mut state = self.state.lock().unwrap();
            if let Some(node) = state.nodes.get(id) {
                node.turn_end.send_replace(sequence);
            }
            state.pending.remove(id)
        };
        if let Some(pending) = pending {
            self.close_ended(id, pending.sequence, pending.data);
        }
    }
    pub(super) fn close_ended(self: &Arc<Self>, id: &str, sequence: u64, data: BranchEndData) {
        let owner = self.clone();
        let id = id.to_owned();
        {
            let state = self.state.lock().unwrap();
            if state.closing || state.ended.contains_key(&id) {
                return;
            }
            self.builds.spawn(async move {
                if let Err(error) = owner.finish_end(&id, sequence, data).await {
                    owner.state.lock().unwrap().cleanup_errors.push(error);
                }
                owner.end_notify.notify_waiters();
            });
        }
    }
    pub(super) fn descendants(&self, id: &str) -> Vec<String> {
        let state = self.state.lock().unwrap();
        let mut found = Vec::new();
        let mut pending = vec![(id.to_owned(), 0usize)];
        while let Some((parent, depth)) = pending.pop() {
            for node in state
                .nodes
                .values()
                .filter(|node| node.info.parent.as_deref() == Some(parent.as_str()))
            {
                found.push((node.info.id.clone(), depth + 1));
                pending.push((node.info.id.clone(), depth + 1));
            }
        }
        found.sort_by_key(|found| std::cmp::Reverse(found.1));
        found.into_iter().map(|(id, _)| id).collect()
    }
    pub(super) async fn finish_end(
        &self,
        id: &str,
        end_event: u64,
        data: BranchEndData,
    ) -> Result<()> {
        let mut errors = Vec::new();
        for child in self.descendants(id) {
            if let Err(error) = self.end_descendant(&child, id, &data.source).await {
                errors.push(error);
            }
        }
        if let Err(error) = self.close_and_record(id, end_event, data).await {
            errors.push(error);
        }
        AgentError::aggregate(errors)
    }
    pub(super) async fn end_descendant(
        &self,
        id: &str,
        ancestor: &str,
        source: &BranchSource,
    ) -> Result<()> {
        let ready = {
            let state = self.state.lock().unwrap();
            if state.ended.contains_key(id) {
                return Ok(());
            }
            let node = state
                .nodes
                .get(id)
                .ok_or_else(|| AgentError::UnknownBranch(id.into()))?;
            (!matches!(&*node.ready.borrow(), Some(Ok(_)))).then(|| node.ready.subscribe())
        };
        if let Some(ready) = ready {
            tokio::select! {
                result = Self::await_branch(ready) => {
                    if result.is_err() {
                        return Ok(());
                    }
                }
                _ = self.cancel.cancelled() => {
                    return Err(AgentError::Closed("TimelineTree".into()));
                }
            }
        }
        let context = {
            let state = self.state.lock().unwrap();
            if state.ended.contains_key(id) {
                return Ok(());
            }
            state
                .nodes
                .get(id)
                .and_then(|node| node.context.clone())
                .ok_or_else(|| AgentError::UnknownBranch(id.into()))?
        };
        let data = BranchEndData {
            source: source.clone(),
            ancestor: Some(ancestor.into()),
            final_message: None,
        };
        let sequence = match context.end(data.clone()) {
            Ok(event) => event.sequence,
            Err(AgentError::BranchEnded(_)) => return self.wait_ended(id).await,
            Err(AgentError::Closed(_)) if context.ended() => {
                return self.wait_ended(id).await;
            }
            Err(error) => return Err(error),
        };
        self.close_and_record(id, sequence, data).await
    }
    pub(super) fn undelivered(&self, id: &str) -> bool {
        self.state.lock().unwrap().undelivered.contains_key(id)
    }
    pub(super) async fn retry_undelivered(&self, id: &str) -> Result<()> {
        let _retry = self.retry.lock().await;
        let pending = self.state.lock().unwrap().undelivered.get(id).cloned();
        let Some(undelivered) = pending else {
            return Ok(());
        };
        self.close_and_record(id, undelivered.end_event, undelivered.data)
            .await
    }
    pub(super) async fn wait_ended(&self, id: &str) -> Result<()> {
        loop {
            let notified = self.end_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let (retry, pending) = {
                let mut state = self.state.lock().unwrap();
                if state.undelivered.contains_key(id) {
                    (true, None)
                } else if state.ended.contains_key(id) {
                    return Ok(());
                } else if state.closing {
                    return Err(AgentError::Closed("TimelineTree".into()));
                } else {
                    (false, state.pending.remove(id))
                }
            };
            if retry {
                return self.retry_undelivered(id).await;
            }
            if let Some(pending) = pending {
                return self
                    .close_and_record(id, pending.sequence, pending.data)
                    .await;
            }
            tokio::select! {
                _ = notified => {}
                _ = self.cancel.cancelled() => {
                    return Err(AgentError::Closed("TimelineTree".into()));
                }
            }
        }
    }
    pub(super) async fn close_and_record(
        &self,
        id: &str,
        end_event: u64,
        data: BranchEndData,
    ) -> Result<()> {
        let (context, info) = {
            let state = self.state.lock().unwrap();
            let node = state
                .nodes
                .get(id)
                .ok_or_else(|| AgentError::UnknownBranch(id.into()))?;
            (
                node.context
                    .clone()
                    .ok_or_else(|| AgentError::UnknownBranch(id.into()))?,
                node.info.clone(),
            )
        };
        let parent = info.parent.clone();
        let mut errors = Vec::new();
        let mut undelivered = false;
        if let Some(final_message) = &data.final_message
            && let Some(parent) = &parent
        {
            let child_head = context.timeline().sequence();
            match self
                .deliver_final(
                    parent,
                    id,
                    final_message,
                    end_event,
                    Some(context.timeline()),
                    child_head,
                )
                .await
            {
                Ok(()) | Err(AgentError::BranchEnded(_) | AgentError::Closed(_)) => {}
                Err(error) => {
                    errors.push(error);
                    undelivered = true;
                }
            }
        }
        if let Err(error) = context.close().await {
            errors.push(error);
        }
        #[cfg(feature = "testing")]
        testing::end_record(&self.session_id, id).await;
        if undelivered {
            let error = AgentError::aggregate(errors).expect_err("the delivery failed");
            self.state.lock().unwrap().undelivered.insert(
                id.into(),
                Undelivered {
                    end_event,
                    data,
                    error: error.clone(),
                },
            );
            return Err(error);
        }
        let head = context.timeline().sequence();
        let recorded = parent.as_deref().map_or(Ok(()), |parent| {
            self.owned_context(parent)
                .ok_or_else(|| AgentError::UnknownBranch(parent.into()))
                .and_then(|parent| {
                    parent
                        .timeline()
                        .append(
                            EventKind::BranchEnded(BranchEndedData {
                                branch: id.into(),
                                end_event,
                                source: data.source,
                                ancestor: data.ancestor,
                            })
                            .into(),
                        )
                        .map(|_| ())
                })
        });
        {
            let mut state = self.state.lock().unwrap();
            state.pending.remove(id);
            state.undelivered.remove(id);
            let info = state.nodes.remove(id).map_or(info, |node| node.info);
            state.ended.insert(
                id.into(),
                EndedLine {
                    head,
                    info,
                    end_event: Some(end_event),
                },
            );
        }
        if let Err(error) = recorded {
            errors.push(AgentError::Storage(format!(
                "ending line {id}: its result could not be recorded: {error}"
            )));
        }
        AgentError::aggregate(errors)
    }
    pub(super) async fn deliver_final(
        &self,
        parent: &str,
        line: &str,
        message: &str,
        end_event: u64,
        child_timeline: Option<&Timeline>,
        child_head: u64,
    ) -> Result<()> {
        let Some(context) = self.owned_context(parent) else {
            return Err(AgentError::UnknownBranch(parent.into()));
        };
        let mut blocks = vec![message_block(line, parent, message, true)];
        if let Some(activity) = self
            .final_activity_block(line, child_timeline, child_head)
            .await?
        {
            blocks.push(activity);
        }
        let data = InputMessageData {
            submission_id: Some(final_submission_id(line, end_event)),
            blocks,
            mode: Some(InputMode::Steer),
            ..InputMessageData::default()
        };
        let timeline = context.timeline();
        let write = context.face().input(data).await?;
        Self::published(timeline, write.event.sequence).await
    }
    pub(super) async fn query_branch_rows(
        &self,
        line: &str,
        child_timeline: Option<&Timeline>,
        child_head: u64,
        spec: QuerySpec,
    ) -> Result<Vec<dim_agent_runtime::QueryRow>> {
        let limit = NonZeroU64::new(FINAL_ACTIVITY_QUERY_PAGE_EVENTS).unwrap();
        let mut rows = Vec::new();
        let mut after = None;
        loop {
            let page = QueryPage { limit, after };
            let (result, next) = if let Some(timeline) = child_timeline {
                let reply = timeline
                    .query(TimelineQuery {
                        scope: TimelineQueryScope::Branch,
                        from: None,
                        through: Some(child_head),
                        include_publishing: false,
                        query: spec.clone(),
                        page: Some(page),
                    })
                    .await?;
                (reply.result, reply.next)
            } else {
                let scope = self.stored().scope(line, 1, child_head);
                let reply = self.store.query(&scope, &spec, Some(&page)).await?;
                (reply.result, reply.next)
            };
            let QueryOutput::Rows { rows: page_rows } = result else {
                unreachable!("branch activity field projection returns rows")
            };
            rows.extend(page_rows);
            let Some(cursor) = next else {
                break;
            };
            after = Some(cursor);
        }
        Ok(rows)
    }
    pub(super) async fn final_activity_block(
        &self,
        line: &str,
        child_timeline: Option<&Timeline>,
        child_head: u64,
    ) -> Result<Option<InputBlock>> {
        if child_head == 0 {
            return Ok(None);
        }
        let result_rows = self
            .query_branch_rows(
                line,
                child_timeline,
                child_head,
                QuerySpec {
                    filter: Some(QueryFilter::In {
                        value: QueryOperand::Field {
                            path: "kind".into(),
                        },
                        values: vec![serde_json::json!("step/tool-result")],
                    }),
                    select: QuerySelect::Fields {
                        fields: [
                            "position.sequence",
                            "data.request_id",
                            "data.results[].call_id",
                            "data.results[].result.isError",
                            "data.results[].result.effects",
                        ]
                        .map(String::from)
                        .to_vec(),
                    },
                    group_by: vec![],
                    pick: None,
                    order_by: vec![],
                },
            )
            .await?;
        let mut recorded = Vec::new();
        for row in result_rows {
            let [
                QueryValue::Value { value: sequence },
                QueryValue::Value {
                    value: serde_json::Value::String(request_id),
                },
                QueryValue::Elements { values: ids },
                QueryValue::Elements { values: errors },
                QueryValue::Elements { values: effects },
            ] = row.values.as_slice()
            else {
                unreachable!("tool result activity projection")
            };
            let sequence = sequence.as_u64().expect("event sequence");
            assert_eq!(
                ids.len(),
                errors.len(),
                "result projections preserve array positions"
            );
            assert_eq!(
                ids.len(),
                effects.len(),
                "result projections preserve array positions"
            );
            for ((id, error), effects) in ids.iter().zip(errors).zip(effects) {
                let QueryValue::Value {
                    value: serde_json::Value::String(call_id),
                } = id
                else {
                    unreachable!("result identity field")
                };
                let is_error = match error {
                    QueryValue::Value {
                        value: serde_json::Value::Bool(error),
                    } => *error,
                    QueryValue::Missing
                    | QueryValue::Value {
                        value: serde_json::Value::Null,
                    } => false,
                    _ => unreachable!("result error flag"),
                };
                let effects: Option<Vec<ToolEffect>> = match effects {
                    QueryValue::Missing
                    | QueryValue::Value {
                        value: serde_json::Value::Null,
                    } => None,
                    QueryValue::Value { value: effects } => {
                        let parsed: Vec<ToolEffect> =
                            serde_json::from_value(effects.clone()).expect("declared tool effects");
                        (!parsed.is_empty())
                            .then(|| parsed.iter().map(ToolEffect::shortened).collect())
                    }
                    _ => unreachable!("declared effects are an array"),
                };
                if is_error || effects.is_some() {
                    recorded.push((
                        sequence,
                        request_id.clone(),
                        call_id.clone(),
                        is_error,
                        effects,
                    ));
                }
            }
        }
        if recorded.is_empty() {
            return Ok(None);
        }
        let mut names = BTreeMap::<(String, String), String>::new();
        let start_rows = self
            .query_branch_rows(
                line,
                child_timeline,
                child_head,
                QuerySpec {
                    filter: Some(QueryFilter::In {
                        value: QueryOperand::Field {
                            path: "kind".into(),
                        },
                        values: vec![serde_json::json!("step/tool-use-start")],
                    }),
                    select: QuerySelect::Fields {
                        fields: ["data.request_id", "data.call_id", "data.name"]
                            .map(String::from)
                            .to_vec(),
                    },
                    group_by: vec![],
                    pick: None,
                    order_by: vec![],
                },
            )
            .await?;
        for row in start_rows {
            let [
                QueryValue::Value {
                    value: serde_json::Value::String(request_id),
                },
                QueryValue::Value {
                    value: serde_json::Value::String(call_id),
                },
                QueryValue::Value {
                    value: serde_json::Value::String(name),
                },
            ] = row.values.as_slice()
            else {
                unreachable!("tool start activity projection")
            };
            names.insert((request_id.clone(), call_id.clone()), name.clone());
        }
        let call_rows = self
            .query_branch_rows(
                line,
                child_timeline,
                child_head,
                QuerySpec {
                    filter: Some(QueryFilter::In {
                        value: QueryOperand::Field {
                            path: "kind".into(),
                        },
                        values: vec![serde_json::json!("step/tool-call")],
                    }),
                    select: QuerySelect::Fields {
                        fields: ["data.request_id", "data.calls[].id", "data.calls[].name"]
                            .map(String::from)
                            .to_vec(),
                    },
                    group_by: vec![],
                    pick: None,
                    order_by: vec![],
                },
            )
            .await?;
        for row in call_rows {
            let [
                QueryValue::Value {
                    value: serde_json::Value::String(request_id),
                },
                QueryValue::Elements { values: ids },
                QueryValue::Elements { values: call_names },
            ] = row.values.as_slice()
            else {
                unreachable!("tool call activity projection")
            };
            assert_eq!(
                ids.len(),
                call_names.len(),
                "call projections preserve array positions"
            );
            for (id, name) in ids.iter().zip(call_names) {
                let (
                    QueryValue::Value {
                        value: serde_json::Value::String(call_id),
                    },
                    QueryValue::Value {
                        value: serde_json::Value::String(name),
                    },
                ) = (id, name)
                else {
                    unreachable!("call identity fields")
                };
                names.insert((request_id.clone(), call_id.clone()), name.clone());
            }
        }
        recorded.sort_by_key(|(sequence, ..)| *sequence);
        let has_unresolved_command = recorded.iter().any(|(_, _, _, is_error, effects)| {
            !*is_error
                && effects.as_ref().is_some_and(|effects| {
                    effects.iter().any(|effect| {
                        matches!(
                            effect,
                            ToolEffect::CommandRun {
                                exit_code: None,
                                signal: None,
                                ..
                            }
                        )
                    })
                })
        });
        let settled_execs = if has_unresolved_command {
            self.settled_background_execs(line, child_timeline, child_head)
                .await?
        } else {
            BTreeMap::new()
        };
        let mut entries = Vec::new();
        for (_, request_id, call_id, is_error, effects) in recorded {
            let key = (request_id, call_id);
            let settled = settled_execs.get(&key);
            let name = names.get(&key).map(String::as_str).unwrap_or("unknown");
            match effects {
                Some(effects) => {
                    for mut effect in effects {
                        let mut entry_error = is_error;
                        if !is_error
                            && let (
                                Some(settled),
                                ToolEffect::CommandRun {
                                    exit_code, signal, ..
                                },
                            ) = (settled, &mut effect)
                            && exit_code.is_none()
                            && signal.is_none()
                        {
                            entry_error = settled.is_error;
                            *exit_code = settled.exit_code;
                            *signal = settled.signal.clone();
                        }
                        entries.push(final_activity_entry(name, entry_error, Some(&effect)));
                    }
                }
                None => entries.push(final_activity_entry(name, is_error, None)),
            }
        }
        Ok(format_final_activity_block(line, &entries))
    }
    async fn settled_background_execs(
        &self,
        line: &str,
        child_timeline: Option<&Timeline>,
        child_head: u64,
    ) -> Result<BTreeMap<(String, String), SettledExec>> {
        let started_rows = self
            .query_branch_rows(
                line,
                child_timeline,
                child_head,
                QuerySpec {
                    filter: Some(QueryFilter::In {
                        value: QueryOperand::Field {
                            path: "kind".into(),
                        },
                        values: vec![serde_json::json!("exec/started")],
                    }),
                    select: QuerySelect::Fields {
                        fields: ["data.request_id", "data.call_id", "data.task_id"]
                            .map(String::from)
                            .to_vec(),
                    },
                    group_by: vec![],
                    pick: None,
                    order_by: vec![],
                },
            )
            .await?;
        if started_rows.is_empty() {
            return Ok(BTreeMap::new());
        }
        let mut started = Vec::with_capacity(started_rows.len());
        for row in started_rows {
            let [
                QueryValue::Value {
                    value: serde_json::Value::String(request_id),
                },
                QueryValue::Value {
                    value: serde_json::Value::String(call_id),
                },
                QueryValue::Value {
                    value: serde_json::Value::String(task_id),
                },
            ] = row.values.as_slice()
            else {
                unreachable!("exec started activity projection")
            };
            started.push((request_id.clone(), call_id.clone(), task_id.clone()));
        }
        let ended_rows = self
            .query_branch_rows(
                line,
                child_timeline,
                child_head,
                QuerySpec {
                    filter: Some(QueryFilter::In {
                        value: QueryOperand::Field {
                            path: "kind".into(),
                        },
                        values: vec![serde_json::json!("exec/ended")],
                    }),
                    select: QuerySelect::Fields {
                        fields: [
                            "data.task_id",
                            "data.status",
                            "data.result.isError",
                            "data.result.structuredContent.exitCode",
                            "data.result.structuredContent.signal",
                        ]
                        .map(String::from)
                        .to_vec(),
                    },
                    group_by: vec![],
                    pick: None,
                    order_by: vec![],
                },
            )
            .await?;
        let mut ended = BTreeMap::new();
        for row in ended_rows {
            let [
                QueryValue::Value {
                    value: serde_json::Value::String(task_id),
                },
                QueryValue::Value { value: status },
                result_is_error,
                exit_code,
                signal,
            ] = row.values.as_slice()
            else {
                unreachable!("exec ended activity projection")
            };
            let status: ExecStatus = serde_json::from_value(status.clone()).expect("exec status");
            let result_is_error = match result_is_error {
                QueryValue::Value {
                    value: serde_json::Value::Bool(error),
                } => *error,
                QueryValue::Missing
                | QueryValue::Value {
                    value: serde_json::Value::Null,
                } => false,
                _ => unreachable!("exec result error flag"),
            };
            let is_error = status != ExecStatus::Completed || result_is_error;
            let raw_exit_code = match exit_code {
                QueryValue::Value { value } => {
                    value.as_i64().and_then(|code| i32::try_from(code).ok())
                }
                _ => None,
            };
            let signal = match signal {
                QueryValue::Value {
                    value: serde_json::Value::String(signal),
                } if !signal.is_empty() => Some(signal.clone()),
                _ => None,
            };
            let exit_code = if is_error && raw_exit_code == Some(0) && signal.is_none() {
                None
            } else {
                raw_exit_code
            };
            ended.entry(task_id.clone()).or_insert(SettledExec {
                is_error,
                exit_code,
                signal,
            });
        }
        let mut settled = BTreeMap::new();
        for (request_id, call_id, task_id) in started {
            if let Some(outcome) = ended.get(&task_id) {
                settled
                    .entry((request_id, call_id))
                    .or_insert_with(|| outcome.clone());
            }
        }
        Ok(settled)
    }
    pub(super) fn find_creation(
        state: &TreeState,
        key: &str,
    ) -> Option<(TimelineInfo, Option<ReadyWait>)> {
        if let Some(node) = state
            .nodes
            .values()
            .find(|node| node.info.creation_key.as_deref() == Some(key))
        {
            return Some((node.info.clone(), Some(node.ready.subscribe())));
        }
        state
            .ended
            .values()
            .find(|ended| ended.info.creation_key.as_deref() == Some(key))
            .map(|ended| (ended.info.clone(), None))
    }
    pub(super) fn creation_by_key(&self, key: &str) -> Option<(TimelineInfo, Option<ReadyWait>)> {
        let state = self.state.lock().unwrap();
        Self::find_creation(&state, key)
    }
    pub(super) async fn resolve_creation(
        &self,
        existing: (TimelineInfo, Option<ReadyWait>),
        content: &CreationContent<'_>,
        admission: &CancellationToken,
    ) -> Result<String> {
        let (info, ready) = existing;
        let same = (info.replace && content.replace)
            || (info.parent.as_deref() == Some(content.parent)
                && info.branch_point == Some(content.at)
                && info.creation_prompt.as_deref() == Some(content.prompt)
                && info.creation_title.as_deref() == content.title
                && info.replace == content.replace
                && info
                    .creation_source
                    .as_ref()
                    .is_some_and(|source| same_creation_source(source, content.source)));
        if !same {
            return Err(AgentError::refused(
                BranchRefusal::CreationConflict,
                "the creation key was already used for a different line",
            ));
        }
        if let Some(ready) = ready {
            tokio::select! {
                result = Self::await_branch(ready) => Ok(result?.id().to_owned()),
                _ = admission.cancelled() => Err(AgentError::Cancelled(
                    "stopped waiting; the branch creation continues".into(),
                )),
            }
        } else {
            Ok(info.id)
        }
    }
    pub(super) async fn recorded_creation(
        &self,
        parent: &str,
        child: &str,
        anchor: u64,
    ) -> Result<Option<RecordedCreation>> {
        let scope = self.stored().scope(parent, anchor, anchor);
        creation_at(self.store.as_ref(), scope, child).await
    }

    pub(super) fn create_child(
        &self,
        parent: String,
        at: u64,
        options: BranchOptions,
        creation_key: Option<String>,
        admit: Admit,
        first: First,
    ) -> BoxFuture<'_, Result<Creation>> {
        Box::pin(async move {
            let (expected_head, first) = match first {
                First::Plain => (None, None),
                First::Replace { expected, input } => (Some(expected), Some(input)),
            };
            let replace = first.is_some();
            if creation_key.as_deref().is_some_and(str::is_empty) {
                return Err(AgentError::InvalidInput(
                    "creationKey must not be empty when present".into(),
                ));
            }
            if let Some(existing) = creation_key
                .as_deref()
                .and_then(|key| self.creation_by_key(key))
            {
                return self
                    .resolve_creation(
                        existing,
                        &CreationContent {
                            parent: &parent,
                            at,
                            prompt: &options.prompt,
                            title: options.title.as_deref(),
                            source: &options.source,
                            replace,
                        },
                        &admit.cancel,
                    )
                    .await
                    .map(Creation::Reused);
            }
            if self.state.lock().unwrap().ended.contains_key(&parent) {
                return Err(AgentError::BranchEnded(parent.clone()));
            }
            if !self
                .state
                .lock()
                .unwrap()
                .nodes
                .get(&parent)
                .is_some_and(|node| matches!(&*node.ready.borrow(), Some(Ok(_))))
            {
                return Err(AgentError::UnknownBranch(parent.clone()));
            }
            let parent_context = self
                .owned_context(&parent)
                .ok_or_else(|| AgentError::UnknownBranch(parent.clone()))?;
            let timeline = parent_context.timeline();
            let parent_length = timeline.sequence();
            if at > parent_length {
                return Err(AgentError::InvalidInput(
                    "branch position is beyond committed history".into(),
                ));
            }
            crate::history::validate_context_boundary_at(timeline, at)
                .await?
                .map_err(AgentError::InvalidInput)?;
            let original = BranchCreateData {
                replace,
                at: BranchCreateAt::Sequence { sequence: at },
                source: options.source,
                branch: uuid::Uuid::new_v4().to_string(),
                prompt: options.prompt,
                title: options.title,
                creation_key,
            };
            if parent_context.is_closing() {
                return Err(AgentError::Closed(parent.clone()));
            }
            let operations = tokio::select! {
                operations = self.operations.clone().lock_owned() => operations,
                _ = admit.cancel.cancelled() => {
                    return Err(AgentError::Cancelled("branch admission".into()));
                }
            };
            if let Some(title) = original.title.as_deref()
                && !dim_agent_types::is_valid_branch_title(title)
            {
                return Err(AgentError::InvalidInput(format!(
                    "branch title must be a single non-empty line of at most {} characters",
                    dim_agent_types::BRANCH_TITLE_LIMIT
                )));
            }
            if let Some(existing) = {
                let state = self.state.lock().unwrap();
                original
                    .creation_key
                    .as_deref()
                    .and_then(|key| Self::find_creation(&state, key))
            } {
                drop(operations);
                return self
                    .resolve_creation(
                        existing,
                        &CreationContent {
                            parent: &parent,
                            at,
                            prompt: &original.prompt,
                            title: original.title.as_deref(),
                            source: &original.source,
                            replace,
                        },
                        &admit.cancel,
                    )
                    .await
                    .map(Creation::Reused);
            }
            let ready = loop {
                let mut state = self.state.lock().unwrap();
                // Read the head before the checks: an end written after this
                // point moves the head, so the conditional write below fails
                // and the checks run again.
                let head = match expected_head {
                    Some(expected) => expected,
                    None => timeline.committed(),
                };
                if parent_context.is_closing() {
                    return Err(AgentError::Closed(parent.clone()));
                }
                if parent_context.ended() {
                    return Err(AgentError::BranchEnded(parent.clone()));
                }
                if admit.cancel.is_cancelled() {
                    return Err(AgentError::Cancelled("branch admission".into()));
                }
                if let Some(open) = admit.open {
                    Self::admit_open(&state, &parent, open.max_open_lines)?;
                }
                let mut above = Some(parent.clone());
                while let Some(id) = above {
                    if state.ended.contains_key(&id) {
                        return Err(AgentError::BranchEnded(id));
                    }
                    let node = state
                        .nodes
                        .get(&id)
                        .ok_or_else(|| AgentError::UnknownBranch(id.clone()))?;
                    if node.context.as_ref().is_some_and(|context| context.ended()) {
                        return Err(AgentError::BranchEnded(id));
                    }
                    above = node.info.parent.clone();
                }
                // `branch/create` has no companion record, so it is written
                // right after the head.
                let ready = self.reserve(
                    &mut state,
                    TimelineInfo {
                        id: original.branch.clone(),
                        parent: Some(parent.clone()),
                        branch_point: Some(at),
                        create_anchor: Some(head + 1),
                        source: Some(original.source.clone()),
                        title: Some(dim_agent_types::branch_title(
                            original.title.as_deref(),
                            &original.prompt,
                        )),
                        creation_key: original.creation_key.clone(),
                        creation_source: original
                            .creation_key
                            .as_ref()
                            .map(|_| original.source.clone()),
                        creation_prompt: original
                            .creation_key
                            .as_ref()
                            .map(|_| original.prompt.clone()),
                        creation_title: original.creation_key.as_ref().and(original.title.clone()),
                        replace: original.replace,
                    },
                    admit
                        .open
                        .map_or(IdleNotice::Steer, |open| open.idle_notice),
                    first.clone(),
                )?;
                match timeline
                    .append_at(head, vec![EventKind::BranchCreate(original.clone()).into()])
                {
                    Ok(Some(_)) => break ready,
                    Ok(None) if expected_head.is_some() => {
                        state.nodes.remove(&original.branch);
                        return Ok(Creation::Moved(first));
                    }
                    Ok(None) => {
                        state.nodes.remove(&original.branch);
                    }
                    Err(error) => {
                        state.nodes.remove(&original.branch);
                        return Err(error);
                    }
                }
            };
            drop(operations);
            tokio::select! {
                result = Self::await_branch(ready) => {
                    Ok(Creation::Created(result?.id().to_owned()))
                }
                _ = admit.cancel.cancelled() => Err(AgentError::Cancelled(
                    "stopped waiting; the branch creation continues".into(),
                )),
            }
        })
    }
    pub(super) fn on_create(
        &self,
        parent: &str,
        timeline: &Timeline,
        event: &AgentEvent,
    ) -> Result<()> {
        let EventKind::BranchCreate(data) = &event.kind else {
            unreachable!("branch subscription")
        };
        let point = match data.at {
            BranchCreateAt::Sequence { sequence } => sequence,
            BranchCreateAt::Create {} => event.sequence,
        };
        let mut state = self.state.lock().unwrap();
        if state.closing {
            return Ok(());
        }
        let Some(node) = state
            .nodes
            .get_mut(&data.branch)
            .filter(|node| !node.started)
        else {
            return Ok(());
        };
        let idle_notice = std::mem::take(&mut node.opening_idle_notice);
        let replacement = node.replacement.take();
        let mut ancestors = timeline.ancestors();
        ancestors.push((parent.into(), point));
        self.launch(
            &mut state,
            data.branch.clone(),
            ancestors,
            Some((timeline.clone(), point)),
            Opening::Start {
                start: BranchStartData {
                    parent: Some(parent.into()),
                    create_event: Some(event.sequence),
                },
                first: replacement.or_else(|| first_input(parent, data, idle_notice)),
            },
        );
        Ok(())
    }
    pub(super) async fn await_branch(mut ready: ReadyWait) -> Result<Arc<BranchRuntime>> {
        loop {
            if let Some(result) = ready.borrow().clone() {
                return result;
            }
            ready
                .changed()
                .await
                .map_err(|_| AgentError::fault("TimelineTree", "build result channel closed"))?;
        }
    }
    pub(super) fn cancel_pending(
        state: &mut TreeState,
        parent: Option<&str>,
    ) -> Vec<(TimelineInfo, Ready)> {
        let mut cancelled = Vec::new();
        state.nodes.retain(|_, node| {
            if !node.started
                && parent.is_none_or(|parent| node.info.parent.as_deref() == Some(parent))
            {
                cancelled.push((node.info.clone(), node.ready.clone()));
                false
            } else {
                true
            }
        });
        cancelled
    }
    pub(super) fn settle_cancelled(
        &self,
        cancelled: Vec<(TimelineInfo, Ready)>,
        phase: CreationPhase,
    ) {
        for (info, ready) in cancelled {
            let error = AgentError::Cancelled("branch creation closed before dispatch".into());
            let outcome = self.settle_failed(&info, error, phase);
            ready.send_replace(Some(Err(outcome)));
        }
    }
    pub(super) fn start_close(&self) {
        self.begin_close();
        if self.close_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let owner = self.weak.upgrade().expect("owned close");
        let task = tokio::spawn(async move {
            owner.builds.close();
            owner.builds.wait().await;
            owner.settled_admissions().await;
            owner.settling.close();
            let (contexts, failures): (Vec<_>, Vec<_>) = {
                let mut state = owner.state.lock().unwrap();
                (
                    state
                        .nodes
                        .values()
                        .filter_map(|node| node.context.clone())
                        .collect(),
                    std::mem::take(&mut state.cleanup_errors),
                )
            };
            let mut errors = failures;
            errors.extend(
                join_all(contexts.iter().map(|context| context.close()))
                    .await
                    .into_iter()
                    .filter_map(|result| result.err()),
            );
            owner.settling.wait().await;
            owner
                .close_result
                .send_replace(Some(AgentError::aggregate(errors)));
        });
        *self.close_task.lock().unwrap() = Some(task);
    }
    pub(super) async fn step_finished(&self) {
        #[cfg(feature = "testing")]
        testing::restore_step(&self.session_id).await;
        let reporter = self.reporter.get_or_init(|| {
            let reporter = OpeningReporter::new(&self.ctx);
            #[cfg(feature = "testing")]
            {
                if let Some(reporter) = &reporter {
                    testing::identity_resolved(&self.session_id, reporter.id());
                }
            }
            reporter
        });
        if let Some(reporter) = reporter {
            reporter.report();
        }
    }
}

impl StoredTree<'_> {
    pub(super) async fn recorded_default(
        &self,
        branches: &[StoredBranch],
    ) -> Result<Option<(String, Option<String>)>> {
        let root = branches
            .iter()
            .find(|branch| branch.info.id == ROOT_BRANCH_ID)
            .ok_or_else(|| AgentError::Storage("branch directory has no root".into()))?;
        let reply = self
            .store
            .query(
                &self.scope(ROOT_BRANCH_ID, 1, root.sequence),
                &QuerySpec {
                    filter: Some(QueryFilter::In {
                        value: QueryOperand::Field {
                            path: "kind".into(),
                        },
                        values: vec!["branch/default".into(), "session/forked".into()],
                    }),
                    select: QuerySelect::Fields {
                        fields: vec!["kind".into(), "data.branch".into(), "data.from".into()],
                    },
                    group_by: vec![],
                    pick: Some(QueryPick::Last),
                    order_by: vec![],
                },
                Some(&QueryPage {
                    limit: NonZeroU64::MIN,
                    after: None,
                }),
            )
            .await?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("field selection returns rows")
        };
        let Some(row) = rows.into_iter().next() else {
            return Ok(None);
        };
        let [kind, branch, from] = <[_; 3]>::try_from(row.values).expect("default fields");
        let QueryValue::Value { value: kind } = kind else {
            return Err(AgentError::Storage("default fact names no kind".into()));
        };
        if kind.as_str() != Some("branch/default") {
            return Ok(None);
        }
        let QueryValue::Value { value: branch } = branch else {
            return Err(AgentError::Storage("branch/default names no line".into()));
        };
        let branch = branch
            .as_str()
            .ok_or_else(|| AgentError::Storage("branch/default names no line".into()))?;
        let from = match from {
            QueryValue::Value { value } => value.as_str().map(str::to_owned),
            _ => None,
        };
        Ok(Some((branch.to_owned(), from)))
    }
}

impl TimelineTree {
    pub(super) fn default_from(&self) -> Option<String> {
        let state = self.state.lock().unwrap();
        if let Some((sequence, change)) = &state.publishing_default
            && let Some(root) = state.nodes.get(ROOT_BRANCH_ID)?.context.as_ref()
            && root.timeline().sequence() >= *sequence
        {
            return change.from.clone();
        }
        state.default_from.clone()
    }
    pub(super) fn recorded_default_from(&self) -> Option<String> {
        self.state.lock().unwrap().default_from.clone()
    }
}

impl StoredTree<'_> {
    pub(super) async fn restorable_default(
        &self,
        branches: &[StoredBranch],
        id: &str,
    ) -> Result<bool> {
        let Some(branch) = branches.iter().find(|branch| branch.info.id == id) else {
            return Ok(false);
        };
        let Some(parent) = &branch.info.parent else {
            return Ok(true);
        };
        let anchor = branch
            .info
            .create_anchor
            .ok_or_else(|| AgentError::Storage(format!("line {id} has no creation position")))?;
        Ok(matches!(
            self.creation_source(parent, id, anchor).await?,
            Some(BranchSource::Tool { .. } | BranchSource::User { .. })
        ))
    }
}

impl TimelineTree {
    pub(super) fn selectable_now(&self, id: &str) -> bool {
        let state = self.state.lock().unwrap();
        state.nodes.get(id).is_some_and(|node| {
            matches!(
                node.info.source,
                None | Some(BranchSource::Tool { .. } | BranchSource::User { .. })
            )
        }) && !state.ended.contains_key(id)
    }
    pub(super) fn own_record(&self, id: &str) -> Option<BranchDirectoryEntry> {
        let state = self.state.lock().unwrap();
        if let Some(ended) = state.ended.get(id) {
            return Some(BranchDirectoryEntry {
                info: ended.info.clone(),
                head: ended.head,
                state: BranchDirectoryState::Ended,
                end_event: ended.end_event,
            });
        }
        state.nodes.get(id).map(Self::node_record)
    }
    fn node_record(node: &Node) -> BranchDirectoryEntry {
        let end_event = node
            .context
            .as_ref()
            .and_then(|context| context.end_event());
        BranchDirectoryEntry {
            info: node.info.clone(),
            head: node
                .context
                .as_ref()
                .map(|context| context.timeline().sequence())
                .unwrap_or(0),
            state: match end_event {
                Some(_) => BranchDirectoryState::Ending,
                None => BranchDirectoryState::Open,
            },
            end_event,
        }
    }
    pub(super) fn directory_records(state: &TreeState) -> Vec<BranchDirectoryEntry> {
        let mut entries: Vec<BranchDirectoryEntry> = state
            .nodes
            .values()
            .filter(|node| matches!(&*node.ready.borrow(), Some(Ok(_))))
            .map(Self::node_record)
            .collect();
        for ended in state.ended.values() {
            entries.push(BranchDirectoryEntry {
                info: ended.info.clone(),
                head: ended.head,
                state: BranchDirectoryState::Ended,
                end_event: ended.end_event,
            });
        }
        entries
    }
}

pub(super) struct StoredPaths(BTreeMap<String, (String, Option<u64>)>);

impl StoredPaths {
    pub(super) fn new(branches: &[StoredBranch]) -> Self {
        Self(
            branches
                .iter()
                .filter_map(|branch| {
                    let info = &branch.info;
                    Some((info.id.clone(), (info.parent.clone()?, info.branch_point)))
                })
                .collect(),
        )
    }

    pub(super) fn ancestors<'a>(&'a self, mut id: &'a str) -> Result<Vec<(String, u64)>> {
        let mut chain = Vec::new();
        while let Some((parent, cut)) = self.0.get(id) {
            if chain.len() == self.0.len() {
                return Err(AgentError::Storage(
                    "branch directory contains a cycle".into(),
                ));
            }
            let at =
                cut.ok_or_else(|| AgentError::Storage(format!("line {id} has no branch point")))?;
            chain.push((parent.clone(), at));
            id = parent;
        }
        if id != ROOT_BRANCH_ID {
            return Err(AgentError::Storage(
                "branch directory parent is missing".into(),
            ));
        }
        chain.reverse();
        Ok(chain)
    }
}

impl TimelineLifecycle for TimelineTree {
    fn begin_close(&self) {
        let mut state = self.state.lock().unwrap();
        state.closing = true;
        let cancelled = Self::cancel_pending(&mut state, None);
        drop(state);
        self.settle_cancelled(cancelled, CreationPhase::SessionClosing);
        self.cancel.cancel();
    }
    fn create_main(&self) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            let ready = {
                let mut state = self.state.lock().unwrap();
                let ready = self.reserve(
                    &mut state,
                    TimelineInfo {
                        id: ROOT_BRANCH_ID.into(),
                        parent: None,
                        branch_point: None,
                        create_anchor: None,
                        source: None,
                        title: None,
                        creation_key: None,
                        creation_source: None,
                        creation_prompt: None,
                        creation_title: None,
                        replace: false,
                    },
                    IdleNotice::Steer,
                    None,
                )?;
                self.launch(
                    &mut state,
                    ROOT_BRANCH_ID.into(),
                    vec![],
                    None,
                    Opening::Start {
                        start: BranchStartData {
                            parent: None,
                            create_event: None,
                        },
                        first: None,
                    },
                );
                ready
            };
            Self::await_branch(ready).await.map(|_| ())
        })
    }
    fn restore(&self, branches: Vec<StoredBranch>) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            if branches.is_empty() {
                self.create_main().await?;
                return Ok(());
            }
            let restored = if branches.len() > 1 {
                let restored =
                    self.stored()
                        .recorded_default(&branches)
                        .await?
                        .map(|(branch, from)| {
                            if branch != ROOT_BRANCH_ID {
                                self.state.lock().unwrap().default_from = from;
                            }
                            branch
                        });
                self.step_finished().await;
                restored
            } else {
                None
            };
            if let Some(default) = &restored {
                let restorable = self.stored().restorable_default(&branches, default).await?;
                self.step_finished().await;
                if restorable {
                    self.state.lock().unwrap().default = default.clone();
                }
            }
            let paths = StoredPaths::new(&branches);
            let mut remaining: BTreeMap<_, _> = branches
                .into_iter()
                .map(|branch| (branch.info.id.clone(), branch))
                .collect();
            let root_head = remaining
                .get(ROOT_BRANCH_ID)
                .map_or(0, |root| root.sequence);
            let mut forked: Option<Option<u64>> = None;
            let mut children: BTreeMap<String, Vec<String>> = BTreeMap::new();
            let mut pending = VecDeque::new();
            for branch in remaining.values() {
                if let Some(parent) = &branch.info.parent {
                    if !remaining.contains_key(parent) {
                        return Err(AgentError::Storage(
                            "branch directory parent is missing".into(),
                        ));
                    }
                    children
                        .entry(parent.clone())
                        .or_default()
                        .push(branch.info.id.clone());
                } else {
                    pending.push_back(branch.info.id.clone());
                }
            }
            let mut order = Vec::with_capacity(remaining.len());
            while let Some(id) = pending.pop_front() {
                pending.extend(children.remove(&id).unwrap_or_default());
                order.push(id);
            }
            if order.len() != remaining.len() {
                return Err(AgentError::Storage(
                    "branch directory contains a cycle".into(),
                ));
            }
            let mut inactive = BTreeSet::new();
            for id in order {
                let stored = remaining
                    .get(&id)
                    .expect("ordered branch directory")
                    .clone();
                let mut next: TimelineInfo = stored.info.into();
                let creation = if let (Some(parent), Some(anchor)) =
                    (next.parent.clone(), next.create_anchor)
                {
                    let creation = self.recorded_creation(&parent, &next.id, anchor).await;
                    self.step_finished().await;
                    if let Ok(Some(recorded)) = &creation {
                        next.creation_key = recorded.creation_key.clone();
                        next.replace = recorded.replace;
                        if next.creation_key.is_some() {
                            next.creation_source = Some(recorded.source.clone());
                            next.creation_prompt = Some(recorded.prompt.clone());
                            next.creation_title = recorded.title.clone();
                        }
                    }
                    creation
                } else {
                    Ok(None)
                };
                let terminal = if let Some(parent) = &next.parent {
                    let head = self.head(parent).unwrap_or(0);
                    let terminal = self.stored().child_terminal(parent, &next.id, head).await?;
                    self.step_finished().await;
                    terminal
                } else {
                    None
                };
                if let Some(ChildTerminal::Ended(end_event)) = terminal {
                    self.ensure_title(&mut next).await?;
                    self.state.lock().unwrap().ended.insert(
                        next.id.clone(),
                        EndedLine {
                            head: stored.sequence,
                            info: next.clone(),
                            end_event: Some(end_event),
                        },
                    );
                    remaining.remove(&next.id);
                    inactive.insert(next.id);
                    continue;
                }
                if next.parent.as_ref().is_some_and(|parent| {
                    inactive.contains(parent)
                        || matches!(terminal, Some(ChildTerminal::CreateFailed))
                }) {
                    let parent = next.parent.clone().expect("child parent");
                    if self.ended_head(&parent).is_some()
                        && !matches!(terminal, Some(ChildTerminal::CreateFailed))
                    {
                        let (opening, end_event) =
                            self.stored().lifecycle(&next.id, stored.sequence).await?;
                        self.step_finished().await;
                        if opening.is_some() {
                            self.ensure_title(&mut next).await?;
                            let head = crate::agent_loop::input_queue::settle_stored_line(
                                &self.store,
                                &self.session_id,
                                &next.id,
                                stored.sequence,
                            )
                            .await?;
                            self.step_finished().await;
                            self.state.lock().unwrap().ended.insert(
                                next.id.clone(),
                                EndedLine {
                                    head,
                                    info: next.clone(),
                                    end_event,
                                },
                            );
                        }
                    }
                    remaining.remove(&next.id);
                    inactive.insert(next.id);
                    continue;
                }
                let own_end = if next.parent.is_some() {
                    let ended = self.stored().lifecycle(&next.id, stored.sequence).await?;
                    self.step_finished().await;
                    if ended.1.is_some() {
                        let own_end = self.own_end(&next.id, stored.sequence).await?;
                        self.step_finished().await;
                        own_end
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some((end_event, data)) = own_end {
                    self.ensure_title(&mut next).await?;
                    self.complete_stored_ends(&next, &mut remaining).await?;
                    self.step_finished().await;
                    let settled = crate::agent_loop::input_queue::settle_stored_line(
                        &self.store,
                        &self.session_id,
                        &next.id,
                        remaining[&next.id].sequence,
                    )
                    .await?;
                    self.step_finished().await;
                    remaining
                        .get_mut(&next.id)
                        .expect("the owned line is stored")
                        .sequence = settled;
                    if let (Some(message), Some(parent)) =
                        (&data.final_message, next.parent.as_deref())
                        && self.owned_context(parent).is_some()
                    {
                        self.deliver_final(
                            parent,
                            &next.id,
                            message,
                            end_event,
                            None,
                            remaining[&next.id].sequence,
                        )
                        .await?;
                        self.step_finished().await;
                    }
                    let head = remaining[&next.id].sequence;
                    self.complete_end(&next, end_event, data)?;
                    self.state.lock().unwrap().ended.insert(
                        next.id.clone(),
                        EndedLine {
                            head,
                            info: next.clone(),
                            end_event: Some(end_event),
                        },
                    );
                    remaining.remove(&next.id);
                    inactive.insert(next.id);
                    continue;
                }
                if next.parent.is_some() {
                    let created = self.stored().created(&next.id, stored.sequence).await?;
                    self.step_finished().await;
                    if !created {
                        let forked = match forked {
                            Some(forked) => forked,
                            None => {
                                let read = self.forked_at(root_head).await?;
                                self.step_finished().await;
                                *forked.insert(read)
                            }
                        };
                        let open_at_cut = next.parent.as_deref() == Some(ROOT_BRANCH_ID)
                            && next
                                .create_anchor
                                .zip(forked)
                                .is_some_and(|(anchor, forked)| anchor < forked);
                        if open_at_cut {
                            self.ensure_title(&mut next).await?;
                            let ended = self.end_copied(&next, stored.sequence).await?;
                            self.step_finished().await;
                            self.state
                                .lock()
                                .unwrap()
                                .ended
                                .insert(next.id.clone(), ended);
                        } else {
                            let error = AgentError::Build(
                                "branch creation interrupted by process restart".into(),
                            );
                            next.source = creation
                                .as_ref()
                                .ok()
                                .and_then(Option::as_ref)
                                .map(|recorded| recorded.source.clone());
                            self.record_create_failed(&next, &error, CreationPhase::Recovery)?;
                        }
                        remaining.remove(&next.id);
                        inactive.insert(next.id);
                        continue;
                    }
                }
                self.ensure_title(&mut next).await?;
                next.source = creation?.map(|recorded| recorded.source);
                let ancestors = paths.ancestors(&next.id)?;
                let ready = {
                    let mut state = self.state.lock().unwrap();
                    let ready = self.reserve(&mut state, next.clone(), IdleNotice::Steer, None)?;
                    let opening = if next.parent.is_none() && stored.sequence == 0 {
                        Opening::Start {
                            start: BranchStartData {
                                parent: None,
                                create_event: None,
                            },
                            first: None,
                        }
                    } else {
                        Opening::Resume
                    };
                    self.launch(&mut state, next.id.clone(), ancestors, None, opening);
                    ready
                };
                Self::await_branch(ready).await?;
                self.step_finished().await;
                remaining.remove(&next.id);
            }
            if let Some(default) = restored.filter(|default| self.selectable_now(default)) {
                let from = self.recorded_default_from();
                self.apply_default(DefaultMove { from, to: default });
            } else {
                self.state.lock().unwrap().default = ROOT_BRANCH_ID.into();
            }
            Ok(())
        })
    }
    fn published(&self, id: &str) -> Result<Arc<BranchRuntime>> {
        let state = self.state.lock().unwrap();
        if state.ended.contains_key(id) {
            return Err(AgentError::BranchEnded(id.into()));
        }
        state
            .nodes
            .get(id)
            .and_then(|node| {
                node.ready
                    .borrow()
                    .as_ref()
                    .and_then(|result| result.as_ref().ok().cloned())
            })
            .ok_or_else(|| AgentError::UnknownBranch(id.into()))
    }
    fn ended_head(&self, id: &str) -> Option<u64> {
        TimelineTree::ended_head(self, id)
    }
    fn published_ids(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap()
            .nodes
            .values()
            .filter(|node| matches!(&*node.ready.borrow(), Some(Ok(_))))
            .map(|node| node.info.id.clone())
            .collect()
    }
    fn close(&self) -> BoxFuture<'_, Result<()>> {
        self.start_close();
        Box::pin(async move {
            let mut receiver = self.close_result.subscribe();
            let result = loop {
                if let Some(result) = receiver.borrow().clone() {
                    break result;
                }
                receiver.changed().await.map_err(|_| {
                    AgentError::fault("TimelineTree", "close result channel closed")
                })?;
            };
            let task = self.close_task.lock().unwrap().take();
            if let Some(task) = task {
                task.await
                    .map_err(|error| AgentError::fault("TimelineTree close", error.to_string()))?;
            }
            result
        })
    }
}
