use dim_agent_capabilities::{
    MetadataError, Title, TitleReply, TitleRequest, TitleSource,
    host::session_broadcast::{SessionBroadcast, SessionBroadcastEvent, session_channel},
    methods::{Interruption, MethodCall, MethodDecl, RpcError, SessionMethods, reply},
    model_provider::service::{InvokeMode, InvokeRequest, ProviderService, cancelled_on},
    settings::{ReadUser, Settings, SettingsScope, SourceDeclaration},
    timeline_tree::TimelineTree,
};
use dim_agent_runtime::{
    AgentBuilder, CollaborationRole, Names, PartRegistry, PartScope, QueryFilter, QueryOperand,
    QueryOutput, QueryPage, QueryPick, QuerySelect, QuerySpec, QueryValue, SessionLifecycle,
    SessionScope, TimelineQuery, TimelineQueryScope,
};
use dim_agent_types::{
    ContentBlock, EventKind, InputBlock, Message, ModelId, ModelRequest, ROOT_BRANCH_ID, Role,
    SystemPrompt, UserInput, markup::runtime_context,
};
use regex::Regex;
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use rutis_bridge::session::{
    Error as BridgeError, HostDispatch, Value as RpcValue, decode_value, host_key, settle,
};

use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    num::NonZeroU64,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

const SOURCE: &str = "session-title";

pub fn install(builder: &mut AgentBuilder) {
    builder.plugin(|names| Ok(Box::new(SessionTitlePlugin::new(names)?)));
}

pub use dim_agent_capabilities::{
    TitleReply as GenerateTitleReply, TitleRequest as GenerateTitleRequest, TitleUnavailableReason,
};

const SYSTEM: &str = "Write a short title for this conversation: at most 8 words, in the language of the user's message, no quotes, no trailing punctuation. Reply with the title only.";
static PUNCTUATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\p{Quotation_Mark}+|\p{P}+$").expect("valid title punctuation expression")
});
static SPACE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[\s\p{Cc}\u{FEFF}]+").expect("valid title whitespace expression")
});

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Document {
    enabled: bool,
    max_length: usize,
    model: Option<ModelId>,
}

pub(crate) struct SessionTitlePlugin {
    settings: Key<Settings>,
    parts: Key<PartRegistry>,
}
impl SessionTitlePlugin {
    pub(crate) fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            settings: names.key()?,
            parts: names.key()?,
        })
    }
}
impl DynPlugin for SessionTitlePlugin {
    fn name(&self) -> &str {
        SOURCE
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.settings.erase(), self.parts.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let settings = ctx.require_at(&self.settings)?;
            settings.register(
                ctx,
                SourceDeclaration {
                    source: SOURCE.into(),
                    user_file: "session-title.json".into(),
                    project_file: None,
                    user_only: vec![],
                    schema: json!({
                        "type":"object", "additionalProperties":false,
                        "properties":{
                            "enabled":{"type":"boolean","default":true},
                            "maxLength":{"type":"integer","minimum":10,"maximum":200,"default":80},
                            "model":{"default":null,"anyOf":[{"type":"null"},{
                                "type":"object","required":["providerId","modelId"],
                                "additionalProperties":false,"properties":{
                                    "providerId":{"type":"string","minLength":1},
                                    "modelId":{"type":"string","minLength":1}
                                }
                            }]}
                        }
                    }),
                },
            )?;
            ctx.require_at(&self.parts)?.register(
                ctx,
                PartScope::Session,
                "SessionTitle",
                |mount| Ok(Some(Box::new(SessionTitle::new(mount.names)?))),
            )?;
            Ok(Effect::Done)
        })
    }
}

#[derive(Clone)]
struct TitleStore(Arc<dyn HostDispatch>);

impl TitleStore {
    async fn metadata(
        &self,
        session_id: &str,
    ) -> Result<dim_agent_capabilities::SessionMetadata, MetadataError> {
        let reply = self
            .0
            .invoke("metadata", json!([{ "sessionId": session_id }]).into())
            .map_err(map_metadata_error)?;
        let value = settle(reply).await.map_err(map_metadata_error)?;
        decode_value(value).map_err(map_metadata_error)
    }

    async fn set_title(
        &self,
        session_id: &str,
        expected_revision: u64,
        title: Option<Title>,
    ) -> Result<u64, MetadataError> {
        let reply = self
            .0
            .invoke(
                "setTitle",
                json!([{
                    "sessionId": session_id,
                    "expectedRevision": expected_revision,
                    "title": title,
                }])
                .into(),
            )
            .map_err(map_metadata_error)?;
        let value = settle(reply).await.map_err(map_metadata_error)?;
        decode_value(value).map_err(map_metadata_error)
    }
}

fn map_metadata_error(error: BridgeError) -> MetadataError {
    match error.code() {
        Some("conflict") => MetadataError::Conflict,
        Some("not_found") => MetadataError::NotFound,
        _ => MetadataError::Storage(error.to_string()),
    }
}

struct SessionTitle {
    settings: Key<Settings>,
    tree: Key<TimelineTree>,
    store: Key<dyn HostDispatch>,
    scope: Key<SessionScope>,
    lifecycle: Key<SessionLifecycle>,
    methods: Key<SessionMethods>,
}
impl SessionTitle {
    fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            settings: names.key()?,
            tree: names.key()?,
            store: names.named("store")?,
            scope: names.key()?,
            lifecycle: names.key()?,
            methods: names.key()?,
        })
    }
}
impl DynPlugin for SessionTitle {
    fn name(&self) -> &str {
        "SessionTitle"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![
            self.settings.erase(),
            self.tree.erase(),
            self.store.erase(),
            self.scope.erase(),
            self.lifecycle.erase(),
            self.methods.erase(),
        ]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let scope = ctx.require_at(&self.scope)?;
            let config = Arc::new(
                scope
                    .describe()
                    .map_err(|error| {
                        rutis::Error::msg(format!("Session description unavailable: {error}"))
                    })?
                    .config,
            );
            let lifecycle = ctx.require_at(&self.lifecycle)?;
            let owner = Arc::new(Owner {
                ctx: ctx.clone(),
                id: scope.session_id().clone(),
                settings: ctx.require_at(&self.settings)?,
                tree: ctx.require_at(&self.tree)?,
                store: TitleStore(ctx.require_at(&self.store)?),
                state: Mutex::new(State::default()),
                stop: CancellationToken::new(),
                tasks: TaskTracker::new(),
            });
            let cleanup = owner.clone();
            ctx.effect(move || async move {
                cleanup.stop.cancel();
                cleanup.tasks.close();
                cleanup.tasks.wait().await;
                Ok(())
            })?;
            let closing = owner.clone();
            let life = lifecycle.clone();
            owner.tasks.spawn(async move {
                tokio::select! {
                    _ = life.closing() => closing.stop.cancel(),
                    _ = closing.stop.cancelled() => {},
                }
            });
            if let Some(requested) = config.initial_title.clone() {
                let writing = owner.clone();
                let published = lifecycle.clone();
                owner.tasks.spawn(async move {
                    tokio::select! {
                        active = published.activated() => {
                            if active { writing.initial(requested).await; }
                        }
                        _ = writing.stop.cancelled() => {},
                    }
                });
            }
            if config.interactive && config.collaboration_role == CollaborationRole::Leader {
                let observed = owner.clone();
                ctx.listen::<SessionBroadcast>()
                    .name(session_channel(&owner.id))
                    .on(move |record, _| {
                        if let SessionBroadcastEvent::Event { branch_id, event } = &record.record
                            && branch_id == ROOT_BRANCH_ID
                            && let EventKind::InputApplied(applied) = &event.kind
                        {
                            let state = observed.state.lock().unwrap();
                            if !observed.stop.is_cancelled()
                                && !state.generating
                                && !state.no_text
                                && state.failures < 3
                            {
                                let owner = observed.clone();
                                let lifecycle = lifecycle.clone();
                                let (sequence, id, epoch) =
                                    (event.sequence, applied.input_id.clone(), state.epoch);
                                observed.tasks.spawn(async move {
                                    tokio::select! {
                                        active = lifecycle.activated() => {
                                            if active { owner.attempt(sequence, id, epoch).await; }
                                        },
                                        _ = owner.stop.cancelled() => {},
                                    }
                                });
                            }
                        }
                        async { Ok(None) }
                    })?;
            }
            let methods = ctx.require_at(&self.methods)?;
            SessionMethods::register_handler(
                &methods,
                ctx,
                "session.rename",
                vec![MethodDecl::new(
                    "session.rename",
                    true,
                    Interruption::Report,
                )],
                Arc::new(move |call, cancel, _| {
                    let MethodCall { method, params, .. } = call;
                    let owner = owner.clone();
                    Box::pin(async move {
                        if method != "session.rename" {
                            return Err(RpcError::invalid("Invalid rename method"));
                        }
                        owner.rename(params, cancel).await
                    })
                }),
            )?;
            Ok(Effect::Done)
        })
    }
}

#[derive(Default)]
struct State {
    epoch: u64,
    generating: bool,
    failures: usize,
    no_text: bool,
}
struct Owner {
    ctx: Ctx,
    id: String,
    settings: Arc<Settings>,
    tree: Arc<TimelineTree>,
    store: TitleStore,
    state: Mutex<State>,
    stop: CancellationToken,
    tasks: TaskTracker,
}
impl Owner {
    fn current(&self, epoch: u64) -> bool {
        !self.stop.is_cancelled() && self.state.lock().unwrap().epoch == epoch
    }
    async fn document(&self) -> Result<Document, ()> {
        let snapshot = self
            .settings
            .read_user(
                ReadUser {
                    source: SOURCE.into(),
                    scope: SettingsScope::User,
                },
                dim_agent_capabilities::host::cancelled_on(&self.stop),
            )
            .await
            .map_err(|_| ())?;
        serde_json::from_value(snapshot.document).map_err(|_| ())
    }
    async fn initial(&self, requested: String) {
        let stored = self.store.metadata(&self.id).await;
        let Ok(stored) = stored else {
            tracing::info!(target: "session_title", outcome = "initial_failed", "the title record is unreadable");
            return;
        };
        if stored.revision != 0 || self.stop.is_cancelled() {
            return;
        }
        let document = self.document().await;
        let Ok(document) = document else {
            tracing::info!(target: "session_title", outcome = "initial_failed", "the title settings are unreadable");
            return;
        };
        let Some(text) = requested_title(&requested, document.max_length) else {
            tracing::info!(target: "session_title", outcome = "initial_skipped", "the requested title has no text");
            return;
        };
        let title = Title {
            text,
            source: TitleSource::Manual,
        };
        match self.store.set_title(&self.id, 0, Some(title)).await {
            Ok(_) | Err(MetadataError::Conflict) => {}
            Err(error) => {
                tracing::info!(target: "session_title", outcome = "initial_failed", %error)
            }
        }
    }
    async fn attempt(&self, sequence: u64, input_id: String, epoch: u64) {
        let started = Instant::now();
        let mut entered = false;
        let result: Result<&str, ()> = async {
            let document = self.document().await;
            if !self.current(epoch) || document.as_ref().is_ok_and(|d| !d.enabled) {
                return Ok("skipped");
            }
            let stored = self.store.metadata(&self.id).await;
            if !self.current(epoch) || stored.as_ref().is_ok_and(|m| m.title.is_some()) {
                return Ok("skipped");
            }
            let kind = |value: &str| QueryFilter::In {
                value: QueryOperand::Field {
                    path: "kind".into(),
                },
                values: vec![value.into()],
            };
            let field = |path: &str, value: Value| QueryFilter::In {
                value: QueryOperand::Field { path: path.into() },
                values: vec![value],
            };
            let request = |through, filter, select, pick| TimelineQuery {
                scope: TimelineQueryScope::Branch,
                from: None,
                through,
                include_publishing: false,
                query: QuerySpec {
                    filter: Some(filter),
                    select,
                    group_by: vec![],
                    pick,
                    order_by: vec![],
                },
                page: Some(QueryPage {
                    limit: NonZeroU64::MIN,
                    after: None,
                }),
            };
            let operator_query = request(
                None,
                QueryFilter::And {
                    conditions: vec![
                        kind("input/message"),
                        field("id", input_id.into()),
                        eligible_input(),
                    ],
                },
                QuerySelect::Fields {
                    fields: vec!["id".into()],
                },
                Some(QueryPick::First),
            );
            let operator = self
                .tree
                .read(ROOT_BRANCH_ID.into(), operator_query)
                .await
                .map_err(|_| ())?;
            let through = operator.through;
            if through < sequence {
                return Err(());
            }
            let QueryOutput::Rows { rows } = operator.result else {
                return Err(());
            };
            if rows.is_empty() {
                return Ok("skipped");
            }
            let first_query = request(
                Some(through),
                QueryFilter::And {
                    conditions: vec![
                        kind("input/applied"),
                        QueryFilter::Exists {
                            condition: Box::new(QueryFilter::And {
                                conditions: vec![
                                    kind("input/message"),
                                    QueryFilter::Compare {
                                        left: QueryOperand::Field { path: "id".into() },
                                        comparison: dim_agent_runtime::QueryComparison::Eq,
                                        right: QueryOperand::Outer {
                                            path: "data.input_id".into(),
                                        },
                                    },
                                    eligible_input(),
                                ],
                            }),
                        },
                    ],
                },
                QuerySelect::Fields {
                    fields: vec!["data.input_id".into()],
                },
                Some(QueryPick::First),
            );
            let first = self
                .tree
                .read(ROOT_BRANCH_ID.into(), first_query)
                .await
                .map_err(|_| ())?;
            let QueryOutput::Rows { rows } = first.result else {
                return Err(());
            };
            let Some(first) = rows.first() else {
                return Ok("skipped");
            };
            let [
                QueryValue::Value {
                    value: Value::String(first_id),
                },
            ] = first.values.as_slice()
            else {
                return Err(());
            };
            let input_query = request(
                Some(through),
                QueryFilter::And {
                    conditions: vec![kind("input/message"), field("id", first_id.clone().into())],
                },
                QuerySelect::Fields {
                    fields: vec!["data.user".into(), "data.blocks".into()],
                },
                Some(QueryPick::First),
            );
            let input = self
                .tree
                .read(ROOT_BRANCH_ID.into(), input_query)
                .await
                .map_err(|_| ())?;
            let QueryOutput::Rows { rows } = input.result else {
                return Err(());
            };
            let Some(row) = rows.first() else {
                return Err(());
            };
            let [user, blocks] = row.values.as_slice() else {
                return Err(());
            };
            let source = match (user, blocks) {
                (QueryValue::Value { value: user }, _) => {
                    let input: UserInput = serde_json::from_value(user.clone()).map_err(|_| ())?;
                    input
                        .content
                        .iter()
                        .enumerate()
                        .filter_map(|(index, block)| match block {
                            ContentBlock::Text { text } if !runtime_context(index, text) => {
                                Some(text.as_str())
                            }
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                }
                (_, QueryValue::Value { value: blocks }) => goal_objective(blocks).ok_or(())?,
                _ => return Ok("skipped"),
            };
            let configured_query = request(
                Some(through),
                kind("context/configured"),
                QuerySelect::Fields {
                    fields: vec![
                        "data.settings.providerId".into(),
                        "data.settings.modelId".into(),
                    ],
                },
                Some(QueryPick::Last),
            );
            let configured = self
                .tree
                .read(ROOT_BRANCH_ID.into(), configured_query)
                .await
                .map_err(|_| ())?;
            let QueryOutput::Rows { rows } = configured.result else {
                return Err(());
            };
            let model = match rows.first() {
                None => None,
                Some(row) => {
                    let [
                        QueryValue::Value {
                            value: Value::String(provider_id),
                        },
                        QueryValue::Value {
                            value: Value::String(model_id),
                        },
                    ] = row.values.as_slice()
                    else {
                        return Err(());
                    };
                    Some(ModelId {
                        provider_id: provider_id.clone(),
                        model_id: model_id.clone(),
                    })
                }
            };
            if !self.current(epoch) {
                return Ok("skipped");
            }
            {
                let mut state = self.state.lock().unwrap();
                if state.epoch != epoch || self.stop.is_cancelled() {
                    return Ok("skipped");
                }
                state.epoch += 1;
                state.generating = true;
            }
            entered = true;
            let document = document?;
            let stored = stored.map_err(|_| ())?;
            let text: String = source.chars().take(2000).collect();
            if text.trim_matches(space).is_empty() {
                self.state.lock().unwrap().no_text = true;
                return Ok("skipped");
            }
            let cancel = self.stop.child_token();
            let call = self.generate(
                document.model,
                model,
                &text,
                document.max_length,
                cancel.clone(),
            );
            tokio::pin!(call);
            let completed = tokio::select! {
                result = &mut call => result,
                _ = tokio::time::sleep(Duration::from_secs(30)) => {
                    cancel.cancel();
                    let _ = call.await;
                    Ok(fallback_title(&text, document.max_length))
                },
                _ = self.stop.cancelled() => {
                    cancel.cancel();
                    let _ = call.await;
                    return Ok("skipped");
                },
            };
            if self.stop.is_cancelled() {
                return Ok("skipped");
            }
            let text = completed?;
            if text.is_empty() {
                return Err(());
            }
            let title = Title {
                text,
                source: TitleSource::Auto,
            };
            let written = self
                .store
                .set_title(&self.id, stored.revision, Some(title))
                .await;
            match written {
                Ok(_) => Ok("completed"),
                Err(MetadataError::Storage(_)) => Err(()),
                Err(_) => Ok("discarded"),
            }
        }
        .await;
        if entered {
            let mut state = self.state.lock().unwrap();
            state.generating = false;
            if result.is_err() && !self.stop.is_cancelled() {
                state.failures += 1;
            }
        }
        if !self.stop.is_cancelled() && (entered || result.is_err()) {
            tracing::info!(target: "session_title", outcome = result.unwrap_or("failed"), duration_ms = started.elapsed().as_millis() as u64);
        }
    }
    async fn generate(
        &self,
        explicit: Option<ModelId>,
        adopted: Option<ModelId>,
        text: &str,
        max_length: usize,
        cancel: CancellationToken,
    ) -> Result<String, ()> {
        if cancel.is_cancelled() {
            return Err(());
        }
        if explicit.is_none()
            && let Some(model) = &adopted
            && let Some(generator) = self.ctx.get_at::<dyn HostDispatch>(&host_key("dimAccount"))
        {
            let request = TitleRequest {
                provider_id: model.provider_id.clone(),
                text: text.into(),
            };
            let payload = serde_json::to_value(&request).map_err(|_| ())?;
            let cancelled = {
                let cancel = cancel.clone();
                RpcValue::callback(move |_| {
                    let cancel = cancel.clone();
                    Ok(RpcValue::cancellable_future(async move {
                        cancel.cancelled().await;
                        Ok(RpcValue::Undefined)
                    }))
                })
            };
            let reply =
                match generator.invoke("title", RpcValue::List(vec![payload.into(), cancelled])) {
                    Ok(value) => settle(value).await.and_then(decode_value::<TitleReply>),
                    Err(error) => Err(error),
                };
            if cancel.is_cancelled() {
                return Err(());
            }
            match reply {
                Ok(TitleReply::Generated { title }) => {
                    let title = title_text(&title, max_length);
                    if !title.is_empty() {
                        return Ok(title);
                    }
                }
                Ok(TitleReply::Cancelled) => return Err(()),
                _ => {}
            }
        }
        if cancel.is_cancelled() {
            return Err(());
        }
        if let Some(model) = explicit.or(adopted)
            && let Some(provider) = self.ctx.get::<ProviderService>()
        {
            let mut request = ModelRequest::new(
                model.provider_id.clone(),
                model.model_id.clone(),
                vec![Message::text(Role::User, text)],
            );
            request.system = Some(Arc::new(SystemPrompt::Text(SYSTEM.into())));
            let reply = provider
                .invoke(
                    InvokeRequest {
                        request,
                        mode: InvokeMode::Once,
                    },
                    cancelled_on(&cancel),
                )
                .await;
            if cancel.is_cancelled() {
                return Err(());
            }
            if let Ok(reply) = reply {
                let title = title_text(&reply.text, max_length);
                if !title.is_empty() {
                    return Ok(title);
                }
            }
        }
        Ok(fallback_title(text, max_length))
    }
    async fn rename(&self, params: Value, cancel: CancellationToken) -> Result<Value, RpcError> {
        if self.stop.is_cancelled() {
            return Err(reloading());
        }
        let text = match params.get("title") {
            Some(Value::Null) => None,
            Some(Value::String(value)) => {
                let text = value.trim_matches(space);
                if text.is_empty()
                    || value
                        .chars()
                        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
                {
                    return Err(RpcError::invalid("Invalid title or control character"));
                }
                Some(text.to_owned())
            }
            _ => return Err(RpcError::invalid("title must be a string or null")),
        };
        let document = self.document().await;
        if self.stop.is_cancelled() || cancel.is_cancelled() {
            return Err(reloading());
        }
        let document = document
            .map_err(|_| RpcError::app(-32000, "storage_failed", "Cannot read title settings"))?;
        if text
            .as_ref()
            .is_some_and(|text| text.chars().count() > document.max_length)
        {
            return Err(RpcError::invalid("Invalid title length"));
        }
        for _ in 0..=3 {
            let stored = self.store.metadata(&self.id).await;
            if self.stop.is_cancelled() || cancel.is_cancelled() {
                return Err(reloading());
            }
            let stored = stored.map_err(metadata_error)?;
            let title = text.as_ref().map(|text| Title {
                text: text.clone(),
                source: TitleSource::Manual,
            });
            match self.store.set_title(&self.id, stored.revision, title).await {
                Ok(revision) => {
                    return reply(
                        json!({"title":text, "titleSource":text.as_ref().map(|_| "manual"), "revision":revision}),
                    );
                }
                Err(MetadataError::Conflict) => {
                    if self.stop.is_cancelled() || cancel.is_cancelled() {
                        return Err(reloading());
                    }
                }
                Err(error) => return Err(metadata_error(error)),
            }
        }
        Err(RpcError::app(
            -32000,
            "service_reloading",
            "Title changed during rename",
        ))
    }
}

const OBJECTIVE_OPENING: &str = "<objective>\n";

fn eligible_input() -> QueryFilter {
    QueryFilter::Or {
        conditions: vec![
            QueryFilter::Present {
                value: QueryOperand::Field {
                    path: "data.user".into(),
                },
            },
            QueryFilter::Any {
                field: "data.blocks".into(),
                condition: Box::new(QueryFilter::And {
                    conditions: vec![
                        QueryFilter::In {
                            value: QueryOperand::Element { path: "key".into() },
                            values: vec!["goal:state".into()],
                        },
                        QueryFilter::Contains {
                            value: QueryOperand::Element {
                                path: "text".into(),
                            },
                            text: OBJECTIVE_OPENING.into(),
                        },
                    ],
                }),
            },
        ],
    }
}

fn goal_objective(blocks: &Value) -> Option<String> {
    let blocks: Vec<InputBlock> = serde_json::from_value(blocks.clone()).ok()?;
    blocks.iter().find_map(|block| {
        let InputBlock::Raw { text, key, retire } = block;
        if *retire || key.as_deref() != Some("goal:state") {
            return None;
        }
        let rest = text.strip_prefix("<dim-goal ")?;
        let end = rest.find('>')?;
        if !rest[..end]
            .split_whitespace()
            .any(|attribute| attribute == "kind=\"state\"")
        {
            return None;
        }
        let body = &rest[end + 1..];
        let start = body.find(OBJECTIVE_OPENING)? + OBJECTIVE_OPENING.len();
        let end = start + body[start..].find("\n</objective>")?;
        let objective = unescape(&body[start..end]);
        (!objective.trim().is_empty()).then_some(objective)
    })
}

fn unescape(text: &str) -> String {
    text.replace("&quot;", "\"")
        .replace("&gt;", ">")
        .replace("&lt;", "<")
        .replace("&amp;", "&")
}

fn fallback_title(text: &str, max_length: usize) -> String {
    let text = SPACE.replace_all(text, " ");
    let text: String = text.trim_matches(space).chars().take(max_length).collect();
    text.trim_matches(space).to_owned()
}
fn requested_title(text: &str, max_length: usize) -> Option<String> {
    if text
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return None;
    }
    let text: String = text.trim_matches(space).chars().take(max_length).collect();
    let text = text.trim_matches(space);
    (!text.is_empty()).then(|| text.to_owned())
}
fn title_text(text: &str, max_length: usize) -> String {
    let line = text
        .trim_matches(space)
        .split(['\r', '\n', '\u{2028}', '\u{2029}'])
        .next()
        .expect("split has a first line")
        .trim_matches(space);
    let line = PUNCTUATION.replace_all(line, "");
    let line = SPACE.replace_all(&line, " ");
    let text: String = line.trim_matches(space).chars().take(max_length).collect();
    text.trim_matches(space).to_owned()
}
fn space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{0085}') || c == '\u{FEFF}'
}
fn reloading() -> RpcError {
    RpcError::app(
        -32000,
        "service_reloading",
        "SessionTitle is closing or reloading",
    )
}
fn metadata_error(error: MetadataError) -> RpcError {
    RpcError::app(
        -32000,
        if error == MetadataError::NotFound {
            "session_not_found"
        } else {
            "storage_failed"
        },
        error.to_string(),
    )
}
