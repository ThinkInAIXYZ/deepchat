//! Thin LLM engine facade delegating standard protocols & embeddings to Dim's
//! `dim-agent-aimux` (`aimux-providers`), keeping only genuine non-Aimux wire
//! fallbacks (native Ollama `/api/chat` NDJSON, Azure deployment URLs, GCP Vertex).
use crate::providers::{
    EffectiveGenerationParams, ProviderCatalogService, ProviderRecord, ResolvedReasoningPortrait,
    default_base_url_for_provider, default_provider_headers, is_text_only_input_provider,
    normalize_apimart_base_url, normalize_fireworks_base_url, normalize_new_api_openai_base_url,
};
use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{get_app_setting, with_main_db};
use deepchat_storage::StorageRuntime;
use dim_agent_capabilities::host::ModelHost;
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
                    if let Some(t) = part.get("text").and_then(Value::as_str)
                        && !t.is_empty()
                    {
                        sections.push(t.to_string());
                    }
                }
                "document" => {
                    let name = part
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("attachment");
                    if let Some(t) = part.get("text").and_then(Value::as_str)
                        && !t.is_empty()
                    {
                        sections.push(format!("[Attachment: {name}]\n{t}"));
                    }
                }
                _ => {}
            }
        }
        sections.join("\n\n")
    }
}

/// Encodes optional multimodal attachments (`image`, `image_url`, `document`, `text`) inside
/// `ChatMessageInput.content` while preserving struct-literal compatibility for callers.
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
    if let Some(raw) = content.strip_prefix(MULTIMODAL_ENVELOPE_PREFIX)
        && let Ok(val) = serde_json::from_str::<Value>(raw)
    {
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

/// UTF-8 safe byte accumulator for NDJSON / SSE fallback streams.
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

/// In-process LLM execution facade.
///
/// Standard protocols route through Dim's `dim-agent-aimux` (`AimuxPlugin`);
/// only genuinely non-Aimux wire protocols (native Ollama `/api/chat` NDJSON,
/// Azure OpenAI deployment paths, and GCP Vertex regional endpoints) stay here.
pub struct NativeLlmEngine {
    providers: Arc<ProviderCatalogService>,
    http: reqwest::Client,
    ctx: RwLock<Option<Arc<CoreRuntimeContext>>>,
    storage: RwLock<Option<(Arc<StorageRuntime>, String)>>,
    aimux_host: RwLock<Option<Arc<ModelHost>>>,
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
            aimux_host: RwLock::new(None),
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

    pub(crate) fn set_aimux_host(&self, host: Arc<ModelHost>) {
        if let Ok(mut g) = self.aimux_host.write() {
            *g = Some(host);
        }
    }

    fn http_client(&self, timeout_secs: u64) -> Result<reqwest::Client, String> {
        if let Ok(guard) = self.ctx.read()
            && let Some(ctx) = guard.as_ref()
        {
            return ctx.http_client(timeout_secs);
        }
        Ok(self.http.clone())
    }

    fn read_app_setting(&self, key: &str) -> Option<Value> {
        let (storage, handle) = self.storage.read().ok()?.as_ref()?.clone();
        with_main_db(&storage, &handle, |conn| Ok(get_app_setting(conn, key)))
            .ok()
            .flatten()
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn stream_chat<F>(
        &self,
        provider_id: &str,
        model_id: &str,
        messages: &[ChatMessageInput],
        tools: &[ToolDefinition],
        params: &EffectiveGenerationParams,
        cancel: CancellationToken,
        on_chunk: F,
    ) -> Result<LlmCompletionResult, String>
    where
        F: FnMut(LlmStreamChunk),
    {
        let provider = self
            .providers
            .get_provider(provider_id)?
            .ok_or_else(|| format!("Provider not found: {provider_id}"))?;
        let secret = self.providers.resolve_outbound_bearer(&provider).await?;
        self.stream_resolved(
            provider, secret, model_id, messages, tools, params, cancel, on_chunk,
        )
        .await
    }

    // Dim has already resolved and authorized this credential for the current attempt.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn stream_resolved<F>(
        &self,
        provider: ProviderRecord,
        secret: String,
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
        if provider.api_type == "voiceai" || provider.id == "voiceai" {
            return Err(
                "Voice.ai is a speech synthesis provider and does not support chat streaming"
                    .to_string(),
            );
        }

        if crate::chat::dim::provider::can_route_via_aimux(&provider, model_id) {
            let aimux = self.aimux_host.read().ok().and_then(|g| g.clone());
            return crate::chat::dim::provider::stream_via_aimux(
                &self.providers,
                aimux,
                &provider,
                secret,
                model_id,
                messages,
                tools,
                params,
                cancel,
                on_chunk,
            )
            .await;
        }

        let started = Instant::now();
        match provider.api_type.as_str() {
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
            "azure-openai" => {
                self.stream_azure_openai(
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
            "vertex" => {
                self.stream_vertex(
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
                let aimux = self.aimux_host.read().ok().and_then(|g| g.clone());
                crate::chat::dim::provider::stream_via_aimux(
                    &self.providers,
                    aimux,
                    &provider,
                    secret,
                    model_id,
                    messages,
                    tools,
                    params,
                    cancel,
                    on_chunk,
                )
                .await
            }
        }
    }

    /// Native Ollama `/api/chat` NDJSON fallback for endpoints that do not expose `/v1`.
    #[allow(clippy::too_many_arguments)]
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
            default_base_url_for_provider(&provider.id).unwrap_or("http://localhost:11434")
        };
        let base = effective_base.trim_end_matches('/');
        let url = format!("{base}/api/chat");
        let body = build_ollama_chat_body(model_id, messages, tools, params);
        let timeout_secs = params
            .timeout_ms
            .map(|ms| ms.div_ceil(1000).max(1))
            .unwrap_or(300);
        let client = self.http_client(timeout_secs)?;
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
                )?;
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
            )?;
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

    /// Azure OpenAI deployment path (`/openai/deployments/{model}/chat/completions?api-version=...`).
    #[allow(clippy::too_many_arguments)]
    async fn stream_azure_openai<F>(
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
        let url =
            format!("{base}/openai/deployments/{model_id}/chat/completions?api-version={api_ver}");
        let _ = is_text_only_input_provider(&provider.id);
        let body = build_azure_openai_chat_body(model_id, messages, tools, params);
        let timeout_secs = params
            .timeout_ms
            .map(|ms| ms.div_ceil(1000).max(1))
            .unwrap_or(300);
        let client = self.http_client(timeout_secs)?;
        let mut req = client.post(&url).json(&body);
        for (k, v) in default_provider_headers(&provider.id) {
            req = req.header(*k, *v);
        }
        if !secret.is_empty() {
            req = req.header("api-key", secret);
        }
        for (k, v) in &provider.custom_headers {
            req = req.header(k, v);
        }
        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err("cancelled".into()),
            r = req.send() => r.map_err(|e| format!("Azure OpenAI request failed: {e}"))?,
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
        let mut first_event_ms = None;
        let mut first_text_ms = None;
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
                process_azure_sse_line(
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
                )?;
            }
        }
        if let Some(rem) = line_buf.flush_remaining() {
            process_azure_sse_line(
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
            )?;
        }
        let mut idxs: Vec<usize> = tool_acc.keys().copied().collect();
        idxs.sort_unstable();
        let mut tool_calls = Vec::new();
        for i in idxs {
            if let Some(mut tc) = tool_acc.remove(&i) {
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

    /// GCP Vertex AI regional fallback (`streamGenerateContent?alt=sse`).
    #[allow(clippy::too_many_arguments)]
    async fn stream_vertex<F>(
        &self,
        provider: &ProviderRecord,
        secret: &str,
        model_id: &str,
        messages: &[ChatMessageInput],
        _tools: &[ToolDefinition],
        params: &EffectiveGenerationParams,
        cancel: CancellationToken,
        started: Instant,
        on_chunk: &mut F,
    ) -> Result<LlmCompletionResult, String>
    where
        F: FnMut(LlmStreamChunk),
    {
        let base_raw = provider.base_url.trim().trim_end_matches('/');
        if base_raw.is_empty() {
            return Err("Vertex AI endpoint baseUrl is required".into());
        }
        let url = format!("{base_raw}/models/{model_id}:streamGenerateContent?alt=sse");
        let portrait = self
            .providers
            .resolve_reasoning_portrait(&provider.id, model_id);
        let body = build_vertex_generate_body(messages, params, portrait.as_ref());
        let timeout_secs = params
            .timeout_ms
            .map(|ms| ms.div_ceil(1000).max(1))
            .unwrap_or(300);
        let client = self.http_client(timeout_secs)?;
        let mut req = client.post(&url).json(&body);
        if !secret.is_empty() {
            req = req.bearer_auth(secret);
        }
        for (k, v) in &provider.custom_headers {
            req = req.header(k, v);
        }
        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err("cancelled".into()),
            r = req.send() => r.map_err(|e| format!("Vertex AI HTTP request failed: {e}"))?,
        };
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let err_text = resp.text().await.unwrap_or_default();
            return Err(format!(
                "Vertex AI HTTP {status}: {}",
                provider_error_body(&err_text)
            ));
        }
        let mut text = String::new();
        let mut reasoning = String::new();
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
            let bytes = chunk.map_err(|e| format!("vertex stream error: {e}"))?;
            line_buf.push(&bytes);
            while let Some(line) = line_buf.next_line() {
                if let Some(data) = line.trim().strip_prefix("data:")
                    && let Some(val) = stream_frame(data.trim(), &mut finish_reason)?
                {
                    if first_event_ms.is_none() {
                        first_event_ms = Some(started.elapsed().as_millis() as u64);
                    }
                    if let Some(cand) = val
                        .get("candidates")
                        .and_then(Value::as_array)
                        .and_then(|a| a.first())
                    {
                        for part in cand
                            .pointer("/content/parts")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                        {
                            if let Some(t) = part.get("text").and_then(Value::as_str)
                                && !t.is_empty()
                            {
                                if part.get("thought") == Some(&Value::Bool(true)) {
                                    reasoning.push_str(t);
                                    on_chunk(LlmStreamChunk::ReasoningDelta(t.to_owned()));
                                } else {
                                    if first_text_ms.is_none() {
                                        first_text_ms = Some(started.elapsed().as_millis() as u64);
                                    }
                                    text.push_str(t);
                                    on_chunk(LlmStreamChunk::TextDelta(t.to_owned()));
                                }
                            }
                        }
                        if let Some(fr) = cand.get("finishReason").and_then(Value::as_str) {
                            finish_reason = match fr {
                                "STOP" => "complete".into(),
                                "MAX_TOKENS" => "max_tokens".into(),
                                "" | "FINISH_REASON_UNSPECIFIED" => finish_reason,
                                _ => "error".into(),
                            };
                        }
                    }
                    if let Some(um) = val.get("usageMetadata").and_then(Value::as_object) {
                        usage.prompt_tokens = um
                            .get("promptTokenCount")
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        usage.completion_tokens = um
                            .get("candidatesTokenCount")
                            .and_then(Value::as_u64)
                            .unwrap_or(0);
                        usage.total_tokens = um
                            .get("totalTokenCount")
                            .and_then(Value::as_u64)
                            .unwrap_or(usage.prompt_tokens + usage.completion_tokens);
                        on_chunk(LlmStreamChunk::Usage(usage.clone()));
                    }
                }
            }
        }
        validate_stream(&finish_reason, &[])?;
        on_chunk(LlmStreamChunk::Finish(finish_reason.clone()));
        Ok(LlmCompletionResult {
            text,
            reasoning,
            tool_calls: Vec::new(),
            usage,
            finish_reason,
            first_event_ms,
            first_text_ms,
            total_ms: started.elapsed().as_millis() as u64,
        })
    }

    // Memory retains its offline fallback. Knowledge indexes must use a single embedding space.
    pub async fn embed_texts(
        &self,
        provider_id: Option<&str>,
        model_id: Option<&str>,
        texts: &[String],
        dimensions: usize,
    ) -> Vec<Vec<f32>> {
        if let (Some(pid), Some(mid)) = (provider_id, model_id)
            && let Ok(vectors) = self
                .providers
                .request_embeddings(pid, mid, texts, None)
                .await
        {
            return vectors;
        }
        texts
            .iter()
            .map(|t| local_hash_embedding(t, dimensions.max(64)))
            .collect()
    }

    pub(crate) async fn knowledge_embeddings(
        &self,
        provider: Option<&str>,
        model: Option<&str>,
        texts: &[String],
        dimensions: usize,
    ) -> Result<Vec<Vec<f32>>, String> {
        match (provider, model) {
            (Some(pid), Some(mid)) => {
                self.providers
                    .request_embeddings(pid, mid, texts, Some(dimensions))
                    .await
            }
            (None, None) => Ok(texts
                .iter()
                .map(|t| local_hash_embedding(t, dimensions.max(64)))
                .collect()),
            _ => Err("Incomplete knowledge embedding configuration".into()),
        }
    }
}

pub(crate) fn resolve_zenmux_anthropic_base_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.starts_with("https://zenmux.ai") {
        "https://zenmux.ai/api/anthropic".to_string()
    } else if let Some(prefix) = trimmed.strip_suffix("/v1") {
        format!("{prefix}/anthropic")
    } else {
        trimmed.to_string()
    }
}

pub(crate) fn resolve_openai_request_base_url(provider: &ProviderRecord) -> Result<String, String> {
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

pub fn is_minimax_m3_adaptive_thinking_model_id(model_id: &str) -> bool {
    let id = unqualified_model_id(model_id);
    if id.ends_with("-free") || id.ends_with(":free") {
        return false;
    }
    id == "minimax-m3" || id.starts_with("minimax-m3.") || id.starts_with("minimax-m3-")
}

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

pub(crate) fn effort_to_thinking_budget(
    effort: &str,
    portrait: Option<&ResolvedReasoningPortrait>,
    max_tokens: u64,
    protocol_min: u64,
) -> u64 {
    let min_b = portrait
        .and_then(|p| p.budget.as_ref()?.min)
        .filter(|&v| v > 0)
        .map(|v| (v as u64).max(protocol_min))
        .unwrap_or(protocol_min);
    let declared_max = portrait
        .and_then(|p| p.budget.as_ref()?.max)
        .filter(|&v| v > 0)
        .map(|v| v as u64);
    let cap_from_output = if max_tokens > min_b + 1024 {
        max_tokens - 1024
    } else {
        32_768
    };
    let max_b = declared_max
        .unwrap_or(32_768)
        .min(cap_from_output)
        .max(min_b);
    let target = match effort {
        "minimal" => min_b,
        "low" => 2_048,
        "medium" => portrait
            .and_then(|p| p.budget.as_ref()?.default)
            .filter(|&v| v > 0)
            .map(|v| v as u64)
            .unwrap_or(8_192),
        "high" => 16_384,
        "xhigh" | "max" => 24_576,
        _ => portrait
            .and_then(|p| p.budget.as_ref()?.default)
            .filter(|&v| v > 0)
            .map(|v| v as u64)
            .unwrap_or(4_096),
    };
    target.clamp(min_b, max_b)
}

pub(crate) fn build_ollama_chat_body(
    model_id: &str,
    messages: &[ChatMessageInput],
    tools: &[ToolDefinition],
    params: &EffectiveGenerationParams,
) -> Value {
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
                            let args_val: Value =
                                serde_json::from_str(&tc.arguments).unwrap_or_else(|_| json!({}));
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
    let effort = params
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if effort == Some("none") || params.thinking_budget == Some(0) {
        body["think"] = json!(false);
    } else if let Some(eff) = effort {
        if model_id.to_ascii_lowercase().contains("gpt-oss") {
            body["think"] = json!(eff);
        } else {
            body["think"] = json!(true);
        }
    } else if params.thinking_budget.is_some_and(|b| b != 0) {
        body["think"] = json!(true);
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
    body
}

pub(crate) fn is_azure_reasoning_model(model_id: &str) -> bool {
    let lower = unqualified_model_id(model_id);
    lower.starts_with("o1")
        || lower.starts_with("o3")
        || lower.starts_with("o4")
        || lower.starts_with("gpt-5")
        || lower.starts_with("gpt-6")
}

pub(crate) fn build_azure_openai_chat_body(
    model_id: &str,
    messages: &[ChatMessageInput],
    tools: &[ToolDefinition],
    params: &EffectiveGenerationParams,
) -> Value {
    let wire_messages: Vec<Value> = messages
        .iter()
        .map(|m| {
            let mut obj = json!({
                "role": m.role,
                "content": json!(m.plain_text())
            });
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
            obj
        })
        .collect();
    let effort = params
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let oai_caps = aimux_providers::openai::language_model_capabilities::get_model_capabilities(
        &unqualified_model_id(model_id),
    );
    let is_reasoning = oai_caps.is_reasoning_model || is_azure_reasoning_model(model_id);
    let use_completion_tokens = is_reasoning || effort.is_some();
    let allow_sampling =
        !is_reasoning || (effort == Some("none") && oai_caps.supports_non_reasoning_parameters);
    let mut body = json!({
        "model": model_id,
        "messages": wire_messages,
        "stream": true,
        "stream_options": { "include_usage": true },
    });
    if use_completion_tokens {
        body["max_completion_tokens"] = json!(params.max_tokens);
    } else {
        body["max_tokens"] = json!(params.max_tokens);
    }
    if allow_sampling {
        if let Some(temp) = params.temperature {
            body["temperature"] = json!(temp);
        }
        if let Some(top_p) = params.top_p {
            body["top_p"] = json!(top_p);
        }
    }
    if let Some(eff) = effort {
        body["reasoning_effort"] = json!(eff);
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
    body
}

pub(crate) fn build_vertex_generate_body(
    messages: &[ChatMessageInput],
    params: &EffectiveGenerationParams,
    portrait: Option<&ResolvedReasoningPortrait>,
) -> Value {
    let system_parts: Vec<String> = messages
        .iter()
        .filter(|m| m.role == "system")
        .map(ChatMessageInput::plain_text)
        .filter(|s| !s.trim().is_empty())
        .collect();
    let contents: Vec<Value> = messages
        .iter()
        .filter(|m| m.role != "system")
        .map(|m| {
            let role = if m.role == "assistant" {
                "model"
            } else {
                "user"
            };
            json!({ "role": role, "parts": [{ "text": m.plain_text() }] })
        })
        .collect();
    let mut gen_cfg = json!({ "maxOutputTokens": params.max_tokens });
    if let Some(temp) = params.temperature {
        gen_cfg["temperature"] = json!(temp);
    }
    if let Some(top_p) = params.top_p {
        gen_cfg["topP"] = json!(top_p);
    }
    let effort = params
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let budget = params.thinking_budget;
    let vis = params
        .reasoning_visibility
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mode = portrait.and_then(|p| p.mode.as_deref());
    let mut thinking_cfg = serde_json::Map::new();
    if let Some(v) = vis {
        thinking_cfg.insert(
            "includeThoughts".into(),
            json!(!matches!(v, "hidden" | "omitted")),
        );
    }
    if effort == Some("none") || budget == Some(0) {
        let can_disable = match (mode, portrait) {
            (Some("level"), Some(p)) => p.allows_level_off(),
            (_, Some(p)) => p.allows_budget_off(),
            _ => true,
        };
        if can_disable {
            thinking_cfg.insert("thinkingBudget".into(), json!(0));
        }
    } else if mode == Some("level") {
        if let Some(eff) = effort {
            thinking_cfg.insert("thinkingLevel".into(), json!(eff));
        }
    } else if mode == Some("budget") {
        if let Some(b) = budget.filter(|&b| b >= -1) {
            thinking_cfg.insert("thinkingBudget".into(), json!(b));
        } else if let Some(eff) = effort {
            let b = effort_to_thinking_budget(eff, portrait, params.max_tokens, 512);
            thinking_cfg.insert("thinkingBudget".into(), json!(b));
        }
    } else if let Some(b) = budget.filter(|&b| b >= -1)
        && effort.is_none()
    {
        thinking_cfg.insert("thinkingBudget".into(), json!(b));
    } else if let Some(eff) = effort {
        thinking_cfg.insert("thinkingLevel".into(), json!(eff));
    }
    if !thinking_cfg.is_empty() {
        gen_cfg["thinkingConfig"] = Value::Object(thinking_cfg);
    }

    let mut body = json!({
        "contents": contents,
        "generationConfig": gen_cfg,
    });
    if !system_parts.is_empty() {
        body["systemInstruction"] = json!({
            "parts": [{ "text": system_parts.join("\n\n") }]
        });
    }
    body
}

pub fn resolve_anthropic_thinking(
    model_id: &str,
    params: &EffectiveGenerationParams,
) -> ResolvedAnthropicThinking {
    resolve_anthropic_thinking_with_portrait(model_id, None, params)
}

fn is_anthropic_adaptive_mixed_model(model_id: &str) -> bool {
    let canonical = crate::providers::normalize_canonical_model_id(model_id);
    canonical.contains("claude-sonnet-4-6")
        || canonical.contains("claude-opus-4-6")
        || canonical.contains("claude-opus-4-7")
        || canonical.contains("claude-opus-4-8")
        || canonical.contains("claude-opus-5")
        || canonical.contains("claude-sonnet-5")
        || canonical.contains("claude-fable-5")
}

pub(crate) fn anthropic_uses_adaptive_thinking(
    model_id: &str,
    mode: Option<&str>,
    budget: Option<i64>,
) -> bool {
    mode == Some("effort")
        || (mode == Some("mixed")
            && budget.is_none_or(|b| b <= 0)
            && is_anthropic_adaptive_mixed_model(model_id))
        || crate::providers::is_anthropic_rejects_thinking_disabled(model_id)
        || is_minimax_m3_adaptive_thinking_model_id(model_id)
        || is_minimax_m4_adaptive_thinking_model_id(model_id)
}

pub(crate) fn resolve_anthropic_thinking_with_portrait(
    model_id: &str,
    portrait: Option<&ResolvedReasoningPortrait>,
    params: &EffectiveGenerationParams,
) -> ResolvedAnthropicThinking {
    let effort = params
        .reasoning_effort
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let budget = params.thinking_budget;
    let visibility = params
        .reasoning_visibility
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if is_minimax_m4_adaptive_thinking_model_id(model_id) {
        return ResolvedAnthropicThinking {
            thinking: Some(AnthropicThinkingMode::Adaptive),
            effort: effort.filter(|&e| e != "none").map(String::from),
        };
    }

    let rejects_disabled = crate::providers::is_anthropic_rejects_thinking_disabled(model_id);
    let mode = portrait.and_then(|p| p.mode.as_deref());
    let adaptive = anthropic_uses_adaptive_thinking(model_id, mode, budget);
    let always_on = rejects_disabled
        || (adaptive
            && portrait.is_some_and(|p| {
                p.default_enabled == Some(true) && !p.effort_options.iter().any(|e| e == "none")
            }));

    if effort == Some("none") || budget == Some(0) {
        return if always_on {
            ResolvedAnthropicThinking {
                thinking: Some(AnthropicThinkingMode::Adaptive),
                effort: effort.and_then(|_| portrait.and_then(|p| p.effort.clone())),
            }
        } else {
            ResolvedAnthropicThinking {
                thinking: Some(AnthropicThinkingMode::Disabled),
                effort: None,
            }
        };
    }
    if adaptive {
        let should_enable = is_minimax_m3_adaptive_thinking_model_id(model_id)
            || always_on
            || effort.is_some()
            || budget.is_some_and(|b| b > 0)
            || visibility.is_some();
        return if should_enable {
            ResolvedAnthropicThinking {
                thinking: Some(AnthropicThinkingMode::Adaptive),
                effort: effort.map(String::from),
            }
        } else {
            ResolvedAnthropicThinking::default()
        };
    }
    if !rejects_disabled && let Some(b) = budget.filter(|&b| b > 0) {
        let pass_effort = (mode == Some("mixed") || portrait.is_none())
            .then(|| effort.map(String::from))
            .flatten();
        return ResolvedAnthropicThinking {
            thinking: Some(AnthropicThinkingMode::Enabled {
                budget_tokens: (b as u64).max(1024),
            }),
            effort: pass_effort,
        };
    }
    if matches!(mode, Some("budget" | "mixed"))
        && let Some(eff) = effort
    {
        return ResolvedAnthropicThinking {
            thinking: Some(AnthropicThinkingMode::Enabled {
                budget_tokens: effort_to_thinking_budget(eff, portrait, params.max_tokens, 1024),
            }),
            effort: (mode == Some("mixed")).then(|| eff.to_string()),
        };
    }
    ResolvedAnthropicThinking {
        thinking: None,
        effort: effort.map(String::from),
    }
}

pub(crate) fn parse_image_part(part: &Value) -> Option<(String, String)> {
    let default_mime = part
        .get("mimeType")
        .or_else(|| part.get("mime_type"))
        .and_then(Value::as_str)
        .unwrap_or("image/png");
    let raw = part
        .get("data")
        .or_else(|| part.get("url"))
        .or_else(|| part.pointer("/image_url/url"))
        .and_then(Value::as_str)?
        .trim();
    if raw.is_empty() {
        return None;
    }
    if let Some(rest) = raw.strip_prefix("data:") {
        let (meta, b64) = rest.split_once(',')?;
        let mime = meta.split(';').next().unwrap_or(default_mime);
        return Some((mime.to_owned(), b64.trim().to_owned()));
    }
    Some((default_mime.to_owned(), raw.to_owned()))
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
                if let Some(t) = p.get("text").and_then(Value::as_str)
                    && !t.is_empty()
                {
                    texts.push(t.to_string());
                }
            }
            "document" => {
                let name = p
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("attachment");
                if let Some(t) = p.get("text").and_then(Value::as_str)
                    && !t.is_empty()
                {
                    texts.push(format!("[Attachment: {name}]\n{t}"));
                }
            }
            "image" | "image_url" => {
                if let Some((_, b64)) = parse_image_part(p) {
                    images.push(b64);
                }
            }
            _ => {}
        }
    }
    (texts.join("\n\n"), images)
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

// Preserve the structured signals consumed by Dim even when the message or
// nested provider response is larger than the desktop diagnostic limit.
fn provider_error_body(body: &str) -> String {
    if let Ok(value) = serde_json::from_str::<Value>(body) {
        let error = value
            .pointer("/response/error")
            .or_else(|| value.get("error"))
            .unwrap_or(&value);
        if error.is_object() {
            let signal = |value: &Value| match value {
                Value::String(s) if s.len() <= 128 => value.clone(),
                Value::Number(_) => value.clone(),
                _ => Value::Null,
            };
            return json!({"error": {
                "code": signal(&error["code"]),
                "type": signal(&error["type"]),
                "metadata": {"error_type": signal(&error["metadata"]["error_type"])},
                "message": error["message"].as_str().unwrap_or("").chars().take(300).collect::<String>()
            }}).to_string();
        }
    }
    body.chars().take(400).collect()
}

fn stream_frame(data: &str, reason: &mut String) -> Result<Option<Value>, String> {
    if data.is_empty() || matches!(reason.as_str(), "error" | "content_filter" | "incomplete") {
        return Ok(None);
    }
    match serde_json::from_str::<Value>(data) {
        Ok(frame)
            if !frame["error"].is_null()
                || matches!(frame["type"].as_str(), Some("response.failed" | "error")) =>
        {
            Err(format!("Provider HTTP 200: {}", provider_error_body(data)))
        }
        Ok(frame) => Ok(Some(frame)),
        Err(_) => {
            *reason = "error".into();
            Ok(None)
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
fn process_azure_sse_line<F: FnMut(LlmStreamChunk)>(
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
) -> Result<(), String> {
    let trimmed = line.trim();
    let Some(data) = trimmed.strip_prefix("data:") else {
        return Ok(());
    };
    let data = data.trim();
    if data == "[DONE]" && finish_reason.is_empty() {
        *finish_reason = "complete".into();
        return Ok(());
    }
    if data.is_empty() || data == "[DONE]" {
        return Ok(());
    }
    let Some(val) = stream_frame(data, finish_reason)? else {
        return Ok(());
    };
    if first_event_ms.is_none() {
        *first_event_ms = Some(started.elapsed().as_millis() as u64);
    }
    if let Some(u) = val.get("usage").filter(|v| v.is_object()) {
        usage.prompt_tokens = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0);
        usage.completion_tokens = u
            .get("completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        usage.total_tokens = u
            .get("total_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(usage.prompt_tokens + usage.completion_tokens);
        on_chunk(LlmStreamChunk::Usage(usage.clone()));
    }
    if let Some(choice) = val
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
    {
        if let Some(delta) = choice.get("delta") {
            if let Some(rc) = delta
                .get("reasoning_content")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                reasoning.push_str(rc);
                on_chunk(LlmStreamChunk::ReasoningDelta(rc.to_owned()));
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
                on_chunk(LlmStreamChunk::TextDelta(c.to_owned()));
            }
            if let Some(tcs) = delta.get("tool_calls").and_then(Value::as_array) {
                for tc in tcs {
                    let idx = tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                    let entry = tool_acc.entry(idx).or_insert_with(|| ToolCallPayload {
                        id: String::new(),
                        name: String::new(),
                        arguments: String::new(),
                    });
                    if let Some(id) = tc
                        .get("id")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        entry.id = id.to_owned();
                    }
                    if let Some(f) = tc.get("function") {
                        if let Some(name) = f
                            .get("name")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            entry.name.push_str(name);
                        }
                        if let Some(args) = f.get("arguments").and_then(Value::as_str) {
                            entry.arguments.push_str(args);
                        }
                    }
                }
            }
        }
        if let Some(fr) = choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            *finish_reason = map_finish_reason(fr);
        }
    }
    Ok(())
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
) -> Result<(), String> {
    let Some(val) = stream_frame(line.trim(), finish_reason)? else {
        return Ok(());
    };
    if first_event_ms.is_none() {
        *first_event_ms = Some(started.elapsed().as_millis() as u64);
    }
    if let Some(msg) = val.get("message") {
        if let Some(th) = msg
            .get("thinking")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            reasoning.push_str(th);
            on_chunk(LlmStreamChunk::ReasoningDelta(th.to_string()));
        }
        if let Some(c) = msg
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
        if let Some(tcs) = msg.get("tool_calls").and_then(Value::as_array) {
            for tc in tcs {
                let func = tc.get("function").unwrap_or(tc);
                let name = func
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                if !name.is_empty() {
                    let args = match func.get("arguments") {
                        Some(Value::String(s)) => s.clone(),
                        Some(v) => v.to_string(),
                        None => "{}".into(),
                    };
                    tool_calls.push(ToolCallPayload {
                        id: tc
                            .get("id")
                            .and_then(Value::as_str)
                            .map(String::from)
                            .unwrap_or_else(|| format!("call_{}", uuid::Uuid::new_v4())),
                        name,
                        arguments: args,
                    });
                }
            }
        }
    }
    if val.get("done").and_then(Value::as_bool) == Some(true) {
        *finish_reason = map_finish_reason(val["done_reason"].as_str().unwrap_or("stop"));
        usage.prompt_tokens = val
            .get("prompt_eval_count")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        usage.completion_tokens = val.get("eval_count").and_then(Value::as_u64).unwrap_or(0);
        usage.total_tokens = usage.prompt_tokens + usage.completion_tokens;
        on_chunk(LlmStreamChunk::Usage(usage.clone()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::{
        is_apimart_responses_route, is_opencode_go_anthropic_route, is_zenmux_anthropic_route,
    };

    #[test]
    fn fallback_streaming_protocols_require_terminal_events() {
        for (protocol, frame) in [
            ("azure", "data: [DONE]"),
            ("azure", r#"data: {"choices":[{"finish_reason":"stop"}]}"#),
            ("ollama", r#"{"done":true}"#),
        ] {
            let mut reason = String::new();
            let mut calls = Vec::new();
            let mut active = HashMap::new();
            let mut usage = TokenUsage::default();
            let (mut text, mut thought) = (String::new(), String::new());
            let mut emit = |_| {};
            for line in ["", frame] {
                if protocol == "azure" {
                    process_azure_sse_line(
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
                    )
                    .unwrap();
                } else {
                    process_ollama_ndjson_line(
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
                    )
                    .unwrap();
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
    }

    fn base_params() -> EffectiveGenerationParams {
        EffectiveGenerationParams {
            temperature: Some(0.6),
            top_p: None,
            max_tokens: 4096,
            context_length: 128_000,
            thinking_budget: None,
            reasoning_effort: None,
            reasoning_visibility: None,
            verbosity: None,
            timeout_ms: None,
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
            assert!(is_minimax_m3_adaptive_thinking_model_id(id));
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
            assert!(!is_minimax_m3_adaptive_thinking_model_id(id));
        }
    }

    #[test]
    fn minimax_m4_and_m4_highspeed_stay_adaptive() {
        for id in [
            "minimax-m4",
            "MiniMax-M4",
            "minimax/MiniMax-M4",
            "MiniMax-M4-Highspeed",
            "minimax/minimax-m4-highspeed",
        ] {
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
        assert_eq!(
            resolve_zenmux_anthropic_base_url("https://zenmux.ai/api/v1/"),
            "https://zenmux.ai/api/anthropic"
        );
        assert!(is_zenmux_anthropic_route(
            "zenmux",
            "anthropic/claude-sonnet-4"
        ));
        assert!(!is_zenmux_anthropic_route("zenmux", "openai/gpt-5"));
        assert!(is_opencode_go_anthropic_route("opencode-go", "minimax-m3"));
        assert!(is_apimart_responses_route(
            "apimart",
            "apimart",
            "gpt-5.4-mini"
        ));
        assert!(!is_apimart_responses_route("apimart", "apimart", "gpt-4o"));
        assert!(is_text_only_input_provider("aistupidlevel"));
        assert!(!is_text_only_input_provider("openai"));
    }
}
