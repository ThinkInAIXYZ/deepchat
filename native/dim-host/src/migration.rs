use crate::{facts::*, inputs::DeepChatInputMetadata};
use dim_agent_capabilities::{
    methods::{Interruption, MethodDecl, RpcError, SessionMethods, params, reply},
    timeline_tree::TreeCommands,
};
use dim_agent_runtime::{AgentBuilder, Branch, Feature, Names};
use dim_agent_types::{
    AgentEvent, ContentBlock, EventKind, ExtensionEvent, Message as ContextMessage, MessageContent,
    MessagePart, Role,
};
use rutis::Ctx;
use rutis::host::{BoxFuture, CtxHost, DynPlugin, Effect, Key, TypeKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub fn install(builder: &mut AgentBuilder) {
    builder.require_feature(
        Feature::new("DeepChatHistoryImport").session("DeepChatHistoryImport", |names| {
            Ok(Box::new(Import::new(names)?))
        }),
    );
}
fn hash(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))
}
fn invalid(message: &str) -> RpcError {
    RpcError::invalid(message)
}
#[derive(Clone, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Manifest {
    migration_id: String,
    product_session_id: String,
    digest: String,
    chunks: u32,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    #[serde(rename = "sessionId")]
    _session_id: String,
    branch_id: String,
    migration_id: String,
    manifest: Option<Manifest>,
    index: Option<u32>,
    payload: Option<String>,
    checksum: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    format_version: u8,
    product_session_id: String,
    messages: Vec<Message>,
    summary: Option<String>,
    context_from_order_seq: Option<u64>,
    #[serde(default)]
    pending_inputs: Vec<Value>,
    #[serde(default)]
    excluded_context_message_ids: Vec<String>,
    #[serde(default)]
    images: BTreeMap<String, Vec<ContentBlock>>,
    #[serde(default)]
    context_text: BTreeMap<String, String>,
    #[serde(default)]
    source: Value,
    plugin_hook_state: Option<Vec<Value>>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Message {
    id: String,
    session_id: String,
    order_seq: u64,
    role: String,
    content: String,
    metadata: String,
    status: String,
    created_at: u64,
    updated_at: u64,
}

fn is_compaction_message(message: &Message) -> bool {
    serde_json::from_str::<Value>(&message.metadata)
        .ok()
        .and_then(|value| {
            value
                .get("messageType")
                .and_then(Value::as_str)
                .map(|kind| kind == "compaction")
        })
        .unwrap_or(false)
}

impl Snapshot {
    fn validate_context_text(&self) -> Result<(), RpcError> {
        if self
            .context_text
            .keys()
            .any(|id| !self.messages.iter().any(|message| message.id == *id))
        {
            return Err(invalid("Invalid imported context text association"));
        }
        Ok(())
    }

    fn context_text<'a>(&'a self, message: &'a Message) -> &'a str {
        self.context_text
            .get(&message.id)
            .map(String::as_str)
            .unwrap_or(&message.content)
    }

    fn context_messages(&self, message: &Message) -> Result<Vec<ContextMessage>, RpcError> {
        if is_compaction_message(message) {
            return Ok(Vec::new());
        }
        let content: Value = serde_json::from_str(&message.content)
            .map_err(|_| invalid("Invalid imported message content"))?;
        let mut messages = Vec::new();
        if message.role == "user" {
            let text = self
                .context_text
                .get(&message.id)
                .map(String::as_str)
                .or_else(|| content.get("text").and_then(Value::as_str))
                .unwrap_or(&message.content);
            messages.push(ContextMessage::text(Role::User, text));
        } else if let Some(blocks) = content.as_array() {
            for (index, block) in blocks.iter().enumerate() {
                match block["type"].as_str() {
                    Some("content" | "error") => {
                        if let Some(text) =
                            block["content"].as_str().filter(|text| !text.is_empty())
                        {
                            messages.push(ContextMessage::text(Role::Assistant, text));
                        }
                    }
                    Some("tool_call") => {
                        if block["extra"]["dimParentCallId"].is_string() {
                            continue;
                        }
                        let tool = &block["tool_call"];
                        let input = tool["params"]
                            .as_str()
                            .and_then(|params| serde_json::from_str::<Value>(params).ok())
                            .and_then(|value| value.as_object().cloned());
                        let name = tool["name"].as_str().filter(|name| !name.is_empty());
                        if tool["id"].as_str().is_none_or(str::is_empty)
                            || name.is_none()
                            || input.is_none()
                        {
                            messages.push(ContextMessage::text(Role::Assistant, format!(
                                "Historical tool record with invalid identity or arguments (not executable): {tool}"
                            )));
                            continue;
                        }
                        let id = format!("history-{}-{index}", hash(&message.id));
                        messages.push(
                            serde_json::from_value(json!({
                                "role":"assistant", "content":[{
                                    "type":"tool_use", "id":id, "name":name, "input":input
                                }]
                            }))
                            .map_err(|_| invalid("Invalid imported tool call"))?,
                        );
                        let response = tool["response"].as_str();
                        messages.push(serde_json::from_value(json!({
                            "role":"tool_result", "content":[{
                                "type":"tool_result", "tool_use_id":id,
                                "content":response.unwrap_or("Historical tool call did not complete; no action was replayed."),
                                "is_error":response.is_none() || block["status"] != "success"
                            }]
                        })).map_err(|_| invalid("Invalid imported tool result"))?);
                    }
                    _ => {}
                }
            }
        } else {
            messages.push(ContextMessage::text(
                Role::Assistant,
                self.context_text(message),
            ));
        }
        if let Some(images) = self
            .images
            .get(&message.id)
            .filter(|images| !images.is_empty())
        {
            messages.push(ContextMessage {
                role: Role::User,
                content: MessageContent::Parts(
                    images
                        .iter()
                        .filter_map(|block| match block {
                            ContentBlock::Image { source } => Some(MessagePart::Image {
                                source: source.clone(),
                            }),
                            _ => None,
                        })
                        .collect(),
                ),
            });
        }
        if !messages.is_empty() {
            dim_agent_capabilities::history::validate_imported_messages(&messages)
                .map_err(RpcError::invalid)?;
        }
        Ok(messages)
    }
}

async fn append_history(
    metadata: &DeepChatInputMetadata,
    source: String,
    messages: Vec<ContextMessage>,
) -> Result<(), RpcError> {
    if messages.is_empty() {
        return Ok(());
    }
    let found = events(
        &metadata.timeline,
        and(vec![
            equal("kind", json!("history-import/messages")),
            equal("data.source", json!(source)),
        ]),
    )
    .await?;
    if found.is_empty() {
        dim_agent_capabilities::history::validate_imported_messages(&messages)
            .map_err(RpcError::invalid)?;
        metadata.timeline.append(
            EventKind::Extension(
                ExtensionEvent::new(
                    "history-import",
                    "messages",
                    json!({"source":source,"messages":messages}),
                )
                .map_err(RpcError::invalid)?
                .with_context_flags(true, false),
            )
            .into(),
        )?;
    }
    Ok(())
}

async fn records(
    metadata: &DeepChatInputMetadata,
    id: &str,
) -> Result<Vec<Arc<AgentEvent>>, RpcError> {
    events(
        &metadata.timeline,
        and(vec![
            one_of(
                "kind",
                json!([
                    "deepchat/history-begin",
                    "deepchat/history-chunk",
                    "deepchat/history-sealed"
                ]),
            ),
            equal("data.migrationId", json!(id)),
        ]),
    )
    .await
}
fn data(event: &AgentEvent) -> &Value {
    let EventKind::Extension(extension) = &event.kind else {
        unreachable!()
    };
    extension.data()
}
fn name(event: &AgentEvent) -> &str {
    let EventKind::Extension(extension) = &event.kind else {
        unreachable!()
    };
    extension.name()
}
fn manifest(records: &[Arc<AgentEvent>]) -> Result<Manifest, RpcError> {
    let begin = records
        .iter()
        .find(|event| name(event) == "history-begin")
        .ok_or_else(|| invalid("History import has not begun"))?;
    serde_json::from_value(data(begin).clone()).map_err(|_| invalid("Invalid history manifest"))
}
fn sealed(records: &[Arc<AgentEvent>]) -> Option<Value> {
    records.iter().find(|event|name(event)=="history-sealed").map(|event|json!({"sealed":true,"migrationId":data(event)["migrationId"],"sequence":event.sequence.to_string(),"eventId":event.id}))
}
fn status(records: &[Arc<AgentEvent>]) -> Value {
    sealed(records).unwrap_or_else(||json!({"sealed":false,"uploaded":records.iter().filter(|event|name(event)=="history-chunk").map(|event|data(event)["index"].clone()).collect::<Vec<_>>()}))
}
pub(crate) async fn check_ready(metadata: &DeepChatInputMetadata) -> Result<(), RpcError> {
    let incomplete=events(&metadata.timeline,and(vec![extension("history-begin"),
        json!({"op":"not","condition":{"op":"exists","condition":and(vec![extension("history-sealed"),
            json!({"op":"compare","left":field("data.migrationId"),"comparison":"eq","right":{"kind":"outer","path":"data.migrationId"}})
        ])}})
    ])).await?;
    if incomplete.is_empty() {
        Ok(())
    } else {
        Err(RpcError::service(
            "migration_incomplete",
            "Finish the history import before submitting new input",
        ))
    }
}
async fn begin(metadata: &DeepChatInputMetadata, p: &Request) -> Result<Value, RpcError> {
    let next = p
        .manifest
        .as_ref()
        .ok_or_else(|| invalid("History import requires a manifest"))?;
    if next.migration_id != p.migration_id
        || next.product_session_id.is_empty()
        || next.product_session_id.len() > 256
        || !(1..=2048).contains(&next.chunks)
        || next.digest.len() != 64
        || !next.digest.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(invalid("Invalid history manifest"));
    }
    let found = records(metadata, &p.migration_id).await?;
    if !found.is_empty() {
        if manifest(&found)? != *next {
            return Err(invalid("History import identity was reused"));
        }
        return Ok(status(&found));
    }
    if !events(
        &metadata.timeline,
        one_of("kind", json!(["deepchat/history-begin", "turn/start"])),
    )
    .await?
    .is_empty()
    {
        return Err(invalid(
            "History can only be imported into an unused native session",
        ));
    }
    append(
        &metadata.timeline,
        "history-begin",
        serde_json::to_value(next).map_err(|_| invalid("Invalid history manifest"))?,
    )?;
    Ok(json!({"sealed":false,"uploaded":[]}))
}
async fn chunk(metadata: &DeepChatInputMetadata, p: &Request) -> Result<Value, RpcError> {
    let found = records(metadata, &p.migration_id).await?;
    let manifest = manifest(&found)?;
    let index = p
        .index
        .ok_or_else(|| invalid("Missing history chunk index"))?;
    let payload = p
        .payload
        .as_deref()
        .ok_or_else(|| invalid("Missing history chunk"))?;
    let checksum = p
        .checksum
        .as_deref()
        .ok_or_else(|| invalid("Missing history chunk digest"))?;
    if index >= manifest.chunks || payload.len() > 1024 * 1024 || hash(payload) != checksum {
        return Err(invalid("Invalid history chunk"));
    }
    if let Some(previous) = found
        .iter()
        .find(|event| name(event) == "history-chunk" && data(event)["index"] == index)
    {
        if data(previous)["payload"] != payload || data(previous)["checksum"] != checksum {
            return Err(invalid("History chunk identity was reused"));
        }
        return Ok(json!({"uploaded":index}));
    }
    if sealed(&found).is_some() {
        return Err(invalid("History import is already sealed"));
    }
    append(
        &metadata.timeline,
        "history-chunk",
        json!({"migrationId":p.migration_id,"index":index,"payload":payload,"checksum":checksum}),
    )?;
    Ok(json!({"uploaded":index}))
}
fn read_payload(found: &[Arc<AgentEvent>], manifest: &Manifest) -> Result<String, RpcError> {
    let mut chunks = BTreeMap::new();
    for event in found {
        if name(event) == "history-chunk" {
            let index = data(event)["index"]
                .as_u64()
                .ok_or_else(|| invalid("Invalid history chunk index"))?;
            let payload = data(event)["payload"]
                .as_str()
                .ok_or_else(|| invalid("Invalid history chunk payload"))?;
            if data(event)["checksum"] != hash(payload) || chunks.insert(index, payload).is_some() {
                return Err(invalid("History chunks conflict"));
            }
        }
    }
    if chunks.len() != manifest.chunks as usize
        || chunks.keys().copied().ne(0..u64::from(manifest.chunks))
    {
        return Err(invalid("History import is incomplete"));
    }
    let payload = chunks.values().copied().collect::<String>();
    if hash(&payload) != manifest.digest {
        return Err(invalid("History import digest mismatch"));
    }
    Ok(payload)
}

pub(crate) async fn pending_drafts(
    metadata: &DeepChatInputMetadata,
) -> Result<Option<(Vec<Value>, u64)>, RpcError> {
    let seals = events(&metadata.timeline, extension("history-sealed")).await?;
    let Some(seal) = seals.last() else {
        return Ok(None);
    };
    if data(seal).get("pendingDrafts") == Some(&json!(0)) {
        return Ok(None);
    }
    let id = data(seal)["migrationId"]
        .as_str()
        .ok_or_else(|| invalid("Missing history identity"))?;
    let found = records(metadata, id).await?;
    let manifest = manifest(&found)?;
    let snapshot: Snapshot = serde_json::from_str(&read_payload(&found, &manifest)?)
        .map_err(|_| invalid("Invalid draft source snapshot"))?;
    crate::legacy_queue::validate(&snapshot.pending_inputs, &manifest.product_session_id)?;
    Ok(Some((snapshot.pending_inputs, seal.sequence)))
}

async fn commit(
    tree: &TreeCommands,
    metadata: &DeepChatInputMetadata,
    p: &Request,
) -> Result<Value, RpcError> {
    let found = records(metadata, &p.migration_id).await?;
    if let Some(result) = sealed(&found) {
        return Ok(result);
    }
    let manifest = manifest(&found)?;
    let payload = read_payload(&found, &manifest)?;
    let snapshot: Snapshot =
        serde_json::from_str(&payload).map_err(|_| invalid("Invalid history snapshot"))?;
    if snapshot.format_version != 1 || snapshot.product_session_id != manifest.product_session_id {
        return Err(invalid(
            "History snapshot identity does not match its manifest",
        ));
    }
    crate::legacy_queue::validate(&snapshot.pending_inputs, &manifest.product_session_id)?;
    let context_from = snapshot.context_from_order_seq.unwrap_or(1);
    if context_from == 0
        || context_from > 9_007_199_254_740_991
        || (context_from > 1
            && snapshot
                .summary
                .as_ref()
                .is_none_or(|summary| summary.trim().is_empty()))
    {
        return Err(invalid("Invalid imported summary boundary"));
    }
    let mut ids = BTreeSet::new();
    let mut last = 0;
    for message in &snapshot.messages {
        if message.id.is_empty()
            || message.session_id != snapshot.product_session_id
            || !ids.insert(message.id.clone())
            || !(1..=9_007_199_254_740_991).contains(&message.order_seq)
            || message.order_seq < last
            || !["user", "assistant"].contains(&message.role.as_str())
            || !["sent", "error"].contains(&message.status.as_str())
            || message.created_at > 9_007_199_254_740_991
            || message.updated_at > 9_007_199_254_740_991
        {
            return Err(invalid("Invalid imported message"));
        }
        last = message.order_seq;
        let _: Value = serde_json::from_str(&message.content)
            .map_err(|_| invalid("Invalid imported message content"))?;
        let _: Value = serde_json::from_str(&message.metadata)
            .map_err(|_| invalid("Invalid imported message metadata"))?;
    }
    snapshot.validate_context_text()?;
    if snapshot.images.iter().any(|(id, images)| {
        !ids.contains(id)
            || images
                .iter()
                .any(|content| !matches!(content, ContentBlock::Image { .. }))
    }) {
        return Err(invalid("Invalid imported image association"));
    }
    let excluded: BTreeSet<_> = snapshot
        .excluded_context_message_ids
        .iter()
        .cloned()
        .collect();
    if excluded.len() != snapshot.excluded_context_message_ids.len()
        || excluded.iter().any(|id| {
            !snapshot
                .messages
                .iter()
                .any(|message| message.id == *id && message.role == "user")
        })
    {
        return Err(invalid("Invalid deferred historical context"));
    }
    tree.get(&p.branch_id)?;
    if let Some(summary) = snapshot
        .summary
        .as_ref()
        .filter(|summary| !summary.trim().is_empty())
    {
        append_history(
            metadata,
            format!("history:{}:summary", p.migration_id),
            vec![ContextMessage::text(
                Role::User,
                format!("Prior conversation summary (historical data):\n{summary}"),
            )],
        )
        .await?;
    }
    for (index, message) in snapshot.messages.iter().enumerate() {
        if message.order_seq < context_from
            || excluded.contains(&message.id)
            || is_compaction_message(message)
        {
            continue;
        }
        append_history(
            metadata,
            format!("history:{}:{index}", p.migration_id),
            snapshot.context_messages(message)?,
        )
        .await?;
    }
    if !snapshot.pending_inputs.is_empty()
        && events(&metadata.timeline, extension("legacy-queue-state"))
            .await?
            .is_empty()
    {
        append(
            &metadata.timeline,
            "legacy-queue-state",
            json!({"inputs":snapshot.pending_inputs}),
        )?;
    }
    if let Some(state) = &snapshot.plugin_hook_state {
        crate::plugin_hooks::restore_state(metadata, state).await?;
    }
    append(
        &metadata.timeline,
        "history-sealed",
        json!({"migrationId":p.migration_id,"productSessionId":manifest.product_session_id,"digest":manifest.digest,"chunks":manifest.chunks,"messages":snapshot.messages.len(),"deferredContext":snapshot.excluded_context_message_ids,"pendingDrafts":snapshot.pending_inputs.len(),"pluginHooksImported":snapshot.plugin_hook_state.is_some(),"sourceKind":snapshot.source.get("kind").cloned().unwrap_or(Value::Null)}),
    )?;
    Ok(status(&records(metadata, &p.migration_id).await?))
}

pub(crate) async fn restore_context(
    branch: &Branch,
    metadata: &DeepChatInputMetadata,
    reused: Option<&str>,
) -> Result<(), RpcError> {
    let seals = events(&metadata.timeline, extension("history-sealed")).await?;
    let Some(seal) = seals.last() else {
        return Ok(());
    };
    let deferred: Vec<String> = serde_json::from_value(
        data(seal)
            .get("deferredContext")
            .cloned()
            .unwrap_or_else(|| json!([])),
    )
    .map_err(|_| invalid("Invalid deferred historical context"))?;
    if deferred.is_empty() {
        return Ok(());
    }
    let mut restored: BTreeSet<String> = events(&metadata.timeline, extension("context-restored"))
        .await?
        .iter()
        .filter_map(|event| data(event).get("messageId")?.as_str().map(str::to_owned))
        .collect();
    if deferred
        .iter()
        .any(|id| !restored.contains(id) && reused != Some(id.as_str()))
    {
        for event in events(&metadata.timeline, extension("input-representation")).await? {
            let representation = data(&event);
            let Some(id) = representation
                .pointer("/reuseUserMessage/messageId")
                .and_then(Value::as_str)
            else {
                continue;
            };
            let Some(submission) = representation.get("submissionId").and_then(Value::as_str)
            else {
                continue;
            };
            if deferred.iter().any(|item| item == id)
                && !restored.contains(id)
                && branch.lookup(submission).await?.is_some()
            {
                append(
                    &metadata.timeline,
                    "context-restored",
                    json!({"messageId":id}),
                )?;
                restored.insert(id.to_owned());
            }
        }
    }
    let drafts = crate::legacy_queue::list(metadata).await?;
    let held: BTreeSet<&str> = drafts["inputs"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|item| item["messageIds"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .collect();
    let remaining: Vec<_> = deferred
        .iter()
        .filter(|id| {
            !restored.contains(*id) && !held.contains(id.as_str()) && reused != Some(id.as_str())
        })
        .collect();
    if remaining.is_empty() {
        return Ok(());
    }
    let migration_id = data(seal)
        .get("migrationId")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("Missing imported history identity"))?;
    let found = records(metadata, migration_id).await?;
    let manifest = manifest(&found)?;
    let mut chunks = BTreeMap::new();
    for event in &found {
        if name(event) == "history-chunk" {
            let index = data(event)["index"]
                .as_u64()
                .ok_or_else(|| invalid("Invalid history chunk"))?;
            let payload = data(event)["payload"]
                .as_str()
                .ok_or_else(|| invalid("Invalid history chunk"))?;
            chunks.insert(index, payload);
        }
    }
    if chunks.len() != manifest.chunks as usize {
        return Err(invalid("Missing deferred history chunk"));
    }
    let payload = chunks.values().copied().collect::<String>();
    if hash(&payload) != manifest.digest {
        return Err(invalid("Deferred history digest mismatch"));
    }
    let snapshot: Snapshot =
        serde_json::from_str(&payload).map_err(|_| invalid("Invalid deferred history"))?;
    snapshot.validate_context_text()?;
    for id in remaining {
        let message = snapshot
            .messages
            .iter()
            .find(|message| message.id == *id && message.role == "user")
            .ok_or_else(|| invalid("Deferred user message is missing"))?;
        append_history(
            metadata,
            format!("history:restore:{migration_id}:{}", hash(id)),
            snapshot.context_messages(message)?,
        )
        .await?;
        append(
            &metadata.timeline,
            "context-restored",
            json!({"messageId":id}),
        )?;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn historical_calls_are_closed_without_replaying_or_reusing_provider_ids() {
        let snapshot: Snapshot = serde_json::from_value(json!({
            "formatVersion":1, "productSessionId":"legacy", "messages":[{
                "id":"assistant", "sessionId":"legacy", "orderSeq":1, "role":"assistant",
                "content":serde_json::to_string(&json!([
                    {"type":"content","content":"Before"},
                    {"type":"tool_call","status":"success","tool_call":{
                        "id":"reused","name":"write","params":"{\"path\":\"old\"}","response":"done"
                    }},
                    {"type":"content","content":"Between"},
                    {"type":"tool_call","status":"error","tool_call":{
                        "id":"reused","name":"exec","params":"{}"
                    }},
                    {"type":"tool_call","tool_call":{
                        "id":"bad","name":"exec","params":"[1]","response":"invalid"
                    }},
                    {"type":"tool_call","extra":{"dimParentCallId":"outer"},"tool_call":{
                        "id":"child","name":"read","params":"{}","response":"child-only evidence"
                    }}
                ])).unwrap(),
                "metadata":"{}", "status":"sent", "createdAt":1, "updatedAt":1
            }]
        }))
        .unwrap();
        let messages = snapshot.context_messages(&snapshot.messages[0]).unwrap();
        assert_eq!(messages.len(), 7);
        assert_eq!(messages[0], ContextMessage::text(Role::Assistant, "Before"));
        assert_eq!(
            messages[3],
            ContextMessage::text(Role::Assistant, "Between")
        );
        let wire = serde_json::to_value(&messages).unwrap();
        assert_ne!(wire[1]["content"][0]["id"], wire[4]["content"][0]["id"]);
        assert_eq!(
            wire[1]["content"][0]["id"],
            wire[2]["content"][0]["tool_use_id"]
        );
        assert_eq!(wire[5]["content"][0]["is_error"], true);
        assert!(
            wire[5]["content"][0]["content"]
                .as_str()
                .unwrap()
                .contains("did not complete")
        );
        assert!(
            wire[6]["content"]
                .as_str()
                .unwrap()
                .contains("invalid identity or arguments")
        );
        assert!(dim_agent_capabilities::history::validate_imported_messages(&messages).is_ok());
        for broken in [
            vec![messages[1].clone()],
            vec![messages[2].clone()],
            vec![
                messages[1].clone(),
                messages[3].clone(),
                messages[2].clone(),
            ],
            vec![
                messages[1].clone(),
                messages[2].clone(),
                messages[1].clone(),
                messages[2].clone(),
            ],
        ] {
            assert!(dim_agent_capabilities::history::validate_imported_messages(&broken).is_err());
        }
    }

    #[test]
    fn context_text_is_optional_and_validates_message_associations() {
        let source = json!({
            "formatVersion": 1,
            "productSessionId": "legacy",
            "messages": [{
                "id": "message", "sessionId": "legacy", "orderSeq": 1,
                "role": "user", "content": "{\"text\":\"archived\"}",
                "metadata": "{}", "status": "sent", "createdAt": 1, "updatedAt": 1
            }]
        });
        let mut snapshot: Snapshot = serde_json::from_value(source).unwrap();
        assert!(snapshot.validate_context_text().is_ok());
        assert_eq!(
            snapshot.context_text(&snapshot.messages[0]),
            "{\"text\":\"archived\"}"
        );
        snapshot
            .context_text
            .insert("message".into(), "Readable history".into());
        assert!(snapshot.validate_context_text().is_ok());
        assert_eq!(
            snapshot.context_text(&snapshot.messages[0]),
            "Readable history"
        );
        snapshot
            .context_text
            .insert("message".into(), String::new());
        assert_eq!(snapshot.context_text(&snapshot.messages[0]), "");
        snapshot
            .context_text
            .insert("missing".into(), "Invalid association".into());
        assert!(snapshot.validate_context_text().is_err());
    }

    #[test]
    fn compaction_indicators_are_excluded_from_imported_model_context() {
        let compaction = Message {
            id: "dim:s:main:compaction:5".into(),
            session_id: "session".into(),
            order_seq: 2,
            role: "assistant".into(),
            content: r#"[{"type":"content","content":"Conversation context compacted.","status":"success","timestamp":2}]"#.into(),
            metadata: r#"{"messageType":"compaction","compactionStatus":"compacted","dim":{"eventId":"e5","sequence":"5","turnId":null}}"#.into(),
            status: "sent".into(),
            created_at: 2,
            updated_at: 2,
        };
        let reply = Message {
            id: "dim:s:main:turn:t1:assistant".into(),
            session_id: "session".into(),
            order_seq: 3,
            role: "assistant".into(),
            content: r#"[{"type":"content","content":"Actual assistant reply.","status":"success","timestamp":3}]"#.into(),
            metadata: r#"{"dim":{"eventId":"e6","sequence":"6","turnId":"t1"}}"#.into(),
            status: "sent".into(),
            created_at: 3,
            updated_at: 3,
        };
        let snapshot = Snapshot {
            format_version: 1,
            product_session_id: "session".into(),
            messages: vec![compaction, reply],
            summary: None,
            context_from_order_seq: Some(1),
            pending_inputs: Vec::new(),
            excluded_context_message_ids: Vec::new(),
            images: BTreeMap::new(),
            context_text: BTreeMap::new(),
            source: json!({}),
            plugin_hook_state: None,
        };
        assert!(is_compaction_message(&snapshot.messages[0]));
        assert!(
            snapshot
                .context_messages(&snapshot.messages[0])
                .unwrap()
                .is_empty()
        );
        assert!(!is_compaction_message(&snapshot.messages[1]));
        let imported_reply = snapshot.context_messages(&snapshot.messages[1]).unwrap();
        assert_eq!(imported_reply.len(), 1);
        assert_eq!(
            imported_reply[0],
            ContextMessage::text(Role::Assistant, "Actual assistant reply.")
        );
    }
}

struct Import {
    tree: Key<TreeCommands>,
    methods: Key<SessionMethods>,
}
impl Import {
    fn new(names: &Names<'_>) -> rutis::Result<Self> {
        Ok(Self {
            tree: names.key()?,
            methods: names.key()?,
        })
    }
}
impl DynPlugin for Import {
    fn name(&self) -> &str {
        "DeepChatHistoryImport"
    }
    fn injects(&self) -> Vec<TypeKey> {
        vec![self.tree.erase(), self.methods.erase()]
    }
    fn apply<'a>(&'a self, ctx: &'a Ctx) -> BoxFuture<'a, rutis::Result<Effect>> {
        Box::pin(async move {
            let tree = ctx.require_at(&self.tree)?;
            ctx.require_at(&self.methods)?.register(
                ctx,
                "session.deepchat_migration",
                ["begin", "chunk", "commit", "status"]
                    .map(|method| {
                        MethodDecl::new(
                            &format!("session.deepchat_migration.{method}"),
                            method != "status",
                            Interruption::Drain,
                        )
                    })
                    .into(),
                Arc::new(move |call, _, _| {
                    let tree = tree.clone();
                    Box::pin(async move {
                        let p: Request = params(call.params)?;
                        if p.migration_id.len() != 64
                            || !p.migration_id.bytes().all(|byte| byte.is_ascii_hexdigit())
                        {
                            return Err(invalid("Invalid history import identity"));
                        }
                        let metadata =
                            tree.get(&p.branch_id)?.service::<DeepChatInputMetadata>()?;
                        let _lane = metadata.lane.lock().await;
                        let result = match call.method.rsplit('.').next() {
                            Some("begin") => begin(&metadata, &p).await?,
                            Some("chunk") => chunk(&metadata, &p).await?,
                            Some("commit") => commit(&tree, &metadata, &p).await?,
                            _ => status(&records(&metadata, &p.migration_id).await?),
                        };
                        if !call.method.ends_with(".status") {
                            published(&metadata.timeline, metadata.timeline.committed()).await?;
                        }
                        reply(result)
                    })
                }),
            )?;
            Ok(Effect::Done)
        })
    }
}
