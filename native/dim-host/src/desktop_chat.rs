//! Native chat actions. The UI cannot supply an App Server method or wire payload.
use crate::desktop_protocol::{ChatAction, MAX_FRAME_BYTES};
use dim_agent_runtime::{
    InUse, InputSnapshot, ModelProgress, QueryFilter, QueryOperand, QueryOrder, QueryOrderKey,
    QueryOutput, QueryPage, QueryPick, QuerySelect, QuerySpec, SessionConfig, TimelineKey,
    TimelineQueryDirection, TimelineReadScope, TimelineReadSegment, TimelineStore,
};
use dim_agent_types::{CatalogCapabilities, ContentBlock, EventKind, MessagePart, TurnOutcome};
use dim_app_server::{
    AgentIndex,
    model_catalog::{ModelEntry, ModelStatus},
    provider::{CreateProvider, ManagementProvider, ProviderError, ProviderPatch, ProviderService},
    storage::SessionStore,
};
use serde_json::{Value, json};
use std::{num::NonZeroU64, path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixStream,
};
use tokio_util::sync::CancellationToken;

const PAGE_SIZE: u64 = 64;
const MAX_MESSAGE_BYTES: usize = 32 * 1024;
const ACTION_TIMEOUT: Duration = Duration::from_secs(20);
const UNAVAILABLE: &str = "The chat service is not available. Try again or restart the host.";
const GENERATION_FAILED: &str =
    "The model did not complete its response. Check the provider configuration and try again.";
type ChatResult = Result<Value, &'static str>;

#[derive(Clone)]
pub(crate) struct Chat {
    pub(crate) runtime_socket: PathBuf,
    pub(crate) providers: Arc<ProviderService>,
    pub(crate) index: Arc<AgentIndex>,
    pub(crate) store: Arc<SessionStore>,
}

impl Chat {
    pub(crate) async fn execute(&self, request_id: &str, action: ChatAction) -> ChatResult {
        let cancel = CancellationToken::new();
        let _guard = cancel.clone().drop_guard();
        tokio::time::timeout(ACTION_TIMEOUT, self.action(request_id, action, &cancel))
            .await
            .unwrap_or(Err(
                "The chat request timed out. Refresh before trying again.",
            ))
    }

    async fn action(
        &self,
        request_id: &str,
        action: ChatAction,
        cancel: &CancellationToken,
    ) -> ChatResult {
        match action {
            ChatAction::ListProviders => {
                let view = self
                    .providers
                    .management(None, cancel)
                    .await
                    .map_err(provider_error)?;
                Ok(Value::Array(
                    view.providers.iter().flat_map(provider_rows).collect(),
                ))
            }
            ChatAction::SaveProvider {
                id,
                name,
                base_url,
                model_id,
                api_key,
            } => {
                self.save_provider(id, name, base_url, model_id, api_key, cancel)
                    .await
            }
            ChatAction::ListSessions => self.sessions().await,
            ChatAction::CreateSession { cwd, model } => {
                if cwd.is_empty() {
                    return Err("Choose a workspace folder first.");
                }
                let mut params = json!({
                    "cwd": cwd,
                    "tools": [],
                    "interactive": false,
                    "permissionPolicy": { "preset": "read-only" },
                });
                if let Some(model) = model {
                    params["model"] =
                        json!({ "provider": model.provider_id, "modelId": model.model_id });
                }
                let reply = Runtime::connect(&self.runtime_socket)
                    .await?
                    .call(Method::Create, params)
                    .await?;
                let id = reply["sessionId"].as_str().ok_or(UNAVAILABLE)?;
                let cwd = self
                    .index
                    .session(id)
                    .map(|(_, session)| session.config().cwd.clone())
                    .unwrap_or(cwd);
                Ok(json!({ "id": id, "title": "New Chat", "cwd": cwd }))
            }
            ChatAction::History {
                session_id,
                branch_id,
                after,
            } => self.history(session_id, branch_id, after).await,
            ChatAction::Submit {
                session_id,
                branch_id,
                text,
            } => {
                check_main(&session_id, &branch_id)?;
                if text.trim().is_empty() || text.len() > 256 * 1024 {
                    return Err("Enter a non-empty message under 256 KB.");
                }
                let config = self
                    .store
                    .session_config_text(&session_id)
                    .await
                    .map_err(|_| UNAVAILABLE)?;
                let config: SessionConfig =
                    serde_json::from_str(&config.ok_or("Conversation not found.")?)
                        .map_err(|_| "This conversation cannot be used for text chat.")?;
                if !config.tools.as_ref().is_some_and(Vec::is_empty) || config.interactive {
                    return Err("This conversation is not configured for tool-free text chat.");
                }
                let submission_id =
                    uuid::Uuid::parse_str(request_id).unwrap_or_else(|_| uuid::Uuid::new_v4());
                Runtime::connect(&self.runtime_socket)
                    .await?
                    .call(
                        Method::Submit,
                        json!({
                            "sessionId": session_id,
                            "branchId": branch_id,
                            "submissionId": submission_id.to_string(),
                            "text": text,
                        }),
                    )
                    .await?;
                Ok(Value::Null)
            }
            ChatAction::Stop {
                session_id,
                branch_id,
            } => {
                check_main(&session_id, &branch_id)?;
                Runtime::connect(&self.runtime_socket)
                    .await?
                    .call(
                        Method::Stop,
                        json!({
                            "sessionId": session_id, "branchId": branch_id,
                        }),
                    )
                    .await?;
                Ok(Value::Null)
            }
        }
    }

    async fn sessions(&self) -> ChatResult {
        let mut rpc = Runtime::connect(&self.runtime_socket).await?;
        let mut params = json!({ "limit": 100 });
        let mut sessions = Vec::new();
        loop {
            let result = rpc.call(Method::Catalog, params.clone()).await?;
            let rows = result["sessions"].as_array().ok_or(UNAVAILABLE)?;
            for row in rows {
                let id = row["sessionId"].as_str().ok_or(UNAVAILABLE)?;
                let cwd = row["cwd"].as_str().ok_or(UNAVAILABLE)?;
                sessions.push(json!({ "id": id, "title": row["title"].as_str().filter(|title| !title.is_empty()).unwrap_or("New Chat"), "cwd": cwd }));
            }
            match result["nextCursor"].as_str() {
                Some(cursor) if params["cursor"].as_str() != Some(cursor) => {
                    params["cursor"] = json!(cursor)
                }
                Some(_) => return Err(UNAVAILABLE),
                None => return Ok(Value::Array(sessions)),
            }
        }
    }

    async fn history(&self, session_id: String, branch_id: String, after: u64) -> ChatResult {
        check_main(&session_id, &branch_id)?;
        let running = || {
            self.index.session(&session_id).is_some_and(|(_, session)| {
                session.in_use() == Some(InUse::Running)
                    || session
                        .state(&branch_id)
                        .is_ok_and(|state| state.running || state.stopping)
                    || session
                        .get::<InputSnapshot>(&branch_id)
                        .ok()
                        .flatten()
                        .is_some_and(|input| input.queued > 0)
            })
        };
        let initially_running = running();
        let progress = self
            .index
            .session(&session_id)
            .and_then(|(_, session)| session.get::<ModelProgress>(&branch_id).ok().flatten());
        let store = self.store.timeline_store();
        let key = TimelineKey {
            session_id: session_id.clone(),
            branch_id: branch_id.clone(),
        };
        let head = store
            .head(&key)
            .await
            .map_err(|_| "Conversation not found.")?;
        if after > head {
            return Err("History position is newer than the conversation.");
        }
        let through = head.min(after.saturating_add(PAGE_SIZE));
        let mut messages = Vec::new();
        let mut failure = None;
        if through > after {
            let scope = TimelineReadScope {
                key: key.clone(),
                through,
                segments: vec![TimelineReadSegment {
                    branch_id: branch_id.clone(),
                    from: after + 1,
                    through,
                    stored_through: through,
                    tail: vec![],
                }],
            };
            let query = QuerySpec {
                filter: Some(QueryFilter::In {
                    value: QueryOperand::Field {
                        path: "kind".into(),
                    },
                    values: [
                        "input/message",
                        "step/model-output-end",
                        "turn/start",
                        "turn/end",
                    ]
                    .into_iter()
                    .map(Value::from)
                    .collect(),
                }),
                select: QuerySelect::Events,
                group_by: vec![],
                pick: None,
                order_by: vec![QueryOrder {
                    key: QueryOrderKey::Position,
                    direction: TimelineQueryDirection::Ascending,
                }],
            };
            let page = QueryPage {
                limit: NonZeroU64::new(PAGE_SIZE).unwrap(),
                after: None,
            };
            let result = store
                .query(&scope, &query, Some(&page))
                .await
                .map_err(|_| UNAVAILABLE)?;
            let QueryOutput::Events { events } = result.result else {
                return Err(UNAVAILABLE);
            };
            if result.next.is_some() {
                return Err(UNAVAILABLE);
            }
            for row in events {
                let event = &row.event;
                if event.parent_call_id.is_some() {
                    continue;
                }
                let (role, text) = match &event.kind {
                    EventKind::InputMessage(input) => {
                        let Some(user) = &input.user else { continue };
                        (
                            "user",
                            bounded_text(user.content.iter().filter_map(|part| match part {
                                ContentBlock::Text { text } => Some(text.as_str()),
                                _ => None,
                            })),
                        )
                    }
                    EventKind::ModelOutputEnd(output) => (
                        "assistant",
                        request_text(
                            &*store,
                            &key,
                            row.position.sequence - 1,
                            &output.request_id,
                            None,
                        )
                        .await?,
                    ),
                    EventKind::TurnStart(_) => {
                        failure = None;
                        continue;
                    }
                    EventKind::TurnEnd(turn) => {
                        failure = matches!(turn.outcome, TurnOutcome::Failed { .. })
                            .then_some(GENERATION_FAILED);
                        continue;
                    }
                    _ => continue,
                };
                if !text.is_empty() {
                    messages.push(json!({ "id": event.id, "role": role, "text": text, "sequence": row.position.sequence }));
                }
            }
        }
        let live_text = match progress.as_ref() {
            Some(progress) if through == head => match progress.request_id.as_deref() {
                Some(id) => request_text(&*store, &key, through, id, Some(progress)).await?,
                None => String::new(),
            },
            _ => String::new(),
        };
        Ok(json!({
            "messages": messages, "through": through, "hasMore": through < head,
            "isRunning": initially_running || running(), "failure": failure,
            "liveText": (!live_text.is_empty()).then_some(live_text),
        }))
    }

    async fn save_provider(
        &self,
        id: Option<String>,
        name: String,
        base_url: String,
        model_id: String,
        api_key: Option<String>,
        cancel: &CancellationToken,
    ) -> ChatResult {
        let name = name.trim();
        let model_id = model_id.trim();
        if name.is_empty() || name.len() > 256 || model_id.is_empty() || model_id.len() > 512 {
            return Err("Enter a provider name and a model ID.");
        }
        let base_url = base_url.trim().trim_end_matches('/');
        let url = url::Url::parse(base_url).map_err(|_| "Enter a valid HTTP or HTTPS base URL.")?;
        if base_url.len() > 2048
            || !matches!(url.scheme(), "http" | "https")
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err("Use an HTTP or HTTPS base URL without credentials, query or fragment.");
        }
        let loopback = match url.host() {
            Some(url::Host::Domain(host)) => host == "localhost",
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        };
        let api_key = api_key.filter(|value| !value.is_empty());
        if api_key
            .as_ref()
            .is_some_and(|value| value.len() > 8192 || value.contains(['\r', '\n']))
        {
            return Err("The API key is invalid.");
        }
        if api_key.is_some() && url.scheme() != "https" && !loopback {
            return Err("Use HTTPS when sending an API key to a remote provider.");
        }
        let provider = if let Some(id) = id {
            let current = self
                .providers
                .management(Some(id.clone()), cancel)
                .await
                .map_err(provider_error)?;
            let current = current
                .providers
                .into_iter()
                .find(|provider| editable_provider(provider) && provider.provider_id == id)
                .ok_or("This provider cannot be edited by native chat.")?;
            let current_connection = current.connection.as_ref().ok_or(UNAVAILABLE)?;
            if !current
                .models
                .as_ref()
                .is_some_and(|models| models.iter().any(|model| model.model.model_id == model_id))
            {
                return Err("Add a new provider to configure a different model ID.");
            }
            if current_connection.credential_configured {
                if current_connection.base_url.trim_end_matches('/') != base_url
                    && api_key.is_none()
                {
                    return Err("Enter an API key to change the provider's base URL.");
                }
                if url.scheme() != "https" && !loopback {
                    return Err("Use HTTPS when sending an API key to a remote provider.");
                }
            }
            if api_key.is_some()
                && current_connection.auth == dim_app_server::provider::StaticAuth::Anonymous
            {
                return Err("Add a new provider to enable API key authentication.");
            }
            let mut patch = json!({});
            if current.display_name != name {
                patch["displayName"] = json!(name);
            }
            if current_connection.base_url.trim_end_matches('/') != base_url {
                patch["baseUrl"] = json!(base_url);
            }
            if let Some(value) = api_key {
                patch["credential"] = json!({ "action": "set", "value": value });
            }
            if patch.as_object().is_some_and(|map| map.is_empty()) {
                current
            } else {
                let patch: ProviderPatch =
                    serde_json::from_value(patch).map_err(|_| "Invalid provider configuration.")?;
                self.providers
                    .update(id, current.version.ok_or(UNAVAILABLE)?, patch, cancel)
                    .await
                    .map_err(provider_error)?
            }
        } else {
            let id = uuid::Uuid::new_v4().to_string();
            let auth = if api_key.is_some() {
                "bearer"
            } else {
                "anonymous"
            };
            let mut connection = json!({ "driverKind": "openai-compatible", "baseUrl": base_url, "auth": { "type": auth } });
            if let Some(value) = api_key {
                connection["credential"] = json!({ "action": "set", "value": value });
            }
            let capabilities = CatalogCapabilities {
                tool_calling: false,
                structured_output: false,
                ..CatalogCapabilities::with_limits(8192, 2048)
            };
            let model = ModelEntry {
                model_id: model_id.into(),
                display_name: model_id.into(),
                status: ModelStatus::Active,
                capabilities,
                model_guide_prompt: None,
                metadata: None,
            };
            let input: CreateProvider = serde_json::from_value(json!({
                "providerId": id, "displayName": name, "enabled": true,
                "connection": connection, "models": [model],
            }))
            .map_err(|_| "Invalid provider configuration.")?;
            self.providers
                .create(input, cancel)
                .await
                .map_err(provider_error)?
        };
        provider_rows(&provider)
            .into_iter()
            .find(|row| row["modelId"].as_str() == Some(model_id))
            .ok_or(
                "The model is not available from this provider. Verify the model ID and endpoint.",
            )
    }
}

fn check_main(session_id: &str, branch_id: &str) -> Result<(), &'static str> {
    if session_id.is_empty() || session_id.len() > 128 || branch_id != "main" {
        return Err("Select the main branch of a conversation.");
    }
    Ok(())
}

fn bounded_text<'a>(parts: impl Iterator<Item = &'a str>) -> String {
    let mut text = String::new();
    for part in parts {
        if !append_text(&mut text, part) {
            break;
        }
    }
    text
}

fn append_text(text: &mut String, part: &str) -> bool {
    if text.len() > MAX_MESSAGE_BYTES {
        return false;
    }
    let available = MAX_MESSAGE_BYTES - text.len();
    if part.len() > available {
        text.push_str(&part[..part.floor_char_boundary(available)]);
        text.push_str("\n[…]");
        return false;
    }
    text.push_str(part);
    true
}

// Streaming providers write deltas without necessarily writing ModelContent.
// Reconstruct the output at its settlement sequence, independently of the
// desktop history cursor (which may begin after all its delta events).
async fn request_text(
    store: &dyn TimelineStore,
    key: &TimelineKey,
    through: u64,
    request_id: &str,
    progress: Option<&ModelProgress>,
) -> Result<String, &'static str> {
    if through == 0 {
        return Ok(String::new());
    }
    let scope = |from| TimelineReadScope {
        key: key.clone(),
        through,
        segments: vec![TimelineReadSegment {
            branch_id: key.branch_id.clone(),
            from,
            through,
            stored_through: through,
            tail: vec![],
        }],
    };
    let matching = |kinds: &[&str]| QueryFilter::And {
        conditions: vec![
            QueryFilter::In {
                value: QueryOperand::Field {
                    path: "kind".into(),
                },
                values: kinds.iter().copied().map(Value::from).collect(),
            },
            QueryFilter::In {
                value: QueryOperand::Field {
                    path: "data.request_id".into(),
                },
                values: vec![request_id.into()],
            },
            QueryFilter::Not {
                condition: Box::new(QueryFilter::Present {
                    value: QueryOperand::Field {
                        path: "parent_call_id".into(),
                    },
                }),
            },
        ],
    };
    let mut query = QuerySpec {
        filter: Some(matching(if progress.is_some() {
            &["step/model-start", "step/model-output-end"]
        } else {
            &["step/model-start"]
        })),
        select: QuerySelect::Events,
        group_by: vec![],
        pick: Some(QueryPick::Last),
        order_by: vec![],
    };
    let single = QueryPage {
        limit: NonZeroU64::MIN,
        after: None,
    };
    let start = store
        .query(&scope(1), &query, Some(&single))
        .await
        .map_err(|_| UNAVAILABLE)?;
    let QueryOutput::Events { events } = start.result else {
        return Err(UNAVAILABLE);
    };
    if events
        .first()
        .is_some_and(|row| matches!(row.event.kind, EventKind::ModelOutputEnd(_)))
    {
        // A durable end can race the progress read. Never preview settled text.
        return Ok(String::new());
    }
    let mut from = events
        .first()
        .map_or(1, |event| event.position.sequence + 1);
    let mut text = String::new();
    if from > through {
        return Ok(merge_progress(text, progress));
    }
    query.filter = Some(matching(&["step/model-content"]));
    let complete = store
        .query(&scope(from), &query, Some(&single))
        .await
        .map_err(|_| UNAVAILABLE)?;
    let QueryOutput::Events { events } = complete.result else {
        return Err(UNAVAILABLE);
    };
    if let Some(event) = events.first() {
        if let EventKind::ModelContent(output) = &event.event.kind {
            text = bounded_text(output.content.iter().filter_map(|part| match part {
                MessagePart::Text { text, .. } => Some(text.as_str()),
                _ => None,
            }));
        }
        from = event.position.sequence + 1;
    }
    if from > through {
        return Ok(merge_progress(text, progress));
    }
    let scope = scope(from);
    query.filter = Some(matching(&["step/text"]));
    query.pick = None;
    let mut page = QueryPage {
        limit: NonZeroU64::new(PAGE_SIZE).unwrap(),
        after: None,
    };
    loop {
        let reply = store
            .query(&scope, &query, Some(&page))
            .await
            .map_err(|_| UNAVAILABLE)?;
        let QueryOutput::Events { events } = reply.result else {
            return Err(UNAVAILABLE);
        };
        for row in events {
            if let EventKind::Text(delta) = &row.event.kind {
                if !append_text(&mut text, &delta.delta) {
                    return Ok(text);
                }
            }
        }
        let Some(next) = reply.next else {
            return Ok(merge_progress(text, progress));
        };
        page.after = Some(next);
    }
}

fn merge_progress(mut text: String, progress: Option<&ModelProgress>) -> String {
    let Some(progress) = progress else {
        return text;
    };
    // The durable read may also see deltas still present in the progress snapshot.
    // Keep the newer durable suffix unless the snapshot extends beyond it.
    let len = text.chars().count() as u64;
    let Some(overlap) = len.checked_sub(progress.text_offset) else {
        return text;
    };
    if let Some((byte, _)) = progress.text.char_indices().nth(overlap as usize) {
        append_text(&mut text, &progress.text[byte..]);
    }
    text
}

fn editable_provider(provider: &ManagementProvider) -> bool {
    provider.source == "custom"
        && provider.credential_authority == "static"
        && provider
            .connection
            .as_ref()
            .is_some_and(|c| c.driver_kind == "openai-compatible")
}

fn provider_rows(provider: &ManagementProvider) -> Vec<Value> {
    if !editable_provider(provider) || provider.enabled != Some(true) {
        return vec![];
    }
    let base_url = &provider.connection.as_ref().unwrap().base_url;
    provider
        .models
        .iter()
        .flatten()
        .filter(|model| model.enabled && model.unavailable_reason.is_none())
        .map(|model| {
            json!({
                "id": provider.provider_id, "name": provider.display_name,
                "baseURL": base_url, "modelId": model.model.model_id,
            })
        })
        .collect()
}

fn provider_error(error: ProviderError) -> &'static str {
    match error {
        ProviderError::NotFound => "Provider or model not found.",
        ProviderError::Conflict(_) => "The provider changed. Refresh and try again.",
        ProviderError::AuthRequired => "The provider needs an API key.",
        ProviderError::InvalidConfig(_) => {
            "The provider configuration was rejected. Check the endpoint and model ID."
        }
        _ => "Could not save or load the provider. Check its configuration and availability.",
    }
}

#[derive(Clone, Copy)]
enum Method {
    Hello,
    Catalog,
    Create,
    Submit,
    Stop,
}

impl Method {
    fn name(self) -> &'static str {
        match self {
            Self::Hello => "hello",
            Self::Catalog => "session.catalog",
            Self::Create => "session.create",
            Self::Submit => "session.submit",
            Self::Stop => "session.stop",
        }
    }
    fn failure(self) -> &'static str {
        match self {
            Self::Create => {
                "Could not create the conversation. Check the workspace folder and selected model."
            }
            Self::Submit => {
                "Could not confirm the message. Refresh the conversation before trying again."
            }
            Self::Stop => "Could not stop the conversation. It may have already ended.",
            _ => UNAVAILABLE,
        }
    }
}

struct Runtime {
    stream: BufReader<UnixStream>,
    next_id: u64,
}

impl Runtime {
    async fn connect(path: &std::path::Path) -> Result<Self, &'static str> {
        let stream = UnixStream::connect(path).await.map_err(|_| UNAVAILABLE)?;
        let mut rpc = Self {
            stream: BufReader::new(stream),
            next_id: 1,
        };
        rpc.call(
            Method::Hello,
            json!({
                "protocolVersion": dim_app_server::protocol::PROTOCOL_VERSION,
                "clientKind": "other",
            }),
        )
        .await?;
        Ok(rpc)
    }

    async fn call(&mut self, method: Method, params: Value) -> ChatResult {
        let id = self.next_id;
        self.next_id += 1;
        let mut request = serde_json::to_vec(&json!({
            "jsonrpc": "2.0", "id": id, "method": method.name(), "params": params,
        }))
        .map_err(|_| UNAVAILABLE)?;
        if request.len() >= MAX_FRAME_BYTES {
            return Err(UNAVAILABLE);
        }
        request.push(b'\n');
        self.stream
            .get_mut()
            .write_all(&request)
            .await
            .map_err(|_| UNAVAILABLE)?;
        let mut line = Vec::new();
        loop {
            let available = self.stream.fill_buf().await.map_err(|_| UNAVAILABLE)?;
            if available.is_empty() {
                return Err(UNAVAILABLE);
            }
            let n = available
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or(available.len(), |i| i + 1);
            if line.len() + n > MAX_FRAME_BYTES + 1 {
                return Err(UNAVAILABLE);
            }
            let done = available[n - 1] == b'\n';
            line.extend_from_slice(&available[..n]);
            self.stream.consume(n);
            if done {
                let reply: Value = serde_json::from_slice(&line).map_err(|_| UNAVAILABLE)?;
                if reply["id"].as_u64() == Some(id) {
                    return reply.get("result").cloned().ok_or_else(|| method.failure());
                }
                if reply.get("method").and_then(Value::as_str).is_none() {
                    return Err(UNAVAILABLE);
                }
                line.clear();
            }
        }
    }
}
