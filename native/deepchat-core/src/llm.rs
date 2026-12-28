use crate::oauth::sign_aws_sigv4;
use crate::providers::{
    EffectiveGenerationParams, ProviderCatalogService, ProviderRecord,
    default_base_url_for_provider, default_provider_headers, is_apimart_responses_route,
    is_opencode_go_anthropic_route, is_text_only_input_provider, is_zenmux_anthropic_route,
    normalize_apimart_base_url, normalize_fireworks_base_url, normalize_new_api_openai_base_url,
    resolve_workers_ai_api_root,
};
use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{decrypt_secret, get_app_setting, with_main_db};
use deepchat_storage::StorageRuntime;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Instant;
use tokio_util::sync::CancellationToken;

const MULTIMODAL_ENVELOPE_PREFIX: &str = "\x1e__DC_MM_V1__:";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessageInput {
    pub role: String,
    pub content: String,
    #[serde(default)]
    pub tool_call_id: Option<String>,
    #[serde(default)]
    pub tool_calls: Vec<ToolCallPayload>,
}

impl ChatMessageInput {
    pub fn text(role: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: role.into(),
            content: content.into(),
            tool_call_id: None,
            tool_calls: Vec::new(),
        }
    }

    pub fn with_parts(role: impl Into<String>, text: &str, parts: &[Value]) -> Self {
        Self {
            role: role.into(),
            content: encode_multimodal_content(text, parts),
            tool_call_id: None,
            tool_calls: Vec::new(),
        }
    }

    pub fn plain_text(&self) -> String {
        let (text, parts) = decode_multimodal_content(&self.content);
        if parts.is_empty() {
            return text;
        }
        let mut sections = Vec::new();
        if !text.is_empty() {
            sections.push(text);
        }
        for part in &parts {
            match part.get("type").and_then(Value::as_str).unwrap_or("") {
                "text" => {
                    if let Some(t) = part.get("text").and_then(Value::as_str) {
                        if !t.is_empty() {
                            sections.push(t.to_string());
                        }
                    }
                }
                "document" => {
                    let name = part.get("name").and_then(Value::as_str).unwrap_or("attachment");
                    if let Some(t) = part.get("text").and_then(Value::as_str) {
                        if !t.is_empty() {
                            sections.push(format!("[Attachment: {name}]\n{t}"));
                        }
                    }
                }
                _ => {}
            }
        }
        sections.join("\n\n")
    }
}

/// Encodes optional multimodal attachments (`image`, `image_url`, `document`, `text`) inside
/// `ChatMessageInput.content` while preserving 100% struct-literal compatibility for callers.
pub fn encode_multimodal_content(text: &str, parts: &[Value]) -> String {
    if parts.is_empty() {
        return text.to_string();
    }
    format!(
        "{MULTIMODAL_ENVELOPE_PREFIX}{}",
        json!({
            "text": text,
            "parts": parts,
        })
    )
}

/// Decodes a `ChatMessageInput.content` string into `(text, parts)`.
pub fn decode_multimodal_content(content: &str) -> (String, Vec<Value>) {
    if let Some(raw) = content.strip_prefix(MULTIMODAL_ENVELOPE_PREFIX) {
        if let Ok(val) = serde_json::from_str::<Value>(raw) {
            let text = val
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let parts = val
                .get("parts")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            return (text, parts);
        }
    }
    (content.to_string(), Vec::new())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCallPayload {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cached_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
}

#[derive(Debug, Clone)]
pub enum LlmStreamChunk {
    TextDelta(String),
    ReasoningDelta(String),
    ToolCall(ToolCallPayload),
    Usage(TokenUsage),
    Finish(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmCompletionResult {
    pub text: String,
    pub reasoning: String,
    pub tool_calls: Vec<ToolCallPayload>,
    pub usage: TokenUsage,
    pub finish_reason: String,
    pub first_event_ms: Option<u64>,
    pub first_text_ms: Option<u64>,
    pub total_ms: u64,
}

/// UTF-8 safe byte accumulator for SSE / NDJSON streams.
/// Splits strictly on raw `\n` (0x0A, never part of a UTF-8 multi-byte continuation sequence)
/// so multi-byte characters spanning HTTP chunks are NEVER corrupted into U+FFFD.
#[derive(Default)]
struct ByteLineBuffer {
    bytes: Vec<u8>,
}

impl ByteLineBuffer {
    fn push(&mut self, chunk: &[u8]) {
        self.bytes.extend_from_slice(chunk);
    }

    fn next_line(&mut self) -> Option<String> {
        let nl = self.bytes.iter().position(|&b| b == b'\n')?;
        let mut line: Vec<u8> = self.bytes.drain(..=nl).collect();
        while matches!(line.last(), Some(b'\n' | b'\r')) {
            line.pop();
        }
        Some(match String::from_utf8(line) {
            Ok(s) => s,
            Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
        })
    }

    fn flush_remaining(&mut self) -> Option<String> {
        if self.bytes.is_empty() {
            return None;
        }
        let mut line = std::mem::take(&mut self.bytes);
        while matches!(line.last(), Some(b'\n' | b'\r')) {
            line.pop();
        }
        if line.is_empty() {
            return None;
        }
        Some(match String::from_utf8(line) {
            Ok(s) => s,
            Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
        })
    }
}

/// Direct in-process Rust LLM execution client eliminating the legacy Node <-> `dim-host` IPC hop.
/// Supports OpenAI Chat & Responses, Anthropic Messages, Gemini, AWS Bedrock (SigV4), Ollama,
/// and OpenAI-compatible gateways with proxy-aware HTTP clients and full multimodal/tool-call parity.
pub struct NativeLlmEngine {
    providers: Arc<ProviderCatalogService>,
    http: reqwest::Client,
    ctx: RwLock<Option<Arc<CoreRuntimeContext>>>,
    storage: RwLock<Option<(Arc<StorageRuntime>, String)>>,
}

impl NativeLlmEngine {
    pub fn new(providers: Arc<ProviderCatalogService>) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(20))
            .timeout(std::time::Duration::from_secs(300))
            .build()
            .unwrap_or_default();
        Self {
            providers,
            http,
            ctx: RwLock::new(None),
            storage: RwLock::new(None),
        }
    }

    pub fn set_ctx(&self, ctx: Arc<CoreRuntimeContext>) {
        if let Ok(mut g) = self.ctx.write() {
            *g = Some(ctx);
        }
    }

    pub fn set_storage(&self, storage: Arc<StorageRuntime>, main_db_handle: String) {
        if let Ok(mut g) = self.storage.write() {
            *g = Some((storage, main_db_handle));
        }
    }

    fn http_client(&self, timeout_secs: u64) -> reqwest::Client {
        if let Ok(guard) = self.ctx.read() {
            if let Some(ctx) = guard.as_ref() {
                return ctx.http_client(timeout_secs);
            }
        }
        self.http.clone()
    }

    fn master_key(&self) -> Option<[u8; 32]> {
        self.ctx
            .read()
            .ok()
            .and_then(|g| g.as_ref().and_then(|c| c.master_key))
    }

    fn read_app_setting(&self, key: &str) -> Option<Value> {
        let (storage, handle) = self.storage.read().ok()?.as_ref()?.clone();
        with_main_db(&storage, &handle, |conn| Ok(get_app_setting(conn, key)))
            .ok()
            .flatten()
    }

    pub async fn stream_chat<F>(
        &self,
        provider_id: &str,
        model_id: &str,
        messages: &[ChatMessageInput],
        tools: &[ToolDefinition],
        params: &EffectiveGenerationParams,
        cancel: CancellationToken,
        mut on_chunk: F,
    ) -> Result<LlmCompletionResult, String>
    where
        F: FnMut(LlmStreamChunk),
    {
        let provider = self
            .providers
            .get_provider(provider_id)?
            .ok_or_else(|| format!("Provider not found: {provider_id}"))?;
        let secret = self
            .providers
            .resolve_outbound_bearer(&provider)
            .await
            .unwrap_or_else(|_| self.providers.resolve_provider_secret(&provider));
        let started = Instant::now();

        if is_zenmux_anthropic_route(&provider.id, model_id) {
            let mut routed = provider.clone();
            routed.base_url = resolve_zenmux_anthropic_base_url(&provider.base_url);
            return self
                .stream_anthropic(
                    &routed,
                    &secret,
                    model_id,
                    messages,
                    tools,
                    params,
                    cancel,
                    started,
                    &mut on_chunk,
                )
                .await;
        }
        if is_opencode_go_anthropic_route(&provider.id, model_id) {
            let mut routed = provider.clone();
            if routed.base_url.trim().is_empty() {
                if let Some(default_url) = default_base_url_for_provider(&provider.id) {
                    routed.base_url = default_url.to_string();
                }
            }
            return self
                .stream_anthropic(
                    &routed,
                    &secret,
                    model_id,
                    messages,
                    tools,
                    params,
                    cancel,
                    started,
                    &mut on_chunk,
                )
                .await;
        }
        if provider.api_type == "jev" {
            return Err(
                "TypeSafe (jev) is a judgment-only provider and does not support chat streaming"
                    .to_string(),
            );
        }
        if provider.api_type == "voiceai" {
            return Err(
                "Voice.ai is a text-to-speech provider and does not support chat streaming"
                    .to_string(),
            );
        }
        if provider.api_type == "workers-ai" || provider.id == "cloudflare" {
            resolve_workers_ai_api_root(&provider.base_url)?;
            return self
                .stream_openai_compatible(
                    &provider,
                    &secret,
                    model_id,
                    messages,
                    tools,
                    params,
                    cancel,
                    started,
                    &mut on_chunk,
                )
                .await;
        }
        if is_apimart_responses_route(&provider.id, &provider.api_type, model_id)
            || provider.id == "infer"
        {
            return self
                .stream_openai_responses(
                    &provider,
                    &secret,
                    model_id,
                    messages,
                    tools,
                    params,
                    cancel,
                    started,
                    &mut on_chunk,
                )
                .await;
        }

        match provider.api_type.as_str() {
            "anthropic" => {
                self.stream_anthropic(
                    &provider,
                    &secret,
                    model_id,
                    messages,
                    tools,
                    params,
                    cancel,
                    started,
                    &mut on_chunk,
                )
                .await
            }
            "gemini" | "vertex" => {
                self.stream_gemini(
                    &provider,
                    &secret,
                    model_id,
                    messages,
                    tools,
                    params,
                    cancel,
                    started,
                    &mut on_chunk,
                )
                .await
            }
            "ollama" => {
                self.stream_ollama(
                    &provider,
                    model_id,
                    messages,
                    tools,
                    params,
                    cancel,
                    started,
                    &mut on_chunk,
                )
                .await
            }
            "aws-bedrock" => {
                self.complete_bedrock(
                    &provider,
                    &secret,
                    model_id,
                    messages,
                    tools,
                    params,
                    cancel,
                    started,
                    &mut on_chunk,
                )
                .await
            }
            "openai-responses" => {
                self.stream_openai_responses(
                    &provider,
                    &secret,
                    model_id,
                    messages,
                    tools,
                    params,
                    cancel,
                    started,
                    &mut on_chunk,
                )
                .await
            }
            _ => {
                self.stream_openai_compatible(
                    &provider,
                    &secret,
                    model_id,
                    messages,
                    tools,
                    params,
                    cancel,
                    started,
                    &mut on_chunk,
                )
                .await
            }
        }
    }

    async fn stream_openai_compatible<F>(
        &self,
        provider: &ProviderRecord,
        secret: &str,
        model_id: &str,
        messages: &[ChatMessageInput],
        tools: &[ToolDefinition],
        params: &EffectiveGenerationParams,
        cancel: CancellationToken,
        started: Instant,
        on_chunk: &mut F,
    ) -> Result<LlmCompletionResult, String>
    where
        F: FnMut(LlmStreamChunk),
    {
        let normalized_base = resolve_openai_request_base_url(provider)?;
        let base = normalized_base.trim_end_matches('/');
        let is_azure = provider.api_type == "azure-openai" || provider.id == "azure-openai";
        let text_only = is_text_only_input_provider(&provider.id);
        let url = if is_azure {
            let api_ver = provider
                .extra
                .get("apiVersion")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .or_else(|| {
                    self.read_app_setting("azureApiVersion")
                        .and_then(|v| v.as_str().map(String::from))
                })
                .unwrap_or_else(|| "2024-10-21".into());
            format!("{base}/openai/deployments/{model_id}/chat/completions?api-version={api_ver}")
        } else if base.ends_with("/chat/completions") {
            base.to_string()
        } else {
            format!("{base}/chat/completions")
        };

        let mut wire_messages: Vec<Value> = Vec::new();
        let mut pending_tool_images: Vec<Value> = Vec::new();
        for m in messages {
            if m.role != "tool" && !pending_tool_images.is_empty() {
                let mut content_parts = vec![json!({
                    "type": "text",
                    "text": "Attached screenshot(s) returned by the tool call(s) above."
                })];
                content_parts.append(&mut pending_tool_images);
                wire_messages.push(json!({ "role": "user", "content": content_parts }));
            }
            if m.role == "tool" {
                let (txt, parts) = decode_multimodal_content(&m.content);
                if !text_only {
                    for p in &parts {
                        if matches!(
                            p.get("type").and_then(Value::as_str),
                            Some("image" | "image_url")
                        ) {
                            if let Some((mime, b64)) = parse_data_url_or_raw_base64(p) {
                                pending_tool_images.push(json!({
                                    "type": "image_url",
                                    "image_url": { "url": format!("data:{mime};base64,{b64}") }
                                }));
                            }
                        }
                    }
                }
                let mut obj = json!({ "role": "tool", "content": txt });
                if let Some(tc_id) = &m.tool_call_id {
                    obj["tool_call_id"] = json!(tc_id);
                }
                wire_messages.push(obj);
                continue;
            }
            let content_val = if text_only {
                json!(m.plain_text())
            } else {
                build_openai_content(&m.content)
            };
            let mut obj = json!({ "role": m.role, "content": content_val });
            if let Some(tc_id) = &m.tool_call_id {
                obj["tool_call_id"] = json!(tc_id);
            }
            if !m.tool_calls.is_empty() {
                obj["tool_calls"] = json!(
                    m.tool_calls
                        .iter()
                        .map(|tc| json!({
                            "id": tc.id,
                            "type": "function",
                            "function": { "name": tc.name, "arguments": tc.arguments }
                        }))
                        .collect::<Vec<_>>()
                );
            }
            wire_messages.push(obj);
        }
        if !pending_tool_images.is_empty() {
            let mut content_parts = vec![json!({
                "type": "text",
                "text": "Attached screenshot(s) returned by the tool call(s) above."
            })];
            content_parts.append(&mut pending_tool_images);
            wire_messages.push(json!({ "role": "user", "content": content_parts }));
        }

        let use_max_completion_tokens = is_openai_reasoning_model(model_id);
        let mut body = json!({
            "model": model_id,
            "messages": wire_messages,
            "stream": true,
            "stream_options": { "include_usage": true },
        });
        if use_max_completion_tokens {
            body["max_completion_tokens"] = json!(params.max_tokens);
        } else {
            body["max_tokens"] = json!(params.max_tokens);
        }
        if !use_max_completion_tokens {
            if let Some(temp) = params.temperature {
                body["temperature"] = json!(temp);
            }
            if let Some(top_p) = params.top_p {
                body["top_p"] = json!(top_p);
            }
        }
        if let Some(effort) = &params.reasoning_effort {
            if effort != "none" {
                body["reasoning_effort"] = json!(effort);
            }
        }
        if !tools.is_empty() {
            body["tools"] = json!(
                tools
                    .iter()
                    .map(|t| json!({
                        "type": "function",
                        "function": {
                            "name": t.name,
                            "description": t.description,
                            "parameters": t.parameters,
                        }
                    }))
                    .collect::<Vec<_>>()
            );
        }

        let client = self.http_client(300);
        let mut req = client.post(&url).json(&body);
        for (k, v) in default_provider_headers(&provider.id) {
            req = req.header(*k, *v);
        }
        if !secret.is_empty() {
            if is_azure {
                req = req.header("api-key", secret);
            } else {
                req = req.bearer_auth(secret);
            }
        }
        if provider.id == "github-copilot" || provider.api_type == "github-copilot" {
            req = req
                .header("Editor-Version", "vscode/1.96.0")
                .header("Copilot-Integration-Id", "vscode-chat");
        }
        for (k, v) in &provider.custom_headers {
            req = req.header(k, v);
        }

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err("cancelled".into()),
            r = req.send() => r.map_err(|e| format!("LLM HTTP request failed: {e}"))?,
        };
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let err_text = resp.text().await.unwrap_or_default();
            return Err(format!(
                "Provider HTTP {status}: {}",
                provider_error_body(&err_text)
            ));
        }

        let mut text = String::new();
        let mut reasoning = String::new();
        let mut usage = TokenUsage::default();
        let mut finish_reason = String::new();
        let mut first_event_ms: Option<u64> = None;
        let mut first_text_ms: Option<u64> = None;
        let mut tool_acc: HashMap<usize, ToolCallPayload> = HashMap::new();
        let mut line_buf = ByteLineBuffer::default();
        let mut stream = resp.bytes_stream();

        loop {
            let next = tokio::select! {
                _ = cancel.cancelled() => return Err("cancelled".into()),
                chunk = stream.next() => chunk,
            };
            let Some(chunk) = next else { break };
            let bytes = chunk.map_err(|e| format!("stream read error: {e}"))?;
            line_buf.push(&bytes);
            while let Some(line) = line_buf.next_line() {
                process_openai_chat_line(
                    &line,
                    started,
                    &mut first_event_ms,
                    &mut first_text_ms,
                    &mut text,
                    &mut reasoning,
                    &mut usage,
                    &mut finish_reason,
                    &mut tool_acc,
                    on_chunk,
                );
            }
        }
        if let Some(rem) = line_buf.flush_remaining() {
            process_openai_chat_line(
                &rem,
                started,
                &mut first_event_ms,
                &mut first_text_ms,
                &mut text,
                &mut reasoning,
                &mut usage,
                &mut finish_reason,
                &mut tool_acc,
                on_chunk,
            );
        }

        let mut sorted_idx: Vec<usize> = tool_acc.keys().copied().collect();
        sorted_idx.sort_unstable();
        let mut tool_calls = Vec::new();
        for idx in sorted_idx {
            if let Some(mut tc) = tool_acc.remove(&idx) {
                if tc.id.is_empty() {
                    tc.id = format!("call_{}", uuid::Uuid::new_v4());
                }
                if tc.arguments.trim().is_empty() {
                    tc.arguments = "{}".into();
                }
                tool_calls.push(tc);
            }
        }
        validate_stream(&finish_reason, &tool_calls)?;
        for call in &tool_calls {
            on_chunk(LlmStreamChunk::ToolCall(call.clone()));
        }
        if !tool_calls.is_empty() && finish_reason == "complete" {
            finish_reason = "tool_use".into();
        }
        on_chunk(LlmStreamChunk::Finish(finish_reason.clone()));

        Ok(LlmCompletionResult {
            text,
            reasoning,
            tool_calls,
            usage,
            finish_reason,
            first_event_ms,
            first_text_ms,
            total_ms: started.elapsed().as_millis() as u64,
        })
    }

    async fn stream_openai_responses<F>(
        &self,
        provider: &ProviderRecord,
        secret: &str,
        model_id: &str,
        messages: &[ChatMessageInput],
        tools: &[ToolDefinition],
        params: &EffectiveGenerationParams,
        cancel: CancellationToken,
        started: Instant,
        on_chunk: &mut F,
    ) -> Result<LlmCompletionResult, String>
    where
        F: FnMut(LlmStreamChunk),
    {
        let normalized_base = resolve_openai_request_base_url(provider)?;
        let base = normalized_base.trim_end_matches('/');
        let url = if base.ends_with("/responses") {
            base.to_string()
        } else {
            format!("{base}/responses")
        };

        let instructions: String = messages
            .iter()
            .filter(|m| m.role == "system")
            .map(ChatMessageInput::plain_text)
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");

        let text_only = is_text_only_input_provider(&provider.id);
        let mut input_items: Vec<Value> = Vec::new();
        let mut pending_tool_images: Vec<Value> = Vec::new();
        for m in messages.iter().filter(|m| m.role != "system") {
            if m.role != "tool" && !pending_tool_images.is_empty() {
                let mut content = vec![json!({
                    "type": "input_text",
                    "text": "Attached screenshot(s) returned by the tool call(s) above."
                })];
                content.append(&mut pending_tool_images);
                input_items.push(json!({ "role": "user", "content": content }));
            }
            match m.role.as_str() {
                "tool" => {
                    let (txt, parts) = decode_multimodal_content(&m.content);
                    if !text_only {
                        for p in &parts {
                            if matches!(
                                p.get("type").and_then(Value::as_str),
                                Some("image" | "image_url")
                            ) {
                                if let Some((mime, b64)) = parse_data_url_or_raw_base64(p) {
                                    pending_tool_images.push(json!({
                                        "type": "input_image",
                                        "image_url": format!("data:{mime};base64,{b64}")
                                    }));
                                }
                            }
                        }
                    }
                    input_items.push(json!({
                        "type": "function_call_output",
                        "call_id": m.tool_call_id.clone().unwrap_or_default(),
                        "output": txt,
                    }));
                }
                "assistant" => {
                    let txt = m.plain_text();
                    if !txt.is_empty() {
                        input_items.push(json!({
                            "role": "assistant",
                            "content": [{ "type": "output_text", "text": txt }],
                        }));
                    }
                    for tc in &m.tool_calls {
                        input_items.push(json!({
                            "type": "function_call",
                            "call_id": tc.id,
                            "name": tc.name,
                            "arguments": tc.arguments,
                        }));
                    }
                }
                _ => {
                    let user_parts = if text_only {
                        vec![json!({ "type": "input_text", "text": m.plain_text() })]
                    } else {
                        build_openai_responses_user_parts(&m.content)
                    };
                    input_items.push(json!({
                        "role": "user",
                        "content": user_parts,
                    }));
                }
            }
        }
        if !pending_tool_images.is_empty() {
            let mut content = vec![json!({
                "type": "input_text",
                "text": "Attached screenshot(s) returned by the tool call(s) above."
            })];
            content.append(&mut pending_tool_images);
            input_items.push(json!({ "role": "user", "content": content }));
        }

        let mut body = json!({
            "model": model_id,
            "input": input_items,
            "max_output_tokens": params.max_tokens,
            "stream": true,
        });
        if !instructions.is_empty() {
            body["instructions"] = json!(instructions);
        }
        if !is_openai_reasoning_model(model_id) {
            if let Some(temp) = params.temperature {
                body["temperature"] = json!(temp);
            }
            if let Some(top_p) = params.top_p {
                body["top_p"] = json!(top_p);
            }
        }
        if let Some(effort) = &params.reasoning_effort {
            if effort != "none" {
                body["reasoning"] = json!({ "effort": effort, "summary": "auto" });
            }
        }
        if !tools.is_empty() {
            body["tools"] = json!(
                tools
                    .iter()
                    .map(|t| json!({
                        "type": "function",
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters,
                    }))
                    .collect::<Vec<_>>()
            );
        }

        let client = self.http_client(300);
        let mut req = client.post(&url).json(&body);
        for (k, v) in default_provider_headers(&provider.id) {
            req = req.header(*k, *v);
        }
        if !secret.is_empty() {
            req = req.bearer_auth(secret);
        }
        for (k, v) in &provider.custom_headers {
            req = req.header(k, v);
        }

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err("cancelled".into()),
            r = req.send() => r.map_err(|e| format!("OpenAI Responses HTTP request failed: {e}"))?,
        };
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let err_text = resp.text().await.unwrap_or_default();
            return Err(format!(
                "OpenAI Responses HTTP {status}: {}",
                provider_error_body(&err_text)
            ));
        }

        let mut text = String::new();
        let mut reasoning = String::new();
        let mut usage = TokenUsage::default();
        let mut finish_reason = String::new();
        let mut first_event_ms: Option<u64> = None;
        let mut first_text_ms: Option<u64> = None;
        let mut tool_acc: HashMap<usize, ToolCallPayload> = HashMap::new();
        let mut line_buf = ByteLineBuffer::default();
        let mut stream = resp.bytes_stream();

        loop {
            let next = tokio::select! {
                _ = cancel.cancelled() => return Err("cancelled".into()),
                chunk = stream.next() => chunk,
            };
            let Some(chunk) = next else { break };
            let bytes = chunk.map_err(|e| format!("responses stream read error: {e}"))?;
            line_buf.push(&bytes);
            while let Some(line) = line_buf.next_line() {
                process_openai_responses_line(
                    &line,
                    started,
                    &mut first_event_ms,
                    &mut first_text_ms,
                    &mut text,
                    &mut reasoning,
                    &mut usage,
                    &mut finish_reason,
                    &mut tool_acc,
                    on_chunk,
                );
            }
        }
        if let Some(rem) = line_buf.flush_remaining() {
            process_openai_responses_line(
                &rem,
                started,
                &mut first_event_ms,
                &mut first_text_ms,
                &mut text,
                &mut reasoning,
                &mut usage,
                &mut finish_reason,
                &mut tool_acc,
                on_chunk,
            );
        }

        let mut sorted_idx: Vec<usize> = tool_acc.keys().copied().collect();
        sorted_idx.sort_unstable();
        let mut tool_calls = Vec::new();
        for idx in sorted_idx {
            if let Some(mut tc) = tool_acc.remove(&idx) {
                if tc.id.is_empty() {
                    tc.id = format!("call_{}", uuid::Uuid::new_v4());
                }
                if tc.arguments.trim().is_empty() {
                    tc.arguments = "{}".into();
                }
                tool_calls.push(tc);
            }
        }
        validate_stream(&finish_reason, &tool_calls)?;
        for call in &tool_calls {
            on_chunk(LlmStreamChunk::ToolCall(call.clone()));
        }
        if !tool_calls.is_empty() && finish_reason == "complete" {
            finish_reason = "tool_use".into();
        }
        on_chunk(LlmStreamChunk::Finish(finish_reason.clone()));

        Ok(LlmCompletionResult {
            text,
            reasoning,
            tool_calls,
            usage,
            finish_reason,
            first_event_ms,
            first_text_ms,
            total_ms: started.elapsed().as_millis() as u64,
        })
    }

    async fn stream_anthropic<F>(
        &self,
        provider: &ProviderRecord,
        secret: &str,
        model_id: &str,
        messages: &[ChatMessageInput],
        tools: &[ToolDefinition],
        params: &EffectiveGenerationParams,
        cancel: CancellationToken,
        started: Instant,
        on_chunk: &mut F,
    ) -> Result<LlmCompletionResult, String>
    where
        F: FnMut(LlmStreamChunk),
    {
        let raw_base = provider.base_url.trim();
        let effective_base = if !raw_base.is_empty() {
            raw_base
        } else {
            default_base_url_for_provider(&provider.id).unwrap_or("https://api.anthropic.com")
        };
        let base = effective_base.trim_end_matches('/');
        let url = if base.ends_with("/v1/messages") || base.ends_with("/messages") {
            base.to_string()
        } else if base.ends_with("/v1") {
            format!("{base}/messages")
        } else {
            format!("{base}/v1/messages")
        };

        let system_prompt: String = messages
            .iter()
            .filter(|m| m.role == "system")
            .map(ChatMessageInput::plain_text)
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");

        // Map tool role -> user with `tool_result` blocks, assistant tool_calls -> `tool_use` blocks,
        // and coalesce consecutive same-role messages to satisfy Anthropic's strict alternating turns.
        let mut wire_msgs: Vec<Value> = Vec::new();
        for m in messages.iter().filter(|m| m.role != "system") {
            let (wire_role, mut content_blocks): (&str, Vec<Value>) = match m.role.as_str() {
                "tool" => {
                    let (txt, parts) = decode_multimodal_content(&m.content);
                    let mut tool_content_blocks: Vec<Value> = Vec::new();
                    for p in &parts {
                        if matches!(
                            p.get("type").and_then(Value::as_str),
                            Some("image" | "image_url")
                        ) {
                            if let Some((mime, b64)) = parse_data_url_or_raw_base64(p) {
                                tool_content_blocks.push(json!({
                                    "type": "image",
                                    "source": {
                                        "type": "base64",
                                        "media_type": mime,
                                        "data": b64,
                                    }
                                }));
                            }
                        }
                    }
                    let content_field = if tool_content_blocks.is_empty() {
                        json!(txt)
                    } else {
                        let mut blocks = Vec::with_capacity(tool_content_blocks.len() + 1);
                        if !txt.is_empty() {
                            blocks.push(json!({ "type": "text", "text": txt }));
                        }
                        blocks.extend(tool_content_blocks);
                        Value::Array(blocks)
                    };
                    (
                        "user",
                        vec![json!({
                            "type": "tool_result",
                            "tool_use_id": m.tool_call_id.clone().unwrap_or_else(|| "tool_unknown".into()),
                            "content": content_field,
                        })],
                    )
                }
                "assistant" => {
                    let mut blks = Vec::new();
                    let txt = m.plain_text();
                    if !txt.is_empty() {
                        blks.push(json!({ "type": "text", "text": txt }));
                    }
                    for tc in &m.tool_calls {
                        let parsed_input: Value = serde_json::from_str(&tc.arguments)
                            .ok()
                            .filter(Value::is_object)
                            .unwrap_or_else(|| json!({}));
                        blks.push(json!({
                            "type": "tool_use",
                            "id": tc.id,
                            "name": tc.name,
                            "input": parsed_input,
                        }));
                    }
                    if blks.is_empty() {
                        blks.push(json!({ "type": "text", "text": "" }));
                    }
                    ("assistant", blks)
                }
                _ => ("user", build_anthropic_user_blocks(&m.content)),
            };

            if let Some(last) = wire_msgs.last_mut() {
                if last.get("role").and_then(Value::as_str) == Some(wire_role) {
                    if let Some(arr) = last.get_mut("content").and_then(Value::as_array_mut) {
                        arr.append(&mut content_blocks);
                        continue;
                    }
                }
            }
            wire_msgs.push(json!({ "role": wire_role, "content": content_blocks }));
        }

        let resolved_thinking = resolve_anthropic_thinking(model_id, params);
        let max_tokens = match resolved_thinking.thinking {
            Some(AnthropicThinkingMode::Enabled { budget_tokens }) => {
                params.max_tokens.max(budget_tokens + 2048)
            }
            _ => params.max_tokens,
        };

        let mut body = json!({
            "model": model_id,
            "messages": wire_msgs,
            "max_tokens": max_tokens,
            "stream": true,
        });
        if !system_prompt.is_empty() {
            body["system"] = json!(system_prompt);
        }
        let thinking_active = matches!(
            resolved_thinking.thinking,
            Some(AnthropicThinkingMode::Adaptive | AnthropicThinkingMode::Enabled { .. })
        );
        match &resolved_thinking.thinking {
            Some(AnthropicThinkingMode::Adaptive) => {
                body["thinking"] = json!({ "type": "adaptive" });
            }
            Some(AnthropicThinkingMode::Enabled { budget_tokens }) => {
                // Anthropic forbids setting `temperature` (other than omitted/1.0) or `top_p` with thinking enabled!
                body["thinking"] = json!({ "type": "enabled", "budget_tokens": budget_tokens });
            }
            Some(AnthropicThinkingMode::Disabled) => {
                body["thinking"] = json!({ "type": "disabled" });
            }
            None => {}
        }
        if let Some(effort) = &resolved_thinking.effort {
            body["output_config"] = json!({ "effort": effort });
        }
        if !thinking_active {
            if let Some(temp) = params.temperature {
                body["temperature"] = json!(temp);
            }
            if let Some(top_p) = params.top_p {
                body["top_p"] = json!(top_p);
            }
        }
        if !tools.is_empty() {
            body["tools"] = json!(
                tools
                    .iter()
                    .map(|t| json!({
                        "name": t.name,
                        "description": t.description,
                        "input_schema": t.parameters,
                    }))
                    .collect::<Vec<_>>()
            );
        }

        let client = self.http_client(300);
        let mut req = client
            .post(&url)
            .header("x-api-key", secret)
            .header("anthropic-version", "2023-06-01")
            .json(&body);
        for (k, v) in default_provider_headers(&provider.id) {
            req = req.header(*k, *v);
        }
        for (k, v) in &provider.custom_headers {
            req = req.header(k, v);
        }

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err("cancelled".into()),
            r = req.send() => r.map_err(|e| format!("Anthropic request failed: {e}"))?,
        };
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let err_text = resp.text().await.unwrap_or_default();
            return Err(format!(
                "Anthropic HTTP {status}: {}",
                provider_error_body(&err_text)
            ));
        }

        let mut text = String::new();
        let mut reasoning = String::new();
        let mut usage = TokenUsage::default();
        let mut finish_reason = String::new();
        let mut first_event_ms = None;
        let mut first_text_ms = None;
        let mut message_stopped = false;
        let mut active_tool_blocks: HashMap<usize, ToolCallPayload> = HashMap::new();
        let mut tool_calls: Vec<ToolCallPayload> = Vec::new();
        let mut line_buf = ByteLineBuffer::default();
        let mut stream = resp.bytes_stream();

        loop {
            let next = tokio::select! {
                _ = cancel.cancelled() => return Err("cancelled".into()),
                chunk = stream.next() => chunk,
            };
            let Some(chunk) = next else { break };
            let bytes = chunk.map_err(|e| format!("anthropic stream error: {e}"))?;
            line_buf.push(&bytes);
            while let Some(line) = line_buf.next_line() {
                process_anthropic_sse_line(
                    &line,
                    started,
                    &mut first_event_ms,
                    &mut first_text_ms,
                    &mut text,
                    &mut reasoning,
                    &mut usage,
                    &mut finish_reason,
                    &mut message_stopped,
                    &mut active_tool_blocks,
                    &mut tool_calls,
                    on_chunk,
                );
            }
        }
        if let Some(rem) = line_buf.flush_remaining() {
            process_anthropic_sse_line(
                &rem,
                started,
                &mut first_event_ms,
                &mut first_text_ms,
                &mut text,
                &mut reasoning,
                &mut usage,
                &mut finish_reason,
                &mut message_stopped,
                &mut active_tool_blocks,
                &mut tool_calls,
                on_chunk,
            );
        }
        if !message_stopped
            && !matches!(
                finish_reason.as_str(),
                "error" | "content_filter" | "incomplete"
            )
        {
            return Err("Anthropic stream ended without message_stop".into());
        }
        if !active_tool_blocks.is_empty() {
            return Err("Provider stream ended with an unfinished tool call".into());
        }
        validate_stream(&finish_reason, &tool_calls)?;
        for call in &tool_calls {
            on_chunk(LlmStreamChunk::ToolCall(call.clone()));
        }
        if !tool_calls.is_empty() && finish_reason == "complete" {
            finish_reason = "tool_use".into();
        }
        on_chunk(LlmStreamChunk::Finish(finish_reason.clone()));
        Ok(LlmCompletionResult {
            text,
            reasoning,
            tool_calls,
            usage,
            finish_reason,
            first_event_ms,
            first_text_ms,
            total_ms: started.elapsed().as_millis() as u64,
        })
    }

    async fn stream_gemini<F>(
        &self,
        provider: &ProviderRecord,
        secret: &str,
        model_id: &str,
        messages: &[ChatMessageInput],
        tools: &[ToolDefinition],
        params: &EffectiveGenerationParams,
        cancel: CancellationToken,
        started: Instant,
        on_chunk: &mut F,
    ) -> Result<LlmCompletionResult, String>
    where
        F: FnMut(LlmStreamChunk),
    {
        let base_raw = provider.base_url.trim_end_matches('/');
        let base = if base_raw.is_empty() {
            "https://generativelanguage.googleapis.com/v1beta".to_string()
        } else if base_raw.ends_with("/v1beta")
            || base_raw.ends_with("/v1")
            || base_raw.ends_with("/v1alpha")
            || base_raw.ends_with("/v1beta1")
        {
            base_raw.to_string()
        } else {
            format!("{base_raw}/v1beta")
        };
        let url = format!("{base}/models/{model_id}:streamGenerateContent?alt=sse&key={secret}");

        let system_prompt: String = messages
            .iter()
            .filter(|m| m.role == "system")
            .map(ChatMessageInput::plain_text)
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");

        let mut tool_name_by_id: HashMap<String, String> = HashMap::new();
        for m in messages {
            for tc in &m.tool_calls {
                tool_name_by_id.insert(tc.id.clone(), tc.name.clone());
            }
        }

        let mut contents: Vec<Value> = Vec::new();
        for m in messages.iter().filter(|m| m.role != "system") {
            let (role, mut parts) = match m.role.as_str() {
                "assistant" => {
                    let mut p = Vec::new();
                    let txt = m.plain_text();
                    if !txt.is_empty() {
                        p.push(json!({ "text": txt }));
                    }
                    for tc in &m.tool_calls {
                        let args_val: Value = serde_json::from_str(&tc.arguments)
                            .ok()
                            .filter(Value::is_object)
                            .unwrap_or_else(|| json!({}));
                        p.push(json!({
                            "functionCall": {
                                "name": tc.name,
                                "args": args_val,
                            }
                        }));
                    }
                    if p.is_empty() {
                        p.push(json!({ "text": "" }));
                    }
                    ("model", p)
                }
                "tool" => {
                    let fn_name = m
                        .tool_call_id
                        .as_deref()
                        .and_then(|id| tool_name_by_id.get(id))
                        .cloned()
                        .unwrap_or_else(|| "tool".into());
                    let (txt, raw_parts) = decode_multimodal_content(&m.content);
                    let resp_val: Value = serde_json::from_str(&txt)
                        .ok()
                        .filter(Value::is_object)
                        .unwrap_or_else(|| json!({ "result": txt }));
                    let mut user_parts = vec![json!({
                        "functionResponse": {
                            "name": fn_name,
                            "response": resp_val,
                        }
                    })];
                    for p in &raw_parts {
                        if matches!(
                            p.get("type").and_then(Value::as_str),
                            Some("image" | "image_url")
                        ) {
                            if let Some((mime, b64)) = parse_data_url_or_raw_base64(p) {
                                user_parts.push(json!({
                                    "inlineData": {
                                        "mimeType": mime,
                                        "data": b64,
                                    }
                                }));
                            }
                        }
                    }
                    ("user", user_parts)
                }
                _ => ("user", build_gemini_user_parts(&m.content)),
            };
            if let Some(last) = contents.last_mut() {
                if last.get("role").and_then(Value::as_str) == Some(role) {
                    if let Some(arr) = last.get_mut("parts").and_then(Value::as_array_mut) {
                        arr.append(&mut parts);
                        continue;
                    }
                }
            }
            contents.push(json!({ "role": role, "parts": parts }));
        }

        let mut gen_cfg = json!({ "maxOutputTokens": params.max_tokens });
        if let Some(temp) = params.temperature {
            gen_cfg["temperature"] = json!(temp);
        }
        if let Some(top_p) = params.top_p {
            gen_cfg["topP"] = json!(top_p);
        }
        let mut body = json!({ "contents": contents, "generationConfig": gen_cfg });
        if !system_prompt.is_empty() {
            body["systemInstruction"] = json!({ "parts": [{ "text": system_prompt }] });
        }
        if !tools.is_empty() {
            body["tools"] = json!([{
                "functionDeclarations": tools.iter().map(|t| json!({
                    "name": t.name,
                    "description": t.description,
                    "parameters": sanitize_gemini_schema(&t.parameters),
                })).collect::<Vec<_>>()
            }]);
        }
        if let Some(safety) = self.build_gemini_safety_settings(provider) {
            body["safetySettings"] = Value::Array(safety);
        }

        let client = self.http_client(300);
        let mut req = client.post(&url).json(&body);
        for (k, v) in default_provider_headers(&provider.id) {
            req = req.header(*k, *v);
        }
        for (k, v) in &provider.custom_headers {
            req = req.header(k, v);
        }

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err("cancelled".into()),
            r = req.send() => r.map_err(|e| format!("Gemini request failed: {e}"))?,
        };
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let err_text = resp.text().await.unwrap_or_default();
            return Err(format!(
                "Gemini HTTP {status}: {}",
                provider_error_body(&err_text)
            ));
        }

        let mut text = String::new();
        let mut reasoning = String::new();
        let mut tool_calls: Vec<ToolCallPayload> = Vec::new();
        let mut usage = TokenUsage::default();
        let mut finish_reason = String::new();
        let mut first_event_ms = None;
        let mut first_text_ms = None;
        let mut line_buf = ByteLineBuffer::default();
        let mut stream = resp.bytes_stream();

        loop {
            let next = tokio::select! {
                _ = cancel.cancelled() => return Err("cancelled".into()),
                chunk = stream.next() => chunk,
            };
            let Some(chunk) = next else { break };
            let bytes = chunk.map_err(|e| format!("gemini stream error: {e}"))?;
            line_buf.push(&bytes);
            while let Some(line) = line_buf.next_line() {
                process_gemini_sse_line(
                    &line,
                    started,
                    &mut first_event_ms,
                    &mut first_text_ms,
                    &mut text,
                    &mut reasoning,
                    &mut tool_calls,
                    &mut usage,
                    &mut finish_reason,
                    on_chunk,
                );
            }
        }
        if let Some(rem) = line_buf.flush_remaining() {
            process_gemini_sse_line(
                &rem,
                started,
                &mut first_event_ms,
                &mut first_text_ms,
                &mut text,
                &mut reasoning,
                &mut tool_calls,
                &mut usage,
                &mut finish_reason,
                on_chunk,
            );
        }
        validate_stream(&finish_reason, &tool_calls)?;
        for call in &tool_calls {
            on_chunk(LlmStreamChunk::ToolCall(call.clone()));
        }
        if !tool_calls.is_empty() {
            finish_reason = "tool_use".into();
        }
        on_chunk(LlmStreamChunk::Finish(finish_reason.clone()));
        Ok(LlmCompletionResult {
            text,
            reasoning,
            tool_calls,
            usage,
            finish_reason,
            first_event_ms,
            first_text_ms,
            total_ms: started.elapsed().as_millis() as u64,
        })
    }

    fn build_gemini_safety_settings(&self, provider: &ProviderRecord) -> Option<Vec<Value>> {
        let cfg = provider
            .extra
            .get("geminiSafety")
            .cloned()
            .or_else(|| self.read_app_setting("geminiSafety"))?;
        let obj = cfg.as_object()?;
        let mut settings = Vec::new();
        let mappings = [
            ("harassment", "HARM_CATEGORY_HARASSMENT"),
            ("hateSpeech", "HARM_CATEGORY_HATE_SPEECH"),
            ("sexuallyExplicit", "HARM_CATEGORY_SEXUALLY_EXPLICIT"),
            ("dangerousContent", "HARM_CATEGORY_DANGEROUS_CONTENT"),
            ("HARM_CATEGORY_HARASSMENT", "HARM_CATEGORY_HARASSMENT"),
            ("HARM_CATEGORY_HATE_SPEECH", "HARM_CATEGORY_HATE_SPEECH"),
            ("HARM_CATEGORY_SEXUALLY_EXPLICIT", "HARM_CATEGORY_SEXUALLY_EXPLICIT"),
            ("HARM_CATEGORY_DANGEROUS_CONTENT", "HARM_CATEGORY_DANGEROUS_CONTENT"),
        ];
        for (key, category) in mappings {
            if let Some(threshold) = obj.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                settings.push(json!({ "category": category, "threshold": threshold }));
            }
        }
        if settings.is_empty() {
            None
        } else {
            Some(settings)
        }
    }

    async fn stream_ollama<F>(
        &self,
        provider: &ProviderRecord,
        model_id: &str,
        messages: &[ChatMessageInput],
        tools: &[ToolDefinition],
        params: &EffectiveGenerationParams,
        cancel: CancellationToken,
        started: Instant,
        on_chunk: &mut F,
    ) -> Result<LlmCompletionResult, String>
    where
        F: FnMut(LlmStreamChunk),
    {
        let raw_base = provider.base_url.trim();
        let effective_base = if !raw_base.is_empty() {
            raw_base
        } else {
            default_base_url_for_provider(&provider.id).unwrap_or("https://api.anthropic.com")
        };
        let base = effective_base.trim_end_matches('/');
        let url = format!("{base}/api/chat");
        let wire_msgs: Vec<Value> = messages
            .iter()
            .map(|m| {
                let (plain, images) = extract_ollama_text_and_images(&m.content);
                let mut obj = json!({ "role": m.role, "content": plain });
                if !images.is_empty() {
                    obj["images"] = json!(images);
                }
                if !m.tool_calls.is_empty() {
                    obj["tool_calls"] = json!(
                        m.tool_calls
                            .iter()
                            .map(|tc| {
                                let args_val: Value = serde_json::from_str(&tc.arguments)
                                    .unwrap_or_else(|_| json!({}));
                                json!({
                                    "function": {
                                        "name": tc.name,
                                        "arguments": args_val,
                                    }
                                })
                            })
                            .collect::<Vec<_>>()
                    );
                }
                obj
            })
            .collect();
        let mut options = json!({ "num_predict": params.max_tokens });
        if let Some(temp) = params.temperature {
            options["temperature"] = json!(temp);
        }
        if let Some(top_p) = params.top_p {
            options["top_p"] = json!(top_p);
        }
        let mut body = json!({
            "model": model_id,
            "messages": wire_msgs,
            "stream": true,
            "options": options,
        });
        if !tools.is_empty() {
            body["tools"] = json!(
                tools
                    .iter()
                    .map(|t| json!({
                        "type": "function",
                        "function": {
                            "name": t.name,
                            "description": t.description,
                            "parameters": t.parameters,
                        }
                    }))
                    .collect::<Vec<_>>()
            );
        }

        let client = self.http_client(300);
        let mut req = client.post(&url).json(&body);
        for (k, v) in &provider.custom_headers {
            req = req.header(k, v);
        }
        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err("cancelled".into()),
            r = req.send() => r.map_err(|e| format!("Ollama request failed: {e}"))?,
        };
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let err_text = resp.text().await.unwrap_or_default();
            return Err(format!(
                "Ollama HTTP {status}: {}",
                provider_error_body(&err_text)
            ));
        }

        let mut text = String::new();
        let mut reasoning = String::new();
        let mut tool_calls: Vec<ToolCallPayload> = Vec::new();
        let mut usage = TokenUsage::default();
        let mut first_event_ms = None;
        let mut first_text_ms = None;
        let mut line_buf = ByteLineBuffer::default();
        let mut stream = resp.bytes_stream();

        let mut finish_reason = String::new();
        loop {
            let next = tokio::select! {
                _ = cancel.cancelled() => return Err("cancelled".into()),
                chunk = stream.next() => chunk,
            };
            let Some(chunk) = next else { break };
            let bytes = chunk.map_err(|e| format!("ollama stream error: {e}"))?;
            line_buf.push(&bytes);
            while let Some(line) = line_buf.next_line() {
                process_ollama_ndjson_line(
                    &line,
                    started,
                    &mut first_event_ms,
                    &mut first_text_ms,
                    &mut text,
                    &mut reasoning,
                    &mut tool_calls,
                    &mut usage,
                    &mut finish_reason,
                    on_chunk,
                );
            }
        }
        if let Some(rem) = line_buf.flush_remaining() {
            process_ollama_ndjson_line(
                &rem,
                started,
                &mut first_event_ms,
                &mut first_text_ms,
                &mut text,
                &mut reasoning,
                &mut tool_calls,
                &mut usage,
                &mut finish_reason,
                on_chunk,
            );
        }
        validate_stream(&finish_reason, &tool_calls)?;
        for call in &tool_calls {
            on_chunk(LlmStreamChunk::ToolCall(call.clone()));
        }
        if !tool_calls.is_empty() {
            finish_reason = "tool_use".into();
        }
        on_chunk(LlmStreamChunk::Finish(finish_reason.clone()));
        Ok(LlmCompletionResult {
            text,
            reasoning,
            tool_calls,
            usage,
            finish_reason,
            first_event_ms,
            first_text_ms,
            total_ms: started.elapsed().as_millis() as u64,
        })
    }

    async fn complete_bedrock<F>(
        &self,
        provider: &ProviderRecord,
        secret: &str,
        model_id: &str,
        messages: &[ChatMessageInput],
        tools: &[ToolDefinition],
        params: &EffectiveGenerationParams,
        cancel: CancellationToken,
        started: Instant,
        on_chunk: &mut F,
    ) -> Result<LlmCompletionResult, String>
    where
        F: FnMut(LlmStreamChunk),
    {
        let (access_key, secret_key, region, session_token) =
            self.resolve_bedrock_credentials(provider, secret);
        let url = format!("https://bedrock-runtime.{region}.amazonaws.com/model/{model_id}/converse");

        let system_prompt: String = messages
            .iter()
            .filter(|m| m.role == "system")
            .map(ChatMessageInput::plain_text)
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");

        let mut wire_msgs: Vec<Value> = Vec::new();
        for m in messages.iter().filter(|m| m.role != "system") {
            let (role, mut blocks) = match m.role.as_str() {
                "tool" => (
                    "user",
                    vec![json!({
                        "toolResult": {
                            "toolUseId": m.tool_call_id.clone().unwrap_or_default(),
                            "content": [{ "text": m.plain_text() }],
                        }
                    })],
                ),
                "assistant" => {
                    let mut blks = Vec::new();
                    let txt = m.plain_text();
                    if !txt.is_empty() {
                        blks.push(json!({ "text": txt }));
                    }
                    for tc in &m.tool_calls {
                        let input_val: Value = serde_json::from_str(&tc.arguments)
                            .ok()
                            .filter(Value::is_object)
                            .unwrap_or_else(|| json!({}));
                        blks.push(json!({
                            "toolUse": {
                                "toolUseId": tc.id,
                                "name": tc.name,
                                "input": input_val,
                            }
                        }));
                    }
                    if blks.is_empty() {
                        blks.push(json!({ "text": "" }));
                    }
                    ("assistant", blks)
                }
                _ => ("user", build_bedrock_user_blocks(&m.content)),
            };
            if let Some(last) = wire_msgs.last_mut() {
                if last.get("role").and_then(Value::as_str) == Some(role) {
                    if let Some(arr) = last.get_mut("content").and_then(Value::as_array_mut) {
                        arr.append(&mut blocks);
                        continue;
                    }
                }
            }
            wire_msgs.push(json!({ "role": role, "content": blocks }));
        }

        let mut inf_cfg = json!({ "maxTokens": params.max_tokens });
        if let Some(temp) = params.temperature {
            inf_cfg["temperature"] = json!(temp);
        }
        if let Some(top_p) = params.top_p {
            inf_cfg["topP"] = json!(top_p);
        }
        let mut body = json!({
            "messages": wire_msgs,
            "inferenceConfig": inf_cfg,
        });
        if !system_prompt.is_empty() {
            body["system"] = json!([{ "text": system_prompt }]);
        }
        if !tools.is_empty() {
            body["toolConfig"] = json!({
                "tools": tools.iter().map(|t| json!({
                    "toolSpec": {
                        "name": t.name,
                        "description": t.description,
                        "inputSchema": { "json": t.parameters },
                    }
                })).collect::<Vec<_>>()
            });
        }

        let body_bytes = serde_json::to_vec(&body).map_err(|e| e.to_string())?;
        let signed_headers = sign_aws_sigv4(
            "POST",
            &url,
            &region,
            "bedrock",
            &access_key,
            &secret_key,
            session_token.as_deref(),
            &body_bytes,
        )?;
        let client = self.http_client(300);
        let mut req = client.post(&url).header("content-type", "application/json");
        for (k, v) in signed_headers {
            req = req.header(k, v);
        }
        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err("cancelled".into()),
            r = req.body(body_bytes).send() => r.map_err(|e| format!("Bedrock request failed: {e}"))?,
        };
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let err_text = resp.text().await.unwrap_or_default();
            return Err(format!(
                "Bedrock HTTP {status}: {}",
                provider_error_body(&err_text)
            ));
        }
        let val: Value = resp.json().await.map_err(|e| e.to_string())?;
        let mut text = String::new();
        let mut reasoning = String::new();
        let mut tool_calls = Vec::new();
        if let Some(items) = val.pointer("/output/message/content").and_then(Value::as_array) {
            for item in items {
                if let Some(t) = item.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    text.push_str(t);
                    on_chunk(LlmStreamChunk::TextDelta(t.to_string()));
                }
                if let Some(rt) = item
                    .pointer("/reasoningContent/reasoningText/text")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    reasoning.push_str(rt);
                    on_chunk(LlmStreamChunk::ReasoningDelta(rt.to_string()));
                }
                if let Some(tu) = item.get("toolUse") {
                    let id = tu
                        .get("toolUseId")
                        .and_then(Value::as_str)
                        .map(String::from)
                        .unwrap_or_else(|| format!("call_{}", uuid::Uuid::new_v4()));
                    let name = tu.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                    let args = tu
                        .get("input")
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "{}".into());
                    if !name.is_empty() {
                        let tc = ToolCallPayload { id, name, arguments: args };
                        tool_calls.push(tc);
                    }
                }
            }
        }
        let usage = TokenUsage {
            prompt_tokens: val.pointer("/usage/inputTokens").and_then(Value::as_u64).unwrap_or(0),
            completion_tokens: val.pointer("/usage/outputTokens").and_then(Value::as_u64).unwrap_or(0),
            total_tokens: val.pointer("/usage/totalTokens").and_then(Value::as_u64).unwrap_or(0),
            cached_tokens: val.pointer("/usage/cacheReadInputTokens").and_then(Value::as_u64),
            cache_write_tokens: val.pointer("/usage/cacheWriteInputTokens").and_then(Value::as_u64),
        };
        let finish_reason = val
            .get("stopReason")
            .and_then(Value::as_str)
            .map(map_finish_reason)
            .unwrap_or_default();
        validate_stream(&finish_reason, &tool_calls)?;
        for call in &tool_calls {
            on_chunk(LlmStreamChunk::ToolCall(call.clone()));
        }
        on_chunk(LlmStreamChunk::Usage(usage.clone()));
        on_chunk(LlmStreamChunk::Finish(finish_reason.clone()));
        let elapsed = started.elapsed().as_millis() as u64;
        Ok(LlmCompletionResult {
            text,
            reasoning,
            tool_calls,
            usage,
            finish_reason,
            first_event_ms: Some(elapsed),
            first_text_ms: Some(elapsed),
            total_ms: elapsed,
        })
    }

    fn resolve_bedrock_credentials(
        &self,
        provider: &ProviderRecord,
        secret: &str,
    ) -> (String, String, String, Option<String>) {
        let mk = self.master_key();
        let stored_fallback = self.read_app_setting("awsBedrockCredential").and_then(|v| {
            if let Some(s) = v.as_str() {
                let dec = decrypt_secret(mk.as_ref(), s);
                serde_json::from_str::<Value>(&dec).ok()
            } else {
                Some(v)
            }
        });
        let cred = provider
            .extra
            .get("credential")
            .filter(|v| v.is_object())
            .or_else(|| stored_fallback.as_ref().filter(|v| v.is_object()));

        let access_key = cred
            .and_then(|c| c.get("accessKeyId").and_then(Value::as_str))
            .or_else(|| provider.extra.get("accessKeyId").and_then(Value::as_str))
            .unwrap_or("")
            .to_string();
        let secret_key = cred
            .and_then(|c| c.get("secretAccessKey").and_then(Value::as_str))
            .or_else(|| provider.extra.get("secretAccessKey").and_then(Value::as_str))
            .filter(|s| !s.is_empty())
            .map(|s| decrypt_secret(mk.as_ref(), s))
            .unwrap_or_else(|| secret.to_string());
        let region = cred
            .and_then(|c| c.get("region").and_then(Value::as_str))
            .or_else(|| provider.extra.get("region").and_then(Value::as_str))
            .filter(|s| !s.is_empty())
            .unwrap_or("us-east-1")
            .to_string();
        let session_token = cred
            .and_then(|c| c.get("sessionToken").and_then(Value::as_str))
            .or_else(|| provider.extra.get("sessionToken").and_then(Value::as_str))
            .filter(|s| !s.is_empty())
            .map(|s| decrypt_secret(mk.as_ref(), s));
        (access_key, secret_key, region, session_token)
    }

    /// Generates dense `f32` embeddings via configured provider, or deterministic local
    /// L2-normalized semantic n-gram projection when no remote embedding provider is configured.
    pub async fn embed_texts(
        &self,
        provider_id: Option<&str>,
        model_id: Option<&str>,
        texts: &[String],
        dimensions: usize,
    ) -> Vec<Vec<f32>> {
        if let (Some(pid), Some(mid)) = (provider_id, model_id) {
            if let Ok(Some(provider)) = self.providers.get_provider(pid) {
                let secret = self
                    .providers
                    .resolve_outbound_bearer(&provider)
                    .await
                    .unwrap_or_else(|_| self.providers.resolve_provider_secret(&provider));
                let normalized_base = resolve_openai_request_base_url(&provider).unwrap_or_default();
                let base = normalized_base.trim_end_matches('/');
                if !base.is_empty() && (!secret.is_empty() || provider.api_type == "ollama") {
                    let url = if provider.api_type == "ollama" {
                        format!("{base}/api/embed")
                    } else {
                        format!("{base}/embeddings")
                    };
                    let client = self.http_client(60);
                    let mut req = client.post(&url).json(&json!({
                        "model": mid,
                        "input": texts,
                    }));
                    for (k, v) in default_provider_headers(&provider.id) {
                        req = req.header(*k, *v);
                    }
                    if !secret.is_empty() {
                        req = req.bearer_auth(&secret);
                    }
                    for (k, v) in &provider.custom_headers {
                        req = req.header(k, v);
                    }
                    if let Ok(resp) = req.send().await {
                        if resp.status().is_success() {
                            if let Ok(val) = resp.json::<Value>().await {
                                let mut out = Vec::new();
                                if let Some(arr) = val.get("data").and_then(Value::as_array) {
                                    for item in arr {
                                        if let Some(emb) = item.get("embedding").and_then(Value::as_array) {
                                            out.push(
                                                emb.iter()
                                                    .filter_map(Value::as_f64)
                                                    .map(|v| v as f32)
                                                    .collect(),
                                            );
                                        }
                                    }
                                } else if let Some(arr) = val.get("embeddings").and_then(Value::as_array) {
                                    for emb in arr {
                                        if let Some(nums) = emb.as_array() {
                                            out.push(
                                                nums.iter()
                                                    .filter_map(Value::as_f64)
                                                    .map(|v| v as f32)
                                                    .collect(),
                                            );
                                        }
                                    }
                                }
                                if out.len() == texts.len() {
                                    return out;
                                }
                            }
                        }
                    }
                }
            }
        }
        texts
            .iter()
            .map(|t| local_hash_embedding(t, dimensions.max(64)))
            .collect()
    }
}

fn resolve_zenmux_anthropic_base_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.starts_with("https://zenmux.ai") {
        "https://zenmux.ai/api/anthropic".to_string()
    } else if let Some(prefix) = trimmed.strip_suffix("/v1") {
        format!("{prefix}/anthropic")
    } else {
        trimmed.to_string()
    }
}

fn resolve_openai_request_base_url(provider: &ProviderRecord) -> Result<String, String> {
    if provider.api_type == "new-api" || provider.id == "new-api" {
        return normalize_new_api_openai_base_url(
            &provider.id,
            provider.custom,
            Some(&provider.base_url),
        );
    }
    if provider.id == "apimart" || provider.api_type == "apimart" {
        return Ok(normalize_apimart_base_url(&provider.base_url));
    }
    let trimmed = provider.base_url.trim();
    let resolved = if !trimmed.is_empty() {
        trimmed.to_string()
    } else if let Some(default_url) = default_base_url_for_provider(&provider.id) {
        default_url.to_string()
    } else {
        String::new()
    };
    let normalized = if provider.id == "fireworks" || provider.api_type == "fireworks" {
        normalize_fireworks_base_url(&resolved)
    } else {
        resolved
    };
    Ok(normalized.trim_end_matches('/').to_string())
}

fn unqualified_model_id(model_id: &str) -> String {
    let trimmed = model_id.trim().to_ascii_lowercase();
    let without_models = trimmed.strip_prefix("models/").unwrap_or(&trimmed);
    without_models
        .rsplit_once('/')
        .map(|(_, tail)| tail)
        .unwrap_or(without_models)
        .to_string()
}

/// Gateway `-free` / `:free` SKUs share the MiniMax-M3 prefix but are distinct models.
/// Keep official M3 family IDs such as MiniMax-M3, M3 Preview, and M3.1 Flash.
pub fn is_minimax_m3_adaptive_thinking_model_id(model_id: &str) -> bool {
    let id = unqualified_model_id(model_id);
    if id.ends_with("-free") || id.ends_with(":free") {
        return false;
    }
    id == "minimax-m3" || id.starts_with("minimax-m3.") || id.starts_with("minimax-m3-")
}

/// M4 and M4-Highspeed require adaptive thinking even when reasoning metadata is absent.
pub fn is_minimax_m4_adaptive_thinking_model_id(model_id: &str) -> bool {
    let id = unqualified_model_id(model_id);
    id == "minimax-m4" || id == "minimax-m4-highspeed"
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnthropicThinkingMode {
    Adaptive,
    Disabled,
    Enabled { budget_tokens: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResolvedAnthropicThinking {
    pub thinking: Option<AnthropicThinkingMode>,
    pub effort: Option<String>,
}

pub fn resolve_anthropic_thinking(
    model_id: &str,
    params: &EffectiveGenerationParams,
) -> ResolvedAnthropicThinking {
    let effort = params
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let budget = params.thinking_budget;

    if is_minimax_m4_adaptive_thinking_model_id(model_id) {
        return ResolvedAnthropicThinking {
            thinking: Some(AnthropicThinkingMode::Adaptive),
            effort: effort.filter(|&e| e != "none").map(String::from),
        };
    }

    let adaptive_by_default = is_minimax_m3_adaptive_thinking_model_id(model_id);
    if effort == Some("none") || budget == Some(0) {
        return ResolvedAnthropicThinking {
            thinking: Some(AnthropicThinkingMode::Disabled),
            effort: None,
        };
    }
    if adaptive_by_default {
        return ResolvedAnthropicThinking {
            thinking: Some(AnthropicThinkingMode::Adaptive),
            effort: effort.map(String::from),
        };
    }
    if let Some(b) = budget.filter(|&b| b >= 1024) {
        return ResolvedAnthropicThinking {
            thinking: Some(AnthropicThinkingMode::Enabled {
                budget_tokens: b as u64,
            }),
            effort: effort.map(String::from),
        };
    }
    ResolvedAnthropicThinking {
        thinking: None,
        effort: effort.map(String::from),
    }
}

fn is_openai_reasoning_model(model_id: &str) -> bool {
    let lower = model_id.to_ascii_lowercase();
    let short = lower.rsplit_once('/').map(|(_, m)| m).unwrap_or(&lower);
    short.starts_with("o1")
        || short.starts_with("o3")
        || short.starts_with("o4")
        || short.starts_with("gpt-5")
}

fn parse_data_url_or_raw_base64(part: &Value) -> Option<(String, String)> {
    let default_mime = part
        .get("mimeType")
        .or_else(|| part.get("mime_type"))
        .and_then(Value::as_str)
        .unwrap_or("image/png");
    let raw = part
        .get("data")
        .or_else(|| part.pointer("/image_url/url"))
        .or_else(|| part.get("url"))
        .and_then(Value::as_str)?;
    if let Some(rest) = raw.strip_prefix("data:") {
        if let Some((meta, b64)) = rest.split_once(',') {
            let mime = meta.split(';').next().unwrap_or(default_mime).trim();
            return Some((mime.to_string(), b64.trim().to_string()));
        }
    }
    if raw.starts_with("http://") || raw.starts_with("https://") {
        return None;
    }
    Some((default_mime.to_string(), raw.trim().to_string()))
}

fn build_openai_content(content: &str) -> Value {
    let (text, parts) = decode_multimodal_content(content);
    if parts.is_empty() {
        return json!(text);
    }
    let has_images = parts.iter().any(|p| {
        matches!(
            p.get("type").and_then(Value::as_str),
            Some("image" | "image_url")
        )
    });
    if !has_images {
        let mut combined = Vec::new();
        if !text.is_empty() {
            combined.push(text);
        }
        for p in &parts {
            match p.get("type").and_then(Value::as_str).unwrap_or("") {
                "text" => {
                    if let Some(t) = p.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        combined.push(t.to_string());
                    }
                }
                "document" => {
                    let name = p.get("name").and_then(Value::as_str).unwrap_or("attachment");
                    if let Some(t) = p.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        combined.push(format!("[Attachment: {name}]\n{t}"));
                    }
                }
                _ => {}
            }
        }
        return json!(combined.join("\n\n"));
    }

    let mut out = Vec::new();
    if !text.is_empty() {
        out.push(json!({ "type": "text", "text": text }));
    }
    for p in &parts {
        match p.get("type").and_then(Value::as_str).unwrap_or("") {
            "text" => {
                if let Some(t) = p.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    out.push(json!({ "type": "text", "text": t }));
                }
            }
            "document" => {
                let name = p.get("name").and_then(Value::as_str).unwrap_or("attachment");
                if let Some(t) = p.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    out.push(json!({ "type": "text", "text": format!("[Attachment: {name}]\n{t}") }));
                }
            }
            "image" | "image_url" => {
                if let Some(url) = p.pointer("/image_url/url").or_else(|| p.get("url")).and_then(Value::as_str) {
                    out.push(json!({ "type": "image_url", "image_url": { "url": url } }));
                } else if let Some((mime, b64)) = parse_data_url_or_raw_base64(p) {
                    out.push(json!({
                        "type": "image_url",
                        "image_url": { "url": format!("data:{mime};base64,{b64}") }
                    }));
                }
            }
            _ => {}
        }
    }
    if out.is_empty() {
        json!("")
    } else {
        Value::Array(out)
    }
}

fn build_openai_responses_user_parts(content: &str) -> Vec<Value> {
    let (text, parts) = decode_multimodal_content(content);
    let mut out = Vec::new();
    if !text.is_empty() {
        out.push(json!({ "type": "input_text", "text": text }));
    }
    for p in &parts {
        match p.get("type").and_then(Value::as_str).unwrap_or("") {
            "text" => {
                if let Some(t) = p.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    out.push(json!({ "type": "input_text", "text": t }));
                }
            }
            "document" => {
                let name = p.get("name").and_then(Value::as_str).unwrap_or("attachment");
                if let Some(t) = p.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    out.push(json!({ "type": "input_text", "text": format!("[Attachment: {name}]\n{t}") }));
                }
            }
            "image" | "image_url" => {
                if let Some(url) = p.pointer("/image_url/url").or_else(|| p.get("url")).and_then(Value::as_str) {
                    out.push(json!({ "type": "input_image", "image_url": url }));
                } else if let Some((mime, b64)) = parse_data_url_or_raw_base64(p) {
                    out.push(json!({
                        "type": "input_image",
                        "image_url": format!("data:{mime};base64,{b64}")
                    }));
                }
            }
            _ => {}
        }
    }
    if out.is_empty() {
        out.push(json!({ "type": "input_text", "text": "" }));
    }
    out
}

fn build_anthropic_user_blocks(content: &str) -> Vec<Value> {
    let (text, parts) = decode_multimodal_content(content);
    let mut out = Vec::new();
    for p in &parts {
        match p.get("type").and_then(Value::as_str).unwrap_or("") {
            "image" | "image_url" => {
                if let Some((mime, b64)) = parse_data_url_or_raw_base64(p) {
                    out.push(json!({
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": mime,
                            "data": b64,
                        }
                    }));
                }
            }
            "document" => {
                let name = p.get("name").and_then(Value::as_str).unwrap_or("attachment");
                if let Some(t) = p.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    out.push(json!({ "type": "text", "text": format!("[Attachment: {name}]\n{t}") }));
                }
            }
            "text" => {
                if let Some(t) = p.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    out.push(json!({ "type": "text", "text": t }));
                }
            }
            _ => {}
        }
    }
    if !text.is_empty() || out.is_empty() {
        out.push(json!({ "type": "text", "text": text }));
    }
    out
}

fn build_gemini_user_parts(content: &str) -> Vec<Value> {
    let (text, parts) = decode_multimodal_content(content);
    let mut out = Vec::new();
    for p in &parts {
        match p.get("type").and_then(Value::as_str).unwrap_or("") {
            "image" | "image_url" => {
                if let Some((mime, b64)) = parse_data_url_or_raw_base64(p) {
                    out.push(json!({
                        "inlineData": {
                            "mimeType": mime,
                            "data": b64,
                        }
                    }));
                }
            }
            "document" => {
                let name = p.get("name").and_then(Value::as_str).unwrap_or("attachment");
                if let Some(t) = p.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    out.push(json!({ "text": format!("[Attachment: {name}]\n{t}") }));
                }
            }
            "text" => {
                if let Some(t) = p.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    out.push(json!({ "text": t }));
                }
            }
            _ => {}
        }
    }
    if !text.is_empty() || out.is_empty() {
        out.push(json!({ "text": text }));
    }
    out
}

fn build_bedrock_user_blocks(content: &str) -> Vec<Value> {
    let (text, parts) = decode_multimodal_content(content);
    let mut out = Vec::new();
    for p in &parts {
        match p.get("type").and_then(Value::as_str).unwrap_or("") {
            "image" | "image_url" => {
                if let Some((mime, b64)) = parse_data_url_or_raw_base64(p) {
                    let fmt = match mime.as_str() {
                        "image/jpeg" | "image/jpg" => "jpeg",
                        "image/webp" => "webp",
                        "image/gif" => "gif",
                        _ => "png",
                    };
                    out.push(json!({
                        "image": {
                            "format": fmt,
                            "source": { "bytes": b64 }
                        }
                    }));
                }
            }
            "document" => {
                let name = p.get("name").and_then(Value::as_str).unwrap_or("attachment");
                if let Some(t) = p.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    out.push(json!({ "text": format!("[Attachment: {name}]\n{t}") }));
                }
            }
            "text" => {
                if let Some(t) = p.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    out.push(json!({ "text": t }));
                }
            }
            _ => {}
        }
    }
    if !text.is_empty() || out.is_empty() {
        out.push(json!({ "text": text }));
    }
    out
}

fn extract_ollama_text_and_images(content: &str) -> (String, Vec<String>) {
    let (text, parts) = decode_multimodal_content(content);
    let mut texts = Vec::new();
    let mut images = Vec::new();
    if !text.is_empty() {
        texts.push(text);
    }
    for p in &parts {
        match p.get("type").and_then(Value::as_str).unwrap_or("") {
            "text" => {
                if let Some(t) = p.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    texts.push(t.to_string());
                }
            }
            "document" => {
                let name = p.get("name").and_then(Value::as_str).unwrap_or("attachment");
                if let Some(t) = p.get("text").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    texts.push(format!("[Attachment: {name}]\n{t}"));
                }
            }
            "image" | "image_url" => {
                if let Some((_, b64)) = parse_data_url_or_raw_base64(p) {
                    images.push(b64);
                }
            }
            _ => {}
        }
    }
    (texts.join("\n\n"), images)
}

fn sanitize_gemini_schema(schema: &Value) -> Value {
    match schema {
        Value::Object(map) => {
            let mut clean = serde_json::Map::new();
            for (k, v) in map {
                if matches!(
                    k.as_str(),
                    "$schema" | "additionalProperties" | "$defs" | "definitions" | "default"
                ) {
                    continue;
                }
                clean.insert(k.clone(), sanitize_gemini_schema(v));
            }
            if !clean.contains_key("type") && clean.contains_key("properties") {
                clean.insert("type".into(), json!("object"));
            }
            Value::Object(clean)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(sanitize_gemini_schema).collect()),
        other => other.clone(),
    }
}

/// Deterministic L2-normalized signed character/token trigram projection for offline/local indexing.
pub fn local_hash_embedding(text: &str, dims: usize) -> Vec<f32> {
    let mut vec = vec![0.0f32; dims];
    let lowered = text.to_lowercase();
    let tokens: Vec<&str> = lowered
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect();
    for tok in &tokens {
        let h = fnv1a_64(tok.as_bytes());
        let idx = (h as usize) % dims;
        let sign = if (h >> 63) == 0 { 1.0 } else { -1.0 };
        vec[idx] += sign * 2.0;
    }
    let chars: Vec<char> = lowered.chars().collect();
    for win in chars.windows(3) {
        let mut buf = [0u8; 12];
        let mut len = 0;
        for &c in win {
            let enc = c.encode_utf8(&mut buf[len..]);
            len += enc.len();
        }
        let h = fnv1a_64(&buf[..len]);
        let idx = (h as usize) % dims;
        let sign = if (h >> 63) == 0 { 1.0 } else { -1.0 };
        vec[idx] += sign;
    }
    let norm = vec
        .iter()
        .map(|v| (*v as f64) * (*v as f64))
        .sum::<f64>()
        .sqrt();
    if norm > 0.0 {
        for v in &mut vec {
            *v = (*v as f64 / norm) as f32;
        }
    }
    vec
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

pub(crate) fn context_overflow(error: &str) -> bool {
    let Some((status, body)) = error.split_once(": ") else {
        return false;
    };
    if !status.ends_with(" HTTP 400") && !status.ends_with(" HTTP 422") {
        return false;
    }
    let Ok(value) = serde_json::from_str::<Value>(body) else {
        return false;
    };
    matches!(
        value.pointer("/error/code").and_then(Value::as_str),
        Some("context_length_exceeded" | "context_window_exceeded")
    )
}

fn provider_error_body(body: &str) -> String {
    if let Ok(value) = serde_json::from_str::<Value>(body) {
        if let Some(code) = value.pointer("/error/code").and_then(Value::as_str) {
            if matches!(code, "context_length_exceeded" | "context_window_exceeded") {
                let message = value
                    .pointer("/error/message")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                return json!({"error": {"code": code, "message": message.chars().take(300).collect::<String>()}}).to_string();
            }
        }
    }
    body.chars().take(400).collect()
}

fn stream_frame(data: &str, reason: &mut String) -> Option<Value> {
    if data.is_empty() || matches!(reason.as_str(), "error" | "content_filter" | "incomplete") {
        return None;
    }
    match serde_json::from_str::<Value>(data) {
        Ok(frame)
            if frame["error"].is_null()
                && !matches!(frame["type"].as_str(), Some("response.failed" | "error")) =>
        {
            Some(frame)
        }
        _ => {
            *reason = "error".into();
            None
        }
    }
}

fn validate_stream(reason: &str, calls: &[ToolCallPayload]) -> Result<(), String> {
    match reason {
        "" => return Err("Provider stream ended without a terminal event".into()),
        "error" => return Err("Provider stream returned an error or invalid frame".into()),
        "content_filter" => return Err("Provider filtered the response".into()),
        "incomplete" => return Err("Provider returned an unsuccessful completion reason".into()),
        "max_tokens" if !calls.is_empty() => return Err("Provider truncated a tool call".into()),
        _ => {}
    }
    if calls.iter().any(|call| {
        call.name.is_empty()
            || serde_json::from_str::<serde_json::Map<String, Value>>(&call.arguments).is_err()
    }) {
        return Err("Provider returned invalid tool arguments".into());
    }
    Ok(())
}

fn map_finish_reason(raw: &str) -> String {
    match raw {
        "stop" | "end_turn" | "stop_sequence" | "complete" | "completed" => "complete".into(),
        "tool_calls" | "function_call" | "tool_use" => "tool_use".into(),
        "length" | "max_tokens" | "max_output_tokens" => "max_tokens".into(),
        "content_filter" | "content_filtered" | "guardrail_intervened" | "refusal" => {
            "content_filter".into()
        }
        "error" => "error".into(),
        _ => "incomplete".into(),
    }
}

#[allow(clippy::too_many_arguments)]
fn process_openai_chat_line<F: FnMut(LlmStreamChunk)>(
    line: &str,
    started: Instant,
    first_event_ms: &mut Option<u64>,
    first_text_ms: &mut Option<u64>,
    text: &mut String,
    reasoning: &mut String,
    usage: &mut TokenUsage,
    finish_reason: &mut String,
    tool_acc: &mut HashMap<usize, ToolCallPayload>,
    on_chunk: &mut F,
) {
    let trimmed = line.trim();
    let Some(data) = trimmed.strip_prefix("data:") else {
        return;
    };
    let data = data.trim();
    if data == "[DONE]" && finish_reason.is_empty() {
        *finish_reason = "complete".into();
        return;
    }
    if data.is_empty() || data == "[DONE]" {
        return;
    }
    let Some(val) = stream_frame(data, finish_reason) else {
        return;
    };
    if first_event_ms.is_none() {
        *first_event_ms = Some(started.elapsed().as_millis() as u64);
    }

    if let Some(u) = val.get("usage").and_then(Value::as_object) {
        let pt = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0);
        let ct = u.get("completion_tokens").and_then(Value::as_u64).unwrap_or(0);
        let tt = u.get("total_tokens").and_then(Value::as_u64).unwrap_or(pt + ct);
        let cached = u
            .get("prompt_tokens_details")
            .and_then(|d| d.get("cached_tokens"))
            .and_then(Value::as_u64);
        *usage = TokenUsage {
            prompt_tokens: pt,
            completion_tokens: ct,
            total_tokens: tt,
            cached_tokens: cached,
            cache_write_tokens: None,
        };
        on_chunk(LlmStreamChunk::Usage(usage.clone()));
    }

    if let Some(choice) = val.get("choices").and_then(Value::as_array).and_then(|a| a.first()) {
        if let Some(delta) = choice.get("delta") {
            if let Some(rc) = delta
                .get("reasoning_content")
                .or_else(|| delta.get("reasoning"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                reasoning.push_str(rc);
                on_chunk(LlmStreamChunk::ReasoningDelta(rc.to_string()));
            }
            if let Some(c) = delta
                .get("content")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                if first_text_ms.is_none() {
                    *first_text_ms = Some(started.elapsed().as_millis() as u64);
                }
                text.push_str(c);
                on_chunk(LlmStreamChunk::TextDelta(c.to_string()));
            }
            if let Some(tcs) = delta.get("tool_calls").and_then(Value::as_array) {
                for (pos, tc) in tcs.iter().enumerate() {
                    let idx = tc
                        .get("index")
                        .and_then(Value::as_u64)
                        .map(|i| i as usize)
                        .unwrap_or(pos);
                    let entry = tool_acc.entry(idx).or_insert_with(|| ToolCallPayload {
                        id: String::new(),
                        name: String::new(),
                        arguments: String::new(),
                    });
                    if let Some(id) = tc.get("id").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                        if entry.id.is_empty() {
                            entry.id = id.to_string();
                        }
                    }
                    if let Some(func) = tc.get("function") {
                        if let Some(name) = func.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                            if entry.name.is_empty() {
                                entry.name = name.to_string();
                            }
                        }
                        if let Some(args) = func.get("arguments").and_then(Value::as_str) {
                            entry.arguments.push_str(args);
                        }
                    }
                }
            }
        }
        if let Some(fr) = choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        {
            *finish_reason = map_finish_reason(fr);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn process_openai_responses_line<F: FnMut(LlmStreamChunk)>(
    line: &str,
    started: Instant,
    first_event_ms: &mut Option<u64>,
    first_text_ms: &mut Option<u64>,
    text: &mut String,
    reasoning: &mut String,
    usage: &mut TokenUsage,
    finish_reason: &mut String,
    tool_acc: &mut HashMap<usize, ToolCallPayload>,
    on_chunk: &mut F,
) {
    let trimmed = line.trim();
    let Some(data) = trimmed.strip_prefix("data:") else {
        return;
    };
    let data = data.trim();
    if data.is_empty() || data == "[DONE]" {
        return;
    }
    let Some(val) = stream_frame(data, finish_reason) else {
        return;
    };
    if first_event_ms.is_none() {
        *first_event_ms = Some(started.elapsed().as_millis() as u64);
    }
    let ev_type = val.get("type").and_then(Value::as_str).unwrap_or("");
    match ev_type {
        "response.output_text.delta" => {
            if let Some(d) = val.get("delta").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                if first_text_ms.is_none() {
                    *first_text_ms = Some(started.elapsed().as_millis() as u64);
                }
                text.push_str(d);
                on_chunk(LlmStreamChunk::TextDelta(d.to_string()));
            }
        }
        "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
            if let Some(d) = val.get("delta").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                reasoning.push_str(d);
                on_chunk(LlmStreamChunk::ReasoningDelta(d.to_string()));
            }
        }
        "response.output_item.added" => {
            if let Some(item) = val.get("item") {
                if item.get("type").and_then(Value::as_str) == Some("function_call") {
                    let idx = val.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    let id = item
                        .get("call_id")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let name = item.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                    let args = item.get("arguments").and_then(Value::as_str).unwrap_or("").to_string();
                    tool_acc.insert(idx, ToolCallPayload { id, name, arguments: args });
                }
            }
        }
        "response.function_call_arguments.delta" => {
            let idx = val.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize;
            if let Some(d) = val.get("delta").and_then(Value::as_str) {
                let entry = tool_acc.entry(idx).or_insert_with(|| ToolCallPayload {
                    id: String::new(),
                    name: String::new(),
                    arguments: String::new(),
                });
                entry.arguments.push_str(d);
            }
        }
        "response.function_call_arguments.done" => {
            let idx = val.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize;
            if let Some(args) = val.get("arguments").and_then(Value::as_str) {
                let entry = tool_acc.entry(idx).or_insert_with(|| ToolCallPayload {
                    id: String::new(),
                    name: String::new(),
                    arguments: String::new(),
                });
                if entry.arguments.is_empty() {
                    entry.arguments = args.to_string();
                }
            }
        }
        "response.refusal.delta" | "response.refusal.done" => {
            *finish_reason = "content_filter".into()
        }
        "response.completed" | "response.incomplete" => {
            let status = val.pointer("/response/status").and_then(Value::as_str);
            *finish_reason = if ev_type == "response.incomplete" || status == Some("incomplete") {
                match val
                    .pointer("/response/incomplete_details/reason")
                    .and_then(Value::as_str)
                {
                    Some("content_filter") => "content_filter",
                    Some("max_output_tokens") | None => "max_tokens",
                    _ => "incomplete",
                }
            } else if matches!(status, None | Some("completed"))
                && val["response"]["error"].is_null()
            {
                "complete"
            } else {
                "error"
            }
            .into();
            if let Some(u) = val.pointer("/response/usage") {
                let pt = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                let ct = u.get("output_tokens").and_then(Value::as_u64).unwrap_or(0);
                let tt = u.get("total_tokens").and_then(Value::as_u64).unwrap_or(pt + ct);
                let cached = u
                    .pointer("/input_tokens_details/cached_tokens")
                    .and_then(Value::as_u64);
                *usage = TokenUsage {
                    prompt_tokens: pt,
                    completion_tokens: ct,
                    total_tokens: tt,
                    cached_tokens: cached,
                    cache_write_tokens: None,
                };
                on_chunk(LlmStreamChunk::Usage(usage.clone()));
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn process_anthropic_sse_line<F: FnMut(LlmStreamChunk)>(
    line: &str,
    started: Instant,
    first_event_ms: &mut Option<u64>,
    first_text_ms: &mut Option<u64>,
    text: &mut String,
    reasoning: &mut String,
    usage: &mut TokenUsage,
    finish_reason: &mut String,
    message_stopped: &mut bool,
    active_tool_blocks: &mut HashMap<usize, ToolCallPayload>,
    tool_calls: &mut Vec<ToolCallPayload>,
    on_chunk: &mut F,
) {
    let trimmed = line.trim();
    let Some(data) = trimmed.strip_prefix("data:") else {
        return;
    };
    let Some(val) = stream_frame(data.trim(), finish_reason) else {
        return;
    };
    if first_event_ms.is_none() {
        *first_event_ms = Some(started.elapsed().as_millis() as u64);
    }
    match val.get("type").and_then(Value::as_str).unwrap_or("") {
        "content_block_start" => {
            let idx = val.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            if let Some(cb) = val.get("content_block") {
                if cb.get("type").and_then(Value::as_str) == Some("tool_use") {
                    let id = cb
                        .get("id")
                        .and_then(Value::as_str)
                        .map(String::from)
                        .unwrap_or_else(|| format!("toolu_{}", uuid::Uuid::new_v4()));
                    let name = cb
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let initial_args = cb
                        .get("input")
                        .and_then(Value::as_object)
                        .filter(|o| !o.is_empty())
                        .map(|o| Value::Object(o.clone()).to_string())
                        .unwrap_or_default();
                    active_tool_blocks.insert(
                        idx,
                        ToolCallPayload {
                            id,
                            name,
                            arguments: initial_args,
                        },
                    );
                }
            }
        }
        "content_block_delta" => {
            let idx = val.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            if let Some(delta) = val.get("delta") {
                let dtype = delta.get("type").and_then(Value::as_str).unwrap_or("");
                if dtype == "input_json_delta" || delta.get("partial_json").is_some() {
                    if let Some(pj) = delta.get("partial_json").and_then(Value::as_str) {
                        if let Some(entry) = active_tool_blocks.get_mut(&idx) {
                            entry.arguments.push_str(pj);
                        }
                    }
                } else if let Some(t) = delta.get("text").and_then(Value::as_str) {
                    if !t.is_empty() {
                        if first_text_ms.is_none() {
                            *first_text_ms = Some(started.elapsed().as_millis() as u64);
                        }
                        text.push_str(t);
                        on_chunk(LlmStreamChunk::TextDelta(t.to_string()));
                    }
                } else if let Some(th) = delta.get("thinking").and_then(Value::as_str) {
                    if !th.is_empty() {
                        reasoning.push_str(th);
                        on_chunk(LlmStreamChunk::ReasoningDelta(th.to_string()));
                    }
                }
            }
        }
        "content_block_stop" => {
            let idx = val.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            if let Some(mut tc) = active_tool_blocks.remove(&idx) {
                if tc.arguments.trim().is_empty() {
                    tc.arguments = "{}".into();
                }
                tool_calls.push(tc);
            }
        }
        "message_stop" => {
            *message_stopped = true;
            if finish_reason.is_empty() {
                *finish_reason = "complete".into();
            }
        }
        "message_delta" => {
            if let Some(sr) = val
                .get("delta")
                .and_then(|d| d.get("stop_reason"))
                .and_then(Value::as_str)
            {
                *finish_reason = map_finish_reason(sr);
            }
            if let Some(u) = val.get("usage") {
                usage.completion_tokens = u
                    .get("output_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(usage.completion_tokens);
                usage.total_tokens = usage.prompt_tokens + usage.completion_tokens;
                on_chunk(LlmStreamChunk::Usage(usage.clone()));
            }
        }
        "message_start" => {
            if let Some(u) = val.get("message").and_then(|m| m.get("usage")) {
                usage.prompt_tokens = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                usage.cached_tokens = u.get("cache_read_input_tokens").and_then(Value::as_u64);
                usage.cache_write_tokens =
                    u.get("cache_creation_input_tokens").and_then(Value::as_u64);
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn process_gemini_sse_line<F: FnMut(LlmStreamChunk)>(
    line: &str,
    started: Instant,
    first_event_ms: &mut Option<u64>,
    first_text_ms: &mut Option<u64>,
    text: &mut String,
    reasoning: &mut String,
    tool_calls: &mut Vec<ToolCallPayload>,
    usage: &mut TokenUsage,
    finish_reason: &mut String,
    on_chunk: &mut F,
) {
    let trimmed = line.trim();
    let Some(data) = trimmed.strip_prefix("data:") else {
        return;
    };
    let Some(val) = stream_frame(data.trim(), finish_reason) else {
        return;
    };
    if first_event_ms.is_none() {
        *first_event_ms = Some(started.elapsed().as_millis() as u64);
    }
    if let Some(cand) = val.get("candidates").and_then(Value::as_array).and_then(|a| a.first()) {
        if let Some(parts) = cand
            .get("content")
            .and_then(|c| c.get("parts"))
            .and_then(Value::as_array)
        {
            for part in parts {
                if let Some(t) = part.get("text").and_then(Value::as_str) {
                    if !t.is_empty() {
                        if part.get("thought").and_then(Value::as_bool) == Some(true) {
                            reasoning.push_str(t);
                            on_chunk(LlmStreamChunk::ReasoningDelta(t.to_string()));
                        } else {
                            if first_text_ms.is_none() {
                                *first_text_ms = Some(started.elapsed().as_millis() as u64);
                            }
                            text.push_str(t);
                            on_chunk(LlmStreamChunk::TextDelta(t.to_string()));
                        }
                    }
                }
                if let Some(fc) = part.get("functionCall") {
                    let name = fc.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                    if !name.is_empty() {
                        let args = fc
                            .get("args")
                            .map(|v| v.to_string())
                            .unwrap_or_else(|| "{}".into());
                        let tc = ToolCallPayload {
                            id: format!("call_{}", uuid::Uuid::new_v4()),
                            name,
                            arguments: args,
                        };
                        tool_calls.push(tc);
                    }
                }
            }
        }
        if let Some(fr) = cand.get("finishReason").and_then(Value::as_str) {
            match fr {
                "STOP" => *finish_reason = "complete".into(),
                "MAX_TOKENS" => *finish_reason = "max_tokens".into(),
                "" | "FINISH_REASON_UNSPECIFIED" => {}
                _ => *finish_reason = "error".into(),
            }
        }
    }
    if let Some(um) = val.get("usageMetadata") {
        usage.prompt_tokens = um.get("promptTokenCount").and_then(Value::as_u64).unwrap_or(0);
        usage.completion_tokens = um
            .get("candidatesTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        usage.total_tokens = um
            .get("totalTokenCount")
            .and_then(Value::as_u64)
            .unwrap_or(usage.prompt_tokens + usage.completion_tokens);
        usage.cached_tokens = um.get("cachedContentTokenCount").and_then(Value::as_u64);
        on_chunk(LlmStreamChunk::Usage(usage.clone()));
    }
}

#[allow(clippy::too_many_arguments)]
fn process_ollama_ndjson_line<F: FnMut(LlmStreamChunk)>(
    line: &str,
    started: Instant,
    first_event_ms: &mut Option<u64>,
    first_text_ms: &mut Option<u64>,
    text: &mut String,
    reasoning: &mut String,
    tool_calls: &mut Vec<ToolCallPayload>,
    usage: &mut TokenUsage,
    finish_reason: &mut String,
    on_chunk: &mut F,
) {
    let Some(val) = stream_frame(line.trim(), finish_reason) else {
        return;
    };
    if first_event_ms.is_none() {
        *first_event_ms = Some(started.elapsed().as_millis() as u64);
    }
    if let Some(msg) = val.get("message") {
        if let Some(th) = msg.get("thinking").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            reasoning.push_str(th);
            on_chunk(LlmStreamChunk::ReasoningDelta(th.to_string()));
        }
        if let Some(c) = msg.get("content").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            if first_text_ms.is_none() {
                *first_text_ms = Some(started.elapsed().as_millis() as u64);
            }
            text.push_str(c);
            on_chunk(LlmStreamChunk::TextDelta(c.to_string()));
        }
        if let Some(tcs) = msg.get("tool_calls").and_then(Value::as_array) {
            for tc in tcs {
                let func = tc.get("function").unwrap_or(tc);
                let name = func.get("name").and_then(Value::as_str).unwrap_or("").to_string();
                if !name.is_empty() {
                    let args = match func.get("arguments") {
                        Some(Value::String(s)) => s.clone(),
                        Some(v) => v.to_string(),
                        None => "{}".into(),
                    };
                    let payload = ToolCallPayload {
                        id: tc
                            .get("id")
                            .and_then(Value::as_str)
                            .map(String::from)
                            .unwrap_or_else(|| format!("call_{}", uuid::Uuid::new_v4())),
                        name,
                        arguments: args,
                    };
                    tool_calls.push(payload);
                }
            }
        }
    }
    if val.get("done").and_then(Value::as_bool) == Some(true) {
        *finish_reason = map_finish_reason(val["done_reason"].as_str().unwrap_or("stop"));
        usage.prompt_tokens = val.get("prompt_eval_count").and_then(Value::as_u64).unwrap_or(0);
        usage.completion_tokens = val.get("eval_count").and_then(Value::as_u64).unwrap_or(0);
        usage.total_tokens = usage.prompt_tokens + usage.completion_tokens;
        on_chunk(LlmStreamChunk::Usage(usage.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_protocols_require_terminal_events() {
        for (protocol, frame) in [
            ("chat", "data: [DONE]"),
            ("chat", r#"data: {"choices":[{"finish_reason":"stop"}]}"#),
            (
                "responses",
                r#"data: {"type":"response.completed","response":{"status":"completed"}}"#,
            ),
            ("anthropic", r#"data: {"type":"message_stop"}"#),
            (
                "gemini",
                r#"data: {"candidates":[{"finishReason":"STOP"}]}"#,
            ),
            ("ollama", r#"{"done":true}"#),
        ] {
            let mut reason = String::new();
            let mut calls = Vec::new();
            let mut active = HashMap::new();
            let mut usage = TokenUsage::default();
            let (mut text, mut thought) = (String::new(), String::new());
            let mut emit = |_| {};
            for line in ["", frame] {
                match protocol {
                    "chat" => process_openai_chat_line(
                        line,
                        Instant::now(),
                        &mut None,
                        &mut None,
                        &mut text,
                        &mut thought,
                        &mut usage,
                        &mut reason,
                        &mut active,
                        &mut emit,
                    ),
                    "responses" => process_openai_responses_line(
                        line,
                        Instant::now(),
                        &mut None,
                        &mut None,
                        &mut text,
                        &mut thought,
                        &mut usage,
                        &mut reason,
                        &mut active,
                        &mut emit,
                    ),
                    "anthropic" => process_anthropic_sse_line(
                        line,
                        Instant::now(),
                        &mut None,
                        &mut None,
                        &mut text,
                        &mut thought,
                        &mut usage,
                        &mut reason,
                        &mut false,
                        &mut active,
                        &mut calls,
                        &mut emit,
                    ),
                    "gemini" => process_gemini_sse_line(
                        line,
                        Instant::now(),
                        &mut None,
                        &mut None,
                        &mut text,
                        &mut thought,
                        &mut calls,
                        &mut usage,
                        &mut reason,
                        &mut emit,
                    ),
                    _ => process_ollama_ndjson_line(
                        line,
                        Instant::now(),
                        &mut None,
                        &mut None,
                        &mut text,
                        &mut thought,
                        &mut calls,
                        &mut usage,
                        &mut reason,
                        &mut emit,
                    ),
                }
                assert_eq!(
                    validate_stream(&reason, &calls).is_ok(),
                    !line.is_empty(),
                    "{protocol}"
                );
            }
        }
        for reason in [
            "content_filter",
            "content_filtered",
            "refusal",
            "pause_turn",
            "unknown",
        ] {
            assert!(
                validate_stream(&map_finish_reason(reason), &[]).is_err(),
                "{reason}"
            );
        }
        let partial = ToolCallPayload {
            id: "1".into(),
            name: "write".into(),
            arguments: "{".into(),
        };
        assert!(validate_stream("tool_use", &[partial]).is_err());
        assert!(!context_overflow(
            r#"Provider HTTP 413: {"error":{"code":"context_length_exceeded"}}"#
        ));
        assert!(!context_overflow(
            "Provider HTTP 400: context_length_exceeded"
        ));
    }

    fn base_params() -> EffectiveGenerationParams {
        EffectiveGenerationParams {
            temperature: Some(0.6),
            top_p: None,
            max_tokens: 4096,
            context_length: 128_000,
            thinking_budget: None,
            reasoning_effort: None,
            verbosity: None,
        }
    }

    #[test]
    fn minimax_m3_adaptive_thinking_matches_family_and_excludes_free_and_non_family() {
        for id in [
            "MiniMax-M3",
            "minimax-m3",
            "MiniMaxAI/MiniMax-M3",
            "vendor/minimax-m3-preview",
            "minimax-m3.1-flash",
            "MiniMax-M3.1-Flash",
            "minimax/minimax-m3.1-flash",
        ] {
            assert!(
                is_minimax_m3_adaptive_thinking_model_id(id),
                "expected {id} to match MiniMax M3 adaptive thinking"
            );
            assert_eq!(
                resolve_anthropic_thinking(id, &base_params()),
                ResolvedAnthropicThinking {
                    thinking: Some(AnthropicThinkingMode::Adaptive),
                    effort: None,
                }
            );
        }

        for id in [
            "minimax-m3-free",
            "MiniMax-M3-Free",
            "opencode/minimax-m3-free",
            "minimax-m3.1-flash-free",
            "minimax-m3.1-flash:free",
            "minimax/minimax-m3.1-flash:free",
            "minimax-m3-preview:free",
            "minimax-m3:thinking",
            "minimax-m30",
        ] {
            assert!(
                !is_minimax_m3_adaptive_thinking_model_id(id),
                "expected {id} NOT to match MiniMax M3 adaptive thinking"
            );
            assert_eq!(
                resolve_anthropic_thinking(id, &base_params()),
                ResolvedAnthropicThinking {
                    thinking: None,
                    effort: None,
                }
            );
        }
    }

    #[test]
    fn minimax_m4_and_m4_highspeed_stay_adaptive() {
        for id in ["minimax-m4", "MiniMax-M4", "minimax/MiniMax-M4", "MiniMax-M4-Highspeed", "minimax/minimax-m4-highspeed"] {
            assert!(is_minimax_m4_adaptive_thinking_model_id(id));

            let mut off_params = base_params();
            off_params.reasoning_effort = Some("none".into());
            off_params.thinking_budget = Some(0);
            assert_eq!(
                resolve_anthropic_thinking(id, &off_params),
                ResolvedAnthropicThinking {
                    thinking: Some(AnthropicThinkingMode::Adaptive),
                    effort: None,
                }
            );

            let mut low_params = base_params();
            low_params.reasoning_effort = Some("low".into());
            assert_eq!(
                resolve_anthropic_thinking(id, &low_params),
                ResolvedAnthropicThinking {
                    thinking: Some(AnthropicThinkingMode::Adaptive),
                    effort: Some("low".into()),
                }
            );
        }

        assert!(!is_minimax_m4_adaptive_thinking_model_id("minimax-m4-free"));
    }

    #[test]
    fn new_api_request_base_url_routing() {
        let builtin = ProviderRecord {
            id: "new-api".into(),
            name: "New API".into(),
            api_type: "new-api".into(),
            api_key: String::new(),
            base_url: String::new(),
            enable: true,
            custom: false,
            capability_provider_id: None,
            custom_headers: HashMap::new(),
            extra: json!({}),
        };
        assert_eq!(
            resolve_openai_request_base_url(&builtin).unwrap(),
            "https://www.newapi.ai/v1"
        );

        let custom_empty = ProviderRecord {
            id: "custom-new-api".into(),
            custom: true,
            base_url: "/v1".into(),
            ..builtin.clone()
        };
        assert_eq!(
            resolve_openai_request_base_url(&custom_empty).unwrap_err(),
            "New API gateway URL is required"
        );

        let custom_valid = ProviderRecord {
            id: "custom-new-api".into(),
            custom: true,
            base_url: "https://relay.example.com/api/v1beta1/".into(),
            ..builtin
        };
        assert_eq!(
            resolve_openai_request_base_url(&custom_valid).unwrap(),
            "https://relay.example.com/api/v1"
        );
    }

    #[test]
    fn provider_specific_routing_and_base_url_quirks() {
        let fireworks = ProviderRecord {
            id: "fireworks".into(),
            name: "Fireworks".into(),
            api_type: "fireworks".into(),
            api_key: String::new(),
            base_url: "https://api.fireworks.ai/inference/".into(),
            enable: true,
            custom: false,
            capability_provider_id: None,
            custom_headers: HashMap::new(),
            extra: json!({}),
        };
        assert_eq!(
            resolve_openai_request_base_url(&fireworks).unwrap(),
            "https://api.fireworks.ai/inference/v1"
        );

        let droprouter_empty = ProviderRecord {
            id: "droprouter".into(),
            name: "DropRouter".into(),
            api_type: "openai-completions".into(),
            api_key: String::new(),
            base_url: String::new(),
            enable: true,
            custom: false,
            capability_provider_id: None,
            custom_headers: HashMap::new(),
            extra: json!({}),
        };
        assert_eq!(
            resolve_openai_request_base_url(&droprouter_empty).unwrap(),
            "https://droprouter.com/v1"
        );

        let apimart = ProviderRecord {
            id: "apimart".into(),
            name: "APIMart".into(),
            api_type: "apimart".into(),
            api_key: String::new(),
            base_url: "https://api.apimart.ai".into(),
            enable: true,
            custom: false,
            capability_provider_id: None,
            custom_headers: HashMap::new(),
            extra: json!({}),
        };
        assert_eq!(
            resolve_openai_request_base_url(&apimart).unwrap(),
            "https://api.apimart.ai/v1"
        );

        assert_eq!(
            resolve_zenmux_anthropic_base_url("https://zenmux.ai/api/v1/"),
            "https://zenmux.ai/api/anthropic"
        );
        assert!(is_zenmux_anthropic_route("zenmux", "anthropic/claude-sonnet-4"));
        assert!(!is_zenmux_anthropic_route("zenmux", "openai/gpt-5"));
        assert!(is_opencode_go_anthropic_route("opencode-go", "minimax-m3"));
        assert!(is_opencode_go_anthropic_route("opencode-go", "qwen3.7-max"));
        assert!(!is_opencode_go_anthropic_route("opencode-go", "kimi-k2.7-code"));
        assert!(is_apimart_responses_route("apimart", "apimart", "gpt-5.4-mini"));
        assert!(!is_apimart_responses_route("apimart", "apimart", "gpt-4o"));
        assert!(is_text_only_input_provider("aistupidlevel"));
        assert!(!is_text_only_input_provider("openai"));
    }
}
