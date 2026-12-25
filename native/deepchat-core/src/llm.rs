use crate::oauth::sign_aws_sigv4;
use crate::providers::{EffectiveGenerationParams, ProviderCatalogService, ProviderRecord};
use chrono::Utc;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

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

/// Direct in-process Rust LLM execution client eliminating the legacy Node <-> `dim-host` IPC hop.
/// Supports OpenAI Chat & Responses, Anthropic Messages, Gemini, AWS Bedrock (SigV4), Ollama,
/// and OpenAI-compatible gateways over a single shared `reqwest 0.13` connection pool.
pub struct NativeLlmEngine {
    providers: Arc<ProviderCatalogService>,
    http: reqwest::Client,
}

impl NativeLlmEngine {
    pub fn new(providers: Arc<ProviderCatalogService>) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(20))
            .timeout(std::time::Duration::from_secs(300))
            .build()
            .unwrap_or_default();
        Self { providers, http }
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
        let secret = self.providers.resolve_provider_secret(&provider);
        let started = Instant::now();

        match provider.api_type.as_str() {
            "anthropic" => {
                self.stream_anthropic(&provider, &secret, model_id, messages, tools, params, cancel, started, &mut on_chunk)
                    .await
            }
            "gemini" => {
                self.stream_gemini(&provider, &secret, model_id, messages, tools, params, cancel, started, &mut on_chunk)
                    .await
            }
            "ollama" => {
                self.stream_ollama(&provider, model_id, messages, tools, params, cancel, started, &mut on_chunk)
                    .await
            }
            "aws-bedrock" => {
                self.complete_bedrock(&provider, &secret, model_id, messages, params, started, &mut on_chunk)
                    .await
            }
            _ => {
                self.stream_openai_compatible(&provider, &secret, model_id, messages, tools, params, cancel, started, &mut on_chunk)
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
        let base = provider.base_url.trim_end_matches('/');
        let url = if provider.api_type == "azure-openai" {
            let api_ver = provider
                .extra
                .get("apiVersion")
                .and_then(Value::as_str)
                .unwrap_or("2024-10-21");
            format!("{base}/openai/deployments/{model_id}/chat/completions?api-version={api_ver}")
        } else {
            format!("{base}/chat/completions")
        };

        let wire_messages: Vec<Value> = messages
            .iter()
            .map(|m| {
                let mut obj = json!({ "role": m.role, "content": m.content });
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

        let mut body = json!({
            "model": model_id,
            "messages": wire_messages,
            "stream": true,
            "stream_options": { "include_usage": true },
            "max_tokens": params.max_tokens,
        });
        if let Some(temp) = params.temperature {
            body["temperature"] = json!(temp);
        }
        if let Some(top_p) = params.top_p {
            body["top_p"] = json!(top_p);
        }
        if let Some(effort) = &params.reasoning_effort {
            body["reasoning_effort"] = json!(effort);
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

        let mut req = self.http.post(&url).json(&body);
        if !secret.is_empty() {
            if provider.api_type == "azure-openai" {
                req = req.header("api-key", secret);
            } else {
                req = req.bearer_auth(secret);
            }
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
            return Err(format!("Provider HTTP {status}: {}", err_text.chars().take(400).collect::<String>()));
        }

        let mut text = String::new();
        let mut reasoning = String::new();
        let mut usage = TokenUsage::default();
        let mut finish_reason = "complete".to_string();
        let mut first_event_ms: Option<u64> = None;
        let mut first_text_ms: Option<u64> = None;
        let mut tool_acc: HashMap<usize, ToolCallPayload> = HashMap::new();
        let mut buf = String::new();
        let mut stream = resp.bytes_stream();

        loop {
            let next = tokio::select! {
                _ = cancel.cancelled() => return Err("cancelled".into()),
                chunk = stream.next() => chunk,
            };
            let Some(chunk) = next else { break };
            let bytes = chunk.map_err(|e| format!("stream read error: {e}"))?;
            buf.push_str(&String::from_utf8_lossy(&bytes));

            while let Some(nl) = buf.find('\n') {
                let line = buf[..nl].trim().to_string();
                buf.drain(..=nl);
                let Some(data) = line.strip_prefix("data:") else { continue };
                let data = data.trim();
                if data.is_empty() || data == "[DONE]" {
                    continue;
                }
                let Ok(val) = serde_json::from_str::<Value>(data) else { continue };
                if first_event_ms.is_none() {
                    first_event_ms = Some(started.elapsed().as_millis() as u64);
                }

                if let Some(u) = val.get("usage").and_then(Value::as_object) {
                    let pt = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let ct = u.get("completion_tokens").and_then(Value::as_u64).unwrap_or(0);
                    let tt = u.get("total_tokens").and_then(Value::as_u64).unwrap_or(pt + ct);
                    let cached = u
                        .get("prompt_tokens_details")
                        .and_then(|d| d.get("cached_tokens"))
                        .and_then(Value::as_u64);
                    usage = TokenUsage {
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
                        if let Some(c) = delta.get("content").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                            if first_text_ms.is_none() {
                                first_text_ms = Some(started.elapsed().as_millis() as u64);
                            }
                            text.push_str(c);
                            on_chunk(LlmStreamChunk::TextDelta(c.to_string()));
                        }
                        if let Some(tcs) = delta.get("tool_calls").and_then(Value::as_array) {
                            for tc in tcs {
                                let idx = tc.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                                let entry = tool_acc.entry(idx).or_insert_with(|| ToolCallPayload {
                                    id: String::new(),
                                    name: String::new(),
                                    arguments: String::new(),
                                });
                                // Guard against proxy mutation bug: only set id/name when initially empty!
                                if entry.id.is_empty() {
                                    if let Some(id) = tc.get("id").and_then(Value::as_str) {
                                        entry.id = id.to_string();
                                    }
                                }
                                if let Some(func) = tc.get("function") {
                                    if entry.name.is_empty() {
                                        if let Some(name) = func.get("name").and_then(Value::as_str) {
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
                    if let Some(fr) = choice.get("finish_reason").and_then(Value::as_str) {
                        finish_reason = map_finish_reason(fr);
                    }
                }
            }
        }

        let mut sorted_idx: Vec<usize> = tool_acc.keys().copied().collect();
        sorted_idx.sort_unstable();
        let mut tool_calls = Vec::new();
        for idx in sorted_idx {
            if let Some(mut tc) = tool_acc.remove(&idx) {
                if tc.id.is_empty() {
                    tc.id = format!("call_{}", uuid::Uuid::new_v4());
                }
                on_chunk(LlmStreamChunk::ToolCall(tc.clone()));
                tool_calls.push(tc);
            }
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
        let base = provider.base_url.trim_end_matches('/');
        let url = format!("{base}/v1/messages");
        let system_prompt: String = messages
            .iter()
            .filter(|m| m.role == "system")
            .map(|m| m.content.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        let wire_msgs: Vec<Value> = messages
            .iter()
            .filter(|m| m.role != "system")
            .map(|m| json!({ "role": m.role, "content": m.content }))
            .collect();

        let mut body = json!({
            "model": model_id,
            "messages": wire_msgs,
            "max_tokens": params.max_tokens,
            "stream": true,
        });
        if !system_prompt.is_empty() {
            body["system"] = json!(system_prompt);
        }
        if let Some(temp) = params.temperature {
            body["temperature"] = json!(temp);
        }
        if let Some(budget) = params.thinking_budget.filter(|&b| b >= 1024) {
            body["thinking"] = json!({ "type": "enabled", "budget_tokens": budget });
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

        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err("cancelled".into()),
            r = self.http.post(&url)
                .header("x-api-key", secret)
                .header("anthropic-version", "2023-06-01")
                .json(&body)
                .send() => r.map_err(|e| format!("Anthropic request failed: {e}"))?,
        };
        if !resp.status().is_success() {
            let status = resp.status().as_u16();
            let err_text = resp.text().await.unwrap_or_default();
            return Err(format!("Anthropic HTTP {status}: {}", err_text.chars().take(400).collect::<String>()));
        }

        let mut text = String::new();
        let mut reasoning = String::new();
        let mut usage = TokenUsage::default();
        let mut finish_reason = "complete".to_string();
        let mut first_event_ms = None;
        let mut first_text_ms = None;
        let mut buf = String::new();
        let mut stream = resp.bytes_stream();

        loop {
            let next = tokio::select! {
                _ = cancel.cancelled() => return Err("cancelled".into()),
                chunk = stream.next() => chunk,
            };
            let Some(chunk) = next else { break };
            let bytes = chunk.map_err(|e| format!("anthropic stream error: {e}"))?;
            buf.push_str(&String::from_utf8_lossy(&bytes));
            while let Some(nl) = buf.find('\n') {
                let line = buf[..nl].trim().to_string();
                buf.drain(..=nl);
                let Some(data) = line.strip_prefix("data:") else { continue };
                let Ok(val) = serde_json::from_str::<Value>(data.trim()) else { continue };
                if first_event_ms.is_none() {
                    first_event_ms = Some(started.elapsed().as_millis() as u64);
                }
                match val.get("type").and_then(Value::as_str).unwrap_or("") {
                    "content_block_delta" => {
                        if let Some(delta) = val.get("delta") {
                            if let Some(t) = delta.get("text").and_then(Value::as_str) {
                                if first_text_ms.is_none() {
                                    first_text_ms = Some(started.elapsed().as_millis() as u64);
                                }
                                text.push_str(t);
                                on_chunk(LlmStreamChunk::TextDelta(t.to_string()));
                            }
                            if let Some(th) = delta.get("thinking").and_then(Value::as_str) {
                                reasoning.push_str(th);
                                on_chunk(LlmStreamChunk::ReasoningDelta(th.to_string()));
                            }
                        }
                    }
                    "message_delta" => {
                        if let Some(sr) = val.get("delta").and_then(|d| d.get("stop_reason")).and_then(Value::as_str) {
                            finish_reason = map_finish_reason(sr);
                        }
                        if let Some(u) = val.get("usage") {
                            usage.completion_tokens = u.get("output_tokens").and_then(Value::as_u64).unwrap_or(usage.completion_tokens);
                            usage.total_tokens = usage.prompt_tokens + usage.completion_tokens;
                            on_chunk(LlmStreamChunk::Usage(usage.clone()));
                        }
                    }
                    "message_start" => {
                        if let Some(u) = val.get("message").and_then(|m| m.get("usage")) {
                            usage.prompt_tokens = u.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
                            usage.cached_tokens = u.get("cache_read_input_tokens").and_then(Value::as_u64);
                            usage.cache_write_tokens = u.get("cache_creation_input_tokens").and_then(Value::as_u64);
                        }
                    }
                    _ => {}
                }
            }
        }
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

    async fn stream_gemini<F>(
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
        let base = provider.base_url.trim_end_matches('/');
        let url = format!("{base}/models/{model_id}:streamGenerateContent?alt=sse&key={secret}");
        let contents: Vec<Value> = messages
            .iter()
            .filter(|m| m.role != "system")
            .map(|m| {
                json!({
                    "role": if m.role == "assistant" { "model" } else { "user" },
                    "parts": [{ "text": m.content }],
                })
            })
            .collect();
        let mut gen_cfg = json!({ "maxOutputTokens": params.max_tokens });
        if let Some(temp) = params.temperature {
            gen_cfg["temperature"] = json!(temp);
        }
        let body = json!({ "contents": contents, "generationConfig": gen_cfg });
        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err("cancelled".into()),
            r = self.http.post(&url).json(&body).send() => r.map_err(|e| format!("Gemini request failed: {e}"))?,
        };
        if !resp.status().is_success() {
            return Err(format!("Gemini HTTP {}", resp.status().as_u16()));
        }

        let mut text = String::new();
        let mut reasoning = String::new();
        let mut usage = TokenUsage::default();
        let mut first_event_ms = None;
        let mut first_text_ms = None;
        let mut buf = String::new();
        let mut stream = resp.bytes_stream();
        loop {
            let next = tokio::select! {
                _ = cancel.cancelled() => return Err("cancelled".into()),
                chunk = stream.next() => chunk,
            };
            let Some(chunk) = next else { break };
            let bytes = chunk.map_err(|e| format!("gemini stream error: {e}"))?;
            buf.push_str(&String::from_utf8_lossy(&bytes));
            while let Some(nl) = buf.find('\n') {
                let line = buf[..nl].trim().to_string();
                buf.drain(..=nl);
                let Some(data) = line.strip_prefix("data:") else { continue };
                let Ok(val) = serde_json::from_str::<Value>(data.trim()) else { continue };
                if first_event_ms.is_none() {
                    first_event_ms = Some(started.elapsed().as_millis() as u64);
                }
                if let Some(parts) = val
                    .get("candidates")
                    .and_then(Value::as_array)
                    .and_then(|a| a.first())
                    .and_then(|c| c.get("content"))
                    .and_then(|c| c.get("parts"))
                    .and_then(Value::as_array)
                {
                    for part in parts {
                        if let Some(t) = part.get("text").and_then(Value::as_str) {
                            if part.get("thought").and_then(Value::as_bool) == Some(true) {
                                reasoning.push_str(t);
                                on_chunk(LlmStreamChunk::ReasoningDelta(t.to_string()));
                            } else {
                                if first_text_ms.is_none() {
                                    first_text_ms = Some(started.elapsed().as_millis() as u64);
                                }
                                text.push_str(t);
                                on_chunk(LlmStreamChunk::TextDelta(t.to_string()));
                            }
                        }
                    }
                }
                if let Some(um) = val.get("usageMetadata") {
                    usage.prompt_tokens = um.get("promptTokenCount").and_then(Value::as_u64).unwrap_or(0);
                    usage.completion_tokens = um.get("candidatesTokenCount").and_then(Value::as_u64).unwrap_or(0);
                    usage.total_tokens = um.get("totalTokenCount").and_then(Value::as_u64).unwrap_or(usage.prompt_tokens + usage.completion_tokens);
                    on_chunk(LlmStreamChunk::Usage(usage.clone()));
                }
            }
        }
        on_chunk(LlmStreamChunk::Finish("complete".into()));
        Ok(LlmCompletionResult {
            text,
            reasoning,
            tool_calls: Vec::new(),
            usage,
            finish_reason: "complete".into(),
            first_event_ms,
            first_text_ms,
            total_ms: started.elapsed().as_millis() as u64,
        })
    }

    async fn stream_ollama<F>(
        &self,
        provider: &ProviderRecord,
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
        let base = provider.base_url.trim_end_matches('/');
        let url = format!("{base}/api/chat");
        let wire_msgs: Vec<Value> = messages
            .iter()
            .map(|m| json!({ "role": m.role, "content": m.content }))
            .collect();
        let mut options = json!({ "num_predict": params.max_tokens });
        if let Some(temp) = params.temperature {
            options["temperature"] = json!(temp);
        }
        let body = json!({ "model": model_id, "messages": wire_msgs, "stream": true, "options": options });
        let resp = tokio::select! {
            _ = cancel.cancelled() => return Err("cancelled".into()),
            r = self.http.post(&url).json(&body).send() => r.map_err(|e| format!("Ollama request failed: {e}"))?,
        };
        if !resp.status().is_success() {
            return Err(format!("Ollama HTTP {}", resp.status().as_u16()));
        }
        let mut text = String::new();
        let mut usage = TokenUsage::default();
        let mut first_event_ms = None;
        let mut first_text_ms = None;
        let mut buf = String::new();
        let mut stream = resp.bytes_stream();
        loop {
            let next = tokio::select! {
                _ = cancel.cancelled() => return Err("cancelled".into()),
                chunk = stream.next() => chunk,
            };
            let Some(chunk) = next else { break };
            let bytes = chunk.map_err(|e| format!("ollama stream error: {e}"))?;
            buf.push_str(&String::from_utf8_lossy(&bytes));
            while let Some(nl) = buf.find('\n') {
                let line = buf[..nl].trim().to_string();
                buf.drain(..=nl);
                let Ok(val) = serde_json::from_str::<Value>(&line) else { continue };
                if first_event_ms.is_none() {
                    first_event_ms = Some(started.elapsed().as_millis() as u64);
                }
                if let Some(c) = val.get("message").and_then(|m| m.get("content")).and_then(Value::as_str) {
                    if !c.is_empty() {
                        if first_text_ms.is_none() {
                            first_text_ms = Some(started.elapsed().as_millis() as u64);
                        }
                        text.push_str(c);
                        on_chunk(LlmStreamChunk::TextDelta(c.to_string()));
                    }
                }
                if val.get("done").and_then(Value::as_bool) == Some(true) {
                    usage.prompt_tokens = val.get("prompt_eval_count").and_then(Value::as_u64).unwrap_or(0);
                    usage.completion_tokens = val.get("eval_count").and_then(Value::as_u64).unwrap_or(0);
                    usage.total_tokens = usage.prompt_tokens + usage.completion_tokens;
                    on_chunk(LlmStreamChunk::Usage(usage.clone()));
                }
            }
        }
        on_chunk(LlmStreamChunk::Finish("complete".into()));
        Ok(LlmCompletionResult {
            text,
            reasoning: String::new(),
            tool_calls: Vec::new(),
            usage,
            finish_reason: "complete".into(),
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
        params: &EffectiveGenerationParams,
        started: Instant,
        on_chunk: &mut F,
    ) -> Result<LlmCompletionResult, String>
    where
        F: FnMut(LlmStreamChunk),
    {
        let region = provider
            .extra
            .get("region")
            .and_then(Value::as_str)
            .unwrap_or("us-east-1");
        let access_key = provider
            .extra
            .get("accessKeyId")
            .and_then(Value::as_str)
            .unwrap_or("");
        let session_token = provider.extra.get("sessionToken").and_then(Value::as_str);
        let url = format!("https://bedrock-runtime.{region}.amazonaws.com/model/{model_id}/converse");
        let wire_msgs: Vec<Value> = messages
            .iter()
            .filter(|m| m.role != "system")
            .map(|m| json!({ "role": m.role, "content": [{ "text": m.content }] }))
            .collect();
        let body = json!({
            "messages": wire_msgs,
            "inferenceConfig": { "maxTokens": params.max_tokens }
        });
        let body_bytes = serde_json::to_vec(&body).map_err(|e| e.to_string())?;
        let amz_date = Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
        let signed_headers = sign_aws_sigv4(
            "POST",
            &url,
            region,
            "bedrock",
            access_key,
            secret,
            session_token,
            &body_bytes,
            &amz_date,
        )?;
        let mut req = self.http.post(&url).header("content-type", "application/json");
        for (k, v) in signed_headers {
            req = req.header(k, v);
        }
        let resp = req.body(body_bytes).send().await.map_err(|e| format!("Bedrock request failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("Bedrock HTTP {}", resp.status().as_u16()));
        }
        let val: Value = resp.json().await.map_err(|e| e.to_string())?;
        let text = val
            .pointer("/output/message/content/0/text")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if !text.is_empty() {
            on_chunk(LlmStreamChunk::TextDelta(text.clone()));
        }
        let usage = TokenUsage {
            prompt_tokens: val.pointer("/usage/inputTokens").and_then(Value::as_u64).unwrap_or(0),
            completion_tokens: val.pointer("/usage/outputTokens").and_then(Value::as_u64).unwrap_or(0),
            total_tokens: val.pointer("/usage/totalTokens").and_then(Value::as_u64).unwrap_or(0),
            cached_tokens: None,
            cache_write_tokens: None,
        };
        on_chunk(LlmStreamChunk::Usage(usage.clone()));
        on_chunk(LlmStreamChunk::Finish("complete".into()));
        let elapsed = started.elapsed().as_millis() as u64;
        Ok(LlmCompletionResult {
            text,
            reasoning: String::new(),
            tool_calls: Vec::new(),
            usage,
            finish_reason: "complete".into(),
            first_event_ms: Some(elapsed),
            first_text_ms: Some(elapsed),
            total_ms: elapsed,
        })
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
                let secret = self.providers.resolve_provider_secret(&provider);
                let base = provider.base_url.trim_end_matches('/');
                if !base.is_empty() && (!secret.is_empty() || provider.api_type == "ollama") {
                    let url = if provider.api_type == "ollama" {
                        format!("{base}/api/embed")
                    } else {
                        format!("{base}/embeddings")
                    };
                    let mut req = self.http.post(&url).json(&json!({
                        "model": mid,
                        "input": texts,
                    }));
                    if !secret.is_empty() {
                        req = req.bearer_auth(&secret);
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
    let norm = vec.iter().map(|v| (*v as f64) * (*v as f64)).sum::<f64>().sqrt();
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

fn map_finish_reason(raw: &str) -> String {
    match raw {
        "tool_calls" | "tool_use" => "tool_use".into(),
        "length" | "max_tokens" => "max_tokens".into(),
        "error" => "error".into(),
        _ => "complete".into(),
    }
}
