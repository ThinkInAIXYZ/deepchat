use dim_agent_capabilities::{
    methods::{Interruption, MethodDecl, RpcError, SessionMethods, params, reply},
    timeline_tree::TreeCommands,
};
use dim_agent_runtime::{
    AgentBuilder, Feature, QueryOutput, QueryPage, QuerySpec, Timeline, TimelineKey, TimelineQuery,
    TimelineReadScope, TimelineReadSegment, TimelineStore,
};
use dim_agent_types::{
    ContentBlock, ContextCompactionResult, EventKind, InputBlock, InputMessageData,
};
use dim_app_server::{
    methods::ManagementMethods,
    storage::{MetadataError, SessionStore, Title, TitleSource},
};
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex, OnceLock};

pub(crate) fn install(builder: &mut AgentBuilder) {
    builder.plugin(|names| {
        Ok(Box::new(StoredScope {
            methods: names.key()?,
        }))
    });
    builder.require_feature(Feature::new("DeepChatNativeScope").session(
        "DeepChatNativeScope",
        |names| {
            Ok(Box::new(FrameScope {
                methods: names.key()?,
                tree: names.key()?,
            }))
        },
    ));
}
struct StoredScope {
    methods: Key<ManagementMethods>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Address {
    session_id: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SeedTitle {
    session_id: String,
    title: Title,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RenameTitle {
    session_id: String,
    title: String,
}
impl DynPlugin for StoredScope {
    fn name(&self) -> &str {
        "DeepChatStoredScope"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.methods.erase(), TypeKey::of::<SessionStore>()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let owner = ctx.require::<SessionStore>()?;
            ctx.require_at(&self.methods)?.register(ctx,"deepchat.native_scope",vec![
                MethodDecl::new("deepchat.native_scope.describe",false,Interruption::Report),
                MethodDecl::new("deepchat.native_scope.rename_title",true,Interruption::Report),
                MethodDecl::new("deepchat.native_scope.seed_title",true,Interruption::Report)
            ],Arc::new(move|call,cancel,_| {
                let owner=owner.clone();Box::pin(async move {
                    if call.method.ends_with(".rename_title") {
                        let rename:RenameTitle=params(call.params)?;
                        let text=rename.title.trim();
                        if rename.session_id.is_empty() || text.is_empty() || text.len()>64*1024
                            || text.chars().any(|c|c.is_control() || matches!(c,'\u{2028}'|'\u{2029}')) {
                            return Err(RpcError::invalid("Invalid desktop title"));
                        }
                        owner.creation_record(&rename.session_id).await?;
                        for _ in 0..=3 {
                            if cancel.is_cancelled() { return Err(RpcError::interrupted()); }
                            let stored=owner.metadata(&rename.session_id).await
                                .map_err(|_|RpcError::service("storage_failed","Cannot read native title"))?;
                            match owner.set_title(&rename.session_id,stored.revision,Some(Title{
                                text:text.to_owned(),source:TitleSource::Manual
                            })).await {
                                Ok(revision)=>return reply(json!({"revision":revision.to_string()})),
                                Err(MetadataError::Conflict)=>{},
                                Err(_)=>return Err(RpcError::service("storage_failed","Cannot rename native title")),
                            }
                        }
                        return Err(RpcError::service("title_conflict","Native title changed during rename"));
                    }
                    if call.method.ends_with(".seed_title") {
                        let seed:SeedTitle=params(call.params)?;
                        if seed.session_id.is_empty() || seed.title.text.trim().is_empty()
                            || seed.title.text.len()>64*1024 {
                            return Err(RpcError::invalid("Invalid migrated title"));
                        }
                        owner.creation_record(&seed.session_id).await?;
                        let stored=owner.metadata(&seed.session_id).await
                            .map_err(|_|RpcError::service("scope_unavailable","Native title metadata is unavailable"))?;
                        if stored.revision == 0 {
                            match owner.set_title(&seed.session_id,0,Some(seed.title)).await {
                                Ok(_) | Err(MetadataError::Conflict) => {},
                                Err(_) => return Err(RpcError::service("storage_failed","Cannot preserve migrated title")),
                            }
                        }
                        return reply(json!({}));
                    }
                    let address:Address=params(call.params)?;
                    if address.session_id.is_empty(){return Err(RpcError::invalid("Missing native scope"));}
                    let read=async {
                        let (origin,parent)=owner.creation_record(&address.session_id).await?;
                        let config=owner.timeline_store().session_config(&address.session_id).await?
                            .ok_or_else(||RpcError::closed())?;
                        let metadata=owner.metadata(&address.session_id).await
                            .map_err(|_|RpcError::service("scope_unavailable","Native title metadata is unavailable"))?;
                        reply(json!({"sessionId":address.session_id,"origin":origin,"parentSessionId":parent,
                            "cwd":config.cwd,"model":{"providerId":config.model.provider_id,"modelId":config.model.model_id},"role":config.collaboration_role,
                            "tools":config.tools,"title":metadata.title,
                            "titleRevision":metadata.revision.to_string(),
                            "ownedPaths":owner.owned_paths(&address.session_id).await?}))
                    };
                    tokio::select!{_=cancel.cancelled()=>Err(RpcError::interrupted()),result=read=>result}
                })
            }))?;
            Ok(Effect::Done)
        })
    }
}
struct FrameScope {
    methods: Key<SessionMethods>,
    tree: Key<TreeCommands>,
}
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OwnedScope {
    session_id: String,
    branch_id: String,
    generation: u64,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Frame {
    session_id: String,
    request_id: String,
    turn_id: String,
    #[serde(default)]
    include_input: bool,
    #[serde(default)]
    owned_scopes: Vec<OwnedScope>,
}
impl DynPlugin for FrameScope {
    fn name(&self) -> &str {
        "DeepChatFrameScope"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.methods.erase(),
            self.tree.erase(),
            TypeKey::of::<SessionStore>(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let tree = ctx.require_at(&self.tree)?;
            let store = ctx.require::<SessionStore>()?.timeline_store();
            ctx.require_at(&self.methods)?.register(ctx,"session.deepchat_scope",vec![
                MethodDecl::new("session.deepchat_scope.frame",false,Interruption::Report)
            ],Arc::new(move|call,cancel,_| {
                let tree=tree.clone();let store=store.clone();Box::pin(async move {
                    let frame:Frame=params(call.params)?;
                    if frame.session_id.is_empty()||frame.request_id.is_empty()||frame.turn_id.is_empty(){
                        return Err(RpcError::invalid("Missing native model request identity"));
                    }
                    let mut found=None;
                    for branch in tree.list() {
                        let query:TimelineQuery=serde_json::from_value(json!({
                            "scope":"branch","include_publishing":true,
                            "query":{"filter":super::facts::equal("kind",json!("step/model-start")),
                                "order_by":[{"key":{"kind":"position"},"direction":"descending"}],"select":{"kind":"events"}},
                            "page":{"limit":1}
                        })).map_err(|_|RpcError::invalid("Invalid native frame query"))?;
                        let page=tokio::select!{_=cancel.cancelled()=>return Err(RpcError::interrupted()),
                            result=tree.query(branch.id.clone(),query)=>result?};
                        let QueryOutput::Events{events}=page.result else {return Err(RpcError::service("scope_unavailable","Native frame query did not return events"));};
                        if let Some(event)=events.first() {
                            let value=serde_json::to_value(&event.event).map_err(|_|RpcError::invalid("Invalid native frame"))?;
                            if event.position.branch_id==branch.id && value["data"]["request_id"]==frame.request_id&&value["data"]["turn_id"]==frame.turn_id {
                                if found.is_some(){return Err(RpcError::service("ambiguous_scope","Native request belongs to several branches"));}
                                let accepted=accepted_content(
                                    &tree.get(&branch.id)?.service::<crate::inputs::DeepChatInputMetadata>()?.timeline,
                                    &frame.turn_id,
                                    event.event.sequence,
                                    frame.include_input,
                                    &frame.owned_scopes,
                                    Some(&store),
                                ).await?;
                                let media_input=if frame.include_input {
                                    Some(super::payload::encode(&json!({
                                    "sessionId":frame.session_id,"branchId":branch.id,"requestId":frame.request_id,
                                    "turnId":frame.turn_id,"through":event.event.sequence.to_string(),"content":accepted.media
                                })).await?) } else {None};
                                let prompt=accepted.query;
                                found=Some(json!({"mediaInput":media_input,"branchId":branch.id,"through":page.through.to_string(),"sequence":event.event.sequence.to_string(),
                                    "maxProviderRoundsReached":accepted.limit_reached,
                                    "promptInputId":accepted.input_id,
                                    "promptFreshInStep":accepted.fresh_in_step,
                                    "inputQuery":prompt.chars().take(16_384).collect::<String>(),
                                    "hookPromptTooLarge":prompt.len()>1024*1024,
                                    "hookPrompt":if prompt.len()<=1024*1024{Some(prompt)}else{None}}));
                            }
                        }
                    }
                    found.ok_or_else(||RpcError::service("scope_unavailable","Native request is no longer current"))
                })
            }))?;
            Ok(Effect::Done)
        })
    }
}

struct AcceptedContent {
    /// The media content of an input frame, or the operator content of a context frame.
    media: Vec<ContentBlock>,
    query: String,
    input_id: Option<String>,
    fresh_in_step: bool,
    limit_reached: Option<u64>,
}

struct OperatorInput {
    id: String,
    content: Vec<ContentBlock>,
    consumed: u64,
}

pub(crate) fn latest(through: u64, filter: Value) -> Result<TimelineQuery, RpcError> {
    serde_json::from_value(json!({
        "scope":"branch","through":through,"include_publishing":true,
        "query":{"filter":filter,"order_by":[{"key":{"kind":"position"},"direction":"descending"}],"select":{"kind":"events"}},
        "page":{"limit":1}
    }))
    .map_err(|_| RpcError::invalid("Invalid accepted input query"))
}

async fn accepted_content(
    timeline: &Timeline,
    turn: &str,
    through: u64,
    all: bool,
    owned_scopes: &[OwnedScope],
    store: Option<&Arc<dyn TimelineStore>>,
) -> Result<AcceptedContent, RpcError> {
    let start = timeline
        .query(latest(
            through,
            super::facts::and(vec![
                super::facts::equal("kind", json!("turn/start")),
                super::facts::equal("data.turn_id", json!(turn)),
            ]),
        )?)
        .await?;
    let QueryOutput::Events { events } = start.result else {
        return Err(RpcError::invalid("Missing turn input source"));
    };
    let start = events
        .first()
        .ok_or_else(|| RpcError::invalid("Missing turn input boundary"))?
        .event
        .sequence;
    let mut consumed_query = latest(
        through,
        super::facts::and(vec![
            super::facts::equal("kind", json!("input/consumed")),
            json!({"op":"compare","left":super::facts::field("position.sequence"),"comparison":"gt","right":{"kind":"value","value":start}}),
        ]),
    )?;
    consumed_query
        .page
        .as_mut()
        .expect("paged consumed query")
        .limit = std::num::NonZeroU64::new(128).unwrap();
    let mut consumed_ids = Vec::new();
    loop {
        let page = timeline.query(consumed_query.clone()).await?;
        let QueryOutput::Events { events } = page.result else {
            return Err(RpcError::invalid("Missing consumed input result"));
        };
        for event in events {
            if let EventKind::InputConsumed(data) = &event.event.kind {
                consumed_ids.push(data.input_id.clone());
            }
            if consumed_ids.len() > 4096 {
                return Err(RpcError::invalid("Consumed input batch exceeds its bound"));
            }
        }
        let Some(next) = page.next else {
            break;
        };
        consumed_query
            .page
            .as_mut()
            .expect("paged consumed query")
            .after = Some(next);
    }
    // The retrieval query and the hook prompt come from the latest operator input that this
    // branch has consumed, not from the turn's raw inputs. A background notification or a
    // branch message still reaches the model, but it cannot replace the operator's question;
    // a turn woken after the operator's turn therefore reuses that question. Consumption and
    // the absence of a deletion are facts about the input, so no text has to be classified.
    let boundary = compaction_boundary(timeline, through).await?;
    let operator = latest_operator_input(timeline, through, boundary.as_ref()).await?;
    let query = match &operator {
        Some(input) => operator_prompt(&input.content),
        None => imported_operator_prompt(timeline, through, boundary.as_ref(), owned_scopes, store)
            .await?
            .unwrap_or_default(),
    };
    let input_id = operator.as_ref().map(|input| input.id.clone());
    let step_floor = previous_model_start(timeline, through)
        .await?
        .map_or(start, |previous| previous.max(start));
    let fresh_in_step = operator
        .as_ref()
        .is_some_and(|input| input.consumed > step_floor);
    let media = if all {
        media_content(timeline, through, &consumed_ids).await?
    } else {
        operator.map(|input| input.content).unwrap_or_default()
    };
    let limit_reached = if consumed_ids.is_empty() {
        None
    } else {
        provider_round_limit(timeline, turn, through, &consumed_ids).await?
    };
    Ok(AcceptedContent {
        media,
        query,
        input_id,
        fresh_in_step,
        limit_reached,
    })
}

struct CompactionBoundary {
    retain_from: u64,
    pinned: HashSet<String>,
}

/// The latest completed compaction decides which inputs are still in the visible history.
/// Inputs before its cut are gone unless they were pinned into the replacement.
async fn compaction_boundary(
    timeline: &Timeline,
    through: u64,
) -> Result<Option<CompactionBoundary>, RpcError> {
    let page = timeline
        .query(latest(
            through,
            super::facts::and(vec![
                super::facts::equal("kind", json!("context/compaction")),
                super::facts::equal("data.status", json!("completed")),
            ]),
        )?)
        .await?;
    let QueryOutput::Events { events } = page.result else {
        return Err(RpcError::invalid("Missing compaction result"));
    };
    let Some(event) = events.first() else {
        return Ok(None);
    };
    let EventKind::ContextCompaction(data) = &event.event.kind else {
        return Err(RpcError::invalid("Invalid compaction source"));
    };
    let ContextCompactionResult::Completed {
        retain_from,
        pinned_inputs,
        ..
    } = &data.outcome
    else {
        return Ok(None);
    };
    let page = timeline
        .query(latest(
            through,
            super::facts::one_of("id", json!([retain_from])),
        )?)
        .await?;
    let QueryOutput::Events { events } = page.result else {
        return Err(RpcError::invalid("Missing compaction boundary"));
    };
    let Some(retain) = events.first() else {
        return Ok(None);
    };
    Ok(Some(CompactionBoundary {
        retain_from: retain.event.sequence,
        pinned: pinned_inputs
            .as_deref()
            .unwrap_or_default()
            .iter()
            .cloned()
            .collect(),
    }))
}

/// Inputs consumed on this branch in consumption order. A queued message can be consumed after
/// a later steer, so message creation order is not enough. Only a user input that is not a
/// native scheduler wake is an operator input; deleted inputs are skipped.
async fn operator_inputs(
    timeline: &Timeline,
    through: u64,
    after: Option<u64>,
    boundary: Option<&CompactionBoundary>,
    direction: &str,
    limit: usize,
) -> Result<Vec<OperatorInput>, RpcError> {
    let mut filters = vec![super::facts::equal("kind", json!("input/consumed"))];
    if let Some(after) = after {
        filters.push(json!({
            "op":"compare",
            "left":super::facts::field("position.sequence"),
            "comparison":"gt",
            "right":{"kind":"value","value":after}
        }));
    }
    if let Some(boundary) = boundary {
        let mut visible = vec![json!({
            "op":"compare",
            "left":super::facts::field("position.sequence"),
            "comparison":"ge",
            "right":{"kind":"value","value":boundary.retain_from}
        })];
        if !boundary.pinned.is_empty() {
            visible.push(super::facts::one_of(
                "data.input_id",
                json!(boundary.pinned.iter().collect::<Vec<_>>()),
            ));
        }
        filters.push(json!({"op":"or","conditions":visible}));
    }
    let mut query: TimelineQuery = serde_json::from_value(json!({
        "scope":"branch","through":through,"include_publishing":true,
        "query":{"filter":super::facts::and(filters),
            "order_by":[{"key":{"kind":"position"},"direction":direction}],"select":{"kind":"events"}},
        "page":{"limit":128}
    }))
    .map_err(|_| RpcError::invalid("Invalid consumed input query"))?;
    let mut scanned = 0usize;
    let mut found = Vec::new();
    loop {
        let page = timeline.query(query.clone()).await?;
        let QueryOutput::Events { events } = page.result else {
            return Err(RpcError::invalid("Missing consumed input result"));
        };
        let next = page.next;
        let consumed: Vec<(String, u64)> = events
            .iter()
            .filter_map(|event| match &event.event.kind {
                EventKind::InputConsumed(data) => {
                    Some((data.input_id.clone(), event.event.sequence))
                }
                _ => None,
            })
            .collect();
        if consumed.is_empty() {
            break;
        }
        let count = consumed.len();
        let ids: Vec<String> = consumed.iter().map(|(id, _)| id.clone()).collect();
        let mut messages: HashMap<String, InputMessageData> = HashMap::new();
        let mut mquery = latest(
            through,
            super::facts::and(vec![
                super::facts::equal("kind", json!("input/message")),
                json!({"op":"present","value":super::facts::field("data.user")}),
                super::facts::one_of("id", json!(ids)),
            ]),
        )?;
        mquery.page.as_mut().expect("paged message query").limit =
            std::num::NonZeroU64::new(ids.len() as u64).unwrap();
        let page = timeline.query(mquery).await?;
        let QueryOutput::Events { events } = page.result else {
            return Err(RpcError::invalid("Missing operator input result"));
        };
        for event in events {
            if let EventKind::InputMessage(input) = &event.event.kind {
                messages.insert(event.event.id.clone(), input.clone());
            }
        }
        let mut dquery = latest(
            through,
            super::facts::and(vec![
                super::facts::equal("kind", json!("input/deleted")),
                super::facts::one_of("data.input_id", json!(ids)),
            ]),
        )?;
        dquery.page.as_mut().expect("paged deleted query").limit =
            std::num::NonZeroU64::new(ids.len() as u64).unwrap();
        let page = timeline.query(dquery).await?;
        let QueryOutput::Events { events } = page.result else {
            return Err(RpcError::invalid("Missing deleted input result"));
        };
        let deleted: HashSet<String> = events
            .iter()
            .filter_map(|event| match &event.event.kind {
                EventKind::InputDeleted(data) => Some(data.input_id.clone()),
                _ => None,
            })
            .collect();
        for (id, sequence) in consumed {
            if deleted.contains(&id) {
                continue;
            }
            let Some(input) = messages.remove(&id) else {
                continue;
            };
            if !is_operator_input(&input) {
                continue;
            }
            let Some(user) = input.user else {
                continue;
            };
            found.push(OperatorInput {
                id,
                content: user.content,
                consumed: sequence,
            });
            if found.len() >= limit {
                return Ok(found);
            }
        }
        scanned += count;
        if scanned > 8192 {
            if next.is_some() {
                return Err(RpcError::service(
                    "scan_truncated",
                    "Consumed input scan exceeded its fixed budget",
                ));
            }
            break;
        }
        let Some(next) = next else {
            break;
        };
        query.page.as_mut().expect("paged consumed query").after = Some(next);
    }
    Ok(found)
}

pub(crate) async fn latest_operator_is_pinned(
    timeline: &Timeline,
    through: u64,
    pins: &[String],
) -> Result<bool, RpcError> {
    Ok(latest_operator_input(timeline, through, None)
        .await?
        .is_some_and(|input| pins.contains(&input.id)))
}

async fn latest_operator_input(
    timeline: &Timeline,
    through: u64,
    boundary: Option<&CompactionBoundary>,
) -> Result<Option<OperatorInput>, RpcError> {
    Ok(
        operator_inputs(timeline, through, None, boundary, "descending", 1)
            .await?
            .into_iter()
            .next(),
    )
}

/// The last model step before this frame. The first step of a turn starts at the turn boundary;
/// a consumed operator input after that boundary is fresh for this step. A replacement frame
/// after a cancelled first step sees its `step/model-start` and therefore does not re-run the
/// old question's prompt hooks.
async fn previous_model_start(timeline: &Timeline, through: u64) -> Result<Option<u64>, RpcError> {
    let page = timeline
        .query(latest(
            through,
            super::facts::and(vec![
                super::facts::equal("kind", json!("step/model-start")),
                json!({"op":"compare","left":super::facts::field("position.sequence"),"comparison":"lt","right":{"kind":"value","value":through}}),
            ]),
        )?)
        .await?;
    let QueryOutput::Events { events } = page.result else {
        return Err(RpcError::invalid("Missing previous model start result"));
    };
    Ok(events.first().map(|event| event.event.sequence))
}

fn is_native_scheduler_submission(value: &str) -> bool {
    value.starts_with("wakeup:") || value.starts_with("scheduler:")
}

pub(crate) fn is_operator_input(input: &InputMessageData) -> bool {
    if input.user.is_none()
        || input
            .submission_id
            .as_deref()
            .is_some_and(is_native_scheduler_submission)
    {
        return false;
    }
    !input.blocks.iter().any(|block| {
        matches!(block, InputBlock::Raw { text, .. }
            if dim_agent_types::markup::element(text) == Some("dim-scheduler"))
    })
}

/// The operator's own words: a text block after the first one can be runtime context a
/// capability injected into the same input, which never becomes a retrieval query.
fn operator_prompt(content: &[ContentBlock]) -> String {
    content
        .iter()
        .enumerate()
        .filter_map(|(index, block)| match block {
            ContentBlock::Text { text }
                if !dim_agent_types::markup::runtime_context(index, text) =>
            {
                Some(text.as_str())
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A migrated generation has not consumed a native operator input yet; its latest imported
/// operator message is the effective question until one arrives.
async fn imported_operator_prompt(
    timeline: &Timeline,
    through: u64,
    boundary: Option<&CompactionBoundary>,
    owned_scopes: &[OwnedScope],
    store: Option<&Arc<dyn TimelineStore>>,
) -> Result<Option<String>, RpcError> {
    let page = timeline
        .query(latest(
            through,
            super::facts::equal("kind", json!("deepchat/history-sealed")),
        )?)
        .await?;
    let QueryOutput::Events { events } = page.result else {
        return Err(RpcError::invalid("Missing imported history seal"));
    };
    let Some(seal) = events.first() else {
        return Ok(None);
    };
    let EventKind::Extension(seal) = &seal.event.kind else {
        return Err(RpcError::invalid("Invalid imported history seal"));
    };
    let seal_data = seal.data();
    if seal_data.get("sourceKind").and_then(Value::as_str) == Some("native-fork") {
        // A desktop fork copies another session's prefix. It has no operator input of its own.
        return Ok(None);
    }
    let seal = import_seal(seal_data)?;
    let message_prefix = format!("history:{}:", seal.migration_id);
    let restore_prefix = format!("history:restore:{}:", seal.migration_id);
    let summary = format!("history:{}:summary", seal.migration_id);
    let mut query: TimelineQuery = serde_json::from_value(json!({
        "scope":"branch","through":through,"include_publishing":true,
        "query":{"filter":super::facts::equal("kind", json!("history-import/messages")),
            "order_by":[{"key":{"kind":"position"},"direction":"descending"}],"select":{"kind":"events"}},
        "page":{"limit":64}
    }))
    .map_err(|_| RpcError::invalid("Invalid imported input query"))?;
    let mut scanned = 0usize;
    let mut provenance: Option<Arc<ImportProvenance>> = None;
    let mut best: Option<ImportedPick> = None;
    let owned: HashMap<(String, String), u64> = owned_scopes
        .iter()
        .map(|scope| {
            (
                (scope.session_id.clone(), scope.branch_id.clone()),
                scope.generation,
            )
        })
        .collect();
    loop {
        let page = timeline.query(query.clone()).await?;
        let QueryOutput::Events { events } = page.result else {
            return Err(RpcError::invalid("Missing imported input result"));
        };
        let next = page.next;
        for event in events {
            scanned += 1;
            if let Some(boundary) = boundary {
                if event.event.sequence < boundary.retain_from {
                    continue;
                }
            }
            let EventKind::Extension(extension) = &event.event.kind else {
                continue;
            };
            let source = extension
                .data()
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or("");
            if source == summary {
                // The summary cursor is newer than any older imported user text; nothing after
                // it is an operator question.
                return embedded_prompt(store, best).await;
            }
            if !source.starts_with(&message_prefix) && !source.starts_with(&restore_prefix) {
                // Older generations are outside the latest seal.
                break;
            }
            if provenance.is_none() {
                provenance = Some(imported_provenance(timeline, &seal).await?);
            }
            let imported = provenance
                .as_ref()
                .expect("imported provenance was resolved");
            if imported.fork {
                return Ok(None);
            }
            let index = if let Some(index) = source
                .strip_prefix(&message_prefix)
                .and_then(|index| index.parse::<usize>().ok())
            {
                Some(index)
            } else {
                source.strip_prefix(&restore_prefix).and_then(|hash| {
                    imported
                        .messages
                        .iter()
                        .position(|message| message_hash(&message.id) == hash)
                })
            };
            let Some(index) = index else {
                return Err(RpcError::service(
                    "storage_failed",
                    "Imported history source cannot be resolved",
                ));
            };
            let operator = extension
                .data()
                .get("operator")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            if !operator {
                continue;
            }
            let raw = imported.messages.get(index).ok_or_else(|| {
                RpcError::service("storage_failed", "Imported history source row is missing")
            })?;
            if raw.role != "user" {
                continue;
            }
            if imported.unconsumed_message_ids.contains(&raw.id) {
                continue;
            }
            let current = snapshot_text(raw).ok_or_else(|| {
                RpcError::service(
                    "storage_failed",
                    "Imported history source content is invalid",
                )
            })?;
            let metadata: Value = serde_json::from_str(&raw.metadata).map_err(|_| {
                RpcError::service(
                    "storage_failed",
                    "Imported history source metadata is invalid",
                )
            })?;
            if imported_scheduler_metadata(&metadata) {
                continue;
            }
            let is_fork = raw.id.starts_with("dim-fork:");
            let Some(origin) = source_origin(&metadata)? else {
                if !is_fork {
                    consider(&mut best, ImportedPick::untraced(0, index, current));
                }
                continue;
            };
            let Some(generation) = owned
                .get(&(origin.session_id.clone(), origin.branch_id.clone()))
                .copied()
            else {
                continue;
            };
            let store = store.ok_or_else(|| {
                RpcError::service(
                    "storage_failed",
                    "Imported history source store is unavailable",
                )
            })?;
            let lookup = source_lookup(store, &origin, &seal.product_session_id, &raw.id).await?;
            match lookup {
                SourceLookup::Excluded => {}
                SourceLookup::Untraced => {
                    consider(&mut best, ImportedPick::untraced(0, index, current));
                }
                SourceLookup::Operator(input) => {
                    let original = operator_prompt(&input.content);
                    consider(
                        &mut best,
                        ImportedPick::operator(
                            generation,
                            input.consumed,
                            index,
                            origin,
                            input,
                            current,
                            original,
                        )
                        .with_raw(raw.content.clone()),
                    );
                }
            }
        }
        if scanned > 4096 {
            if next.is_some() {
                return Err(RpcError::service(
                    "scan_truncated",
                    "Imported input scan exceeded its fixed budget",
                ));
            }
            break;
        }
        let Some(next) = next else {
            break;
        };
        query.page.as_mut().expect("paged imported query").after = Some(next);
    }
    embedded_prompt(store, best).await
}

struct ImportedPick {
    key: (u64, u64, usize),
    kind: ImportedKind,
}

enum ImportedKind {
    Untraced(String),
    Operator {
        origin: SourceOrigin,
        input: SourceInput,
        current: String,
        original: String,
        raw_content: String,
    },
}

impl ImportedPick {
    fn untraced(generation: u64, index: usize, text: String) -> Self {
        Self {
            key: (generation, index as u64, index),
            kind: ImportedKind::Untraced(text),
        }
    }

    fn operator(
        generation: u64,
        consumed: u64,
        index: usize,
        origin: SourceOrigin,
        input: SourceInput,
        current: String,
        original: String,
    ) -> Self {
        Self {
            key: (generation, consumed, index),
            kind: ImportedKind::Operator {
                origin,
                input,
                current,
                original,
                raw_content: String::new(),
            },
        }
    }

    fn with_raw(mut self, raw_content: String) -> Self {
        if let ImportedKind::Operator {
            raw_content: value, ..
        } = &mut self.kind
        {
            *value = raw_content;
        }
        self
    }
}

fn consider(best: &mut Option<ImportedPick>, candidate: ImportedPick) {
    if best.as_ref().is_none_or(|value| candidate.key > value.key) {
        *best = Some(candidate);
    }
}

async fn embedded_prompt(
    store: Option<&Arc<dyn TimelineStore>>,
    best: Option<ImportedPick>,
) -> Result<Option<String>, RpcError> {
    let Some(best) = best else {
        return Ok(None);
    };
    match best.kind {
        ImportedKind::Untraced(text) => Ok(Some(text)),
        ImportedKind::Operator {
            origin,
            input,
            current,
            original,
            raw_content,
        } => {
            if original == current {
                return Ok(Some(original));
            }
            let Some(store) = store else {
                return Ok(Some(current));
            };
            let Some(submission_id) = input.submission_id.as_deref() else {
                return Ok(Some(current));
            };
            let Some(shown) = source_representation(store, &origin, submission_id).await? else {
                return Ok(Some(current));
            };
            let Ok(visible) = serde_json::from_str::<Value>(&raw_content) else {
                return Ok(Some(current));
            };
            if shown == visible {
                Ok(Some(original))
            } else {
                Ok(Some(current))
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportSnapshot {
    format_version: u64,
    product_session_id: String,
    #[serde(default)]
    source: Value,
    #[serde(default)]
    messages: Vec<ImportSnapshotMessage>,
    #[serde(default)]
    pending_inputs: Vec<ImportPendingInput>,
    #[serde(default)]
    excluded_context_message_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportPendingInput {
    #[serde(default)]
    state: String,
    #[serde(default)]
    consumed_at: Option<u64>,
    #[serde(default)]
    message_ids: Vec<String>,
}

#[derive(Deserialize)]
struct ImportSnapshotMessage {
    id: String,
    role: String,
    #[serde(default)]
    content: String,
    #[serde(default)]
    metadata: String,
}

struct ImportProvenance {
    fork: bool,
    product_session_id: String,
    messages: Vec<ImportSnapshotMessage>,
    unconsumed_message_ids: HashSet<String>,
}

#[derive(Clone)]
struct ImportSeal {
    migration_id: String,
    product_session_id: String,
    digest: String,
    chunks: u64,
    messages: usize,
    source_kind: Option<String>,
}

fn import_seal(data: &Value) -> Result<ImportSeal, RpcError> {
    let migration_id = data
        .get("migrationId")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| RpcError::service("storage_failed", "Imported history seal is invalid"))?;
    let product_session_id = data
        .get("productSessionId")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| RpcError::service("storage_failed", "Imported history seal is invalid"))?;
    let digest = data
        .get("digest")
        .and_then(Value::as_str)
        .filter(|value| value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .ok_or_else(|| RpcError::service("storage_failed", "Imported history seal is invalid"))?;
    let chunks = data.get("chunks").and_then(Value::as_u64).unwrap_or(0);
    if !(1..=2048).contains(&chunks) {
        return Err(RpcError::service(
            "storage_failed",
            "Imported history seal is invalid",
        ));
    }
    let messages = data
        .get("messages")
        .and_then(Value::as_u64)
        .ok_or_else(|| RpcError::service("storage_failed", "Imported history seal is invalid"))?
        as usize;
    Ok(ImportSeal {
        migration_id: migration_id.to_owned(),
        product_session_id: product_session_id.to_owned(),
        digest: digest.to_owned(),
        chunks,
        messages,
        source_kind: data
            .get("sourceKind")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}

fn import_provenance_from_parts(
    parts: impl IntoIterator<Item = (u64, String, Option<String>)>,
    seal: &ImportSeal,
) -> Result<ImportProvenance, RpcError> {
    let mut found = BTreeMap::new();
    for (index, payload, checksum) in parts {
        if checksum.as_deref() != Some(payload_hash(&payload).as_str())
            || found.insert(index, payload).is_some()
        {
            return Err(RpcError::service(
                "storage_failed",
                "Imported history chunk integrity check failed",
            ));
        }
    }
    if found.len() != seal.chunks as usize || found.keys().copied().ne(0..seal.chunks) {
        return Err(RpcError::service(
            "storage_failed",
            "Imported history chunks are incomplete",
        ));
    }
    let payload = found.values().map(String::as_str).collect::<String>();
    if payload_hash(&payload) != seal.digest {
        return Err(RpcError::service(
            "storage_failed",
            "Imported history digest mismatch",
        ));
    }
    let snapshot = serde_json::from_str::<ImportSnapshot>(&payload)
        .map_err(|_| RpcError::service("storage_failed", "Imported history snapshot is invalid"))?;
    if snapshot.format_version != 1
        || snapshot.product_session_id != seal.product_session_id
        || snapshot.messages.len() != seal.messages
    {
        return Err(RpcError::service(
            "storage_failed",
            "Imported history snapshot is invalid",
        ));
    }
    let fork = seal.source_kind.as_deref() == Some("native-fork")
        || snapshot.source.get("kind").and_then(Value::as_str) == Some("native-fork");
    let mut unconsumed = snapshot
        .excluded_context_message_ids
        .into_iter()
        .collect::<HashSet<_>>();
    let mut consumed = HashSet::new();
    for input in snapshot.pending_inputs {
        if input.consumed_at.is_some() || input.state == "consumed" {
            consumed.extend(input.message_ids);
        } else {
            unconsumed.extend(input.message_ids);
        }
    }
    unconsumed.retain(|id| !consumed.contains(id));
    Ok(ImportProvenance {
        fork,
        product_session_id: snapshot.product_session_id,
        messages: snapshot.messages,
        unconsumed_message_ids: unconsumed,
    })
}

struct SourceOrigin {
    session_id: String,
    branch_id: String,
    event_id: String,
    _sequence: u64,
}

struct SourceInput {
    content: Vec<ContentBlock>,
    consumed: u64,
    submission_id: Option<String>,
}

enum SourceLookup {
    /// The source event proves this row was not an operator input.
    Excluded,
    /// The row reaches an original seal whose source row had no `dim` identity.
    Untraced,
    /// A real consumed operator input.
    Operator(SourceInput),
}

fn message_hash(id: &str) -> String {
    format!("{:x}", Sha256::digest(id.as_bytes()))
}

fn snapshot_text(message: &ImportSnapshotMessage) -> Option<String> {
    match serde_json::from_str::<Value>(&message.content) {
        Ok(Value::Object(value)) => Some(
            value
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        ),
        Ok(Value::String(text)) => Some(text),
        _ => None,
    }
}

fn source_origin(metadata: &Value) -> Result<Option<SourceOrigin>, RpcError> {
    let Some(object) = metadata.as_object() else {
        return Err(RpcError::service(
            "storage_failed",
            "Imported history source metadata is invalid",
        ));
    };
    let Some(dim) = object.get("dim") else {
        return Ok(None);
    };
    let Some(dim) = dim.as_object() else {
        return Err(RpcError::service(
            "storage_failed",
            "Imported history source identity is incomplete",
        ));
    };
    let source = match dim.get("source") {
        Some(source) => source.as_object().ok_or_else(|| {
            RpcError::service(
                "storage_failed",
                "Imported history source identity is incomplete",
            )
        })?,
        None => dim,
    };
    let text = |key: &str| {
        source
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| {
                RpcError::service(
                    "storage_failed",
                    "Imported history source identity is incomplete",
                )
            })
    };
    let sequence = source
        .get("sequence")
        .and_then(|value| value.as_u64().or_else(|| value.as_str()?.parse().ok()))
        .ok_or_else(|| {
            RpcError::service(
                "storage_failed",
                "Imported history source identity is incomplete",
            )
        })?;
    Ok(Some(SourceOrigin {
        session_id: text("sessionId")?,
        branch_id: text("branchId")?,
        event_id: text("eventId")?,
        _sequence: sequence,
    }))
}

async fn source_lookup(
    store: &Arc<dyn TimelineStore>,
    origin: &SourceOrigin,
    expected_product_session_id: &str,
    raw_id: &str,
) -> Result<SourceLookup, RpcError> {
    let key = TimelineKey {
        session_id: origin.session_id.clone(),
        branch_id: origin.branch_id.clone(),
    };
    let head = store
        .head(&key)
        .await
        .map_err(|_| RpcError::service("storage_failed", "Unable to read imported source head"))?;
    if head == 0 {
        return Err(RpcError::service(
            "storage_failed",
            "Imported history source is unavailable",
        ));
    }
    let scope = TimelineReadScope {
        key: key.clone(),
        through: head,
        segments: vec![TimelineReadSegment {
            branch_id: key.branch_id.clone(),
            from: 1,
            through: head,
            stored_through: head,
            tail: Vec::new(),
        }],
    };
    let query: QuerySpec = serde_json::from_value(json!({
        "filter": super::facts::equal("id", json!(origin.event_id)),
        "select": {"kind":"events"}
    }))
    .map_err(|_| RpcError::invalid("Invalid source event query"))?;
    let result = store
        .query(
            &scope,
            &query,
            Some(&QueryPage {
                limit: NonZeroU64::new(1).unwrap(),
                after: None,
            }),
        )
        .await
        .map_err(|_| RpcError::service("storage_failed", "Unable to read imported source event"))?;
    let QueryOutput::Events { events } = result.result else {
        return Err(RpcError::service(
            "storage_failed",
            "Unable to read imported source event",
        ));
    };
    let Some(event) = events.first() else {
        return Err(RpcError::service(
            "storage_failed",
            "Imported history source event is missing",
        ));
    };
    let (input, input_id) = match &event.event.kind {
        EventKind::InputApplied(data) => (None, data.input_id.clone()),
        EventKind::InputConsumed(data) => (None, data.input_id.clone()),
        EventKind::InputMessage(_) => (Some(event.event.clone()), event.event.id.clone()),
        EventKind::Extension(extension) if extension.name() == "history-sealed" => {
            return sealed_source(
                store,
                origin,
                event.event.sequence,
                extension.data(),
                expected_product_session_id,
                raw_id,
            )
            .await;
        }
        _ => {
            return Err(RpcError::service(
                "storage_failed",
                "Imported history source event is not an input",
            ));
        }
    };
    let input = if let Some(event) = input {
        match &event.kind {
            EventKind::InputMessage(input) => input.clone(),
            _ => {
                return Err(RpcError::service(
                    "storage_failed",
                    "Imported history source input is invalid",
                ));
            }
        }
    } else {
        let query: QuerySpec = serde_json::from_value(json!({
            "filter": super::facts::equal("id", json!(input_id)),
            "select": {"kind":"events"}
        }))
        .map_err(|_| RpcError::invalid("Invalid source input query"))?;
        let result = store
            .query(
                &scope,
                &query,
                Some(&QueryPage {
                    limit: NonZeroU64::new(1).unwrap(),
                    after: None,
                }),
            )
            .await
            .map_err(|_| {
                RpcError::service("storage_failed", "Unable to read imported source input")
            })?;
        let QueryOutput::Events { events } = result.result else {
            return Err(RpcError::service(
                "storage_failed",
                "Unable to read imported source input",
            ));
        };
        let Some(input_event) = events.first() else {
            return Err(RpcError::service(
                "storage_failed",
                "Imported history source input is missing",
            ));
        };
        match &input_event.event.kind {
            EventKind::InputMessage(input) => input.clone(),
            _ => {
                return Err(RpcError::service(
                    "storage_failed",
                    "Imported history source input is invalid",
                ));
            }
        }
    };
    if !is_operator_input(&input) {
        return Ok(SourceLookup::Excluded);
    }
    let Some(user) = &input.user else {
        return Ok(SourceLookup::Excluded);
    };
    let deleted_query: QuerySpec = serde_json::from_value(json!({
        "filter": super::facts::and(vec![
            super::facts::equal("kind", json!("input/deleted")),
            super::facts::equal("data.input_id", json!(input_id)),
        ]),
        "select": {"kind":"events"}
    }))
    .map_err(|_| RpcError::invalid("Invalid source deletion query"))?;
    let deleted = store
        .query(
            &scope,
            &deleted_query,
            Some(&QueryPage {
                limit: NonZeroU64::new(1).unwrap(),
                after: None,
            }),
        )
        .await
        .map_err(|_| {
            RpcError::service("storage_failed", "Unable to read imported source deletion")
        })?;
    let QueryOutput::Events { events } = deleted.result else {
        return Err(RpcError::service(
            "storage_failed",
            "Unable to read imported source deletion",
        ));
    };
    if !events.is_empty() {
        return Ok(SourceLookup::Excluded);
    }
    let consumed_query: QuerySpec = serde_json::from_value(json!({
        "filter": super::facts::and(vec![
            super::facts::equal("kind", json!("input/consumed")),
            super::facts::equal("data.input_id", json!(input_id)),
        ]),
        "select": {"kind":"events"}
    }))
    .map_err(|_| RpcError::invalid("Invalid source consumption query"))?;
    let consumed = store
        .query(
            &scope,
            &consumed_query,
            Some(&QueryPage {
                limit: NonZeroU64::new(64).unwrap(),
                after: None,
            }),
        )
        .await
        .map_err(|_| {
            RpcError::service(
                "storage_failed",
                "Unable to read imported source consumption",
            )
        })?;
    let QueryOutput::Events { events } = consumed.result else {
        return Err(RpcError::service(
            "storage_failed",
            "Unable to read imported source consumption",
        ));
    };
    let Some(consumed) = events.iter().map(|event| event.event.sequence).max() else {
        return Ok(SourceLookup::Excluded);
    };
    Ok(SourceLookup::Operator(SourceInput {
        content: user.content.clone(),
        consumed,
        submission_id: input.submission_id.clone(),
    }))
}

async fn sealed_source(
    store: &Arc<dyn TimelineStore>,
    origin: &SourceOrigin,
    through: u64,
    data: &Value,
    expected_product_session_id: &str,
    raw_id: &str,
) -> Result<SourceLookup, RpcError> {
    let seal = import_seal(data)?;
    if seal.product_session_id != expected_product_session_id {
        return Err(RpcError::service(
            "storage_failed",
            "Imported history source belongs to another product session",
        ));
    }
    if seal.source_kind.as_deref() == Some("native-fork") {
        return Ok(SourceLookup::Excluded);
    }
    let key = TimelineKey {
        session_id: origin.session_id.clone(),
        branch_id: origin.branch_id.clone(),
    };
    let scope = TimelineReadScope {
        key: key.clone(),
        through,
        segments: vec![TimelineReadSegment {
            branch_id: key.branch_id.clone(),
            from: 1,
            through,
            stored_through: through,
            tail: Vec::new(),
        }],
    };
    let provenance = imported_provenance_from_store(store, &scope, &seal).await?;
    if provenance.product_session_id != expected_product_session_id {
        return Err(RpcError::service(
            "storage_failed",
            "Imported history source belongs to another product session",
        ));
    }
    if provenance.fork {
        return Ok(SourceLookup::Excluded);
    }
    if provenance.unconsumed_message_ids.contains(raw_id) {
        return Ok(SourceLookup::Excluded);
    }
    let row = provenance
        .messages
        .iter()
        .find(|message| message.id == raw_id)
        .ok_or_else(|| {
            RpcError::service(
                "storage_failed",
                "Imported history source row is missing from its seal",
            )
        })?;
    if row.role != "user" {
        return Err(RpcError::service(
            "storage_failed",
            "Imported history source row is invalid",
        ));
    }
    let _ = snapshot_text(row).ok_or_else(|| {
        RpcError::service(
            "storage_failed",
            "Imported history source content is invalid",
        )
    })?;
    let metadata: Value = serde_json::from_str(&row.metadata).map_err(|_| {
        RpcError::service(
            "storage_failed",
            "Imported history source metadata is invalid",
        )
    })?;
    if metadata.as_object().is_none() {
        return Err(RpcError::service(
            "storage_failed",
            "Imported history source metadata is invalid",
        ));
    }
    if row.id.starts_with("dim-fork:") || imported_scheduler_metadata(&metadata) {
        return Ok(SourceLookup::Excluded);
    }
    if source_origin(&metadata)?.is_some() {
        return Err(RpcError::service(
            "storage_failed",
            "Imported history source identity was masked",
        ));
    }
    Ok(SourceLookup::Untraced)
}

async fn source_representation(
    store: &Arc<dyn TimelineStore>,
    origin: &SourceOrigin,
    submission_id: &str,
) -> Result<Option<Value>, RpcError> {
    let key = TimelineKey {
        session_id: origin.session_id.clone(),
        branch_id: origin.branch_id.clone(),
    };
    let head = match store.head(&key).await {
        Ok(head) if head > 0 => head,
        _ => return Ok(None),
    };
    let scope = TimelineReadScope {
        key: key.clone(),
        through: head,
        segments: vec![TimelineReadSegment {
            branch_id: key.branch_id.clone(),
            from: 1,
            through: head,
            stored_through: head,
            tail: Vec::new(),
        }],
    };
    let query: QuerySpec = serde_json::from_value(json!({
        "filter": super::facts::and(vec![
            super::facts::extension("input-representation"),
            super::facts::equal("data.submissionId", json!(submission_id)),
        ]),
        "select": {"kind":"events"}
    }))
    .map_err(|_| RpcError::invalid("Invalid source representation query"))?;
    let result = match store
        .query(
            &scope,
            &query,
            Some(&QueryPage {
                limit: NonZeroU64::new(1).unwrap(),
                after: None,
            }),
        )
        .await
    {
        Ok(result) => result,
        Err(_) => return Ok(None),
    };
    let QueryOutput::Events { events } = result.result else {
        return Ok(None);
    };
    let Some(event) = events.first() else {
        return Ok(None);
    };
    let EventKind::Extension(extension) = &event.event.kind else {
        return Ok(None);
    };
    Ok(extension.data().get("content").cloned())
}

const IMPORT_PROVENANCE_MAX_ENTRIES: usize = 8;
const IMPORT_PROVENANCE_MAX_BYTES: usize = 16 * 1024 * 1024;

struct CachedImportProvenance {
    provenance: Arc<ImportProvenance>,
    bytes: usize,
    used: u64,
}

struct ImportProvenanceCache {
    entries: HashMap<String, CachedImportProvenance>,
    bytes: usize,
    tick: u64,
    max_entries: usize,
    max_bytes: usize,
}

impl ImportProvenanceCache {
    fn new(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            bytes: 0,
            tick: 0,
            max_entries: max_entries.max(1),
            max_bytes,
        }
    }

    fn get(&mut self, migration_id: &str) -> Option<Arc<ImportProvenance>> {
        self.tick = self.tick.wrapping_add(1);
        let used = self.tick;
        let entry = self.entries.get_mut(migration_id)?;
        entry.used = used;
        Some(entry.provenance.clone())
    }

    fn insert(&mut self, migration_id: String, provenance: Arc<ImportProvenance>) {
        self.remove(&migration_id);
        let bytes = import_provenance_bytes(&provenance).saturating_add(migration_id.len());
        if bytes > self.max_bytes {
            return;
        }
        while self.entries.len() >= self.max_entries
            || self.bytes.saturating_add(bytes) > self.max_bytes
        {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            self.remove(&oldest);
        }
        self.tick = self.tick.wrapping_add(1);
        self.bytes = self.bytes.saturating_add(bytes);
        self.entries.insert(
            migration_id,
            CachedImportProvenance {
                provenance,
                bytes,
                used: self.tick,
            },
        );
    }

    fn remove(&mut self, migration_id: &str) {
        if let Some(entry) = self.entries.remove(migration_id) {
            self.bytes = self.bytes.saturating_sub(entry.bytes);
        }
    }
}

fn import_provenance_bytes(provenance: &ImportProvenance) -> usize {
    provenance
        .messages
        .iter()
        .map(|message| {
            std::mem::size_of::<ImportSnapshotMessage>()
                + message.id.len()
                + message.role.len()
                + message.content.len()
                + message.metadata.len()
        })
        .sum::<usize>()
        .saturating_add(std::mem::size_of::<ImportProvenance>())
}

static IMPORT_PROVENANCE: OnceLock<Mutex<ImportProvenanceCache>> = OnceLock::new();

/// Old seals did not carry per-message operator provenance. Read their chunks once, derive the
/// copied/scheduler facts, and cache only that small immutable map (not memory content). The
/// process-wide cache is bounded by entry count and retained bytes; a miss rebuilds from chunks.
async fn imported_provenance(
    timeline: &Timeline,
    seal: &ImportSeal,
) -> Result<Arc<ImportProvenance>, RpcError> {
    let cache = IMPORT_PROVENANCE.get_or_init(|| {
        Mutex::new(ImportProvenanceCache::new(
            IMPORT_PROVENANCE_MAX_ENTRIES,
            IMPORT_PROVENANCE_MAX_BYTES,
        ))
    });
    imported_provenance_with_cache(timeline, seal, cache).await
}

fn payload_hash(payload: &str) -> String {
    format!("{:x}", Sha256::digest(payload.as_bytes()))
}

async fn imported_provenance_with_cache(
    timeline: &Timeline,
    seal: &ImportSeal,
    cache: &Mutex<ImportProvenanceCache>,
) -> Result<Arc<ImportProvenance>, RpcError> {
    let cache_key = format!("{}:{}", seal.migration_id, seal.digest);
    if let Some(cached) = cache
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&cache_key)
    {
        return Ok(cached);
    }
    let events = super::facts::events(
        timeline,
        super::facts::and(vec![
            super::facts::extension("history-chunk"),
            super::facts::equal("data.migrationId", json!(seal.migration_id)),
        ]),
    )
    .await?;
    let parts = events.into_iter().filter_map(|event| {
        let EventKind::Extension(extension) = &event.kind else {
            return None;
        };
        let index = extension.data().get("index").and_then(Value::as_u64)?;
        let payload = extension.data().get("payload").and_then(Value::as_str)?;
        let checksum = extension
            .data()
            .get("checksum")
            .and_then(Value::as_str)
            .map(str::to_owned);
        Some((index, payload.to_owned(), checksum))
    });
    let provenance = Arc::new(import_provenance_from_parts(parts, seal)?);
    cache
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(cache_key, provenance.clone());
    Ok(provenance)
}

async fn imported_provenance_from_store(
    store: &Arc<dyn TimelineStore>,
    scope: &TimelineReadScope,
    seal: &ImportSeal,
) -> Result<Arc<ImportProvenance>, RpcError> {
    let cache = IMPORT_PROVENANCE.get_or_init(|| {
        Mutex::new(ImportProvenanceCache::new(
            IMPORT_PROVENANCE_MAX_ENTRIES,
            IMPORT_PROVENANCE_MAX_BYTES,
        ))
    });
    let cache_key = format!("{}:{}", seal.migration_id, seal.digest);
    if let Some(cached) = cache
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&cache_key)
    {
        return Ok(cached);
    }
    let query: QuerySpec = serde_json::from_value(json!({
        "filter": super::facts::and(vec![
            super::facts::extension("history-chunk"),
            super::facts::equal("data.migrationId", json!(seal.migration_id)),
        ]),
        "select": {"kind":"events"}
    }))
    .map_err(|_| RpcError::invalid("Invalid imported history chunk query"))?;
    let page = store
        .query(
            scope,
            &query,
            Some(&QueryPage {
                limit: NonZeroU64::new(2048).unwrap(),
                after: None,
            }),
        )
        .await
        .map_err(|_| {
            RpcError::service("storage_failed", "Unable to read imported history chunks")
        })?;
    let QueryOutput::Events { events } = page.result else {
        return Err(RpcError::service(
            "storage_failed",
            "Unable to read imported history chunks",
        ));
    };
    let parts = events.into_iter().filter_map(|event| {
        let EventKind::Extension(extension) = &event.event.kind else {
            return None;
        };
        let index = extension.data().get("index").and_then(Value::as_u64)?;
        let payload = extension.data().get("payload").and_then(Value::as_str)?;
        let checksum = extension
            .data()
            .get("checksum")
            .and_then(Value::as_str)
            .map(str::to_owned);
        Some((index, payload.to_owned(), checksum))
    });
    let provenance = Arc::new(import_provenance_from_parts(parts, seal)?);
    cache
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(cache_key, provenance.clone());
    Ok(provenance)
}

fn imported_scheduler_metadata(metadata: &Value) -> bool {
    metadata
        .pointer("/dim/nonOperator")
        .and_then(Value::as_bool)
        == Some(true)
        || metadata
            .pointer("/dim/submissionId")
            .and_then(Value::as_str)
            .is_some_and(|submission| {
                submission.starts_with("wakeup:") || submission.starts_with("scheduler:")
            })
}

/// The media frame is an input frame, not a retrieval query: it keeps the turn's consumed
/// content, including images and tool-paired blocks, exactly as the request path expects.
async fn media_content(
    timeline: &Timeline,
    through: u64,
    consumed_ids: &[String],
) -> Result<Vec<ContentBlock>, RpcError> {
    if consumed_ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut query = latest(
        through,
        super::facts::and(vec![
            super::facts::equal("kind", json!("input/message")),
            json!({"op":"or","conditions":[
                {"op":"present","value":super::facts::field("data.user")},
                {"op":"any","field":"data.blocks","condition":{"op":"and","conditions":[
                    {"op":"not","condition":{"op":"present","value":{"kind":"element","path":"key"}}},
                    {"op":"not","condition":{"op":"prefix","value":{"kind":"element","path":"text"},"prefix":"<dim-state "}},
                    {"op":"not","condition":{"op":"prefix","value":{"kind":"element","path":"text"},"prefix":"<dim-rule "}}
                ]}}
            ]}),
            super::facts::one_of("id", json!(consumed_ids)),
        ]),
    )?;
    query.page.as_mut().expect("paged input query").limit = std::num::NonZeroU64::new(128).unwrap();
    let mut found = Vec::new();
    loop {
        let page = timeline.query(query.clone()).await?;
        let QueryOutput::Events { events } = page.result else {
            return Err(RpcError::invalid("Missing accepted input result"));
        };
        for event in events {
            let EventKind::InputMessage(input) = &event.event.kind else {
                return Err(RpcError::invalid("Invalid accepted input source"));
            };
            let content = if let Some(user) = &input.user {
                user.content.clone()
            } else {
                input
                    .blocks
                    .iter()
                    .filter_map(|block| match block {
                        InputBlock::Raw {
                            text, key: None, ..
                        } if !dim_agent_capabilities::context_block::is_state_or_rule(text) => {
                            Some(ContentBlock::Text { text: text.clone() })
                        }
                        _ => None,
                    })
                    .collect()
            };
            found.push(content);
            if found.len() > 4096 {
                return Err(RpcError::invalid("Accepted input batch exceeds its bound"));
            }
        }
        let Some(next) = page.next else {
            break;
        };
        query.page.as_mut().expect("paged input query").after = Some(next);
    }
    found.reverse();
    Ok(found.into_iter().flatten().collect())
}

/// The provider round limit stays counted against the current Dim turn, never against the
/// operator input's turn.
async fn provider_round_limit(
    timeline: &Timeline,
    turn: &str,
    through: u64,
    consumed_ids: &[String],
) -> Result<Option<u64>, RpcError> {
    let capped: TimelineQuery = serde_json::from_value(json!({
        "scope":"branch", "through":through, "include_publishing":true,
        "query":{"filter":super::facts::and(vec![
            super::facts::extension("provider-round-limit"),
            json!({"op":"exists","condition":super::facts::and(vec![
                super::facts::equal("kind", json!("input/message")),
                super::facts::one_of("id", json!(consumed_ids)),
                json!({"op":"compare","left":super::facts::field("data.submission_id"),"comparison":"eq","right":{"kind":"outer","path":"data.submissionId"}}),
            ])}),
        ]),"order_by":[{"key":{"kind":"field","path":"data.limit"},"direction":"ascending"}],"select":{"kind":"events"}},
        "page":{"limit":1}
    }))
    .map_err(|_| RpcError::invalid("Invalid provider round limit query"))?;
    let QueryOutput::Events { events: caps } = timeline.query(capped).await?.result else {
        return Err(RpcError::invalid("Missing provider round limit source"));
    };
    let Some(cap) = caps.first() else {
        return Ok(None);
    };
    let EventKind::Extension(cap) = &cap.event.kind else {
        unreachable!()
    };
    let limit = cap.data()["limit"]
        .as_u64()
        .ok_or_else(|| RpcError::invalid("Invalid provider round limit"))?;
    let query: TimelineQuery = serde_json::from_value(json!({
        "scope":"branch", "through":through, "include_publishing":true,
        "query":{"filter": super::facts::and(vec![
            super::facts::equal("kind", json!("step/model-start")),
            super::facts::equal("data.turn_id", json!(turn)),
        ]), "select":{"kind":"count"}}
    }))
    .map_err(|_| RpcError::invalid("Invalid provider round query"))?;
    let QueryOutput::Count { count } = timeline.query(query).await?.result else {
        return Err(RpcError::invalid("Missing provider round count"));
    };
    Ok((count > limit).then_some(limit))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dim_agent_runtime::{
        MemoryTimelineStore, SessionConfig, Timeline, TimelineKey, TimelineStore,
    };
    use dim_agent_types::{
        EventDraft, ExtensionEvent, ImageSource, ImageSourceType, InputAppliedData,
        InputConsumedData, InputDeletedData, InputMessageData, InputMode, Message, MessageContent,
        MessagePart, ModelCallData, ModelRequest, Role, TurnStartData, UserInput,
    };

    fn text(value: &str) -> ContentBlock {
        ContentBlock::Text { text: value.into() }
    }

    fn turn(turn: &str) -> EventKind {
        EventKind::TurnStart(TurnStartData {
            turn_id: turn.into(),
        })
    }

    fn user(submission: &str, content: Vec<ContentBlock>) -> EventKind {
        user_with_mode(submission, content, InputMode::Queue)
    }

    fn user_with_mode(submission: &str, content: Vec<ContentBlock>, mode: InputMode) -> EventKind {
        EventKind::InputMessage(InputMessageData {
            submission_id: Some(submission.into()),
            user: Some(UserInput { content }),
            blocks: Vec::new(),
            mode: Some(mode),
            handover: None,
        })
    }

    fn raw(raw: &str, key: Option<&str>) -> EventKind {
        EventKind::InputMessage(InputMessageData {
            submission_id: None,
            user: None,
            blocks: vec![InputBlock::Raw {
                text: raw.into(),
                key: key.map(str::to_owned),
                retire: false,
            }],
            mode: Some(InputMode::Steer),
            handover: None,
        })
    }

    fn consumed(input: &str) -> EventKind {
        EventKind::InputConsumed(InputConsumedData {
            input_id: input.into(),
        })
    }

    fn deleted(input: &str) -> EventKind {
        EventKind::InputDeleted(InputDeletedData {
            input_id: input.into(),
        })
    }

    fn seal(source_kind: &str) -> EventKind {
        seal_with("migration", 1, Some(source_kind))
    }

    fn seal_with(migration: &str, chunks: u64, source_kind: Option<&str>) -> EventKind {
        let mut data = json!({
            "migrationId":migration,
            "productSessionId":"desktop",
            "chunks":chunks,
            "messages":test_import_messages().lock().unwrap().get(migration).copied().unwrap_or(0)
        });
        if let Some(digest) = test_import_digests()
            .lock()
            .unwrap()
            .get(migration)
            .cloned()
        {
            data["digest"] = json!(digest);
        }
        if let Some(source_kind) = source_kind {
            data["sourceKind"] = json!(source_kind);
        }
        EventKind::Extension(
            ExtensionEvent::new("deepchat", "history-sealed", data)
                .expect("seal")
                .with_context_flags(true, false),
        )
    }

    static TEST_IMPORT_DIGESTS: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    static TEST_IMPORT_MESSAGES: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();

    fn test_import_digests() -> &'static Mutex<HashMap<String, String>> {
        TEST_IMPORT_DIGESTS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    fn test_import_messages() -> &'static Mutex<HashMap<String, usize>> {
        TEST_IMPORT_MESSAGES.get_or_init(|| Mutex::new(HashMap::new()))
    }

    fn chunk(migration: &str, index: u64, payload: &Value) -> EventKind {
        let payload = payload.to_string();
        let digest = payload_hash(&payload);
        let messages = serde_json::from_str::<Value>(&payload)
            .ok()
            .and_then(|value| {
                value
                    .get("messages")
                    .and_then(Value::as_array)
                    .map(Vec::len)
            })
            .unwrap_or(0);
        test_import_digests()
            .lock()
            .unwrap()
            .insert(migration.into(), digest.clone());
        test_import_messages()
            .lock()
            .unwrap()
            .insert(migration.into(), messages);
        EventKind::Extension(
            ExtensionEvent::new(
                "deepchat",
                "history-chunk",
                json!({"migrationId":migration,"index":index,"payload":payload,"checksum":digest}),
            )
            .expect("chunk")
            .with_context_flags(true, false),
        )
    }

    fn imported_operator(
        source: &str,
        messages: Vec<Message>,
        operator: Option<bool>,
    ) -> EventKind {
        let mut data = json!({"source":source,"messages":messages});
        if let Some(operator) = operator {
            data["operator"] = json!(operator);
        }
        EventKind::Extension(
            ExtensionEvent::new("history-import", "messages", data)
                .expect("import")
                .with_context_flags(true, false),
        )
    }

    fn scheduler(submission: &str, prompt: &str) -> EventKind {
        EventKind::InputMessage(InputMessageData {
            submission_id: Some(submission.into()),
            user: Some(UserInput {
                content: vec![text(prompt)],
            }),
            blocks: vec![InputBlock::Raw {
                text: "<dim-scheduler kind=\"wakeup\">wake</dim-scheduler>".into(),
                key: None,
                retire: false,
            }],
            mode: Some(InputMode::Queue),
            handover: None,
        })
    }

    fn model_start(turn: &str) -> EventKind {
        EventKind::ModelStart(dim_agent_types::ModelStartData {
            turn_id: turn.into(),
            request_id: format!("request-{turn}"),
        })
    }

    fn model_call(turn: &str) -> EventKind {
        EventKind::ModelCall(ModelCallData {
            turn_id: turn.into(),
            request_id: format!("request-{turn}"),
            request: Arc::new(ModelRequest::new("model", "provider", Vec::new())),
            configuration: None,
            prompt: None,
            failure_chain: None,
        })
    }

    fn imported(source: &str, messages: Vec<Message>) -> EventKind {
        imported_operator(source, messages, None)
    }

    fn imported_order(
        source: &str,
        messages: Vec<Message>,
        operator: Option<bool>,
        consumed_order: u64,
    ) -> EventKind {
        let mut data = json!({"source":source,"messages":messages,"consumedOrder":consumed_order});
        if let Some(operator) = operator {
            data["operator"] = json!(operator);
        }
        EventKind::Extension(
            ExtensionEvent::new("history-import", "messages", data)
                .expect("import")
                .with_context_flags(true, false),
        )
    }

    fn compaction(retain_from: &str, pinned: Option<Vec<&str>>) -> EventKind {
        let mut data = json!({
            "through": 0,
            "status": "completed",
            "retain_from": retain_from,
            "replacement": [],
            "strategy": "test",
            "diagnostics": {
                "reason": "auto",
                "trigger": "threshold",
                "estimatedInputTokens": 1,
                "entriesReplaced": 1,
                "modelCallCount": 1,
                "durationMs": 1,
                "strategy": {"kind": "test"}
            }
        });
        if let Some(pinned) = pinned {
            data["pinned_inputs"] = json!(pinned);
        }
        serde_json::from_value(json!({
            "type":"context","name":"compaction","data":data
        }))
        .expect("compaction")
    }

    async fn replay(session: &str) -> Timeline {
        let store = Arc::new(MemoryTimelineStore::default());
        store
            .create_session(session, &SessionConfig::default())
            .await
            .expect("session");
        let ctx = rutis::Ctx::root_with_sink(tokio::runtime::Handle::current(), Arc::new(|_| {}));
        Timeline::new(
            ctx,
            TimelineKey {
                session_id: session.into(),
                branch_id: "main".into(),
            },
            Vec::new(),
            store,
        )
    }

    fn append(timeline: &Timeline, id: &str, kind: EventKind) {
        timeline
            .append(EventDraft::new(kind).with_id(id))
            .expect("append");
    }

    async fn settle(timeline: &Timeline) {
        let target = timeline.committed();
        let mut watch = timeline.watch();
        while timeline.sequence() < target {
            watch.changed().await.expect("published");
        }
    }

    async fn selected(timeline: &Timeline, turn: &str) -> AcceptedContent {
        accepted_content(timeline, turn, timeline.committed(), false, &[], None)
            .await
            .expect("accepted content")
    }

    fn applied(input: &str) -> EventKind {
        EventKind::InputApplied(InputAppliedData {
            input_id: input.into(),
            mode: None,
        })
    }

    fn representation(submission: &str, message: &str) -> EventKind {
        EventKind::Extension(
            ExtensionEvent::new(
                "deepchat",
                "input-representation",
                json!({
                    "submissionId": submission,
                    "content": {
                        "text": message, "files": [], "links": [], "search": false, "think": false
                    }
                }),
            )
            .expect("representation"),
        )
    }

    async fn source_timeline(store: &Arc<MemoryTimelineStore>, session: &str) -> Timeline {
        store
            .create_session(session, &SessionConfig::default())
            .await
            .expect("source session");
        let ctx = rutis::Ctx::root_with_sink(tokio::runtime::Handle::current(), Arc::new(|_| {}));
        Timeline::new(
            ctx,
            TimelineKey {
                session_id: session.into(),
                branch_id: "main".into(),
            },
            Vec::new(),
            store.clone(),
        )
    }

    fn snapshot_row(id: &str, order: u64, message: &str, metadata: Value) -> Value {
        json!({
            "id": id,
            "sessionId": "desktop",
            "orderSeq": order,
            "role": "user",
            "content": serde_json::to_string(&json!({
                "text": message, "files": [], "links": [], "search": false, "think": false
            })).expect("row content"),
            "status": "sent",
            "isContextEdge": 0,
            "metadata": serde_json::to_string(&metadata).expect("row metadata"),
            "createdAt": order,
            "updatedAt": order
        })
    }

    fn snapshot_answer(id: &str, order: u64, label: &str) -> Value {
        json!({
            "id": id,
            "sessionId": "desktop",
            "orderSeq": order,
            "role": "assistant",
            "content": serde_json::to_string(&json!([
                {"type":"content","content":label,"status":"success","timestamp":order}
            ])).expect("answer content"),
            "status": "sent",
            "isContextEdge": 0,
            "metadata": "{}",
            "createdAt": order,
            "updatedAt": order
        })
    }

    fn source_ref(session: &str, event: &str, sequence: &str) -> Value {
        json!({"dim":{"sessionId":session,"branchId":"main","eventId":event,"sequence":sequence}})
    }

    fn imported_ref(session: &str, seal: &str, sequence: &str, origin: &Value) -> Value {
        let mut metadata = source_ref(session, seal, sequence);
        metadata["dim"]["imported"] = json!(true);
        metadata["dim"]["source"] = origin["dim"].clone();
        metadata
    }

    fn owned_scope(session: &str, generation: u64) -> OwnedScope {
        OwnedScope {
            session_id: session.into(),
            branch_id: "main".into(),
            generation,
        }
    }

    async fn imported_selected(
        current: &Timeline,
        turn_id: &str,
        owned: &[OwnedScope],
        store: &Arc<dyn TimelineStore>,
    ) -> AcceptedContent {
        settle(current).await;
        accepted_content(
            current,
            turn_id,
            current.committed(),
            false,
            owned,
            Some(store),
        )
        .await
        .expect("imported selection")
    }

    fn import_payload(message: &str, fork: bool) -> Value {
        json!({
            "formatVersion":1,
            "productSessionId":"desktop",
            "source": if fork { json!({"kind":"native-fork"}) } else { json!({"kind":"native-transition"}) },
            "messages":[{
                "id": format!("{message}-id"),
                "role":"user",
                "content": json!({"text":message}).to_string(),
                "metadata":"{}"
            }]
        })
    }

    async fn import_chunks(
        timeline: &Timeline,
        migration: &str,
        message: &str,
        fork: bool,
    ) -> ImportSeal {
        let payload = import_payload(message, fork);
        let digest = payload_hash(&payload.to_string());
        append(
            timeline,
            &format!("chunk-{migration}"),
            chunk(migration, 0, &payload),
        );
        settle(timeline).await;
        ImportSeal {
            migration_id: migration.into(),
            product_session_id: "desktop".into(),
            digest,
            chunks: 1,
            messages: 1,
            source_kind: None,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn imported_provenance_cache_is_bounded_and_rebuilds_from_chunks() {
        let main = replay("cache-main").await;
        let first_seal = import_chunks(&main, "cache-one", "first question", false).await;
        let other = replay("cache-other").await;
        let second_seal = import_chunks(&other, "cache-two", "second question", true).await;
        let cache = Mutex::new(ImportProvenanceCache::new(1, usize::MAX));

        let first = imported_provenance_with_cache(&main, &first_seal, &cache)
            .await
            .expect("first provenance");
        assert!(!first.fork);
        assert_eq!(
            first.messages[0].content,
            json!({"text":"first question"}).to_string()
        );
        assert_eq!(cache.lock().unwrap().entries.len(), 1);

        let second = imported_provenance_with_cache(&other, &second_seal, &cache)
            .await
            .expect("second provenance");
        assert!(second.fork);
        assert_eq!(
            second.messages[0].content,
            json!({"text":"second question"}).to_string()
        );
        assert_eq!(cache.lock().unwrap().entries.len(), 1);

        // The evicted entry is rebuilt from its own timeline chunks, not borrowed from the
        // other timeline's cached snapshot.
        let rebuilt = imported_provenance_with_cache(&main, &first_seal, &cache)
            .await
            .expect("rebuilt provenance");
        assert!(!rebuilt.fork);
        assert_eq!(
            rebuilt.messages[0].content,
            json!({"text":"first question"}).to_string()
        );
        assert_eq!(cache.lock().unwrap().entries.len(), 1);
    }

    fn cache_provenance(message: &str) -> Arc<ImportProvenance> {
        Arc::new(ImportProvenance {
            fork: false,
            product_session_id: "desktop".into(),
            unconsumed_message_ids: HashSet::new(),
            messages: vec![ImportSnapshotMessage {
                id: format!("{message}-id"),
                role: "user".into(),
                content: json!({"text":message}).to_string(),
                metadata: "{}".into(),
            }],
        })
    }

    #[test]
    fn imported_provenance_cache_evicts_by_retained_bytes() {
        let one = cache_provenance("one");
        let one_bytes = import_provenance_bytes(&one);
        let mut cache = ImportProvenanceCache::new(8, one_bytes.saturating_mul(2) - 1);
        cache.insert("one".into(), one);
        cache.insert("two".into(), cache_provenance("two"));
        assert_eq!(cache.entries.len(), 1);
        assert!(cache.bytes <= cache.max_bytes);
        assert!(cache.get("one").is_none());
        assert!(cache.get("two").is_some());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn imported_provenance_cache_skips_oversized_snapshot() {
        let timeline = replay("cache-large").await;
        let large_seal = import_chunks(&timeline, "cache-large", "large question", false).await;
        let cache = Mutex::new(ImportProvenanceCache::new(8, 1));

        let first = imported_provenance_with_cache(&timeline, &large_seal, &cache)
            .await
            .expect("oversized provenance");
        assert_eq!(
            first.messages[0].content,
            json!({"text":"large question"}).to_string()
        );
        assert!(cache.lock().unwrap().entries.is_empty());
        assert_eq!(cache.lock().unwrap().bytes, 0);

        let again = imported_provenance_with_cache(&timeline, &large_seal, &cache)
            .await
            .expect("rebuilt oversized provenance");
        assert_eq!(again.messages[0].content, first.messages[0].content);
    }

    fn raw_chunk(migration: &str, index: u64, payload: &str) -> EventKind {
        let digest = payload_hash(payload);
        let messages = serde_json::from_str::<Value>(payload)
            .ok()
            .and_then(|value| {
                value
                    .get("messages")
                    .and_then(Value::as_array)
                    .map(Vec::len)
            })
            .unwrap_or(0);
        test_import_digests()
            .lock()
            .unwrap()
            .insert(migration.into(), digest.clone());
        test_import_messages()
            .lock()
            .unwrap()
            .insert(migration.into(), messages);
        EventKind::Extension(
            ExtensionEvent::new(
                "deepchat",
                "history-chunk",
                json!({"migrationId":migration,"index":index,"payload":payload,"checksum":digest}),
            )
            .expect("raw chunk")
            .with_context_flags(true, false),
        )
    }

    async fn imported_fails(
        timeline: &Timeline,
        turn: &str,
        owned: &[OwnedScope],
        store: &Arc<dyn TimelineStore>,
    ) -> bool {
        settle(timeline).await;
        accepted_content(
            timeline,
            turn,
            timeline.committed(),
            false,
            owned,
            Some(store),
        )
        .await
        .is_err()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn imported_snapshot_failures_do_not_become_a_query() {
        let store = Arc::new(MemoryTimelineStore::default());
        let missing = source_timeline(&store, "missing-current").await;
        append(&missing, "e1", turn("turn-1"));
        append(&missing, "e2", seal_with("missing-snapshot", 1, None));
        append(
            &missing,
            "e3",
            imported(
                "history:missing-snapshot:0",
                vec![Message::text(Role::User, "copied question")],
            ),
        );
        let empty: Arc<dyn TimelineStore> = store.clone();
        assert!(imported_fails(&missing, "turn-1", &[], &empty).await);

        let corrupt = source_timeline(&store, "corrupt-current").await;
        append(&corrupt, "e1", turn("turn-1"));
        append(&corrupt, "e3", raw_chunk("corrupt-snapshot", 0, "{"));
        append(&corrupt, "e2", seal_with("corrupt-snapshot", 1, None));
        append(
            &corrupt,
            "e4",
            imported(
                "history:corrupt-snapshot:0",
                vec![Message::text(Role::User, "copied question")],
            ),
        );
        assert!(imported_fails(&corrupt, "turn-1", &[], &empty).await);

        let incomplete = source_timeline(&store, "incomplete-current").await;
        append(&incomplete, "e1", turn("turn-1"));
        append(
            &incomplete,
            "e3",
            chunk("incomplete-snapshot", 0, &import_payload("first", false)),
        );
        append(&incomplete, "e2", seal_with("incomplete-snapshot", 2, None));
        append(
            &incomplete,
            "e4",
            imported(
                "history:incomplete-snapshot:0",
                vec![Message::text(Role::User, "copied question")],
            ),
        );
        assert!(imported_fails(&incomplete, "turn-1", &[], &empty).await);

        let out_of_range = source_timeline(&store, "range-current").await;
        append(&out_of_range, "e1", turn("turn-1"));
        append(
            &out_of_range,
            "e3",
            chunk("range-snapshot", 0, &import_payload("only", false)),
        );
        append(&out_of_range, "e2", seal_with("range-snapshot", 1, None));
        append(
            &out_of_range,
            "e4",
            imported(
                "history:range-snapshot:2",
                vec![Message::text(Role::User, "copied question")],
            ),
        );
        assert!(imported_fails(&out_of_range, "turn-1", &[], &empty).await);

        let partial_identity = source_timeline(&store, "partial-current").await;
        let partial_payload = json!({
            "formatVersion":1,
                "productSessionId":"desktop",
            "source":{"kind":"native-transition"},
            "messages":[snapshot_row("partial", 1, "question", json!({"dim":{"sessionId":"native"}}))]
        });
        append(&partial_identity, "e1", turn("turn-1"));
        append(
            &partial_identity,
            "e2",
            chunk("partial-snapshot", 0, &partial_payload),
        );
        append(
            &partial_identity,
            "e3",
            seal_with("partial-snapshot", 1, None),
        );
        append(
            &partial_identity,
            "e4",
            imported(
                "history:partial-snapshot:0",
                vec![Message::text(Role::User, "question")],
            ),
        );
        assert!(imported_fails(&partial_identity, "turn-1", &[], &empty).await);
    }

    fn chunk_with_checksum(
        migration: &str,
        index: u64,
        payload: &str,
        checksum: &str,
    ) -> EventKind {
        EventKind::Extension(
            ExtensionEvent::new(
                "deepchat",
                "history-chunk",
                json!({"migrationId":migration,"index":index,"payload":payload,"checksum":checksum}),
            )
            .expect("checksum chunk")
            .with_context_flags(true, false),
        )
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn imported_integrity_rejects_same_length_payload_and_digest_changes() {
        let timeline = replay("integrity").await;
        let original = import_payload("question", false).to_string();
        let digest = payload_hash(&original);
        let changed = original.replace("question", "questiom");
        assert_eq!(changed.len(), original.len());
        append(
            &timeline,
            "chunk",
            chunk_with_checksum("integrity", 0, &changed, &digest),
        );
        let cache = Mutex::new(ImportProvenanceCache::new(8, usize::MAX));
        let seal = ImportSeal {
            migration_id: "integrity".into(),
            product_session_id: "desktop".into(),
            digest: digest.clone(),
            chunks: 1,
            messages: 1,
            source_kind: None,
        };
        let result = imported_provenance_with_cache(&timeline, &seal, &cache).await;
        assert!(result.is_err());
        assert!(cache.lock().unwrap().entries.is_empty());

        let digest_timeline = replay("digest-integrity").await;
        let valid = import_payload("question", false).to_string();
        let valid_digest = payload_hash(&valid);
        append(
            &digest_timeline,
            "chunk",
            chunk_with_checksum("digest-integrity", 0, &valid, &valid_digest),
        );
        let cache = Mutex::new(ImportProvenanceCache::new(8, usize::MAX));
        assert!(
            imported_provenance_with_cache(
                &digest_timeline,
                &ImportSeal {
                    migration_id: "digest-integrity".into(),
                    product_session_id: "desktop".into(),
                    digest: payload_hash("different"),
                    chunks: 1,
                    messages: 1,
                    source_kind: None,
                },
                &cache
            )
            .await
            .is_err()
        );
        assert!(cache.lock().unwrap().entries.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn old_untraced_question_survives_descendant_seals() {
        let store = Arc::new(MemoryTimelineStore::default());
        let source = source_timeline(&store, "old-source").await;
        let current = source_timeline(&store, "old-current").await;
        let source_payload = json!({
            "formatVersion":1,
            "productSessionId":"desktop",
            "source":{"kind":"legacy"},
            "messages":[snapshot_row("old-question", 1, "old question", json!({}))]
        });
        append(
            &source,
            "s-chunk",
            chunk("old-source-seal", 0, &source_payload),
        );
        append(
            &source,
            "s-seal",
            seal_with("old-source-seal", 1, Some("legacy")),
        );
        let source_ref = json!({
            "dim": {
                "sessionId":"old-source",
                "branchId":"main",
                "eventId":"s-seal",
                "sequence":"2",
                "imported":true
            }
        });
        let current_payload = json!({
            "formatVersion":1,
            "productSessionId":"desktop",
            "source":{"kind":"native-transition"},
            "messages":[snapshot_row("old-question", 1, "edited old question", source_ref)]
        });
        append(&current, "c-turn", turn("turn-1"));
        append(
            &current,
            "c-chunk",
            chunk("old-current-seal", 0, &current_payload),
        );
        append(
            &current,
            "c-seal",
            seal_with("old-current-seal", 1, Some("native-transition")),
        );
        append(
            &current,
            "c-input",
            imported("history:old-current-seal:0", Vec::new()),
        );
        let owned = [owned_scope("old-source", 1), owned_scope("old-current", 2)];
        let shared: Arc<dyn TimelineStore> = store;
        let accepted = imported_selected(&current, "turn-1", &owned, &shared).await;
        assert_eq!(accepted.query, "edited old question");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn removed_unconsumed_legacy_draft_is_not_a_question() {
        let store = Arc::new(MemoryTimelineStore::default());
        let source = source_timeline(&store, "draft-source").await;
        let current = source_timeline(&store, "draft-current").await;
        let source_payload = json!({
            "formatVersion":1,
            "productSessionId":"desktop",
            "source":{"kind":"legacy"},
            "messages":[
                snapshot_row("Q", 1, "real question", json!({})),
                snapshot_row("D", 2, "removed draft", json!({}))
            ],
            "pendingInputs":[{
                "id":"draft",
                "state":"retry_required",
                "consumedAt":null,
                "messageIds":["D"]
            }],
            "excludedContextMessageIds":["D"]
        });
        append(
            &source,
            "d-chunk",
            chunk("draft-source-seal", 0, &source_payload),
        );
        append(
            &source,
            "d-seal",
            seal_with("draft-source-seal", 1, Some("legacy")),
        );
        let origin = json!({
            "dim": {
                "sessionId":"draft-source",
                "branchId":"main",
                "eventId":"d-seal",
                "sequence":"2"
            }
        });
        let current_payload = json!({
            "formatVersion":1,
            "productSessionId":"desktop",
            "source":{"kind":"native-transition"},
            "messages":[
                snapshot_row("Q", 1, "real question", origin.clone()),
                snapshot_row("D", 2, "removed draft", origin)
            ]
        });
        append(&current, "c-turn", turn("turn-1"));
        append(
            &current,
            "c-chunk",
            chunk("draft-current-seal", 0, &current_payload),
        );
        append(
            &current,
            "c-seal",
            seal_with("draft-current-seal", 1, Some("native-transition")),
        );
        append(
            &current,
            "c-q",
            imported("history:draft-current-seal:0", Vec::new()),
        );
        append(
            &current,
            "c-d",
            imported("history:draft-current-seal:1", Vec::new()),
        );
        let owned = [
            owned_scope("draft-source", 1),
            owned_scope("draft-current", 2),
        ];
        let shared: Arc<dyn TimelineStore> = store;
        let accepted = imported_selected(&current, "turn-1", &owned, &shared).await;
        assert_eq!(accepted.query, "real question");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn first_generation_restore_does_not_select_removed_draft() {
        let timeline = replay("draft-first").await;
        let payload = json!({
            "formatVersion":1,
            "productSessionId":"desktop",
            "source":{"kind":"legacy"},
            "messages":[
                snapshot_row("Q", 1, "real question", json!({})),
                snapshot_row("D", 2, "removed draft", json!({}))
            ],
            "pendingInputs":[{
                "id":"draft",
                "state":"retry_required",
                "consumedAt":null,
                "messageIds":["D"]
            }],
            "excludedContextMessageIds":["D"]
        });
        append(&timeline, "turn", turn("turn-1"));
        append(&timeline, "chunk", chunk("draft-first", 0, &payload));
        append(
            &timeline,
            "seal",
            seal_with("draft-first", 1, Some("legacy")),
        );
        append(
            &timeline,
            "q",
            imported("history:draft-first:0", Vec::new()),
        );
        append(
            &timeline,
            "d",
            imported("history:draft-first:1", Vec::new()),
        );
        let accepted = selected(&timeline, "turn-1").await;
        assert_eq!(accepted.query, "real question");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn imported_source_head_failures_do_not_become_a_query() {
        let store = Arc::new(MemoryTimelineStore::default());
        let current = source_timeline(&store, "head-current").await;
        let payload = json!({
            "formatVersion":1,
                "productSessionId":"desktop",
            "source":{"kind":"native-transition"},
            "messages":[snapshot_row("question", 1, "question", source_ref("absent-source", "event", "3"))]
        });
        append(&current, "e1", turn("turn-1"));
        append(&current, "e3", chunk("head-snapshot", 0, &payload));
        append(&current, "e2", seal_with("head-snapshot", 1, None));
        append(
            &current,
            "e4",
            imported(
                "history:head-snapshot:0",
                vec![Message::text(Role::User, "question")],
            ),
        );
        let shared: Arc<dyn TimelineStore> = store;
        assert!(
            imported_fails(
                &current,
                "turn-1",
                &[owned_scope("absent-source", 1)],
                &shared
            )
            .await
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn imported_scan_truncation_is_explicit() {
        let timeline = replay("import-scan-limit").await;
        append(&timeline, "e1", turn("turn-1"));
        append(
            &timeline,
            "e3",
            chunk("import-scan", 0, &import_payload("question", false)),
        );
        append(&timeline, "e2", seal_with("import-scan", 1, None));
        for index in 0..4161u64 {
            append(
                &timeline,
                &format!("i{index}"),
                imported("history:import-scan:0", Vec::new()),
            );
        }
        let store = Arc::new(MemoryTimelineStore::default());
        let shared: Arc<dyn TimelineStore> = store;
        assert!(imported_fails(&timeline, "turn-1", &[], &shared).await);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn consumed_scan_truncation_is_explicit() {
        let accepted = replay("consumed-scan-last-page").await;
        for index in 0..8320u64 {
            append(
                &accepted,
                &format!("c{index}"),
                consumed(&format!("input-{index}")),
            );
        }
        append(&accepted, "turn", turn("turn-1"));
        assert_eq!(
            accepted_content(&accepted, "turn-1", accepted.committed(), false, &[], None)
                .await
                .expect("last page")
                .query,
            ""
        );

        let truncated = replay("consumed-scan-limit").await;
        for index in 0..8321u64 {
            append(
                &truncated,
                &format!("c{index}"),
                consumed(&format!("input-{index}")),
            );
        }
        append(&truncated, "turn", turn("turn-1"));
        let error = match accepted_content(
            &truncated,
            "turn-1",
            truncated.committed(),
            false,
            &[],
            None,
        )
        .await
        {
            Ok(_) => panic!("scan must fail"),
            Err(error) => error,
        };
        assert_eq!(
            error.message,
            "Consumed input scan exceeded its fixed budget"
        );
        assert_eq!(
            error.data.as_ref().map(|data| data.app_error.as_str()),
            Some("scan_truncated")
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn imported_source_uses_consumed_input_and_rejects_scheduler() {
        let store = Arc::new(MemoryTimelineStore::default());
        store
            .create_session("source", &SessionConfig::default())
            .await
            .unwrap();
        store
            .create_session("current", &SessionConfig::default())
            .await
            .unwrap();
        let ctx = rutis::Ctx::root_with_sink(tokio::runtime::Handle::current(), Arc::new(|_| {}));
        let source = Timeline::new(
            ctx.clone(),
            TimelineKey {
                session_id: "source".into(),
                branch_id: "main".into(),
            },
            Vec::new(),
            store.clone(),
        );
        let current = Timeline::new(
            ctx,
            TimelineKey {
                session_id: "current".into(),
                branch_id: "main".into(),
            },
            Vec::new(),
            store.clone(),
        );
        append(&source, "q", user("q", vec![text("question")]));
        append(&source, "q-consumed", consumed("q"));
        append(&source, "wake", scheduler("wakeup:q", "wake"));
        append(&source, "wake-consumed", consumed("wake"));
        let raw = json!({"formatVersion":1,"productSessionId":"desktop","source":{"kind":"native-transition"},"messages":[
            {"id":"dim:source:q","sessionId":"desktop","orderSeq":1,"role":"user","content":serde_json::to_string(&json!({"text":"question","files":[],"links":[],"search":false,"think":false})).unwrap(),"status":"sent","isContextEdge":0,"metadata":serde_json::to_string(&json!({"dim":{"sessionId":"source","branchId":"main","eventId":"q","sequence":"1"}})).unwrap(),"createdAt":1,"updatedAt":1},
            {"id":"dim:source:wake","sessionId":"desktop","orderSeq":2,"role":"user","content":serde_json::to_string(&json!({"text":"wake","files":[],"links":[],"search":false,"think":false})).unwrap(),"status":"sent","isContextEdge":0,"metadata":serde_json::to_string(&json!({"dim":{"sessionId":"source","branchId":"main","eventId":"wake","sequence":"3"}})).unwrap(),"createdAt":2,"updatedAt":2}
        ],"summary":null});
        append(&current, "turn", turn("turn"));
        append(&current, "chunk", chunk("source-wake", 0, &raw));
        append(
            &current,
            "seal",
            seal_with("source-wake", 1, Some("native-transition")),
        );
        append(
            &current,
            "question",
            imported_operator(
                "history:source-wake:0",
                vec![Message::text(Role::User, "question")],
                None,
            ),
        );
        append(
            &current,
            "wake-import",
            imported_operator(
                "history:source-wake:1",
                vec![Message::text(Role::User, "wake")],
                None,
            ),
        );
        let owned = vec![OwnedScope {
            session_id: "source".into(),
            branch_id: "main".into(),
            generation: 1,
        }];
        let store: Arc<dyn TimelineStore> = store;
        let accepted = accepted_content(
            &current,
            "turn",
            current.committed(),
            false,
            &owned,
            Some(&store),
        )
        .await
        .expect("selection");
        assert_eq!(accepted.query, "question");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn imported_source_prefers_later_consumption_and_current_text() {
        let store = Arc::new(MemoryTimelineStore::default());
        store
            .create_session("source", &SessionConfig::default())
            .await
            .unwrap();
        store
            .create_session("current", &SessionConfig::default())
            .await
            .unwrap();
        let ctx = rutis::Ctx::root_with_sink(tokio::runtime::Handle::current(), Arc::new(|_| {}));
        let source = Timeline::new(
            ctx.clone(),
            TimelineKey {
                session_id: "source".into(),
                branch_id: "main".into(),
            },
            Vec::new(),
            store.clone(),
        );
        let current = Timeline::new(
            ctx,
            TimelineKey {
                session_id: "current".into(),
                branch_id: "main".into(),
            },
            Vec::new(),
            store.clone(),
        );
        append(&source, "b", user("b", vec![text("B")]));
        append(&source, "b-consumed", consumed("b"));
        append(&source, "draft", user("draft", vec![text("v2")]));
        append(&source, "draft-consumed", consumed("draft"));
        let raw = json!({"formatVersion":1,"productSessionId":"desktop","source":{"kind":"native-transition"},"messages":[
            {"id":"dim:source:b","sessionId":"desktop","orderSeq":1,"role":"user","content":serde_json::to_string(&json!({"text":"B","files":[],"links":[],"search":false,"think":false})).unwrap(),"status":"sent","isContextEdge":0,"metadata":serde_json::to_string(&json!({"dim":{"sessionId":"source","branchId":"main","eventId":"b","sequence":"1"}})).unwrap(),"createdAt":1,"updatedAt":1},
            {"id":"dim:source:draft","sessionId":"desktop","orderSeq":2,"role":"user","content":serde_json::to_string(&json!({"text":"v2","files":[],"links":[],"search":false,"think":false})).unwrap(),"status":"sent","isContextEdge":0,"metadata":serde_json::to_string(&json!({"dim":{"sessionId":"source","branchId":"main","eventId":"draft","sequence":"3"}})).unwrap(),"createdAt":2,"updatedAt":2}
        ],"summary":null});
        append(&current, "turn", turn("turn"));
        append(&current, "chunk", chunk("source-draft", 0, &raw));
        append(
            &current,
            "seal",
            seal_with("source-draft", 1, Some("native-transition")),
        );
        append(
            &current,
            "b-import",
            imported_operator(
                "history:source-draft:0",
                vec![Message::text(Role::User, "B")],
                None,
            ),
        );
        append(
            &current,
            "draft-import",
            imported_operator(
                "history:source-draft:1",
                vec![Message::text(Role::User, "v1")],
                None,
            ),
        );
        let owned = vec![OwnedScope {
            session_id: "source".into(),
            branch_id: "main".into(),
            generation: 1,
        }];
        let store: Arc<dyn TimelineStore> = store;
        let accepted = accepted_content(
            &current,
            "turn",
            current.committed(),
            false,
            &owned,
            Some(&store),
        )
        .await
        .expect("selection");
        assert_eq!(accepted.query, "v2");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn imported_fork_uses_owned_child_source_not_parent_copy() {
        let store = Arc::new(MemoryTimelineStore::default());
        store
            .create_session("parent", &SessionConfig::default())
            .await
            .unwrap();
        store
            .create_session("child", &SessionConfig::default())
            .await
            .unwrap();
        store
            .create_session("current", &SessionConfig::default())
            .await
            .unwrap();
        let ctx = rutis::Ctx::root_with_sink(tokio::runtime::Handle::current(), Arc::new(|_| {}));
        let parent = Timeline::new(
            ctx.clone(),
            TimelineKey {
                session_id: "parent".into(),
                branch_id: "main".into(),
            },
            Vec::new(),
            store.clone(),
        );
        let child = Timeline::new(
            ctx.clone(),
            TimelineKey {
                session_id: "child".into(),
                branch_id: "main".into(),
            },
            Vec::new(),
            store.clone(),
        );
        let current = Timeline::new(
            ctx,
            TimelineKey {
                session_id: "current".into(),
                branch_id: "main".into(),
            },
            Vec::new(),
            store.clone(),
        );
        append(&parent, "p", user("p", vec![text("parent")]));
        append(&parent, "p-consumed", consumed("p"));
        append(&child, "c", user("c", vec![text("child")]));
        append(&child, "c-consumed", consumed("c"));
        let raw = json!({"formatVersion":1,"productSessionId":"desktop","source":{"kind":"native-transition"},"messages":[
            {"id":"dim-fork:p","sessionId":"desktop","orderSeq":1,"role":"user","content":serde_json::to_string(&json!({"text":"parent","files":[],"links":[],"search":false,"think":false})).unwrap(),"status":"sent","isContextEdge":0,"metadata":serde_json::to_string(&json!({"dim":{"imported":true,"source":{"sessionId":"parent","branchId":"main","eventId":"p","sequence":"1"}}})).unwrap(),"createdAt":1,"updatedAt":1},
            {"id":"dim-fork:c","sessionId":"desktop","orderSeq":2,"role":"user","content":serde_json::to_string(&json!({"text":"child","files":[],"links":[],"search":false,"think":false})).unwrap(),"status":"sent","isContextEdge":0,"metadata":serde_json::to_string(&json!({"dim":{"imported":true,"source":{"sessionId":"child","branchId":"main","eventId":"c","sequence":"1"}}})).unwrap(),"createdAt":2,"updatedAt":2}
        ],"summary":null});
        append(&current, "turn", turn("turn"));
        append(&current, "chunk", chunk("source-fork", 0, &raw));
        append(
            &current,
            "seal",
            seal_with("source-fork", 1, Some("native-transition")),
        );
        append(
            &current,
            "p-import",
            imported_operator(
                "history:source-fork:0",
                vec![Message::text(Role::User, "parent")],
                None,
            ),
        );
        append(
            &current,
            "c-import",
            imported_operator(
                "history:source-fork:1",
                vec![Message::text(Role::User, "child")],
                None,
            ),
        );
        let owned = vec![OwnedScope {
            session_id: "child".into(),
            branch_id: "main".into(),
            generation: 2,
        }];
        let store: Arc<dyn TimelineStore> = store;
        let accepted = accepted_content(
            &current,
            "turn",
            current.committed(),
            false,
            &owned,
            Some(&store),
        )
        .await
        .expect("selection");
        assert_eq!(accepted.query, "child");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn retrieval_uses_the_latest_consumed_operator_input_across_internal_turns() {
        let timeline = replay("operator").await;
        append(&timeline, "e1", turn("turn-1"));
        append(
            &timeline,
            "e2",
            user("submission-1", vec![text("first question")]),
        );
        append(&timeline, "e3", consumed("e2"));
        append(
            &timeline,
            "e4",
            raw(
                "<dim-notification source=\"exec\">done</dim-notification>",
                None,
            ),
        );
        append(&timeline, "e5", consumed("e4"));
        settle(&timeline).await;
        let first = selected(&timeline, "turn-1").await;
        assert_eq!(first.query, "first question");
        assert_eq!(first.input_id.as_deref(), Some("e2"));

        // A background input may wake a new Dim turn; the operator question stays the query.
        append(&timeline, "e6", turn("turn-2"));
        append(
            &timeline,
            "e7",
            raw(
                "<dim-branch-message from=\"child\">wake</dim-branch-message>",
                None,
            ),
        );
        append(&timeline, "e8", consumed("e7"));
        settle(&timeline).await;
        let wake = selected(&timeline, "turn-2").await;
        assert_eq!(wake.query, "first question");
        assert_eq!(wake.input_id.as_deref(), Some("e2"));

        // A real steer consumed in the turn is a new submission and becomes the query.
        append(
            &timeline,
            "e9",
            user("submission-2", vec![text("steer question")]),
        );
        append(&timeline, "e10", consumed("e9"));
        settle(&timeline).await;
        let steered = selected(&timeline, "turn-2").await;
        assert_eq!(steered.query, "steer question");
        assert_eq!(steered.input_id.as_deref(), Some("e9"));

        // An unconsumed input cannot become the query.
        append(
            &timeline,
            "e11",
            user("submission-3", vec![text("queued question")]),
        );
        settle(&timeline).await;
        assert_eq!(selected(&timeline, "turn-2").await.query, "steer question");

        // A deleted input cannot become the query even if it was consumed first.
        append(
            &timeline,
            "e12",
            user("submission-4", vec![text("withdrawn question")]),
        );
        append(&timeline, "e13", consumed("e12"));
        append(&timeline, "e14", deleted("e12"));
        settle(&timeline).await;
        assert_eq!(selected(&timeline, "turn-2").await.query, "steer question");

        // Runtime context appended after the operator's words is not part of the query.
        append(
            &timeline,
            "e15",
            user(
                "submission-5",
                vec![
                    text("latest words"),
                    text("<dim-state source=\"test\">context</dim-state>"),
                ],
            ),
        );
        append(&timeline, "e16", consumed("e15"));
        settle(&timeline).await;
        assert_eq!(selected(&timeline, "turn-2").await.query, "latest words");

        // A queued input can be consumed a turn after a later steer. Consumption order wins
        // over message creation order: the queued A is effective once it is consumed.
        append(&timeline, "e17", turn("turn-3"));
        append(
            &timeline,
            "e18",
            user("submission-6", vec![text("queued A")]),
        );
        append(
            &timeline,
            "e19",
            user_with_mode("submission-7", vec![text("steer B")], InputMode::Steer),
        );
        append(&timeline, "e20", consumed("e19"));
        settle(&timeline).await;
        assert_eq!(selected(&timeline, "turn-3").await.query, "steer B");
        append(&timeline, "e21", turn("turn-4"));
        append(&timeline, "e22", consumed("e18"));
        settle(&timeline).await;
        let queued = selected(&timeline, "turn-4").await;
        assert_eq!(queued.query, "queued A");
        assert_eq!(queued.input_id.as_deref(), Some("e18"));
        let media = accepted_content(&timeline, "turn-4", timeline.committed(), true, &[], None)
            .await
            .expect("accepted media");
        assert!(
            media
                .media
                .iter()
                .any(|block| matches!(block, ContentBlock::Text { text } if text == "queued A"))
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_media_only_operator_input_has_an_empty_query() {
        let timeline = replay("media").await;
        append(&timeline, "e1", turn("turn-1"));
        append(
            &timeline,
            "e2",
            user(
                "submission-media",
                vec![ContentBlock::Image {
                    source: ImageSource {
                        source_type: ImageSourceType::Url,
                        media_type: "image/png".into(),
                        data: None,
                        url: Some("https://example.invalid/image.png".into()),
                    },
                }],
            ),
        );
        append(&timeline, "e3", consumed("e2"));
        settle(&timeline).await;
        let accepted = selected(&timeline, "turn-1").await;
        assert_eq!(accepted.query, "");
        assert_eq!(accepted.input_id.as_deref(), Some("e2"));
        let media = accepted_content(&timeline, "turn-1", timeline.committed(), true, &[], None)
            .await
            .expect("accepted media");
        assert!(
            media
                .media
                .iter()
                .any(|block| matches!(block, ContentBlock::Image { .. }))
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_line_without_operator_input_has_no_query_of_its_own() {
        let timeline = replay("child").await;
        append(&timeline, "e1", turn("turn-1"));
        append(
            &timeline,
            "e2",
            raw(
                "<dim-branch-line id=\"child\">branch</dim-branch-line>",
                Some("branch:line"),
            ),
        );
        append(&timeline, "e3", consumed("e2"));
        settle(&timeline).await;
        let accepted = selected(&timeline, "turn-1").await;
        assert_eq!(accepted.query, "");
        assert_eq!(accepted.input_id, None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn prompt_freshness_is_scoped_to_the_model_step() {
        let timeline = replay("fresh-step").await;
        append(&timeline, "e1", turn("turn-1"));
        append(&timeline, "e2", model_start("turn-1"));
        append(&timeline, "e3", user("first", vec![text("first question")]));
        append(&timeline, "e4", consumed("e3"));
        settle(&timeline).await;
        let first = selected(&timeline, "turn-1").await;
        assert_eq!(first.query, "first question");
        assert!(first.fresh_in_step);

        append(&timeline, "e5", model_start("turn-1"));
        append(
            &timeline,
            "e6",
            raw("<dim-notification>next</dim-notification>", None),
        );
        append(&timeline, "e7", consumed("e6"));
        settle(&timeline).await;
        let continued = selected(&timeline, "turn-1").await;
        assert_eq!(continued.query, "first question");
        assert!(!continued.fresh_in_step);

        append(
            &timeline,
            "e8",
            user("second", vec![text("second question")]),
        );
        append(&timeline, "e9", consumed("e8"));
        settle(&timeline).await;
        let steered = selected(&timeline, "turn-1").await;
        assert_eq!(steered.query, "second question");
        assert!(steered.fresh_in_step);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_native_scheduler_wake_does_not_become_the_operator_question() {
        let timeline = replay("scheduler").await;
        append(&timeline, "e1", turn("turn-1"));
        append(
            &timeline,
            "e2",
            user("question", vec![text("real question")]),
        );
        append(&timeline, "e3", consumed("e2"));
        append(&timeline, "e4", turn("turn-2"));
        append(&timeline, "e5", scheduler("wakeup:w1", "scheduled wake"));
        append(&timeline, "e6", consumed("e5"));
        settle(&timeline).await;
        let wake = selected(&timeline, "turn-2").await;
        assert_eq!(wake.query, "real question");

        // A real desktop submission with the same text is still operator input.
        append(
            &timeline,
            "e7",
            user("desktop:cron:manual", vec![text("scheduled wake")]),
        );
        append(&timeline, "e8", consumed("e7"));
        settle(&timeline).await;
        let manual = selected(&timeline, "turn-2").await;
        assert_eq!(manual.query, "scheduled wake");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn raw_consumed_pages_do_not_lose_the_visible_question() {
        for count in [127usize, 128] {
            let timeline = replay(&format!("raw-{count}")).await;
            append(&timeline, "e1", turn("turn-1"));
            append(
                &timeline,
                "e2",
                user("question", vec![text("kept question")]),
            );
            append(&timeline, "e3", consumed("e2"));
            for index in 0..count {
                let id = format!("r{index}");
                append(
                    &timeline,
                    &id,
                    raw(
                        "<dim-notification source=\"exec\">raw</dim-notification>",
                        None,
                    ),
                );
                append(&timeline, &format!("c{index}"), consumed(&id));
            }
            settle(&timeline).await;
            assert_eq!(selected(&timeline, "turn-1").await.query, "kept question");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_imported_scheduler_wake_does_not_replace_the_question() {
        let timeline = replay("import-scheduler").await;
        let payload = json!({
            "formatVersion":1,
                "productSessionId":"desktop",
            "source":{"kind":"native-transition"},
            "messages":[
                snapshot_row("question", 1, "kept question", json!({})),
                snapshot_row("wake", 2, "scheduled wake", json!({"dim":{"nonOperator":true}}))
            ]
        });
        append(&timeline, "e1", turn("turn-1"));
        append(&timeline, "e2", chunk("import-scheduler", 0, &payload));
        append(&timeline, "e3", seal_with("import-scheduler", 1, None));
        append(
            &timeline,
            "e4",
            imported(
                "history:import-scheduler:0",
                vec![Message::text(Role::User, "kept question")],
            ),
        );
        append(
            &timeline,
            "e5",
            imported(
                "history:import-scheduler:1",
                vec![Message::text(Role::User, "scheduled wake")],
            ),
        );
        settle(&timeline).await;
        assert_eq!(selected(&timeline, "turn-1").await.query, "kept question");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_migrated_generation_falls_back_to_its_latest_imported_user_message() {
        let timeline = replay("migrated").await;
        let payload = json!({
            "formatVersion":1,
                "productSessionId":"desktop",
            "source":{"kind":"native-transition"},
            "messages":[
                snapshot_answer("old-answer", 1, "old answer"),
                snapshot_row("imported-question", 2, "imported question", json!({}))
            ]
        });
        append(&timeline, "e1", turn("turn-1"));
        append(&timeline, "e3", chunk("migrated", 0, &payload));
        append(
            &timeline,
            "e2",
            seal_with("migrated", 1, Some("native-transition")),
        );
        append(
            &timeline,
            "e4",
            imported_operator(
                "history:migrated:1",
                vec![Message::text(Role::User, "imported question")],
                Some(true),
            ),
        );
        settle(&timeline).await;
        let accepted = selected(&timeline, "turn-1").await;
        assert_eq!(accepted.query, "imported question");
        assert_eq!(accepted.input_id, None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn imported_summary_fork_and_image_only_are_not_mistaken_for_a_question() {
        let summary = replay("summary").await;
        let summary_payload = json!({
            "formatVersion":1,
                "productSessionId":"desktop",
            "source":{"kind":"native-transition"},
            "messages":[snapshot_row("older-question", 1, "older question", json!({}))]
        });
        append(&summary, "e1", turn("turn-1"));
        append(&summary, "e3", chunk("summary-m", 0, &summary_payload));
        append(
            &summary,
            "e2",
            seal_with("summary-m", 1, Some("native-transition")),
        );
        append(
            &summary,
            "e4",
            imported_operator(
                "history:summary-m:0",
                vec![Message::text(Role::User, "older question")],
                Some(true),
            ),
        );
        append(
            &summary,
            "e5",
            imported(
                "history:summary-m:summary",
                vec![Message::text(Role::User, "Prior conversation summary")],
            ),
        );
        settle(&summary).await;
        assert_eq!(selected(&summary, "turn-1").await.query, "");

        let fork = replay("fork").await;
        append(&fork, "e1", turn("turn-1"));
        append(&fork, "e2", seal_with("fork-m", 1, Some("native-fork")));
        append(
            &fork,
            "e3",
            imported(
                "history:fork-m:0",
                vec![Message::text(Role::User, "copied question")],
            ),
        );
        settle(&fork).await;
        assert_eq!(selected(&fork, "turn-1").await.query, "");

        let image = replay("image").await;
        let image_payload = json!({
            "formatVersion":1,
                "productSessionId":"desktop",
            "source":{"kind":"native-transition"},
            "messages":[
                snapshot_row("older-text", 1, "older text", json!({})),
                snapshot_row("image-only", 2, "", json!({}))
            ]
        });
        append(&image, "e1", turn("turn-1"));
        append(&image, "e3", chunk("image-m", 0, &image_payload));
        append(
            &image,
            "e2",
            seal_with("image-m", 1, Some("native-transition")),
        );
        append(
            &image,
            "e4",
            imported_operator(
                "history:image-m:0",
                vec![Message::text(Role::User, "older text")],
                Some(true),
            ),
        );
        append(
            &image,
            "e5",
            imported_operator(
                "history:image-m:1",
                vec![
                    Message::text(Role::User, ""),
                    Message {
                        role: Role::User,
                        content: MessageContent::Parts(vec![MessagePart::Image {
                            source: ImageSource {
                                source_type: ImageSourceType::Url,
                                media_type: "image/png".into(),
                                data: None,
                                url: Some("https://example.invalid/image.png".into()),
                            },
                        }]),
                    },
                ],
                Some(true),
            ),
        );
        settle(&image).await;
        // The latest original message has only an image: it is effective with empty text and
        // must not fall back to the older text in the same event.
        assert_eq!(selected(&image, "turn-1").await.query, "");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_compacted_question_is_not_retrieved_unless_pinned() {
        let timeline = replay("compacted").await;
        append(&timeline, "e1", turn("turn-1"));
        append(
            &timeline,
            "e2",
            user("submission-1", vec![text("compacted question")]),
        );
        append(&timeline, "e3", consumed("e2"));
        append(&timeline, "e4", turn("turn-2"));
        append(
            &timeline,
            "e5",
            raw("<dim-notification>wake</dim-notification>", None),
        );
        append(&timeline, "e6", consumed("e5"));
        append(&timeline, "e7", compaction("e4", None));
        append(
            &timeline,
            "e8",
            raw("<dim-notification>later</dim-notification>", None),
        );
        append(&timeline, "e9", consumed("e8"));
        settle(&timeline).await;
        let hidden = selected(&timeline, "turn-2").await;
        assert_eq!(hidden.query, "");
        assert_eq!(hidden.input_id, None);

        // An input consumed after the cut is still in the retained tail and effective.
        append(
            &timeline,
            "e10",
            user("submission-2", vec![text("after cut")]),
        );
        append(&timeline, "e11", consumed("e10"));
        settle(&timeline).await;
        let tail = selected(&timeline, "turn-2").await;
        assert_eq!(tail.query, "after cut");
        assert_eq!(tail.input_id.as_deref(), Some("e10"));

        let pinned = replay("pinned").await;
        append(&pinned, "e1", turn("turn-1"));
        append(
            &pinned,
            "e2",
            user("submission-1", vec![text("pinned question")]),
        );
        append(&pinned, "e3", consumed("e2"));
        append(&pinned, "e4", turn("turn-2"));
        append(
            &pinned,
            "e5",
            raw("<dim-notification>wake</dim-notification>", None),
        );
        append(&pinned, "e6", consumed("e5"));
        append(&pinned, "e7", compaction("e4", Some(vec!["e2"])));
        settle(&pinned).await;
        let kept = selected(&pinned, "turn-2").await;
        assert_eq!(kept.query, "pinned question");
        assert_eq!(kept.input_id.as_deref(), Some("e2"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn imported_selection_keeps_the_question_over_owned_wakes_across_generations() {
        let store = Arc::new(MemoryTimelineStore::default());
        let w1 = source_timeline(&store, "cross-w1").await;
        let w2 = source_timeline(&store, "cross-w2").await;
        let current = source_timeline(&store, "cross-current").await;

        append(&w1, "q-turn", turn("q-turn"));
        append(&w1, "q-input", user("desktop:q", vec![text("question")]));
        append(&w1, "q-applied", applied("q-input"));
        append(&w1, "q-call", model_call("q-turn"));
        append(&w1, "q-consumed", consumed("q-input"));

        append(&w2, "wake-turn", turn("wake-turn"));
        append(&w2, "wake-input", scheduler("wakeup:w", "wake"));
        append(&w2, "wake-applied", applied("wake-input"));
        append(&w2, "wake-call", model_call("wake-turn"));
        append(&w2, "wake-consumed", consumed("wake-input"));

        let snapshot = json!({
            "formatVersion":1,
            "productSessionId":"desktop",
            "source":{"kind":"native-transition"},
            "messages":[
                snapshot_row("legacy-q", 1, "question", imported_ref("cross-w2", "old-seal", "2", &source_ref("cross-w1", "q-applied", "3"))),
                snapshot_answer("legacy-a", 2, "answer"),
                snapshot_row("legacy-wake", 3, "wake", source_ref("cross-w2", "wake-applied", "3"))
            ],
            "summary":null
        });
        append(&current, "current-turn", turn("current-turn"));
        append(
            &current,
            "current-chunk",
            chunk("cross-history", 0, &snapshot),
        );
        append(
            &current,
            "current-seal",
            seal_with("cross-history", 1, Some("native-transition")),
        );
        append(
            &current,
            "current-q",
            imported(
                "history:cross-history:0",
                vec![Message::text(Role::User, "question")],
            ),
        );
        append(
            &current,
            "current-wake",
            imported(
                "history:cross-history:2",
                vec![Message::text(Role::User, "wake")],
            ),
        );
        append(&current, "new-wake", scheduler("wakeup:new", "new-wake"));
        append(&current, "new-applied", applied("new-wake"));
        append(&current, "new-consumed", consumed("new-wake"));

        let owned = [
            owned_scope("cross-w1", 1),
            owned_scope("cross-w2", 2),
            owned_scope("cross-current", 3),
        ];
        let store: Arc<dyn TimelineStore> = store;
        let accepted = imported_selected(&current, "current-turn", &owned, &store).await;
        assert_eq!(accepted.query, "question");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_history_with_only_a_native_wake_has_no_query() {
        let store = Arc::new(MemoryTimelineStore::default());
        let w1 = source_timeline(&store, "wake-only-source").await;
        let current = source_timeline(&store, "wake-only-current").await;

        append(&w1, "w1-turn", turn("w1-turn"));
        append(&w1, "w1-input", scheduler("wakeup:only", "wake"));
        append(&w1, "w1-applied", applied("w1-input"));
        append(&w1, "w1-call", model_call("w1-turn"));
        append(&w1, "w1-consumed", consumed("w1-input"));

        let snapshot = json!({
            "formatVersion":1,
            "productSessionId":"desktop",
            "source":{"kind":"native-transition"},
            "messages":[
                snapshot_row("legacy-wake", 1, "wake", source_ref("wake-only-source", "w1-applied", "3"))
            ],
            "summary":null
        });
        append(&current, "current-turn", turn("current-turn"));
        append(
            &current,
            "current-chunk",
            chunk("wake-history", 0, &snapshot),
        );
        append(
            &current,
            "current-seal",
            seal_with("wake-history", 1, Some("native-transition")),
        );
        append(
            &current,
            "current-wake",
            imported(
                "history:wake-history:0",
                vec![Message::text(Role::User, "wake")],
            ),
        );
        append(&current, "new-wake", scheduler("wakeup:new", "new-wake"));
        append(&current, "new-applied", applied("new-wake"));
        append(&current, "new-consumed", consumed("new-wake"));

        let owned = [
            owned_scope("wake-only-source", 1),
            owned_scope("wake-only-current", 2),
        ];
        let store: Arc<dyn TimelineStore> = store;
        let accepted = imported_selected(&current, "current-turn", &owned, &store).await;
        assert_eq!(accepted.query, "");
        assert_eq!(accepted.input_id, None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn same_generation_wakes_do_not_replace_the_question() {
        let store = Arc::new(MemoryTimelineStore::default());
        let w1 = source_timeline(&store, "four-wake-source").await;
        let current = source_timeline(&store, "four-wake-current").await;

        append(&w1, "w1-turn", turn("w1-turn"));
        append(&w1, "w1-q-input", user("desktop:q", vec![text("question")]));
        append(&w1, "w1-q-applied", applied("w1-q-input"));
        append(&w1, "w1-q-call", model_call("w1-turn"));
        append(&w1, "w1-q-consumed", consumed("w1-q-input"));
        for index in 1..=4u64 {
            let input = format!("w1-w{index}-input");
            append(
                &w1,
                &input,
                scheduler(&format!("wakeup:w{index}"), &format!("wake-{index}")),
            );
            append(&w1, &format!("w1-w{index}-applied"), applied(&input));
            append(&w1, &format!("w1-w{index}-consumed"), consumed(&input));
        }

        let snapshot = json!({
            "formatVersion":1,
            "productSessionId":"desktop",
            "source":{"kind":"native-transition"},
            "messages":[
                snapshot_row("legacy-q", 1, "question", source_ref("four-wake-source", "w1-q-applied", "3")),
                snapshot_answer("legacy-a1", 2, "answer-1"),
                snapshot_row("legacy-w1", 3, "wake-1", source_ref("four-wake-source", "w1-w1-applied", "7")),
                snapshot_answer("legacy-a2", 4, "answer-2"),
                snapshot_row("legacy-w2", 5, "wake-2", source_ref("four-wake-source", "w1-w2-applied", "10")),
                snapshot_answer("legacy-a3", 6, "answer-3"),
                snapshot_row("legacy-w3", 7, "wake-3", source_ref("four-wake-source", "w1-w3-applied", "13")),
                snapshot_answer("legacy-a4", 8, "answer-4"),
                snapshot_row("legacy-w4", 9, "wake-4", source_ref("four-wake-source", "w1-w4-applied", "16"))
            ],
            "summary":null
        });
        append(&current, "current-turn", turn("current-turn"));
        append(
            &current,
            "current-chunk",
            chunk("four-wake-history", 0, &snapshot),
        );
        append(
            &current,
            "current-seal",
            seal_with("four-wake-history", 1, Some("native-transition")),
        );
        append(
            &current,
            "current-q",
            imported(
                "history:four-wake-history:0",
                vec![Message::text(Role::User, "question")],
            ),
        );
        append(
            &current,
            "current-w1",
            imported(
                "history:four-wake-history:2",
                vec![Message::text(Role::User, "wake-1")],
            ),
        );
        append(
            &current,
            "current-w2",
            imported(
                "history:four-wake-history:4",
                vec![Message::text(Role::User, "wake-2")],
            ),
        );
        append(
            &current,
            "current-w3",
            imported(
                "history:four-wake-history:6",
                vec![Message::text(Role::User, "wake-3")],
            ),
        );
        append(
            &current,
            "current-w4",
            imported(
                "history:four-wake-history:8",
                vec![Message::text(Role::User, "wake-4")],
            ),
        );
        append(&current, "new-wake", scheduler("wakeup:new", "new-wake"));
        append(&current, "new-applied", applied("new-wake"));
        append(&current, "new-consumed", consumed("new-wake"));

        let owned = [
            owned_scope("four-wake-source", 1),
            owned_scope("four-wake-current", 2),
        ];
        let store: Arc<dyn TimelineStore> = store;
        let accepted = imported_selected(&current, "current-turn", &owned, &store).await;
        assert_eq!(accepted.query, "question");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_edited_draft_without_retry_uses_the_current_visible_text() {
        let store = Arc::new(MemoryTimelineStore::default());
        let w1 = source_timeline(&store, "edit-source").await;
        let w2 = source_timeline(&store, "edit-first").await;
        let w3 = source_timeline(&store, "edit-second").await;

        append(&w1, "w1-turn", turn("w1-turn"));
        append(&w1, "w1-input", user("desktop:q", vec![text("Q original")]));
        append(
            &w1,
            "w1-representation",
            representation("desktop:q", "Q original"),
        );
        append(&w1, "w1-applied", applied("w1-input"));
        append(&w1, "w1-call", model_call("w1-turn"));
        append(&w1, "w1-consumed", consumed("w1-input"));

        let edited = json!({
            "formatVersion":1,
            "productSessionId":"desktop",
            "source":{"kind":"native-transition"},
            "contextText":{"legacy-q":"Q2 edited"},
            "messages":[
                snapshot_row("legacy-q", 1, "Q2 edited", source_ref("edit-source", "w1-applied", "3"))
            ],
            "summary":null
        });
        append(&w2, "w2-turn", turn("w2-turn"));
        append(&w2, "w2-chunk", chunk("edit-first", 0, &edited));
        append(
            &w2,
            "w2-seal",
            seal_with("edit-first", 1, Some("native-transition")),
        );
        append(
            &w2,
            "w2-q",
            imported(
                "history:edit-first:0",
                vec![Message::text(Role::User, "Q2 edited")],
            ),
        );
        append(&w2, "w2-wake", scheduler("wakeup:first", "new-wake"));
        append(&w2, "w2-applied", applied("w2-wake"));
        append(&w2, "w2-consumed", consumed("w2-wake"));

        let owned_first = [owned_scope("edit-source", 1), owned_scope("edit-first", 2)];
        let store_trait: Arc<dyn TimelineStore> = store.clone();
        let first = imported_selected(&w2, "w2-turn", &owned_first, &store_trait).await;
        assert_eq!(first.query, "Q2 edited");

        let retained = json!({
            "formatVersion":1,
            "productSessionId":"desktop",
            "source":{"kind":"native-transition"},
            "contextText":{"legacy-q":"Q2 edited"},
            "messages":[
                snapshot_row("legacy-q", 1, "Q2 edited", imported_ref("edit-first", "w2-seal", "2", &source_ref("edit-source", "w1-applied", "3")))
            ],
            "summary":null
        });
        append(&w3, "w3-turn", turn("w3-turn"));
        append(&w3, "w3-chunk", chunk("edit-second", 0, &retained));
        append(
            &w3,
            "w3-seal",
            seal_with("edit-second", 1, Some("native-transition")),
        );
        append(
            &w3,
            "w3-q",
            imported(
                "history:edit-second:0",
                vec![Message::text(Role::User, "Q2 edited")],
            ),
        );
        append(&w3, "w3-wake", scheduler("wakeup:second", "new-wake"));
        append(&w3, "w3-applied", applied("w3-wake"));
        append(&w3, "w3-consumed", consumed("w3-wake"));

        let owned_second = [
            owned_scope("edit-source", 1),
            owned_scope("edit-first", 2),
            owned_scope("edit-second", 3),
        ];
        let second = imported_selected(&w3, "w3-turn", &owned_second, &store_trait).await;
        assert_eq!(second.query, "Q2 edited");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn deleted_and_unconsumed_sources_do_not_become_the_query() {
        let store = Arc::new(MemoryTimelineStore::default());
        let w1 = source_timeline(&store, "exclude-source").await;
        let current = source_timeline(&store, "exclude-current").await;

        append(&w1, "q1-turn", turn("q1-turn"));
        append(&w1, "q1-input", user("desktop:q1", vec![text("Q1 kept")]));
        append(&w1, "q1-applied", applied("q1-input"));
        append(&w1, "q1-call", model_call("q1-turn"));
        append(&w1, "q1-consumed", consumed("q1-input"));

        append(
            &w1,
            "q2-input",
            user("desktop:q2", vec![text("Q2 deleted")]),
        );
        append(&w1, "q2-applied", applied("q2-input"));
        append(&w1, "q2-consumed", consumed("q2-input"));
        append(&w1, "q2-deleted", deleted("q2-input"));

        append(
            &w1,
            "q3-input",
            user("desktop:q3", vec![text("Q3 unconsumed")]),
        );
        append(&w1, "q3-applied", applied("q3-input"));

        let snapshot = json!({
            "formatVersion":1,
            "productSessionId":"desktop",
            "source":{"kind":"native-transition"},
            "messages":[
                snapshot_row("legacy-q1", 1, "Q1 kept", source_ref("exclude-source", "q1-applied", "3")),
                snapshot_row("legacy-q2", 2, "Q2 deleted", source_ref("exclude-source", "q2-applied", "7")),
                snapshot_row("legacy-q3", 3, "Q3 unconsumed", source_ref("exclude-source", "q3-applied", "11"))
            ],
            "summary":null
        });
        append(&current, "current-turn", turn("current-turn"));
        append(
            &current,
            "current-chunk",
            chunk("exclude-history", 0, &snapshot),
        );
        append(
            &current,
            "current-seal",
            seal_with("exclude-history", 1, Some("native-transition")),
        );
        append(
            &current,
            "current-q1",
            imported(
                "history:exclude-history:0",
                vec![Message::text(Role::User, "Q1 kept")],
            ),
        );
        append(
            &current,
            "current-q2",
            imported(
                "history:exclude-history:1",
                vec![Message::text(Role::User, "Q2 deleted")],
            ),
        );
        append(
            &current,
            "current-q3",
            imported(
                "history:exclude-history:2",
                vec![Message::text(Role::User, "Q3 unconsumed")],
            ),
        );
        append(&current, "new-wake", scheduler("wakeup:new", "new-wake"));
        append(&current, "new-applied", applied("new-wake"));
        append(&current, "new-consumed", consumed("new-wake"));

        let owned = [
            owned_scope("exclude-source", 1),
            owned_scope("exclude-current", 2),
        ];
        let store: Arc<dyn TimelineStore> = store;
        let accepted = imported_selected(&current, "current-turn", &owned, &store).await;
        assert_eq!(accepted.query, "Q1 kept");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_edited_earlier_question_does_not_replace_a_later_one() {
        let store = Arc::new(MemoryTimelineStore::default());
        let w1 = source_timeline(&store, "earlier-source").await;
        let current = source_timeline(&store, "earlier-current").await;

        append(&w1, "q1-turn", turn("q1-turn"));
        append(
            &w1,
            "q1-input",
            user("desktop:q1", vec![text("Q1 original")]),
        );
        append(&w1, "q1-applied", applied("q1-input"));
        append(&w1, "q1-call", model_call("q1-turn"));
        append(&w1, "q1-consumed", consumed("q1-input"));

        append(&w1, "q2-turn", turn("q2-turn"));
        append(&w1, "q2-input", user("desktop:q2", vec![text("Q2 later")]));
        append(&w1, "q2-applied", applied("q2-input"));
        append(&w1, "q2-call", model_call("q2-turn"));
        append(&w1, "q2-consumed", consumed("q2-input"));

        let snapshot = json!({
            "formatVersion":1,
            "productSessionId":"desktop",
            "source":{"kind":"native-transition"},
            "messages":[
                snapshot_row("legacy-q1", 1, "Q1 edited", source_ref("earlier-source", "q1-applied", "3")),
                snapshot_row("legacy-q2", 2, "Q2 later", source_ref("earlier-source", "q2-applied", "8"))
            ],
            "summary":null
        });
        append(&current, "current-turn", turn("current-turn"));
        append(
            &current,
            "current-chunk",
            chunk("earlier-history", 0, &snapshot),
        );
        append(
            &current,
            "current-seal",
            seal_with("earlier-history", 1, Some("native-transition")),
        );
        append(
            &current,
            "current-q1",
            imported(
                "history:earlier-history:0",
                vec![Message::text(Role::User, "Q1 edited")],
            ),
        );
        append(
            &current,
            "current-q2",
            imported(
                "history:earlier-history:1",
                vec![Message::text(Role::User, "Q2 later")],
            ),
        );
        append(&current, "new-wake", scheduler("wakeup:new", "new-wake"));
        append(&current, "new-applied", applied("new-wake"));
        append(&current, "new-consumed", consumed("new-wake"));

        let owned = [
            owned_scope("earlier-source", 1),
            owned_scope("earlier-current", 2),
        ];
        let store: Arc<dyn TimelineStore> = store;
        let accepted = imported_selected(&current, "current-turn", &owned, &store).await;
        assert_eq!(accepted.query, "Q2 later");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn later_consumption_wins_at_sequence_999_and_1000() {
        let store = Arc::new(MemoryTimelineStore::default());
        let w1 = source_timeline(&store, "sequence-source").await;
        let current = source_timeline(&store, "sequence-current").await;

        for index in 0..996 {
            append(
                &w1,
                &format!("padding-{index}"),
                raw("<dim-notification>padding</dim-notification>", None),
            );
        }
        append(&w1, "a-input", user("desktop:a", vec![text("A earlier")]));
        append(&w1, "b-input", user("desktop:b", vec![text("B later")]));
        append(&w1, "a-consumed", consumed("a-input"));
        append(&w1, "b-consumed", consumed("b-input"));

        let snapshot = json!({
            "formatVersion":1,
            "productSessionId":"desktop",
            "source":{"kind":"native-transition"},
            "messages":[
                snapshot_row("legacy-a", 1, "A earlier", source_ref("sequence-source", "a-input", "997")),
                snapshot_row("legacy-b", 2, "B later", source_ref("sequence-source", "b-input", "998"))
            ],
            "summary":null
        });
        append(&current, "current-turn", turn("current-turn"));
        append(
            &current,
            "current-chunk",
            chunk("sequence-history", 0, &snapshot),
        );
        append(
            &current,
            "current-seal",
            seal_with("sequence-history", 1, Some("native-transition")),
        );
        append(
            &current,
            "current-a",
            imported(
                "history:sequence-history:0",
                vec![Message::text(Role::User, "A earlier")],
            ),
        );
        append(
            &current,
            "current-b",
            imported(
                "history:sequence-history:1",
                vec![Message::text(Role::User, "B later")],
            ),
        );
        append(&current, "new-wake", scheduler("wakeup:new", "new-wake"));
        append(&current, "new-applied", applied("new-wake"));
        append(&current, "new-consumed", consumed("new-wake"));

        let owned = [
            owned_scope("sequence-source", 1),
            owned_scope("sequence-current", 2),
        ];
        let store: Arc<dyn TimelineStore> = store;
        let accepted = imported_selected(&current, "current-turn", &owned, &store).await;
        assert_eq!(accepted.query, "B later");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_restored_context_hash_maps_to_its_snapshot_message() {
        let store = Arc::new(MemoryTimelineStore::default());
        let w1 = source_timeline(&store, "restore-source").await;
        let current = source_timeline(&store, "restore-current").await;

        append(&w1, "r-turn", turn("r-turn"));
        append(
            &w1,
            "r-input",
            user("desktop:r", vec![text("restored question")]),
        );
        append(&w1, "r-applied", applied("r-input"));
        append(&w1, "r-call", model_call("r-turn"));
        append(&w1, "r-consumed", consumed("r-input"));

        let snapshot = json!({
            "formatVersion":1,
            "productSessionId":"desktop",
            "source":{"kind":"native-transition"},
            "messages":[
                snapshot_row("legacy-restored", 1, "restored question", source_ref("restore-source", "r-applied", "3"))
            ],
            "summary":null
        });
        let source = format!(
            "history:restore:restore-history:{}",
            message_hash("legacy-restored")
        );
        append(&current, "current-turn", turn("current-turn"));
        append(
            &current,
            "current-chunk",
            chunk("restore-history", 0, &snapshot),
        );
        append(
            &current,
            "current-seal",
            seal_with("restore-history", 1, Some("native-transition")),
        );
        append(
            &current,
            "current-restored",
            imported(
                &source,
                vec![Message::text(Role::User, "model history text")],
            ),
        );
        append(&current, "new-wake", scheduler("wakeup:new", "new-wake"));
        append(&current, "new-applied", applied("new-wake"));
        append(&current, "new-consumed", consumed("new-wake"));

        let owned = [
            owned_scope("restore-source", 1),
            owned_scope("restore-current", 2),
        ];
        let store: Arc<dyn TimelineStore> = store;
        let accepted = imported_selected(&current, "current-turn", &owned, &store).await;
        assert_eq!(accepted.query, "restored question");
    }
}
