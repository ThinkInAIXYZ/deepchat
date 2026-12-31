use crate::{
    methods::{Interruption, MethodDecl, RpcError, SessionMethods, params},
    timeline_tree::TimelineTree,
    tool_registry::live::ToolLive,
};
use dim_agent_runtime::*;
use dim_agent_types::{
    MCP_IDENTITY_FEATURE, McpToolIdentity, TOOL_LIVE_FEATURE, ToolCallView, ToolRead, ToolUseData,
    ToolUseView,
};
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use rutis::{Ctx, Error};
use std::{num::NonZeroU64, sync::Arc};

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Params {
    #[serde(rename = "sessionId")]
    _session_id: String,
    branch_id: String,
    request_id: String,
    call_id: String,
    through: Option<u64>,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LiveParams {
    #[serde(rename = "sessionId")]
    _session_id: String,
    branch_id: String,
}

pub struct ToolMethodsPlugin {
    tree: Key<TimelineTree>,
    methods: Key<SessionMethods>,
    live: Option<Key<ToolLive>>,
}
impl ToolMethodsPlugin {
    pub fn new(names: &Names<'_>) -> std::result::Result<Self, Error> {
        Ok(Self {
            tree: names.key()?,
            methods: names.key()?,
            live: names
                .registered::<ToolLive>()
                .then(|| names.key::<ToolLive>())
                .transpose()?,
        })
    }
}
impl DynPlugin for ToolMethodsPlugin {
    fn name(&self) -> &str {
        "ToolMethods"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.tree.erase(), self.methods.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let tree = ctx.require_at(&self.tree)?;
            let methods = ctx.require_at(&self.methods)?;
            let live_key = self.live.clone();
            let live_ctx = ctx.clone();
            let mut decls = vec![MethodDecl::new(
                "session.tool.get",
                false,
                Interruption::Report,
            )];
            if live_key.is_some() {
                decls.push(MethodDecl::new(
                    TOOL_LIVE_FEATURE,
                    false,
                    Interruption::Report,
                ));
            }
            SessionMethods::register_handler(
                &methods,
                ctx,
                "session.tool",
                decls,
                Arc::new(move |call, cancel, _| {
                    let tree = tree.clone();
                    let live_key = live_key.clone();
                    let live_ctx = live_ctx.clone();
                    Box::pin(async move {
                        if call.method == TOOL_LIVE_FEATURE {
                            let p: LiveParams = params(call.params)?;
                            tree.line(p.branch_id.clone())?;
                            let live = live_key
                                .as_ref()
                                .and_then(|key| live_ctx.get_at(key))
                                .ok_or_else(RpcError::reloading)?;
                            let snapshot = live
                                .try_snapshot(&p.branch_id)
                                .ok_or_else(RpcError::reloading)?;
                            return Ok(
                                serde_json::to_value(snapshot).expect("tool live snapshot is JSON")
                            );
                        }
                        if call.method != "session.tool.get" {
                            return Err(RpcError::unknown_method());
                        }
                        let p: Params = params(call.params)?;
                        let mcp_identity = call
                            .origin
                            .caller
                            .as_ref()
                            .is_none_or(|caller| caller.offers(MCP_IDENTITY_FEATURE));
                        let field = |path: &str, value: serde_json::Value| QueryFilter::In {
                            value: QueryOperand::Field { path: path.into() },
                            values: vec![value],
                        };
                        let query = TimelineQuery {
                            scope: TimelineQueryScope::Branch,
                            from: None,
                            through: p.through,
                            include_publishing: false,
                            query: QuerySpec {
                                filter: Some(QueryFilter::And {
                                    conditions: vec![
                                        field("kind", "step/tool-use".into()),
                                        field("data.request_id", p.request_id.into()),
                                        field("data.call.id", p.call_id.into()),
                                    ],
                                }),
                                select: QuerySelect::Fields {
                                    fields: vec!["data".into(), "position.sequence".into()],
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
                        let reply = tokio::select! {
                            _=cancel.cancelled()=>return Err(RpcError::interrupted()),
                            reply=tree.read(p.branch_id.clone(),query)=>reply?,
                        };
                        let QueryOutput::Rows { rows } = reply.result else {
                            unreachable!("tool properties")
                        };
                        let found = rows.first().map(|row| {
                            let QueryValue::Value { value } = &row.values[0] else {
                                unreachable!("tool data")
                            };
                            let QueryValue::Value { value: sequence } = &row.values[1] else {
                                unreachable!("tool position")
                            };
                            (
                                serde_json::from_value::<ToolUseData>(value.clone())
                                    .expect("tool data contract"),
                                sequence.as_u64().expect("event sequence is unsigned"),
                            )
                        });
                        let call = match found {
                            None => None,
                            Some((data, sequence)) => {
                                let configured = TimelineQuery {
                                    scope: TimelineQueryScope::Chain,
                                    from: None,
                                    through: Some(sequence),
                                    include_publishing: false,
                                    query: QuerySpec {
                                        filter: Some(field("kind", "context/configured".into())),
                                        select: QuerySelect::Fields {
                                            fields: [
                                                "data.settings.tools[].name",
                                                "data.settings.tools[].metadata.mcpServerId",
                                                "data.settings.tools[].metadata.mcpOriginalToolName",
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
                                };
                                let configured = tokio::select! {
                                    _=cancel.cancelled()=>return Err(RpcError::interrupted()),
                                    reply=tree.read(p.branch_id.clone(),configured)=>reply?,
                                };
                                let QueryOutput::Rows { rows } = configured.result else {
                                    unreachable!("configured tool fields")
                                };
                                let mcp = rows.first().and_then(|row| {
                                    let [names, servers, originals]: [_; 3] = row
                                        .values
                                        .clone()
                                        .try_into()
                                        .expect("tool identity fields");
                                    let names = match names {
                                        QueryValue::Missing => return None,
                                        QueryValue::Elements { values } => values,
                                        _ => unreachable!("optional adopted tool array"),
                                    };
                                    let elements = |value: QueryValue| match value {
                                        QueryValue::Missing => Vec::new(),
                                        QueryValue::Elements { values } => values,
                                        _ => unreachable!("optional tool metadata array"),
                                    };
                                    let servers = elements(servers);
                                    let originals = elements(originals);
                                    let text = |value: &QueryValue| match value {
                                        QueryValue::Value {
                                            value: serde_json::Value::String(value),
                                        } => Some(value.clone()),
                                        QueryValue::Missing => None,
                                        _ => unreachable!("optional tool identity string"),
                                    };
                                    for (index, name) in names.iter().enumerate() {
                                        let QueryValue::Value {
                                            value: serde_json::Value::String(name),
                                        } = name
                                        else {
                                            unreachable!("tool name")
                                        };
                                        if name != &data.call.name {
                                            continue;
                                        }
                                        let server = servers.get(index).and_then(&text);
                                        let original = originals.get(index).and_then(&text);
                                        return server.zip(original).and_then(|(server, tool)| {
                                            McpToolIdentity::new(server, tool)
                                        });
                                    }
                                    None
                                });
                                Some(ToolUseView {
                                    turn_id: data.turn_id,
                                    request_id: data.request_id,
                                    call: ToolCallView {
                                        id: data.call.id,
                                        name: data.call.name,
                                        input: data.call.input,
                                        mcp: mcp.filter(|_| mcp_identity),
                                    },
                                })
                            }
                        };
                        Ok(serde_json::to_value(ToolRead {
                            branch_id: p.branch_id,
                            through: reply.through,
                            call,
                        })
                        .expect("tool read is JSON"))
                    })
                }),
            )?;
            Ok(Effect::Done)
        })
    }
}
