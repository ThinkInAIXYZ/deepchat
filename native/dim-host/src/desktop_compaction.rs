//! Native manual compaction admission and read-only durable result projection.
use crate::inputs::{DeepChatInputMetadata, ensure_active, has_busy_timeline_activity};
use dim_agent_capabilities::{
    agent_loop::AgentLoop,
    methods::{Interruption, MethodDecl, RpcError, SessionMethods, params, reply},
    timeline_tree::TreeCommands,
};
use dim_agent_runtime::{
    AgentBuilder, Branch, Feature, LoopPhase, LoopState, Names, QueryFilter, QueryOperand,
    QueryOutput, QueryPage, QuerySelect, QuerySpec, QueryValue, SessionLifecycle, TimelineQuery,
    TimelineQueryScope,
};
use dim_agent_types::TimelinePosition;
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    num::NonZeroU64,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

pub(crate) const METHOD: &str = "session.deepchat_native_compaction.begin";
pub(crate) const IN_PROGRESS: &str = "Wait for context compaction to finish, or stop it first.";

// The desktop mutation lane reserves a slot before it contacts the runtime. It
// may time out while a cold Session loads. Expiry removes only an unclaimed
// reservation; a command already appended remains gated until its result.
#[derive(Default)]
pub(crate) struct Compactions(Mutex<HashMap<String, Entry>>);
struct Entry {
    ticket: Uuid,
    sequence: Option<u64>,
}

pub(crate) struct Reservation {
    slots: Arc<Compactions>,
    session: String,
    ticket: Uuid,
    started: bool,
}

impl Reservation {
    pub(crate) fn ticket(&self) -> Uuid {
        self.ticket
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut slots = self.slots.0.lock().unwrap();
        if slots.get(&self.session).is_some_and(|entry| {
            entry.ticket == self.ticket && entry.sequence.is_some() == self.started
        }) {
            slots.remove(&self.session);
        }
    }
}

impl Compactions {
    pub(crate) fn reserve(self: &Arc<Self>, session: &str) -> Result<Reservation, &'static str> {
        let mut slots = self.0.lock().unwrap();
        if slots.contains_key(session) {
            return Err(IN_PROGRESS);
        }
        let ticket = Uuid::new_v4();
        slots.insert(
            session.to_owned(),
            Entry {
                ticket,
                sequence: None,
            },
        );
        Ok(Reservation {
            slots: self.clone(),
            session: session.to_owned(),
            ticket,
            started: false,
        })
    }

    pub(crate) fn check_idle(&self, session: &str) -> Result<(), &'static str> {
        if self.0.lock().unwrap().contains_key(session) {
            Err(IN_PROGRESS)
        } else {
            Ok(())
        }
    }

    /// For activity display only, not evidence of any particular request's ACK.
    pub(crate) fn sequence(&self, session: &str, through: u64) -> Option<u64> {
        self.0
            .lock()
            .unwrap()
            .get(session)?
            .sequence
            .filter(|seq| *seq <= through)
    }
}

pub(crate) fn install(builder: &mut AgentBuilder, slots: Arc<Compactions>) {
    builder.require_feature(
        Feature::new("DeepChatNativeCompaction")
            .session("DeepChatNativeCompaction", move |names| {
                Ok(Box::new(Methods::new(names, slots.clone())?))
            }),
    );
}

struct Methods {
    tree: Key<TreeCommands>,
    methods: Key<SessionMethods>,
    lifecycle: Key<SessionLifecycle>,
    slots: Arc<Compactions>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Begin {
    session_id: String,
    branch_id: String,
    ticket: Uuid,
}

impl Methods {
    fn new(names: &Names<'_>, slots: Arc<Compactions>) -> rutis::Result<Self> {
        Ok(Self {
            tree: names.key()?,
            methods: names.key()?,
            lifecycle: names.key()?,
            slots,
        })
    }
}

impl DynPlugin for Methods {
    fn name(&self) -> &str {
        "DeepChatNativeCompaction"
    }

    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.tree.erase(),
            self.methods.erase(),
            self.lifecycle.erase(),
        ]
    }

    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let tree = ctx.require_at(&self.tree)?;
            let lifecycle = ctx.require_at(&self.lifecycle)?;
            let slots = self.slots.clone();
            ctx.require_at(&self.methods)?.register(
                ctx,
                "session.deepchat_native_compaction",
                vec![MethodDecl::new(METHOD, true, Interruption::Report)],
                Arc::new(move |call, cancel, _| {
                    let (tree, lifecycle, slots) = (tree.clone(), lifecycle.clone(), slots.clone());
                    Box::pin(async move {
                        let request: Begin = params(call.params)?;
                        if request.branch_id != "main" {
                            return Err(RpcError::invalid("Compaction requires the main branch"));
                        }
                        let branch = tree.get(&request.branch_id)?;
                        let metadata = branch.service::<DeepChatInputMetadata>()?;
                        let lane = metadata.lane.lock().await;
                        ensure_active(&metadata).await?;
                        let agent_loop = branch.service::<AgentLoop>()?;
                        if branch.is_closing()
                            || has_busy_timeline_activity(&metadata).await?
                            || agent_loop.state().phase != LoopPhase::Idle
                        {
                            return Err(RpcError::service(
                                "session_busy",
                                "Session is currently busy",
                            ));
                        }
                        let hold = lifecycle.take_hold().ok_or_else(RpcError::reloading)?;
                        let (sequence, owner) = {
                            let mut entries = slots.0.lock().unwrap();
                            let entry = entries
                                .get_mut(&request.session_id)
                                .filter(|entry| {
                                    entry.ticket == request.ticket && entry.sequence.is_none()
                                })
                                .ok_or_else(RpcError::interrupted)?;
                            if cancel.is_cancelled() {
                                return Err(RpcError::interrupted());
                            }
                            let sequence = agent_loop.compact()?;
                            entry.sequence = Some(sequence);
                            (
                                sequence,
                                Reservation {
                                    slots: slots.clone(),
                                    session: request.session_id,
                                    ticket: request.ticket,
                                    started: true,
                                },
                            )
                        };
                        drop(lane);
                        // The session, not the request, owns accepted compaction.
                        // Release on durable result, branch failure or close.
                        tokio::spawn(async move {
                            let (_hold, _owner) = (hold, owner);
                            tokio::select! {
                                _ = lifecycle.closing() => {},
                                _ = wait_terminal(branch, sequence) => {},
                            }
                        });
                        tokio::select! {
                            _ = cancel.cancelled() => Err(RpcError::interrupted()),
                            result = crate::facts::published(&metadata.timeline, sequence) => {
                                result?;
                                reply(json!({"sequence": sequence}))
                            }
                        }
                    })
                }),
            )?;
            Ok(Effect::Done)
        })
    }
}

async fn wait_terminal(branch: Branch, sequence: u64) {
    let publication = branch.publication();
    let mut published = publication.watch();
    let mut dispatched = branch.dispatch_watch();
    let mut checked = sequence;
    loop {
        let closed = published.borrow_and_update().1;
        let (through, failed) = {
            let state = dispatched.borrow_and_update();
            (state.sequence, state.failure.is_some())
        };
        if closed || failed || branch.is_closing() {
            break;
        }
        // Dispatch follows durability and clears the Loop's command slot. Do
        // not allow a new begin to adopt the previous sequence in that gap.
        if through > checked {
            let result = branch
                .query(TimelineQuery {
                    scope: TimelineQueryScope::Branch,
                    through: Some(through),
                    from: Some(TimelinePosition {
                        branch_id: branch.id().into(),
                        sequence: checked + 1,
                    }),
                    include_publishing: false,
                    query: terminal_query(sequence),
                    page: Some(page()),
                })
                .await;
            if let Ok(result) = result {
                if terminal_status(result.result).is_some() {
                    break;
                }
                checked = through;
            }
        }
        let changed = tokio::select! {
            changed = dispatched.changed() => changed,
            changed = published.changed() => changed,
        };
        if changed.is_err() {
            break;
        }
    }
}

fn predicate(path: &str, value: Value) -> QueryFilter {
    QueryFilter::Compare {
        left: QueryOperand::Field { path: path.into() },
        comparison: dim_agent_runtime::QueryComparison::Eq,
        right: QueryOperand::Value { value },
    }
}

pub(crate) fn command_query(sequence: u64) -> QuerySpec {
    QuerySpec {
        filter: Some(QueryFilter::And {
            conditions: vec![
                predicate("kind", json!("context/compact")),
                predicate("position.sequence", json!(sequence)),
            ],
        }),
        select: QuerySelect::Exists,
        group_by: vec![],
        pick: None,
        order_by: vec![],
    }
}

pub(crate) fn terminal_query(sequence: u64) -> QuerySpec {
    QuerySpec {
        filter: Some(QueryFilter::And {
            conditions: vec![
                predicate("kind", json!("context/compaction")),
                predicate("data.command", json!(sequence)),
                QueryFilter::Compare {
                    left: QueryOperand::Field {
                        path: "position.sequence".into(),
                    },
                    comparison: dim_agent_runtime::QueryComparison::Gt,
                    right: QueryOperand::Value {
                        value: json!(sequence),
                    },
                },
            ],
        }),
        select: QuerySelect::Fields {
            fields: vec!["data.status".into()],
        },
        group_by: vec![],
        pick: None,
        order_by: vec![],
    }
}

pub(crate) fn page() -> QueryPage {
    QueryPage {
        limit: NonZeroU64::MIN,
        after: None,
    }
}

pub(crate) fn terminal_status(output: QueryOutput) -> Option<&'static str> {
    let QueryOutput::Rows { rows } = output else {
        return None;
    };
    let [QueryValue::Value { value }] = rows.first()?.values.as_slice() else {
        return None;
    };
    match value.as_str()? {
        "completed" => Some("completed"),
        "skipped" => Some("skipped"),
        "failed" => Some("failed"),
        "cancelled" => Some("cancelled"),
        _ => None,
    }
}
