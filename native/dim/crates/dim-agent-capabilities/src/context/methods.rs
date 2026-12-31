use crate::{
    methods::{Interruption, MethodCall, MethodDecl, RpcError, SessionMethods, params, reply},
    timeline_tree::TimelineTree,
};
use dim_agent_runtime::{
    LineCall, Names, QueryFilter, QueryOperand, QueryOutput, QueryPage, QuerySelect, QuerySpec,
    QueryValue, RouteError, SessionScope, TimelineQuery, TimelineQueryScope,
};
use dim_agent_types::*;
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde_json::{Value, json};
use std::{num::NonZeroU64, sync::Arc};
use tokio_util::sync::CancellationToken;

pub const NAMESPACE: &str = "session.context";

pub struct ContextMethodsPlugin {
    tree: Key<TimelineTree>,
    scope: Key<SessionScope>,
    methods: Key<SessionMethods>,
}
impl ContextMethodsPlugin {
    pub fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            tree: names.key()?,
            scope: names.key()?,
            methods: names.key()?,
        })
    }
}
impl DynPlugin for ContextMethodsPlugin {
    fn name(&self) -> &str {
        "ContextMethods"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.tree.erase(), self.scope.erase(), self.methods.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let tree = ctx.require_at(&self.tree)?;
            let scope = ctx.require_at(&self.scope)?;
            let methods = ctx.require_at(&self.methods)?;
            SessionMethods::register_handler(
                &methods,
                ctx,
                NAMESPACE,
                vec![
                    MethodDecl::new("session.context.compact", true, Interruption::Report),
                    MethodDecl::new("session.context.usage", false, Interruption::Report),
                    MethodDecl::new("session.context.totals", false, Interruption::Report),
                ],
                Arc::new(move |call, cancel, _| {
                    let MethodCall {
                        method,
                        params: value,
                        ..
                    } = call;
                    let tree = tree.clone();
                    let scope = scope.clone();
                    Box::pin(async move {
                        if method == "session.context.totals" {
                            return totals(&tree, &cancel).await;
                        }
                        #[derive(serde::Deserialize)]
                        #[serde(rename_all = "camelCase")]
                        struct Params {
                            branch_id: String,
                        }
                        let Params { branch_id } = params(value)?;
                        match method.as_str() {
                            "session.context.compact" => {
                                compact(&tree, &scope, &branch_id, &cancel).await
                            }
                            _ => usage(&scope, &branch_id, cancel).await,
                        }
                    })
                }),
            )?;
            Ok(Effect::Done)
        })
    }
}
async fn compact(
    tree: &TimelineTree,
    scope: &SessionScope,
    branch_id: &str,
    cancel: &CancellationToken,
) -> Result<Value, RpcError> {
    let command: u64 = serde_json::from_value(
        scope
            .line_call(LineCall::new(branch_id, "agentLoop", "compact", vec![]))
            .await?
            .unwrap_or_default(),
    )
    .map_err(|error| RpcError::app(-32603, "compaction", error.to_string()))?;
    let mut after = command;
    loop {
        let head = published_head(scope, branch_id).await?;
        if head > after {
            let result = tree
                .read(
                    branch_id.to_owned(),
                    TimelineQuery {
                        scope: TimelineQueryScope::Branch,
                        include_publishing: false,
                        from: Some(TimelinePosition {
                            branch_id: branch_id.to_owned(),
                            sequence: after + 1,
                        }),
                        through: Some(head),
                        query: QuerySpec {
                            filter: Some(QueryFilter::And {
                                conditions: vec![
                                    QueryFilter::In {
                                        value: QueryOperand::Field {
                                            path: "kind".into(),
                                        },
                                        values: vec!["context/compaction".into()],
                                    },
                                    QueryFilter::In {
                                        value: QueryOperand::Field {
                                            path: "data.command".into(),
                                        },
                                        values: vec![json!(command)],
                                    },
                                ],
                            }),
                            select: QuerySelect::Fields {
                                fields: vec![
                                    "position.sequence".into(),
                                    "data.status".into(),
                                    "data.reason".into(),
                                    "data.error".into(),
                                ],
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
            let QueryOutput::Rows { rows } = result.result else {
                unreachable!("field selection returns rows")
            };
            if let Some(row) = rows.into_iter().next() {
                let [
                    QueryValue::Value { value: sequence },
                    QueryValue::Value {
                        value: Value::String(status),
                    },
                    reason,
                    error,
                ] = row.values.as_slice()
                else {
                    unreachable!("compaction has a sequence and status")
                };
                return match status.as_str() {
                    "completed" => reply(json!({"status": "completed", "sequence": sequence})),
                    "skipped" => {
                        let QueryValue::Value { value: reason } = reason else {
                            unreachable!("skipped compaction has a reason")
                        };
                        reply(json!({"status": "skipped", "reason": reason}))
                    }
                    "failed" => {
                        let QueryValue::Value {
                            value: Value::String(error),
                        } = error
                        else {
                            unreachable!("failed compaction has an error")
                        };
                        Err(RpcError::app(-32000, "compaction_failed", error.clone()))
                    }
                    "cancelled" => {
                        let QueryValue::Value {
                            value: Value::String(reason),
                        } = reason
                        else {
                            unreachable!("cancelled compaction has a reason")
                        };
                        Err(RpcError::app(
                            -32000,
                            "compaction_cancelled",
                            reason.clone(),
                        ))
                    }
                    _ => unreachable!("compaction status follows the event contract"),
                };
            }
            after = head;
        }
        tokio::select! {
            result = scope.line_call(LineCall::new(
                branch_id,
                "timelineContext",
                "waitPublished",
                vec![json!(after.saturating_add(1))],
            )) => {
                if result.is_err() {
                    return Err(RpcError::closed());
                }
            }
            _ = cancel.cancelled() => return Err(RpcError::interrupted()),
        }
    }
}

async fn published_head(scope: &SessionScope, branch_id: &str) -> Result<u64, RpcError> {
    serde_json::from_value(
        scope
            .line_call(LineCall::new(branch_id, "timeline", "sequence", vec![]))
            .await?
            .unwrap_or_default(),
    )
    .map_err(|error| RpcError::app(-32603, "sequence", error.to_string()))
}

async fn usage(
    scope: &SessionScope,
    branch_id: &str,
    cancel: CancellationToken,
) -> Result<Value, RpcError> {
    let call = scope.line_call(LineCall::new(
        branch_id,
        "contextPreparation",
        "usage",
        vec![],
    ));
    let reply_or_cancel = tokio::select! {
        reply = call => reply,
        _ = cancel.cancelled() => return Err(RpcError::interrupted()),
    };
    match reply_or_cancel.and_then(|reply| {
        serde_json::from_value::<crate::context::preparation::ContextUsage>(
            reply.unwrap_or_default(),
        )
        .map_err(|error| dim_agent_runtime::RouteError::Owner {
            name: "contextUsage".into(),
            code: None,
            message: error.to_string(),
            data: None,
            reloading: false,
        })
    }) {
        Ok(usage) => reply(usage),
        Err(RouteError::Owner {
            code: Some(code),
            message,
            ..
        }) => Err(match code.as_str() {
            "not_ready" => RpcError::app(-32000, "context_usage_unavailable", message),
            "not_configured" => RpcError::app(-32000, "context_not_configured", message),
            "model" => RpcError::app(-32000, "context_model_failed", message),
            "read" => RpcError::app(-32603, "context_read_failed", message),
            "closed" => RpcError::closed(),
            "reloading" => RpcError::reloading(),
            _ => RpcError::app(-32603, "context_usage", message),
        }),
        Err(error) => Err(error.into()),
    }
}

async fn totals(tree: &TimelineTree, cancel: &CancellationToken) -> Result<Value, RpcError> {
    let mut conversation = UsageAccumulator::default();
    let mut compaction = UsageAccumulator::default();
    let mut approval_review = UsageAccumulator::default();
    let branches = tree.directory().lines;
    for entry in branches {
        let branch_id = entry.info.id;
        let mut branch_requests: std::collections::BTreeMap<(String, String), Usage> =
            std::collections::BTreeMap::new();
        let mut query = TimelineQuery {
            scope: TimelineQueryScope::Branch,
            include_publishing: false,
            from: None,
            through: None,
            query: QuerySpec {
                filter: Some(QueryFilter::In {
                    value: QueryOperand::Field {
                        path: "kind".into(),
                    },
                    values: vec![
                        "model/usage".into(),
                        "context/compaction".into(),
                        "auto-review/decision".into(),
                    ],
                }),
                select: QuerySelect::Events,
                group_by: vec![],
                pick: None,
                order_by: vec![],
            },
            page: Some(QueryPage {
                limit: NonZeroU64::new(256).expect("positive page size"),
                after: None,
            }),
        };
        loop {
            if cancel.is_cancelled() {
                return Err(RpcError::interrupted());
            }
            let page = tree.read(branch_id.clone(), query.clone()).await?;
            let QueryOutput::Events { events } = page.result else {
                unreachable!("event selection returns events");
            };
            for event in events {
                match &event.event.kind {
                    EventKind::ModelUsage(data) => {
                        branch_requests.insert(
                            (data.turn_id.clone(), data.request_id.clone()),
                            data.usage.clone(),
                        );
                    }
                    EventKind::ContextCompaction(data) => {
                        let diagnostics = match &data.outcome {
                            ContextCompactionResult::Completed { diagnostics, .. }
                            | ContextCompactionResult::Skipped { diagnostics, .. } => {
                                Some(diagnostics.as_ref())
                            }
                            ContextCompactionResult::Failed { diagnostics, .. } => {
                                diagnostics.as_deref()
                            }
                            ContextCompactionResult::Cancelled { .. } => None,
                        };
                        if let Some(usage) =
                            diagnostics.and_then(|record| record.model_usage.as_ref())
                        {
                            compaction.add(usage);
                        }
                    }
                    EventKind::Extension(ext) if ext.key() == "auto-review/decision" => {
                        if let Some(usage) = ext
                            .data()
                            .get("usage")
                            .and_then(|value| serde_json::from_value::<Usage>(value.clone()).ok())
                        {
                            approval_review.add(&usage);
                        }
                    }
                    _ => {}
                }
            }
            let Some(next) = page.next else {
                break;
            };
            query.page.as_mut().expect("paged query").after = Some(next);
        }
        for usage in branch_requests.values() {
            conversation.add(usage);
        }
    }
    let mut total = UsageAccumulator::default();
    total.merge(&conversation);
    total.merge(&compaction);
    total.merge(&approval_review);
    reply(SessionUsageSummary {
        total: total.totals(),
        conversation: conversation.totals(),
        compaction: compaction.totals(),
        approval_review: approval_review.totals(),
    })
}
