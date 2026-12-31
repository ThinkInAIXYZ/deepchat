use super::*;

pub struct TreeTimelinePlugin {
    timeline: Key<Timeline>,
    dispatcher: Key<Dispatcher>,
    tree: Key<TimelineTree>,
    lifecycle: Key<dim_agent_runtime::BranchLifecycle>,
}
impl TreeTimelinePlugin {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            timeline: names.key()?,
            dispatcher: names.key()?,
            tree: names.key()?,
            lifecycle: names.key()?,
        })
    }
}
impl DynPlugin for TreeTimelinePlugin {
    fn name(&self) -> &str {
        "TreeTimeline"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.timeline.erase(),
            self.dispatcher.erase(),
            self.tree.erase(),
            self.lifecycle.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let timeline = ctx.require_at(&self.timeline)?;
            let dispatcher = ctx.require_at(&self.dispatcher)?;
            let tree = Arc::downgrade(&ctx.require_at(&self.tree)?);
            let lifecycle = ctx.require_at(&self.lifecycle)?;
            let cleanup = tree.clone();
            let parent = lifecycle.identity().branch_id;
            ctx.effect(move || async move {
                if let Some(tree) = cleanup.upgrade() {
                    let cancelled = TimelineTree::cancel_pending(
                        &mut tree.state.lock().unwrap(),
                        Some(&parent),
                    );
                    tree.settle_cancelled(cancelled, CreationPhase::Running);
                }
                Ok(())
            })?;
            dispatcher.listen(
                ctx,
                "TreeTimeline".to_owned(),
                vec![
                    "branch/create".to_owned(),
                    "branch/end".to_owned(),
                    "turn/end".to_owned(),
                ],
                Arc::new(move |event| {
                    let branch = &lifecycle.identity().branch_id;
                    let closed = || AgentError::Closed("TimelineTree".into());
                    let result = match &event.kind {
                        EventKind::BranchCreate(_) => tree
                            .upgrade()
                            .ok_or_else(closed)
                            .and_then(|tree| tree.on_create(branch, &timeline, &event)),
                        EventKind::BranchEnd(data) => tree
                            .upgrade()
                            .ok_or_else(closed)
                            .map(|tree| tree.on_end(branch, event.sequence, data.clone())),
                        EventKind::TurnEnd(_) => tree
                            .upgrade()
                            .ok_or_else(closed)
                            .map(|tree| tree.on_turn_end(branch, event.sequence)),
                        _ => Ok(()),
                    };
                    Box::pin(async move { result.map_err(Into::into) })
                }),
            )?;
            Ok(Effect::Done)
        })
    }
}
pub struct TimelineTreePlugin {
    tree: Key<TimelineTree>,
    lifecycle_key: Key<dyn TimelineLifecycle>,
    factory: Key<TimelineFactory>,
    store: Key<dyn TimelineStore>,
    lifecycle: Key<SessionScope>,
    guide: Key<GuideEntries>,
}
impl TimelineTreePlugin {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            tree: names.key()?,
            lifecycle_key: Key::of().instance(names.instance(dim_agent_runtime::SESSION_GROUP)?),
            factory: names.key()?,
            store: names.key()?,
            lifecycle: names.key()?,
            guide: names.key()?,
        })
    }
}
impl DynPlugin for TimelineTreePlugin {
    fn name(&self) -> &str {
        "TimelineTree"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.factory.erase(),
            self.store.erase(),
            self.lifecycle.erase(),
            self.guide.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let factory = ctx.require_at(&self.factory)?;
            let store = ctx.require_at(&self.store)?;
            let lifecycle = ctx.require_at(&self.lifecycle)?;
            let guide = ctx.require_at(&self.guide)?;
            guide.register(
                ctx,
                GuideScope::Session,
                GuideEntry {
                    markers: vec!["dim-branch-line".into()],
                    order: 40,
                    text: IDENTITY_ENTRY.into(),
                },
            )?;
            guide.register(
                ctx,
                GuideScope::Session,
                GuideEntry {
                    markers: vec!["dim-branch-parent".into()],
                    order: 45,
                    text: PARENT_ENTRY.into(),
                },
            )?;
            let tree = TimelineTree::new(factory, store, lifecycle.session_id(), ctx.clone());
            let owner = tree.clone();
            ctx.effect(move || async move { owner.close().await.map_err(Into::into) })?;
            ctx.provide_at(self.tree.clone(), tree.clone())?;
            let lifecycle: Arc<dyn TimelineLifecycle> = tree;
            ctx.provide_at(self.lifecycle_key.clone(), lifecycle)?;
            Ok(Effect::Done)
        })
    }
}
pub struct BranchToolPlugin {
    tree: Key<TimelineTree>,
    scope: Key<SessionScope>,
    tools: Key<ToolRegistry>,
    config: BranchToolConfig,
}
impl BranchToolPlugin {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Self::with_config(names, BranchToolConfig::default())
    }
    pub fn with_config(names: &Names<'_>, config: BranchToolConfig) -> rutis::Result<Self> {
        Ok(Self {
            tree: names.key()?,
            scope: names.key()?,
            tools: names.key()?,
            config,
        })
    }
}
impl DynPlugin for BranchToolPlugin {
    fn name(&self) -> &str {
        "BranchTool"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.tree.erase(), self.scope.erase(), self.tools.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let tree = ctx.require_at(&self.tree)?;
            let scope = ctx.require_at(&self.scope)?;
            let tools = ctx.require_at(&self.tools)?;
            ToolRegistry::register_contribution(
                &tools,
                ctx,
                ToolContribution {
                    definition: branch_definition(
                        self.config
                            .description
                            .as_deref()
                            .unwrap_or(BRANCH_TOOL_DESCRIPTION),
                    ),
                    handler: Arc::new(BranchTool {
                        tree,
                        scope,
                        max_open_lines: self
                            .config
                            .max_open_lines
                            .unwrap_or(DEFAULT_MAX_OPEN_LINES),
                    }),
                },
            )?;
            Ok(Effect::Done)
        })
    }
}
