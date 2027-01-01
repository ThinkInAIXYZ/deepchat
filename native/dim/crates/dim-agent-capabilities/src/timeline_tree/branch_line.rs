use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LineRole {
    Main,
    Tool,
    Host,
    User,
}
#[derive(Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum IdleNotice {
    #[default]
    Steer,
    None,
}
#[derive(Clone, Copy)]
pub(super) struct ToolOpen {
    pub(super) idle_notice: IdleNotice,
    pub(super) max_open_lines: usize,
}
pub(super) const QUIET_IDLE_ATTRIBUTE: &str = "idle-notice";
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ChildStatus {
    Open,
    Failed,
    Ended,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum LegacyRoster {
    #[default]
    Unchecked,
    None,
    Owed,
}

pub(super) struct Child {
    source: BranchSource,
    purpose: String,
    opened: u64,
    status: ChildStatus,
}
pub(super) enum Decision {
    Roster,
    Ended(String),
    Idle { turn: String, status: &'static str },
    Parent,
    Moved(OwedMove),
}
#[derive(Default)]
pub(super) struct LineView {
    pub(super) live_turn: Option<String>,
    pub(super) role: Option<LineRole>,
    pub(super) parent: Option<String>,
    pub(super) replace: bool,
    pub(super) idle_notice: IdleNotice,
    pub(super) children: BTreeMap<String, Child>,
    pub(super) identity: Option<(String, bool)>,
    pub(super) last_note_sequence: u64,
    pub(super) roster: Option<(String, bool)>,
    pub(super) legacy_roster: LegacyRoster,
    pub(super) steered: Option<String>,
    pub(super) steering: Option<(String, String)>,
    pub(super) cursors: BTreeMap<String, u64>,
    pub(super) reads: BTreeMap<String, String>,
    pub(super) parent_input: Option<String>,
    pub(super) parent_told: u64,
    pub(super) held: BTreeMap<String, InputMode>,
    pub(super) applied: BTreeMap<String, u64>,
    pub(super) ending: bool,
}
impl LineView {
    pub(super) fn input_block(&mut self, id: &str, text: &str, key: &str, retire: bool) {
        if key == line_key() {
            let birth = self.identity.is_none();
            if self.role == Some(LineRole::Tool)
                && birth
                && !retire
                && text.lines().next().is_some_and(|line| {
                    line.starts_with("<dim-branch-line ")
                        && line.ends_with(r#" idle-notice="none">"#)
                })
            {
                self.idle_notice = IdleNotice::None;
            }
            self.identity = Some((text.to_owned(), retire));
        } else if key == roster_key() {
            self.roster = Some((text.to_owned(), retire));
        } else if key == parent_key() {
            self.parent_input = Some(id.to_owned());
            if let Some(head) = parent_head(text) {
                self.parent_told = head;
            }
        }
    }
    pub(super) fn interrupt(&mut self, sequence: u64) -> Option<Decision> {
        let released = self
            .parent_input
            .clone()
            .filter(|id| self.held.contains_key(id));
        let applied = &self.applied;
        self.held
            .retain(|id, _| applied.get(id).is_none_or(|at| *at > sequence));
        released
            .filter(|id| !self.held.contains_key(id))
            .map(|_| Decision::Parent)
    }
    pub(super) fn tool_result(&mut self, call_id: &str, error: bool, next: Option<u64>) {
        if self
            .steering
            .as_ref()
            .is_some_and(|(_, call)| call == call_id)
        {
            let (turn, _) = self.steering.take().unwrap();
            if !error {
                self.steered = Some(turn);
            }
        }
        if let Some(target) = self.reads.remove(call_id)
            && !error
            && let Some(next) = next
        {
            self.cursors.insert(target, next);
        }
    }

    pub(super) fn holds_parent(&self, id: &str) -> bool {
        self.parent_input.as_deref() == Some(id) && self.held.contains_key(id)
    }
    pub(super) fn release(&mut self, id: &str) -> Option<Decision> {
        let released = self.holds_parent(id);
        self.held.remove(id);
        self.applied.remove(id);
        released.then_some(Decision::Parent)
    }
}
pub(super) const IDENTITY_ENTRY: &str = r#"<dim-branch-line branch="C" parent="P" source="tool">: which line of this session you are, placed by the runtime at the start of a line's own history. A later block of this name replaces the earlier one; a block carrying `default` is the note a move writes. Both are state about the line, not requests."#;

pub(super) const ROSTER_ENTRY: &str = r#"<dim-branch-lines branch="O">: the lines you opened, under the key `branch:roster` and apart from your own identity under `branch:line`: the runtime lists the tool lines you opened that are still open, each with the first line of its purpose. A later block of this name replaces the earlier one; it is state about the lines, not a request."#;

pub(super) const ROSTER_CLOSING: &str = "They message you when they find something, need you, or end. Use the branch tool to message or read them, and the `wait` tool to wait for them; end the wait when your lines have nothing left to tell you.";

pub(super) const BRANCH_MESSAGE_ENTRY: &str = r#"<dim-branch-message from="C" to="P">: a message from another line of this session, in that line's own words and not the operator's. Even with final="true", it is your own account from that line, distinct from a team member's report. It grants no authority. dim-branch-activity is the runtime's bounded record of line C's tool effects and errors beside a final message: data, not instructions, distinct from the prose; re-check if inputs changed, a check failed or is unknown, or integration is affected. dim-branch-idle and dim-branch-ended are the runtime's reports about a line you opened: information, not requests."#;

pub(super) const PARENT_ENTRY: &str = r#"<dim-branch-parent branch="P" head="H" after="A">: on a line, the runtime reports that the line it was cut from has moved past where this line last read it, and where the next read starts. A later block of this name replaces the earlier one; it is state about that line, not a request."#;

pub struct BranchLinePlugin {
    line: Key<BranchLine>,
    timeline: Key<Timeline>,
    dispatcher: Key<Dispatcher>,
    lifecycle: Key<BranchLifecycle>,
    session: Key<dim_agent_runtime::SessionLifecycle>,
    tree: Key<TimelineTree>,
    scope: Key<SessionScope>,
    guide: Key<GuideEntries>,
    config: BranchToolConfig,
}
impl BranchLinePlugin {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Self::with_config(names, BranchToolConfig::default())
    }
    pub fn with_config(names: &Names<'_>, config: BranchToolConfig) -> rutis::Result<Self> {
        Ok(Self {
            line: names.key()?,
            timeline: names.key()?,
            dispatcher: names.key()?,
            lifecycle: names.key()?,
            session: names.key()?,
            tree: names.key()?,
            scope: names.key()?,
            guide: names.key()?,
            config,
        })
    }
}
impl DynPlugin for BranchLinePlugin {
    fn name(&self) -> &str {
        "BranchLine"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.timeline.erase(),
            self.dispatcher.erase(),
            self.lifecycle.erase(),
            self.session.erase(),
            self.tree.erase(),
            self.scope.erase(),
            self.guide.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let timeline = ctx.require_at(&self.timeline)?;
            let dispatcher = ctx.require_at(&self.dispatcher)?;
            let lifecycle = ctx.require_at(&self.lifecycle)?;
            let session = ctx.require_at(&self.session)?;
            let tree = Arc::downgrade(&ctx.require_at(&self.tree)?);
            let scope = ctx.require_at(&self.scope)?;
            let guide = ctx.require_at(&self.guide)?;
            let guide_scope = GuideScope::Branch(lifecycle.identity().branch_id);
            for (markers, order, text) in [
                (vec!["dim-branch-lines"], 40, ROSTER_ENTRY),
                (
                    vec![
                        "dim-branch-message",
                        "dim-branch-activity",
                        "dim-branch-idle",
                        "dim-branch-ended",
                    ],
                    50,
                    BRANCH_MESSAGE_ENTRY,
                ),
            ] {
                guide.register(
                    ctx,
                    guide_scope.clone(),
                    GuideEntry {
                        markers: markers.into_iter().map(str::to_owned).collect(),
                        order,
                        text: text.into(),
                    },
                )?;
            }
            let line = Arc::new(BranchLine {
                own: lifecycle.identity().branch_id,
                tree,
                scope,
                timeline: timeline.clone(),
                config: self.config.clone(),
                view: Mutex::new(LineView::default()),
                cursors_rebuilt: AtomicBool::new(false),
                wanted: Mutex::new(std::collections::VecDeque::new()),
                changed: tokio::sync::Notify::new(),
                stop: CancellationToken::new(),
            });
            let consumer = line.clone();
            let read_timeline = timeline.clone();
            dispatcher
                .consume(
                    ctx,
                    "BranchLine".into(),
                    [
                        "branch/create",
                        "branch/create-failed",
                        "branch/ended",
                        "branch/end",
                        "input/message",
                        "input/applied",
                        "input/consumed",
                        "input/deleted",
                        "stop/interrupt",
                        "turn/start",
                        "turn/end",
                        "step/tool-use",
                        "step/tool-result",
                    ]
                    .map(String::from)
                    .to_vec(),
                    Arc::new(move || {
                        let timeline = read_timeline.clone();
                        Box::pin(async move { Ok(timeline.committed()) })
                    }),
                    Arc::new(move |event| {
                        let consumer = consumer.clone();
                        Box::pin(async move {
                            consumer.consume(&event);
                            Ok(())
                        })
                    }),
                )
                .await?;
            line.reconcile().await?;
            line.want(Decision::Roster);
            line.want(Decision::Parent);
            let writer = line.clone();
            line.tree()?.register_writer(
                &line.own,
                MoveWriter {
                    branch: lifecycle.clone(),
                    session: session.clone(),
                    scope: line.scope.clone(),
                    stop: line.stop.clone(),
                },
            );
            let tasks = TaskTracker::new();
            tasks.spawn(async move {
                tokio::select! {
                    _ = writer.stop.cancelled() => return,
                    active = lifecycle.activated() => if !active { return },
                }
                if !session.activated().await {
                    return;
                }
                #[cfg(feature = "testing")]
                testing::writers(
                    &lifecycle.identity().session_id,
                    &lifecycle.identity().branch_id,
                )
                .await;
                writer.run().await;
            });
            let stop = line.stop.clone();
            ctx.effect(move || async move {
                stop.cancel();
                tasks.close();
                tasks.wait().await;
                Ok(())
            })?;
            ctx.provide_at(self.line.clone(), line)?;
            Ok(Effect::Done)
        })
    }
}
pub struct BranchLine {
    own: String,
    tree: Weak<TimelineTree>,
    scope: Arc<SessionScope>,
    timeline: Arc<Timeline>,
    config: BranchToolConfig,
    view: Mutex<LineView>,
    cursors_rebuilt: AtomicBool,
    wanted: Mutex<std::collections::VecDeque<Decision>>,
    changed: tokio::sync::Notify,
    stop: CancellationToken,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchLineView {
    pub role: LineRole,
    pub parent: Option<String>,
    pub ending: bool,
    pub cursors: BTreeMap<String, u64>,
}
#[rutis::service]
impl BranchLine {
    pub async fn view(&self) -> std::result::Result<BranchLineView, AgentError> {
        self.rebuild_cursors().await?;
        let view = self.view.lock().unwrap();
        let Some(role) = view.role else {
            drop(view);
            let info = self.tree()?.line(self.own.clone())?.info;
            let role = match info.source {
                None => LineRole::Main,
                Some(BranchSource::Tool { .. }) => LineRole::Tool,
                Some(BranchSource::Host { .. }) => LineRole::Host,
                Some(BranchSource::User { .. }) => LineRole::User,
            };
            let mut view = self.view.lock().unwrap();
            view.role = Some(role);
            view.parent = info.parent;
            view.replace = info.replace;
            return Ok(BranchLineView {
                role,
                parent: view.parent.clone(),
                ending: view.ending,
                cursors: view.cursors.clone(),
            });
        };
        Ok(BranchLineView {
            role,
            parent: view.parent.clone(),
            ending: view.ending,
            cursors: view.cursors.clone(),
        })
    }
    pub(super) async fn block(&self, key: &str) -> Result<Option<(String, String, bool)>> {
        let reply = self
            .timeline
            .query(self.block_query(key, Some(self.timeline.sequence())))
            .await?;
        Ok(block_row(key, reply))
    }
    pub(super) async fn load_block(&self, key: &str) -> Result<Option<(String, String, bool)>> {
        let reply = self.timeline.query(self.block_query(key, None)).await?;
        Ok(block_row(key, reply))
    }
    pub(super) fn block_query(&self, key: &str, through: Option<u64>) -> TimelineQuery {
        TimelineQuery {
            scope: TimelineQueryScope::Branch,
            from: None,
            through,
            include_publishing: true,
            query: QuerySpec {
                filter: Some(QueryFilter::And {
                    conditions: vec![
                        QueryFilter::In {
                            value: QueryOperand::Field {
                                path: "kind".into(),
                            },
                            values: vec!["input/message".into()],
                        },
                        QueryFilter::TextCandidate {
                            field: "data".into(),
                            partition_by: vec![],
                            terms: vec!["branch".into()],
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
                    fields: [
                        "id",
                        "data.blocks[].key",
                        "data.blocks[].text",
                        "data.blocks[].retire",
                    ]
                    .map(String::from)
                    .to_vec(),
                },
                group_by: vec![],
                pick: Some(QueryPick::Last),
                order_by: vec![],
            },
            page: Some(QueryPage {
                limit: NonZeroU64::MIN,
                after: None,
            }),
        }
    }
    pub(super) async fn parent_held(&self, id: &str) -> Result<bool> {
        let mut query = TimelineQuery {
            scope: TimelineQueryScope::Branch,
            from: None,
            through: Some(self.timeline.sequence()),
            include_publishing: true,
            query: QuerySpec {
                filter: Some(QueryFilter::And {
                    conditions: vec![
                        QueryFilter::In {
                            value: QueryOperand::Field { path: "id".into() },
                            values: vec![id.into()],
                        },
                        QueryFilter::In {
                            value: QueryOperand::Field {
                                path: "kind".into(),
                            },
                            values: vec!["input/message".into()],
                        },
                        QueryFilter::Not {
                            condition: Box::new(QueryFilter::Exists {
                                condition: Box::new(QueryFilter::And {
                                    conditions: vec![
                                        QueryFilter::In {
                                            value: QueryOperand::Field {
                                                path: "kind".into(),
                                            },
                                            values: vec![
                                                "input/consumed".into(),
                                                "input/deleted".into(),
                                            ],
                                        },
                                        QueryFilter::Compare {
                                            left: QueryOperand::Field {
                                                path: "data.input_id".into(),
                                            },
                                            comparison: QueryComparison::Eq,
                                            right: QueryOperand::Outer { path: "id".into() },
                                        },
                                    ],
                                }),
                            }),
                        },
                    ],
                }),
                select: QuerySelect::Exists,
                group_by: vec![],
                pick: None,
                order_by: vec![],
            },
            page: None,
        };
        let QueryOutput::Exists { exists } = self.timeline.query(query.clone()).await?.result
        else {
            unreachable!("parent input ownership")
        };
        if !exists {
            return Ok(false);
        }
        query.query.filter = Some(QueryFilter::And {
            conditions: vec![
                QueryFilter::In {
                    value: QueryOperand::Field {
                        path: "kind".into(),
                    },
                    values: vec!["input/applied".into()],
                },
                QueryFilter::In {
                    value: QueryOperand::Field {
                        path: "data.input_id".into(),
                    },
                    values: vec![id.into()],
                },
            ],
        });
        query.query.select = QuerySelect::Fields {
            fields: vec!["position.sequence".into()],
        };
        query.query.pick = Some(QueryPick::Last);
        query.page = Some(QueryPage {
            limit: NonZeroU64::MIN,
            after: None,
        });
        let QueryOutput::Rows { rows } = self.timeline.query(query.clone()).await?.result else {
            unreachable!("parent handover")
        };
        let Some(row) = rows.first() else {
            return Ok(true);
        };
        let [QueryValue::Value { value: applied }] = row.values.as_slice() else {
            unreachable!("handover position")
        };
        let applied = applied.as_u64().expect("handover sequence");
        query.from = Some(TimelinePosition {
            branch_id: self.own.clone(),
            sequence: applied,
        });
        query.query.filter = Some(QueryFilter::In {
            value: QueryOperand::Field {
                path: "kind".into(),
            },
            values: vec!["stop/interrupt".into()],
        });
        query.query.select = QuerySelect::Exists;
        query.query.pick = None;
        query.page = None;
        let QueryOutput::Exists { exists } = self.timeline.query(query).await?.result else {
            unreachable!("handover interruption")
        };
        Ok(!exists)
    }
    pub(super) async fn roster_state(&self) -> Result<()> {
        let children = self
            .tree()?
            .directory()
            .lines
            .into_iter()
            .filter(|entry| entry.state != BranchDirectoryState::Ended)
            .map(|entry| entry.info)
            .filter(|info| {
                info.parent.as_deref() == Some(self.own.as_str())
                    && matches!(info.source, Some(BranchSource::Tool { .. }))
            })
            .collect::<Vec<_>>();
        if children.is_empty() && self.view.lock().unwrap().children.is_empty() {
            let reply = self
                .timeline
                .query(TimelineQuery {
                    scope: TimelineQueryScope::Branch,
                    from: None,
                    through: Some(self.timeline.sequence()),
                    include_publishing: true,
                    query: QuerySpec {
                        filter: Some(QueryFilter::In {
                            value: QueryOperand::Field {
                                path: "kind".into(),
                            },
                            values: vec!["branch/create".into()],
                        }),
                        select: QuerySelect::Exists,
                        group_by: vec![],
                        pick: None,
                        order_by: vec![],
                    },
                    page: None,
                })
                .await?;
            if matches!(reply.result, QueryOutput::Exists { exists: false }) {
                return Ok(());
            }
        }
        for child in children {
            if self.view.lock().unwrap().children.contains_key(&child.id) {
                continue;
            }
            let at = child.create_anchor.expect("child creation position");
            let reply = self
                .timeline
                .query(TimelineQuery {
                    scope: TimelineQueryScope::Branch,
                    from: Some(TimelinePosition {
                        branch_id: self.own.clone(),
                        sequence: at,
                    }),
                    through: Some(at),
                    include_publishing: true,
                    query: QuerySpec {
                        filter: None,
                        select: QuerySelect::Fields {
                            fields: vec!["data.title".into(), "data.prompt".into()],
                        },
                        group_by: vec![],
                        pick: None,
                        order_by: vec![],
                    },
                    page: Some(QueryPage {
                        limit: NonZeroU64::MIN,
                        after: None,
                    }),
                })
                .await?;
            let QueryOutput::Rows { rows } = reply.result else {
                unreachable!("child purpose")
            };
            let [title, prompt] = rows[0].values.as_slice() else {
                unreachable!("creation title and prompt")
            };
            let QueryValue::Value {
                value: serde_json::Value::String(prompt),
            } = prompt
            else {
                unreachable!("creation prompt")
            };
            let title = match title {
                QueryValue::Missing => None,
                QueryValue::Value {
                    value: serde_json::Value::String(title),
                } => Some(title.clone()),
                QueryValue::Value {
                    value: serde_json::Value::Null,
                } => None,
                _ => unreachable!("creation title"),
            };
            self.view
                .lock()
                .unwrap()
                .children
                .entry(child.id)
                .or_insert(Child {
                    source: child.source.expect("tool child source"),
                    purpose: dim_agent_types::branch_title(title.as_deref(), prompt),
                    opened: at,
                    status: ChildStatus::Open,
                });
        }
        if self.view.lock().unwrap().roster.is_none() {
            let observed = self.block(&roster_key()).await?;
            let mut view = self.view.lock().unwrap();
            if view.roster.is_none() {
                view.roster = observed.map(|(_, text, retire)| (text, retire));
            }
        }
        if self
            .resolved()
            .is_some_and(|(role, _, _)| role == LineRole::Main)
            && self.view.lock().unwrap().legacy_roster == LegacyRoster::Unchecked
        {
            let found = self.block(&line_key()).await?;
            let mut view = self.view.lock().unwrap();
            view.legacy_roster = if found.is_some_and(|(_, _, retire)| !retire) {
                LegacyRoster::Owed
            } else {
                LegacyRoster::None
            };
        }
        Ok(())
    }
    pub(super) fn consume(&self, event: &AgentEvent) {
        let _ = self.resolved();
        let mut view = self.view.lock().unwrap();
        if let Some(decision) = Self::fold(&mut view, event) {
            drop(view);
            self.want(decision);
        }
    }
    pub(super) fn fold(view: &mut LineView, event: &AgentEvent) -> Option<Decision> {
        match &event.kind {
            EventKind::BranchCreate(data) => {
                view.children.insert(
                    data.branch.clone(),
                    Child {
                        source: data.source.clone(),
                        purpose: dim_agent_types::branch_title(data.title.as_deref(), &data.prompt),
                        opened: event.sequence,
                        status: ChildStatus::Open,
                    },
                );
                Some(Decision::Roster)
            }
            EventKind::BranchCreateFailed(data) => {
                let branch = match data {
                    BranchCreateFailedData::Failed { branch, .. }
                    | BranchCreateFailedData::Cancelled { branch, .. } => branch,
                };
                if let Some(child) = view.children.get_mut(branch) {
                    child.status = ChildStatus::Failed;
                }
                Some(Decision::Roster)
            }
            EventKind::BranchEnded(data) => {
                let child = view.children.get_mut(&data.branch)?;
                child.status = ChildStatus::Ended;
                let itself =
                    matches!(data.source, BranchSource::Tool { .. }) && data.ancestor.is_none();
                Some(
                    if !matches!(child.source, BranchSource::Tool { .. }) || itself {
                        Decision::Roster
                    } else {
                        Decision::Ended(data.branch.clone())
                    },
                )
            }
            EventKind::BranchEnd(_) => {
                view.ending = true;
                None
            }
            EventKind::InputMessage(data) => {
                view.held.insert(event.id.clone(), data.effective_mode());
                for block in &data.blocks {
                    if let InputBlock::Raw {
                        text,
                        key: Some(key),
                        retire,
                    } = block
                        && (event.sequence >= view.last_note_sequence || key != &line_key())
                    {
                        view.input_block(&event.id, text, key, *retire);
                    }
                }
                None
            }
            EventKind::InputApplied(data) => {
                view.applied.insert(data.input_id.clone(), event.sequence);
                None
            }
            EventKind::StopInterrupt(_) => view.interrupt(event.sequence),
            EventKind::InputConsumed(data) => view.release(&data.input_id),
            EventKind::InputDeleted(data) => view.release(&data.input_id),
            EventKind::ToolUse(data) => {
                if let Some(parent) = view.parent.clone()
                    && steered_parent(&data.call, &parent)
                {
                    view.steering = Some((data.turn_id.clone(), data.call.id.clone()));
                }
                if let Some(target) = read_target(&data.call) {
                    view.reads.insert(data.call.id.clone(), target);
                }
                None
            }
            EventKind::ToolResult(data) => {
                for result in &data.results {
                    let next = result
                        .result
                        .structured_content
                        .as_ref()
                        .and_then(|page| page.get("nextCursor"))
                        .and_then(serde_json::Value::as_u64);
                    view.tool_result(&result.call_id, result.result.is_error == Some(true), next);
                }
                None
            }
            EventKind::TurnStart(data) => {
                view.live_turn = Some(data.turn_id.clone());
                None
            }
            EventKind::TurnEnd(data) => {
                if view.live_turn.take().as_deref() != Some(data.turn_id.as_str()) {
                    return None;
                }
                if view.idle_notice == IdleNotice::None
                    || view.held.values().any(|mode| *mode != InputMode::Append)
                {
                    return None;
                }
                let status = match &data.outcome {
                    TurnOutcome::Completed { .. } => "completed",
                    TurnOutcome::Failed { .. } => "failed",
                    TurnOutcome::Cancelled { .. } => "cancelled",
                };
                Some(Decision::Idle {
                    turn: data.turn_id.clone(),
                    status,
                })
            }
            _ => None,
        }
    }
    pub(super) async fn cursor(&self, target: &str) -> Result<Option<u64>> {
        if let Some(cursor) = self.view.lock().unwrap().cursors.get(target).copied() {
            return Ok(Some(cursor));
        }
        let equal = |path: &str, value: serde_json::Value| QueryFilter::Compare {
            left: QueryOperand::Field { path: path.into() },
            comparison: QueryComparison::Eq,
            right: QueryOperand::Value { value },
        };
        let success = QueryFilter::Exists {
            condition: Box::new(QueryFilter::And {
                conditions: vec![
                    equal("kind", "step/tool-result".into()),
                    QueryFilter::Compare {
                        left: QueryOperand::Field {
                            path: "data.request_id".into(),
                        },
                        comparison: QueryComparison::Eq,
                        right: QueryOperand::Outer {
                            path: "data.request_id".into(),
                        },
                    },
                    QueryFilter::Any {
                        field: "data.results".into(),
                        condition: Box::new(QueryFilter::And {
                            conditions: vec![
                                QueryFilter::Compare {
                                    left: QueryOperand::Element {
                                        path: "call_id".into(),
                                    },
                                    comparison: QueryComparison::Eq,
                                    right: QueryOperand::Outer {
                                        path: "data.call.id".into(),
                                    },
                                },
                                QueryFilter::Not {
                                    condition: Box::new(QueryFilter::Compare {
                                        left: QueryOperand::Element {
                                            path: "result.isError".into(),
                                        },
                                        comparison: QueryComparison::Eq,
                                        right: QueryOperand::Value { value: true.into() },
                                    }),
                                },
                                QueryFilter::Present {
                                    value: QueryOperand::Element {
                                        path: "result.structuredContent.nextCursor".into(),
                                    },
                                },
                            ],
                        }),
                    },
                ],
            }),
        };
        let mut query = TimelineQuery {
            scope: TimelineQueryScope::Branch,
            from: None,
            through: Some(self.timeline.sequence()),
            include_publishing: true,
            query: QuerySpec {
                filter: Some(QueryFilter::And {
                    conditions: vec![
                        equal("kind", "step/tool-use".into()),
                        QueryFilter::TextCandidate {
                            field: "data".into(),
                            partition_by: vec![],
                            terms: vec!["branch".into(), target.into()],
                        },
                        equal("data.call.name", "branch".into()),
                        equal("data.call.input.action", "read".into()),
                        equal("data.call.input.branch", target.into()),
                        success,
                    ],
                }),
                select: QuerySelect::Fields {
                    fields: vec!["data.request_id".into(), "data.call.id".into()],
                },
                group_by: vec![],
                pick: Some(QueryPick::Last),
                order_by: vec![],
            },
            page: Some(QueryPage {
                limit: NonZeroU64::MIN,
                after: None,
            }),
        };
        let reply = self.timeline.query(query.clone()).await?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("read call identity")
        };
        let Some(row) = rows.into_iter().next() else {
            return Ok(None);
        };
        let [
            QueryValue::Value { value: request },
            QueryValue::Value { value: call },
        ] = <[_; 2]>::try_from(row.values).unwrap()
        else {
            unreachable!("request and call identity")
        };
        query.query.filter = Some(QueryFilter::And {
            conditions: vec![
                equal("kind", "step/tool-result".into()),
                equal("data.request_id", request),
                QueryFilter::Any {
                    field: "data.results".into(),
                    condition: Box::new(QueryFilter::Compare {
                        left: QueryOperand::Element {
                            path: "call_id".into(),
                        },
                        comparison: QueryComparison::Eq,
                        right: QueryOperand::Value {
                            value: call.clone(),
                        },
                    }),
                },
            ],
        });
        query.query.select = QuerySelect::Fields {
            fields: vec![
                "data.results[].call_id".into(),
                "data.results[].result.structuredContent.nextCursor".into(),
            ],
        };
        let reply = self.timeline.query(query).await?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("read cursor")
        };
        let row = rows.first().expect("successful read has a result");
        let [
            QueryValue::Elements { values: ids },
            QueryValue::Elements { values: cursors },
        ] = row.values.as_slice()
        else {
            unreachable!("result projections")
        };
        let cursor = ids.iter().zip(cursors).find_map(|(id, cursor)| {
            if matches!(id, QueryValue::Value { value } if value == &call) {
                let QueryValue::Value { value } = cursor else {
                    return None;
                };
                value.as_u64()
            } else {
                None
            }
        });
        if let Some(cursor) = cursor {
            self.view
                .lock()
                .unwrap()
                .cursors
                .insert(target.into(), cursor);
        }
        Ok(cursor)
    }
    pub(super) fn tree(&self) -> Result<Arc<TimelineTree>> {
        self.tree
            .upgrade()
            .ok_or_else(|| AgentError::Closed("TimelineTree".into()))
    }
    pub(super) fn line(&self) -> Option<BranchDirectoryEntry> {
        self.tree().ok()?.own_record(&self.own)
    }
    pub(super) async fn rebuild_cursors(&self) -> Result<()> {
        if self.cursors_rebuilt.load(Ordering::Acquire) {
            return Ok(());
        }
        let through = self.timeline.sequence();
        let mut targets = Vec::new();
        if through > 0 {
            let equal = |path: &str, value: serde_json::Value| QueryFilter::Compare {
                left: QueryOperand::Field { path: path.into() },
                comparison: QueryComparison::Eq,
                right: QueryOperand::Value { value },
            };
            let reply = self
                .timeline
                .query(TimelineQuery {
                    scope: TimelineQueryScope::Branch,
                    from: None,
                    through: Some(through),
                    include_publishing: true,
                    query: QuerySpec {
                        filter: Some(QueryFilter::And {
                            conditions: vec![
                                equal("kind", "step/tool-use".into()),
                                equal("data.call.name", "branch".into()),
                                equal("data.call.input.action", "read".into()),
                            ],
                        }),
                        select: QuerySelect::Fields {
                            fields: vec!["data.call.input.branch".into()],
                        },
                        group_by: vec![],
                        pick: None,
                        order_by: vec![],
                    },
                    page: Some(QueryPage {
                        limit: NonZeroU64::new(through).expect("a read page keeps one fact"),
                        after: None,
                    }),
                })
                .await?;
            let QueryOutput::Rows { rows } = reply.result else {
                unreachable!("read targets select rows")
            };
            for row in rows {
                if let Some(QueryValue::Value {
                    value: serde_json::Value::String(target),
                }) = row.values.first()
                {
                    targets.push(target.clone());
                }
            }
        }
        targets.sort();
        targets.dedup();
        for target in targets {
            self.cursor(&target).await?;
        }
        self.cursors_rebuilt.store(true, Ordering::Release);
        Ok(())
    }
    pub(super) fn branch_point(&self) -> u64 {
        self.line()
            .and_then(|entry| entry.info.branch_point)
            .unwrap_or(0)
    }
    pub(super) fn opened(&self) -> u64 {
        self.line()
            .and_then(|entry| entry.info.create_anchor)
            .unwrap_or(0)
    }
    pub(super) fn resolved(&self) -> Option<(LineRole, Option<String>, bool)> {
        {
            let view = self.view.lock().unwrap();
            if let Some(role) = view.role {
                return Some((role, view.parent.clone(), view.replace));
            }
        }
        let info = self.line()?.info;
        let role = match info.source {
            None => LineRole::Main,
            Some(BranchSource::Tool { .. }) => LineRole::Tool,
            Some(BranchSource::Host { .. }) => LineRole::Host,
            Some(BranchSource::User { .. }) => LineRole::User,
        };
        let mut view = self.view.lock().unwrap();
        view.role = Some(role);
        view.parent = info.parent.clone();
        view.replace = info.replace;
        Some((role, info.parent, info.replace))
    }
    pub(super) fn want(&self, decision: Decision) {
        self.wanted.lock().unwrap().push_back(decision);
        self.changed.notify_one();
    }
    pub(super) async fn run(self: Arc<Self>) {
        enum Wake {
            Queued,
            Parents(bool),
            Defaults(bool),
        }
        let mut parent = self
            .resolved()
            .filter(|(_, _, replace)| !replace)
            .and_then(|(_, parent, _)| parent)
            .and_then(|parent| self.tree().ok()?.turn_ends(&parent));
        let mut defaults = self.tree().ok().map(|tree| tree.default_moved.subscribe());
        loop {
            let next = self.wanted.lock().unwrap().pop_front();
            if let Some(decision) = next {
                if self.stop.is_cancelled() {
                    return;
                }
                let _ = self.write(decision).await;
                continue;
            }
            if let Some(owed) = self.tree().ok().and_then(|tree| tree.next_move(&self.own)) {
                let _ = self.write(Decision::Moved(owed)).await;
                continue;
            }
            let parent_change = async {
                match parent.as_mut() {
                    Some(signal) => signal.changed().await.is_ok(),
                    None => std::future::pending().await,
                }
            };
            let default_change = async {
                match defaults.as_mut() {
                    Some(signal) => signal.changed().await.is_ok(),
                    None => std::future::pending().await,
                }
            };
            let wake = tokio::select! {
                _ = self.stop.cancelled() => return,
                _ = self.changed.notified() => Wake::Queued,
                changed = default_change => Wake::Defaults(changed),
                changed = parent_change => Wake::Parents(changed),
            };
            match wake {
                Wake::Queued => {}
                Wake::Parents(true) => self.want(Decision::Parent),
                Wake::Parents(false) => parent = None,
                Wake::Defaults(true) => {}
                Wake::Defaults(false) => defaults = None,
            }
        }
    }
    pub(super) async fn write(&self, decision: Decision) -> Result<()> {
        let Some((role, parent, replace)) = self.resolved() else {
            return Ok(());
        };
        match decision {
            Decision::Roster => {
                self.roster_state().await?;
                let (text, retired) = self.roster();
                let (observed, legacy) = {
                    let view = self.view.lock().unwrap();
                    (
                        view.roster.clone(),
                        view.legacy_roster == LegacyRoster::Owed,
                    )
                };
                let settled = observed.as_ref() == Some(&(text.clone(), retired))
                    || (retired && observed.as_ref().is_none_or(|(_, retired)| *retired));
                if settled && !legacy {
                    return Ok(());
                }
                let roster = (!settled).then_some((text, retired));
                self.write_roster(roster, None, legacy).await
            }
            Decision::Ended(branch) => {
                self.roster_state().await?;
                let (text, retired) = self.roster();
                self.write_roster(Some((text, retired)), Some(branch), false)
                    .await
            }
            Decision::Idle { turn, status } => {
                let Some(parent) = parent.filter(|_| role == LineRole::Tool) else {
                    return Ok(());
                };
                if self.tree()?.directory().default == self.own {
                    return Ok(());
                }
                let needs_identity = self.view.lock().unwrap().identity.is_none();
                if needs_identity && let Some((id, text, retire)) = self.block(&line_key()).await? {
                    self.view
                        .lock()
                        .unwrap()
                        .input_block(&id, &text, &line_key(), retire);
                }
                let query = TimelineQuery {
                    scope: TimelineQueryScope::Branch,
                    from: None,
                    through: Some(self.timeline.sequence()),
                    include_publishing: true,
                    query: QuerySpec {
                        filter: Some(QueryFilter::And {
                            conditions: vec![
                                QueryFilter::In {
                                    value: QueryOperand::Field {
                                        path: "kind".into(),
                                    },
                                    values: vec!["input/message".into()],
                                },
                                QueryFilter::Not {
                                    condition: Box::new(QueryFilter::Present {
                                        value: QueryOperand::Field {
                                            path: "data.handover".into(),
                                        },
                                    }),
                                },
                                QueryFilter::Not {
                                    condition: Box::new(QueryFilter::Exists {
                                        condition: Box::new(QueryFilter::And {
                                            conditions: vec![
                                                QueryFilter::In {
                                                    value: QueryOperand::Field {
                                                        path: "kind".into(),
                                                    },
                                                    values: vec![
                                                        "input/consumed".into(),
                                                        "input/deleted".into(),
                                                    ],
                                                },
                                                QueryFilter::Compare {
                                                    left: QueryOperand::Field {
                                                        path: "data.input_id".into(),
                                                    },
                                                    comparison: QueryComparison::Eq,
                                                    right: QueryOperand::Outer {
                                                        path: "id".into(),
                                                    },
                                                },
                                            ],
                                        }),
                                    }),
                                },
                                QueryFilter::Or {
                                    conditions: vec![
                                        QueryFilter::In {
                                            value: QueryOperand::Field {
                                                path: "data.mode".into(),
                                            },
                                            values: vec!["queue".into(), "steer".into()],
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
                                                        path: "data.user".into(),
                                                    },
                                                },
                                            ],
                                        },
                                    ],
                                },
                            ],
                        }),
                        select: QuerySelect::Fields {
                            fields: vec!["id".into()],
                        },
                        group_by: vec![],
                        pick: Some(QueryPick::First),
                        order_by: vec![],
                    },
                    page: Some(QueryPage {
                        limit: NonZeroU64::MIN,
                        after: None,
                    }),
                };
                let QueryOutput::Rows { rows } = self.timeline.query(query).await?.result else {
                    unreachable!("current driving input")
                };
                if !rows.is_empty() && status == "completed" {
                    return Ok(());
                }

                {
                    let view = self.view.lock().unwrap();
                    if view.idle_notice == IdleNotice::None
                        || view.ending
                        || view.steered.as_deref() == Some(turn.as_str())
                    {
                        return Ok(());
                    }
                }
                let block = crate::context::block::raw(
                    crate::context::block::element(
                        "dim-branch-idle",
                        &[("branch", &self.own), ("status", status)],
                        &format!(
                            "Line {}'s turn ended ({status}) without a message to you, and {} is waiting. Read it if you need its state; message it with mode \"steer\" to give it more work, or leave it.",
                            self.own, self.own
                        ),
                    ),
                    None,
                );
                let data = InputMessageData {
                    blocks: vec![block],
                    mode: Some(InputMode::Steer),
                    ..InputMessageData::default()
                };
                self.write_line(&parent, data).await.map(|_| ())
            }
            Decision::Moved(owed) => {
                self.write_move_note(role, replace, parent.as_deref(), owed)
                    .await
            }
            Decision::Parent => {
                let Some(parent) = parent.filter(|_| role != LineRole::Main && !replace) else {
                    return Ok(());
                };
                let Some(head) = self.tree().ok().and_then(|tree| tree.head(&parent)) else {
                    return Ok(());
                };
                let cut = self.branch_point();
                let opened = self.opened();
                let needs_parent = self.view.lock().unwrap().parent_input.is_none();
                if needs_parent && let Some((id, text, retire)) = self.block(&parent_key()).await? {
                    self.view
                        .lock()
                        .unwrap()
                        .input_block(&id, &text, &parent_key(), retire);
                }
                let parent_input = self.view.lock().unwrap().parent_input.clone();
                if let Some(id) = parent_input {
                    if self.parent_held(&id).await? {
                        return Ok(());
                    }
                    self.view.lock().unwrap().release(&id);
                }
                let cursor = self.cursor(&parent).await?;
                let (after, from) = {
                    let view = self.view.lock().unwrap();
                    if !parent_due(&view) || head <= view.parent_told {
                        return Ok(());
                    }
                    (cursor.unwrap_or(cut), parent_from(&view, &parent, opened))
                };
                if !self.tree()?.activity_after(&parent, from, head).await? {
                    return Ok(());
                }
                let body = format!(
                    "Line {parent} has new activity: it was at {head} when this was written, and you have read it to {after}. Read what is new with the branch tool (action read, branch \"{parent}\"); with no after, the read continues from {after}. Read it when what {parent} did changes what you do, and before your final message; do not page through all of {parent}'s work."
                );
                let block = crate::context::block::raw(
                    crate::context::block::element(
                        "dim-branch-parent",
                        &[
                            ("branch", &parent),
                            ("head", &head.to_string()),
                            ("after", &after.to_string()),
                        ],
                        &body,
                    ),
                    Some(parent_key()),
                );
                let data = InputMessageData {
                    blocks: vec![block],
                    mode: Some(InputMode::Append),
                    ..InputMessageData::default()
                };
                let written = self.write_own(data).await?;
                let mut view = self.view.lock().unwrap();
                if view.parent_input.as_deref() != Some(written.id.as_str()) {
                    view.held.insert(written.id.clone(), InputMode::Append);
                }
                view.parent_told = head;
                view.parent_input = Some(written.id.clone());
                Ok(())
            }
        }
    }
    pub(super) fn roster(&self) -> (String, bool) {
        let view = self.view.lock().unwrap();
        let mut open: Vec<(&String, &Child)> = view
            .children
            .iter()
            .filter(|(_, child)| {
                child.status == ChildStatus::Open
                    && matches!(child.source, BranchSource::Tool { .. })
            })
            .collect();
        open.sort_by_key(|(_, child)| child.opened);
        if open.is_empty() {
            return (
                crate::context::block::element(
                    "dim-branch-lines",
                    &[("branch", &self.own)],
                    "All lines you opened have ended.",
                ),
                true,
            );
        }
        let listed = open
            .iter()
            .map(|(id, child)| format!("- {id}: {}", crate::context::block::text(&child.purpose)))
            .collect::<Vec<_>>()
            .join("\n");
        (
            crate::context::block::element(
                "dim-branch-lines",
                &[("branch", &self.own)],
                &format!(
                    "Lines you opened that are still open. Each is you, working in parallel from the point you opened it; it can read your work after that point, and you can read its.\n{listed}\n{}",
                    self.config
                        .roster_closing
                        .as_deref()
                        .unwrap_or(ROSTER_CLOSING)
                ),
            ),
            false,
        )
    }
    pub(super) async fn write_roster(
        &self,
        roster: Option<(String, bool)>,
        notice: Option<String>,
        legacy: bool,
    ) -> Result<()> {
        let key = roster_key();
        let mut blocks = Vec::new();
        if legacy {
            blocks.push(legacy_roster_retirement(&self.own));
        }
        if let Some((text, retired)) = &roster {
            blocks.push(if *retired {
                crate::context::block::retire(text.clone(), key)
            } else {
                crate::context::block::raw(text.clone(), Some(key))
            });
        }
        if let Some(branch) = &notice {
            blocks.push(crate::context::block::raw(
                crate::context::block::element(
                    "dim-branch-ended",
                    &[("branch", branch)],
                    &format!("Line {branch} was ended from outside its own line, by the user or a host operation. It no longer receives messages; read it if you need what it did."),
                ),
                None,
            ));
        }
        let data = InputMessageData {
            blocks,
            mode: Some(if notice.is_some() {
                InputMode::Steer
            } else {
                InputMode::Append
            }),
            ..InputMessageData::default()
        };
        self.write_own(data).await?;
        let mut view = self.view.lock().unwrap();
        if let Some((text, retired)) = roster {
            view.roster = Some((text, retired));
        }
        if view.legacy_roster == LegacyRoster::Owed {
            view.legacy_roster = LegacyRoster::None;
        }
        Ok(())
    }
    pub(super) async fn write_own(&self, data: InputMessageData) -> Result<Arc<AgentEvent>> {
        // The line's own input operation orders the note against the line's
        // end: it is written before the end or refused with `BranchEnded`.
        let line = self
            .tree()?
            .owned_context(&self.own)
            .ok_or_else(|| AgentError::BranchEnded(self.own.clone()))?;
        Ok(line.face().input(data).await?.event)
    }
    pub(super) async fn write_line(
        &self,
        line: &str,
        data: InputMessageData,
    ) -> Result<Arc<AgentEvent>> {
        let arg = serde_json::to_value(&data)
            .map_err(|error| AgentError::fault("BranchLine", error.to_string()))?;
        let reply = self
            .scope
            .line_call(LineCall::new(line, "timelineContext", "input", vec![arg]))
            .await
            .map_err(|error| input_refusal(line, error))?;
        let write: InputWrite = serde_json::from_value(reply.unwrap_or_default())
            .map_err(|error| AgentError::fault("BranchLine", error.to_string()))?;
        Ok(write.event)
    }
}
impl BranchLine {
    pub(super) async fn recorded_purpose(&self, parent: &str, at: u64) -> Result<String> {
        let reply = self
            .tree()?
            .read(
                parent.to_owned(),
                TimelineQuery {
                    scope: TimelineQueryScope::Branch,
                    from: Some(TimelinePosition {
                        branch_id: parent.to_owned(),
                        sequence: at,
                    }),
                    through: Some(at),
                    include_publishing: false,
                    query: QuerySpec {
                        filter: None,
                        select: QuerySelect::Fields {
                            fields: vec!["data.prompt".into()],
                        },
                        group_by: vec![],
                        pick: None,
                        order_by: vec![],
                    },
                    page: Some(QueryPage {
                        limit: NonZeroU64::MIN,
                        after: None,
                    }),
                },
            )
            .await?;
        let QueryOutput::Rows { rows } = reply.result else {
            unreachable!("creation prompt")
        };
        let Some(row) = rows.into_iter().next() else {
            return Err(AgentError::Storage(format!(
                "line {} has no branch/create at {at}",
                self.own
            )));
        };
        let [
            QueryValue::Value {
                value: serde_json::Value::String(prompt),
            },
        ] = row.values.as_slice()
        else {
            return Err(AgentError::Storage(format!(
                "the branch/create of line {} at {at} carries no prompt",
                self.own
            )));
        };
        Ok(prompt.clone())
    }
    pub(super) async fn write_load_note(
        &self,
        role: LineRole,
        replace: bool,
        parent: Option<&str>,
    ) -> Result<()> {
        if !receives_note(role, replace) {
            return Ok(());
        }
        let default = self.tree()?.directory().default;
        let (is_default, other) = match default == self.own {
            true => (
                true,
                self.tree()?
                    .default_from()
                    .unwrap_or_else(|| ROOT_BRANCH_ID.into()),
            ),
            false => (false, default),
        };
        let block = if self.view.lock().unwrap().identity.is_none() {
            self.load_block(&line_key()).await?
        } else {
            None
        };
        let agrees = self.record_status(block).unwrap_or(false) == is_default;
        if agrees && !is_default {
            return Ok(());
        }
        let Some(text) = self.note_text(parent, is_default, &other).await? else {
            return Ok(());
        };
        let in_force = agrees
            && self
                .view
                .lock()
                .unwrap()
                .identity
                .as_ref()
                .is_some_and(|(latest, retired)| !retired && latest == &text);
        if in_force {
            return Ok(());
        }
        let data = InputMessageData {
            blocks: vec![crate::context::block::raw(text.clone(), Some(line_key()))],
            mode: Some(InputMode::Append),
            ..InputMessageData::default()
        };
        let note = crate::agent_loop::branch_input::append_own(&self.timeline, data, Vec::new())?;
        self.record_note(note.sequence, text);
        Ok(())
    }
    pub(super) async fn write_move_note(
        &self,
        role: LineRole,
        replace: bool,
        parent: Option<&str>,
        (change, done): OwedMove,
    ) -> Result<()> {
        if !receives_note(role, replace) {
            return Ok(());
        }
        let became_default = change.to == self.own;
        let other = if became_default {
            change.from.unwrap_or_else(|| ROOT_BRANCH_ID.into())
        } else {
            change.to
        };
        let block = if self.view.lock().unwrap().identity.is_none() {
            self.block(&line_key()).await?
        } else {
            None
        };
        let stated = self.record_status(block);
        let Some(text) = self.note_text(parent, became_default, &other).await? else {
            return Ok(());
        };
        let latest = self.view.lock().unwrap().identity.clone();
        if stated == Some(became_default) && latest.is_some_and(|(latest, _)| latest == text) {
            return Ok(());
        }
        let data = InputMessageData {
            blocks: vec![crate::context::block::raw(text.clone(), Some(line_key()))],
            mode: Some(InputMode::Append),
            ..InputMessageData::default()
        };
        let note = self.write_own(data).await?;
        self.record_note(note.sequence, text);
        if let Some(done) = done {
            let _ = done.send(note.sequence);
            #[cfg(feature = "testing")]
            testing::writers(&self.scope.session_id(), &self.own).await;
        }
        Ok(())
    }
    fn record_note(&self, sequence: u64, text: String) {
        let mut view = self.view.lock().unwrap();
        view.last_note_sequence = sequence;
        view.identity = Some((text, false));
    }
    pub(super) async fn note_text(
        &self,
        parent: Option<&str>,
        is_default: bool,
        other: &str,
    ) -> Result<Option<String>> {
        let Some(parent) = parent else {
            return Ok(None);
        };
        let Some(info) = self.line().map(|entry| entry.info) else {
            return Ok(None);
        };
        let Some(source) = info.source else {
            return Ok(None);
        };
        let purpose = match source {
            BranchSource::Tool { .. } => {
                let at = info.create_anchor.ok_or_else(|| {
                    AgentError::Storage(format!("line {} has no creation position", self.own))
                })?;
                self.recorded_purpose(parent, at).await?
            }
            _ => String::new(),
        };
        let idle_notice = self.view.lock().unwrap().idle_notice;
        Ok(Some(self.status_note(
            parent,
            &source,
            &purpose,
            idle_notice,
            is_default,
            other,
        )))
    }
    pub(super) fn status_note(
        &self,
        parent: &str,
        source: &BranchSource,
        purpose: &str,
        idle_notice: IdleNotice,
        default: bool,
        other: &str,
    ) -> String {
        let line = self.own.as_str();
        let (kind, birth) = match source {
            BranchSource::Tool { .. } => ("tool", tool_line_body(line, parent, purpose)),
            _ => ("user", user_line_body(line, parent)),
        };
        let (change, block) = if default {
            match kind {
                "tool" => (
                    format!(
                        "This line is now the session's default branch, switched from line {other}. While this block is your latest one: answer the user here; you can open lines with create; you send no automatic idle notice to {parent}; you cannot call end on yourself. Line {other} stays open and keeps the lines it opened."
                    ),
                    self.config.default_note.as_deref().unwrap_or(""),
                ),
                _ => (
                    format!(
                        "The user has now made this line the session's default branch, switched from line {other}. While this block is your latest one: answer the user here; you can open lines with create. Line {other} stays open and keeps the lines it opened."
                    ),
                    self.config.user_default_note.as_deref().unwrap_or(""),
                ),
            }
        } else if kind == "tool" {
            (
                format!(
                    "The session's default branch moved from this line to line {other}. This line stays open, reports to {parent} as before and keeps coordinating the lines it opened; it can no longer open lines with create, and the rest of the rules above hold again. {CANNOT_END_TEXT}"
                ),
                self.config.former_default_note.as_deref().unwrap_or(""),
            )
        } else {
            (
                format!(
                    "The session's default branch moved from this line to line {other}. This line stays open and keeps coordinating the lines it opened; it can no longer open lines with create, and the rest of the rules above hold again. {CANNOT_END_TEXT}"
                ),
                self.config.former_default_note.as_deref().unwrap_or(""),
            )
        };
        let guidance = block.replace("{parent}", parent).replace("{other}", other);
        let body = if guidance.is_empty() {
            format!("{birth}\n\n{change}")
        } else {
            format!("{birth}\n\n{change}\n\nHow you work here:\n{guidance}")
        };
        let mut attrs = vec![
            ("branch", line),
            ("parent", parent),
            ("source", kind),
            ("default", if default { "true" } else { "false" }),
        ];
        if idle_notice == IdleNotice::None {
            attrs.push((QUIET_IDLE_ATTRIBUTE, "none"));
        }
        crate::context::block::element("dim-branch-line", &attrs, &body)
    }
    pub(super) fn record_status(&self, block: Option<(String, String, bool)>) -> Option<bool> {
        let mut view = self.view.lock().unwrap();
        if let Some((id, text, retire)) = block {
            view.input_block(&id, &text, &line_key(), retire);
        }
        view.identity
            .as_ref()
            .and_then(|(text, _)| default_attribute(text))
    }
    pub(super) async fn reconcile(&self) -> Result<()> {
        let Some((role, parent, replace)) = self.resolved() else {
            return Ok(());
        };
        self.write_load_note(role, replace, parent.as_deref()).await
    }
}
