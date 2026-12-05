use dim_agent_capabilities::{
    methods::{Interruption, MethodDecl, RpcError, SessionMethods, params, reply},
    timeline_tree::TreeCommands,
};
use dim_agent_runtime::{
    AgentBuilder, Feature, Names, QueryComparison, QueryFilter, QueryOperand, QueryOutput,
    QueryPage, QuerySelect, QuerySpec, TimelineKey, TimelineQuery, TimelineQueryScope,
    TimelineReadScope, TimelineReadSegment,
};
use dim_agent_types::{AgentEvent, EventKind, ModelRequest};
use dim_app_server::{methods::ManagementMethods, storage::SessionStore};
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{io::Write, num::NonZeroU64, sync::Arc};

/// Soft byte target per history page (matches dim-app-server's HISTORY_TURN_BYTES).
const HISTORY_PAGE_TARGET_BYTES: usize = 4 * 1024 * 1024;
/// Hard ceiling below the 16 MiB transport frame limit across native and plugin hops.
const HISTORY_REPLY_MAX_BYTES: usize = 16 * 1024 * 1024 - 256 * 1024;
/// Reserved headroom for the JSON-RPC and `{through,events}` envelope.
const HISTORY_ENVELOPE_BYTES: usize = 128;

pub fn install(builder: &mut AgentBuilder) {
    builder.plugin(|names| {
        Ok(Box::new(StoredReads {
            methods: names.key()?,
        }))
    });
    builder.require_feature(
        Feature::new("DeepChatNativeStorage").session("DeepChatNativeStorage", |names| {
            Ok(Box::new(Storage::new(names)?))
        }),
    );
}
struct Storage {
    tree: Key<TreeCommands>,
    methods: Key<SessionMethods>,
}
impl Storage {
    fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            tree: names.key()?,
            methods: names.key()?,
        })
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct History {
    session_id: String,
    branch_id: String,
    #[serde(default)]
    after: serde_json::Value,
    through: Option<serde_json::Value>,
    at_least: Option<serde_json::Value>,
    limit: u64,
}

struct StoredReads {
    methods: Key<ManagementMethods>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Lookup {
    session_id: String,
    branch_id: String,
    submission_id: String,
}

impl DynPlugin for StoredReads {
    fn name(&self) -> &str {
        "DeepChatStoredReads"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.methods.erase(), TypeKey::of::<SessionStore>()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let store = ctx.require::<SessionStore>()?.timeline_store();
            ctx.require_at(&self.methods)?.register(ctx,"deepchat.native_storage",vec![
            MethodDecl::new("deepchat.native_storage.history",false,Interruption::Report),
            MethodDecl::new("deepchat.native_storage.lookup",false,Interruption::Report),
        ],Arc::new(move|call,cancel,_|{
            let store=store.clone();Box::pin(async move{
                let lookup=call.method.ends_with(".lookup");
                let (key,after,through,limit,submission)=if lookup {
                    let p:Lookup=params(call.params)?;
                    if p.submission_id.is_empty(){return Err(RpcError::invalid("Missing submission identity"));}
                    (TimelineKey{session_id:p.session_id,branch_id:p.branch_id},0,None,2,Some(p.submission_id))
                } else {
                    let p:History=params(call.params)?;
                    if !(1..=200).contains(&p.limit){return Err(RpcError::invalid("History requires a limit between 1 and 200"));}
                    if p.through.is_some() && p.at_least.is_some(){return Err(RpcError::invalid("atLeast and through are mutually exclusive"));}
                    let key=TimelineKey{session_id:p.session_id,branch_id:p.branch_id};
                    let head=store.head(&key).await?;
                    if p.at_least.as_ref().map(cursor).transpose()?.is_some_and(|bound|bound>head){return Err(RpcError::invalid("Timeline cursor exceeds the stored head"));}
                    let after=if p.after.is_null(){0}else{cursor(&p.after)?};
                    (key,after,p.through.as_ref().map(cursor).transpose()?,p.limit,None)
                };
                let head=store.head(&key).await?;
                let through=through.unwrap_or(head);
                if after>through || through>head{return Err(RpcError::invalid("Timeline cursor exceeds the stored head"));}
                store.batch_end(&key,through).await?;
                if through==0{return reply(if lookup{json!({"status":"unknown"})}else{json!({"through":0,"events":[]})});}
                let scope=TimelineReadScope{key:key.clone(),through,segments:vec![TimelineReadSegment{branch_id:key.branch_id.clone(),from:1,through,stored_through:through,tail:vec![]}]};
                let filter=if let Some(submission)=submission {
                    crate::facts::and(vec![crate::facts::equal("kind",json!("input/message")),crate::facts::equal("data.submission_id",json!(submission))])
                } else {json!({"op":"compare","left":{"kind":"field","path":"position.sequence"},"comparison":"gt","right":{"kind":"value","value":after}})};
                let query:QuerySpec=serde_json::from_value(json!({"filter":filter,"select":{"kind":"events"}})).map_err(|_|RpcError::invalid("Invalid stored history query"))?;
                let page=QueryPage{limit:NonZeroU64::new(limit).expect("positive history limit"),after:None};
                let found=tokio::select!{_=cancel.cancelled()=>return Err(RpcError::interrupted()), result=store.query(&scope,&query,Some(&page))=>result?};
                let QueryOutput::Events{events}=found.result else{return Err(RpcError::service("storage_failed","Stored history did not return events"));};
                if lookup {
                    if events.len()>1{return Err(RpcError::service("ambiguous_submission","Several inputs use this submission identity"));}
                    reply(events.first().map(|entry|json!({"status":"accepted","inputId":entry.event.id,"sequence":entry.event.sequence})).unwrap_or_else(||json!({"status":"unknown"})))
                } else {
                    build_history_page(through, events.into_iter().map(|entry| entry.event).collect())
                }
            })
        }))?;
            Ok(Effect::Done)
        })
    }
}
fn cursor(value: &serde_json::Value) -> Result<u64, RpcError> {
    value
        .as_u64()
        .or_else(|| value.as_str().and_then(|s| s.parse().ok()))
        .ok_or_else(|| RpcError::invalid("Invalid Timeline cursor"))
}
impl DynPlugin for Storage {
    fn name(&self) -> &str {
        "DeepChatNativeStorage"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.tree.erase(), self.methods.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let tree = ctx.require_at(&self.tree)?;
            ctx.require_at(&self.methods)?.register(ctx, "session.deepchat_native_storage", vec![
                MethodDecl::new("session.deepchat_native_storage.history", false, Interruption::Report)
            ], Arc::new(move |call, _cancel, _| {
                let tree = tree.clone();
                Box::pin(async move {
                    let p: History = params(call.params)?;
                    if !(1..=200).contains(&p.limit) { return Err(RpcError::invalid("History requires a limit between 1 and 200")); }
                    let after = if p.after.is_null() { 0 } else { cursor(&p.after)? };
                    let branch = tree.get(&p.branch_id)?;
                    if p.at_least.is_some() && p.through.is_some() { return Err(RpcError::invalid("atLeast and through are mutually exclusive")); }
                    if p.at_least.as_ref().map(cursor).transpose()?.is_some_and(|bound| bound > branch.sequence()) {
                        return Err(RpcError::invalid("Timeline cursor exceeds the published head"));
                    }
                    let through = p.through.as_ref().map(cursor).transpose()?.unwrap_or_else(|| branch.sequence());
                    if after > through || through > branch.sequence() { return Err(RpcError::invalid("Timeline cursor exceeds the published head")); }
                    let query = TimelineQuery {
                        scope: TimelineQueryScope::Branch, through: Some(through), from: None,
                        include_publishing: false,
                        query: QuerySpec {
                            filter: Some(QueryFilter::Compare {
                                left: QueryOperand::Field { path: "position.sequence".into() },
                                comparison: QueryComparison::Gt,
                                right: QueryOperand::Value { value: json!(after) },
                            }),
                            select: QuerySelect::Events, group_by: vec![], pick: None, order_by: vec![],
                        },
                        page: Some(QueryPage { limit: NonZeroU64::new(p.limit).expect("validated history limit"), after: None }),
                    };
                    let found = branch.query(query).await?;
                    let QueryOutput::Events { events } = found.result else { return Err(RpcError::service("storage_failed", "Native history did not return events")); };
                    build_history_page(through, events.into_iter().map(|entry| entry.event).collect())
                })
            }))?;
            Ok(Effect::Done)
        })
    }
}

struct ByteCounter(usize);

impl Write for ByteCounter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 = self.0.saturating_add(buf.len());
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn serialized_len<T: Serialize>(value: &T) -> Result<usize, RpcError> {
    let mut counter = ByteCounter(0);
    serde_json::to_writer(&mut counter, value)
        .map_err(|_| RpcError::service("storage_failed", "History event could not be serialized"))?;
    Ok(counter.0)
}

fn compact_model_request(request: &ModelRequest) -> Arc<ModelRequest> {
    Arc::new(ModelRequest {
        provider_id: request.provider_id.clone(),
        model_id: request.model_id.clone(),
        capability_snapshot: request.capability_snapshot.clone(),
        messages: Vec::new(),
        tools: None,
        system: None,
        config: request.config.clone(),
        metadata: request.metadata.clone(),
    })
}

fn project_history_event(event: Arc<AgentEvent>) -> AgentEvent {
    let mut projected = (*event).clone();
    match &mut projected.kind {
        EventKind::ContextPrepare(data) => {
            data.request = compact_model_request(&data.request);
        }
        EventKind::ModelCall(data) => {
            data.request = compact_model_request(&data.request);
        }
        _ => {}
    }
    projected
}

fn build_history_page(
    through: u64,
    events: Vec<Arc<AgentEvent>>,
) -> Result<serde_json::Value, RpcError> {
    build_history_page_with_limits(
        through,
        events,
        HISTORY_PAGE_TARGET_BYTES,
        HISTORY_REPLY_MAX_BYTES,
    )
}

fn build_history_page_with_limits(
    through: u64,
    events: Vec<Arc<AgentEvent>>,
    target_bytes: usize,
    max_bytes: usize,
) -> Result<serde_json::Value, RpcError> {
    let mut packed = Vec::with_capacity(events.len());
    let mut used_bytes = HISTORY_ENVELOPE_BYTES;
    for event in events {
        let projected = project_history_event(event);
        let event_bytes = serialized_len(&projected)?;
        let next_bytes = used_bytes
            .saturating_add(event_bytes)
            .saturating_add(usize::from(!packed.is_empty()));
        if packed.is_empty() {
            if next_bytes > max_bytes {
                return Err(RpcError::service(
                    "history_too_large",
                    format!(
                        "A history event is {event_bytes} bytes; a reply frame allows {max_bytes}"
                    ),
                ));
            }
        } else if next_bytes > target_bytes || next_bytes > max_bytes {
            break;
        }
        used_bytes = next_bytes;
        packed.push(projected);
    }
    reply(json!({ "through": through, "events": packed }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dim_agent_types::{
        ContextPrepareData, ExtensionEvent, Message, ModelCallData, RequestMetadata, Role,
        SystemPrompt, ToolDefinition, ToolSource,
    };

    fn heavy_request(payload_bytes: usize) -> Arc<ModelRequest> {
        let mut request = ModelRequest::new(
            "provider-1",
            "model-1",
            vec![Message::text(Role::User, "x".repeat(payload_bytes))],
        );
        request.system = Some(Arc::new(SystemPrompt::Text("s".repeat(1024))));
        request.tools = Some(Arc::new(vec![ToolDefinition {
            name: "read".into(),
            description: "Read a file".into(),
            input_schema: serde_json::from_value(json!({ "type": "object" })).unwrap(),
            source: ToolSource::Builtin,
            risk: None,
            metadata: None,
            file_changes: None,
        }]));
        request.metadata = Some(RequestMetadata {
            extensions: serde_json::from_value(json!({
                "deepchatContextReceipts": [{ "source": "deepchat/skills", "version": 2 }]
            }))
            .unwrap(),
            ..Default::default()
        });
        Arc::new(request)
    }

    fn extension_event(sequence: u64, payload_bytes: usize) -> Arc<AgentEvent> {
        Arc::new(AgentEvent {
            id: format!("ext-{sequence}"),
            sequence,
            create_at: 1000 + sequence,
            tags: None,
            parent_call_id: None,
            kind: EventKind::Extension(
                ExtensionEvent::new(
                    "deepchat",
                    "test-chunk",
                    json!({ "body": "a".repeat(payload_bytes) }),
                )
                .unwrap(),
            ),
        })
    }

    #[test]
    fn compacts_model_request_payloads_while_preserving_metadata() {
        let request = heavy_request(8192);
        let prepare = Arc::new(AgentEvent {
            id: "prepare-1".into(),
            sequence: 1,
            create_at: 1001,
            tags: None,
            parent_call_id: None,
            kind: EventKind::ContextPrepare(ContextPrepareData {
                turn_id: "turn-1".into(),
                request_id: "req-1".into(),
                through: 1,
                request: Arc::clone(&request),
                configuration: None,
                prompt: None,
                recovery: None,
                failure_chain: None,
            }),
        });
        let call = Arc::new(AgentEvent {
            id: "call-2".into(),
            sequence: 2,
            create_at: 1002,
            tags: None,
            parent_call_id: None,
            kind: EventKind::ModelCall(ModelCallData {
                turn_id: "turn-1".into(),
                request_id: "req-1".into(),
                request,
                configuration: None,
                prompt: None,
                failure_chain: None,
            }),
        });

        let page = build_history_page_with_limits(2, vec![prepare, call], 4096, 8192).unwrap();
        let events = page["events"].as_array().unwrap();
        assert_eq!(page["through"], 2);
        assert_eq!(events.len(), 2);
        for event in events {
            let wire_request = &event["data"]["request"];
            assert_eq!(wire_request["providerId"], "provider-1");
            assert_eq!(wire_request["modelId"], "model-1");
            assert_eq!(wire_request["messages"], json!([]));
            assert!(wire_request.get("tools").is_none());
            assert!(wire_request.get("system").is_none());
            assert_eq!(
                wire_request["metadata"]["deepchatContextReceipts"][0]["source"],
                "deepchat/skills"
            );
        }
    }

    #[test]
    fn caps_history_pages_at_target_byte_budget() {
        let events = vec![
            extension_event(1, 300),
            extension_event(2, 300),
            extension_event(3, 300),
        ];
        let page = build_history_page_with_limits(3, events, 1100, 4096).unwrap();
        let returned = page["events"].as_array().unwrap();
        assert_eq!(page["through"], 3);
        assert_eq!(returned.len(), 2);
        assert_eq!(returned[0]["sequence"], 1);
        assert_eq!(returned[1]["sequence"], 2);
    }

    #[test]
    fn allows_single_event_above_target_but_below_frame_limit() {
        let first_page = build_history_page_with_limits(
            3,
            vec![
                extension_event(1, 200),
                extension_event(2, 1200),
                extension_event(3, 200),
            ],
            800,
            2048,
        )
        .unwrap();
        let first_events = first_page["events"].as_array().unwrap();
        assert_eq!(first_events.len(), 1);
        assert_eq!(first_events[0]["sequence"], 1);

        let second_page = build_history_page_with_limits(
            3,
            vec![extension_event(2, 1200), extension_event(3, 200)],
            800,
            2048,
        )
        .unwrap();
        let second_events = second_page["events"].as_array().unwrap();
        assert_eq!(second_events.len(), 1);
        assert_eq!(second_events[0]["sequence"], 2);
    }

    #[test]
    fn rejects_single_event_exceeding_frame_limit_with_history_too_large() {
        let error =
            build_history_page_with_limits(1, vec![extension_event(1, 2048)], 800, 1024)
                .unwrap_err();
        assert_eq!(
            error.data.as_ref().map(|data| data.app_error.as_str()),
            Some("history_too_large")
        );
    }
}
