use crate::oauth::OAuthManager;
use crate::schema::{decrypt_secret, encrypt_secret, now_ms, with_main_db};
use deepchat_storage::StorageRuntime;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::Arc;

/// Layer 1 + 2 + 3 Provider representation keeping identity, transport, and model capabilities strictly separated.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderRecord {
    pub id: String,
    pub name: String,
    pub api_type: String,
    pub api_key: String,
    pub base_url: String,
    pub enable: bool,
    pub custom: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capability_provider_id: Option<String>,
    #[serde(default)]
    pub custom_headers: HashMap<String, String>,
    #[serde(default)]
    pub extra: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCapabilities {
    pub vision: bool,
    pub function_call: bool,
    pub reasoning: bool,
    pub enable_search: bool,
    pub context_length: u64,
    pub max_tokens: u64,
    pub model_type: String,
}

impl Default for ModelCapabilities {
    fn default() -> Self {
        Self {
            vision: false,
            function_call: true,
            reasoning: false,
            enable_search: false,
            context_length: 128_000,
            max_tokens: 8_192,
            model_type: "chat".into(),
        }
    }
}

/// Effective request parameters computed without mutating or losing saved user values (including `0.0`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectiveGenerationParams {
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub max_tokens: u64,
    pub context_length: u64,
    pub thinking_budget: Option<i64>,
    pub reasoning_effort: Option<String>,
    pub verbosity: Option<String>,
}

pub struct ProviderCatalogService {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    master_key: Option<[u8; 32]>,
    oauth: Arc<OAuthManager>,
    http: reqwest::Client,
}

impl ProviderCatalogService {
    pub fn new(
        storage: Arc<StorageRuntime>,
        main_db_handle: String,
        master_key: Option<[u8; 32]>,
        oauth: Arc<OAuthManager>,
    ) -> Self {
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .unwrap_or_default();
        let svc = Self {
            storage,
            main_db_handle,
            master_key,
            oauth,
            http,
        };
        svc.ensure_default_providers();
        svc
    }

    fn ensure_default_providers(&self) {
        let defaults: &[(&str, &str, &str, &str)] = &[
            ("openai", "OpenAI", "openai", "https://api.openai.com/v1"),
            ("anthropic", "Anthropic", "anthropic", "https://api.anthropic.com"),
            ("gemini", "Google Gemini", "gemini", "https://generativelanguage.googleapis.com/v1beta"),
            ("deepseek", "DeepSeek", "deepseek", "https://api.deepseek.com/v1"),
            ("openrouter", "OpenRouter", "openai-compatible", "https://openrouter.ai/api/v1"),
            ("siliconflow", "SiliconFlow", "openai-compatible", "https://api.siliconflow.cn/v1"),
            ("ollama", "Ollama", "ollama", "http://127.0.0.1:11434"),
            ("grok", "xAI Grok", "openai-compatible", "https://api.x.ai/v1"),
            ("aws-bedrock", "AWS Bedrock", "aws-bedrock", "https://bedrock-runtime.us-east-1.amazonaws.com"),
            ("azure-openai", "Azure OpenAI", "azure-openai", ""),
            ("github-copilot", "GitHub Copilot", "openai-compatible", "https://api.githubcopilot.com"),
        ];
        let now = now_ms();
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let count: i64 = conn
                .query_row("SELECT count(*) FROM providers", [], |r| r.get(0))
                .unwrap_or(0);
            if count == 0 {
                for (idx, (id, name, api_type, base_url)) in defaults.iter().enumerate() {
                    let _ = conn.execute(
                        "INSERT OR IGNORE INTO providers (id, name, api_type, api_key, base_url, enabled, custom, sort_order, provider_json, created_at, updated_at)
                         VALUES (?1, ?2, ?3, '', ?4, 0, 0, ?5, '{}', ?6, ?6)",
                        params![id, name, api_type, base_url, idx as i64, now],
                    );
                }
            }
            Ok(())
        });
    }

    /// Two-stage capability resolution for aggregated providers (e.g. `openrouter` model `anthropic/claude-3.7-sonnet`
    /// resolves upstream capability provider `anthropic` + model `claude-3.7-sonnet`).
    pub fn resolve_model_capabilities(
        &self,
        provider_id: &str,
        model_id: &str,
    ) -> ModelCapabilities {
        let lower = model_id.to_ascii_lowercase();
        let effective_model = if matches!(provider_id, "openrouter" | "siliconflow" | "new-api" | "aihubmix") {
            lower.rsplit_once('/').map(|(_, m)| m).unwrap_or(&lower)
        } else {
            lower.as_str()
        };

        let mut caps = ModelCapabilities::default();
        if effective_model.contains("claude-3.7")
            || effective_model.contains("claude-sonnet-4")
            || effective_model.contains("claude-opus-4")
            || effective_model.contains("o1")
            || effective_model.contains("o3")
            || effective_model.contains("o4")
            || effective_model.contains("r1")
            || effective_model.contains("reasoner")
            || effective_model.contains("thinking")
            || effective_model.contains("qwq")
            || effective_model.contains("gemini-2.5")
            || effective_model.contains("step-")
        {
            caps.reasoning = true;
        }
        if effective_model.contains("gpt-4o")
            || effective_model.contains("gpt-4.1")
            || effective_model.contains("gpt-5")
            || effective_model.contains("claude-3")
            || effective_model.contains("claude-sonnet-4")
            || effective_model.contains("claude-opus-4")
            || effective_model.contains("gemini")
            || effective_model.contains("vision")
            || effective_model.contains("-vl")
        {
            caps.vision = true;
        }
        if effective_model.contains("embed") || effective_model.contains("bge-") || effective_model.contains("text-embedding") {
            caps.model_type = "embedding".into();
            caps.function_call = false;
        } else if effective_model.contains("rerank") {
            caps.model_type = "rerank".into();
            caps.function_call = false;
        } else if effective_model.contains("dall-e") || effective_model.contains("gpt-image") || effective_model.contains("imagen") {
            caps.model_type = "imageGeneration".into();
            caps.function_call = false;
        }
        if effective_model.contains("gemini") {
            caps.context_length = 1_000_000;
            caps.enable_search = true;
        } else if effective_model.contains("claude") {
            caps.context_length = 200_000;
        }
        caps
    }

    /// Computes effective generation request parameters while strictly preserving saved user
    /// values (including `temperature: 0.0`) unless the upstream protocol forbids them.
    pub fn resolve_effective_generation_params(
        &self,
        provider_id: &str,
        model_id: &str,
        saved: &Value,
    ) -> EffectiveGenerationParams {
        let caps = self.resolve_model_capabilities(provider_id, model_id);
        let lower = model_id.to_ascii_lowercase();
        let temperature_unsupported =
            lower.starts_with("o1") || lower.starts_with("o3") || lower.starts_with("o4");

        let saved_temp = saved.get("temperature").and_then(Value::as_f64);
        let temperature = if temperature_unsupported {
            None
        } else {
            saved_temp
        };

        EffectiveGenerationParams {
            temperature,
            top_p: saved.get("topP").and_then(Value::as_f64),
            max_tokens: saved
                .get("maxTokens")
                .and_then(Value::as_u64)
                .filter(|&v| v > 0)
                .unwrap_or(caps.max_tokens),
            context_length: saved
                .get("contextLength")
                .and_then(Value::as_u64)
                .filter(|&v| v > 0)
                .unwrap_or(caps.context_length),
            thinking_budget: saved.get("thinkingBudget").and_then(Value::as_i64),
            reasoning_effort: saved
                .get("reasoningEffort")
                .and_then(Value::as_str)
                .map(String::from),
            verbosity: saved.get("verbosity").and_then(Value::as_str).map(String::from),
        }
    }

    pub fn list_providers_raw(&self) -> Result<Vec<ProviderRecord>, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT id, name, api_type, api_key, base_url, enabled, custom, capability_provider_id, provider_json
                     FROM providers ORDER BY sort_order ASC, created_at ASC",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([], |r| {
                    let raw_key: String = r.get(3)?;
                    let extra_str: String = r.get(8)?;
                    let extra: Value = serde_json::from_str(&extra_str).unwrap_or_else(|_| json!({}));
                    let custom_headers: HashMap<String, String> = extra
                        .get("customHeaders")
                        .and_then(|v| serde_json::from_value(v.clone()).ok())
                        .unwrap_or_default();
                    Ok(ProviderRecord {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        api_type: r.get(2)?,
                        api_key: decrypt_secret(self.master_key.as_ref(), &raw_key),
                        base_url: r.get(4)?,
                        enable: r.get::<_, i64>(5)? != 0,
                        custom: r.get::<_, i64>(6)? != 0,
                        capability_provider_id: r.get(7)?,
                        custom_headers,
                        extra,
                    })
                })
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(|e| e.to_string())?);
            }
            Ok(out)
        })
    }

    pub fn get_provider(&self, provider_id: &str) -> Result<Option<ProviderRecord>, String> {
        Ok(self
            .list_providers_raw()?
            .into_iter()
            .find(|p| p.id == provider_id))
    }

    /// Resolves bearer/API key for outbound model calls (checks OAuth tokens first for OAuth providers).
    pub fn resolve_provider_secret(&self, provider: &ProviderRecord) -> String {
        if provider.id == "openai" || provider.id == "chatgpt" {
            if let Some(tok) = self.oauth.load_tokens("chatgpt") {
                if !tok.access_token.is_empty() && provider.api_key.is_empty() {
                    return tok.access_token;
                }
            }
        }
        if provider.id == "grok" || provider.id == "xai-grok" {
            if let Some(tok) = self.oauth.load_tokens("xai-grok") {
                if !tok.access_token.is_empty() && provider.api_key.is_empty() {
                    return tok.access_token;
                }
            }
        }
        provider.api_key.clone()
    }

    pub fn list_models_for_provider(&self, provider_id: &str) -> Result<(Vec<Value>, Vec<Value>), String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut status_map: HashMap<String, bool> = HashMap::new();
            if let Ok(mut s_stmt) = conn.prepare(
                "SELECT model_id, enabled FROM model_status WHERE provider_id = ?1",
            ) {
                if let Ok(rows) = s_stmt.query_map(params![provider_id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0))
                }) {
                    for row in rows.flatten() {
                        status_map.insert(row.0, row.1);
                    }
                }
            }

            let mut stmt = conn
                .prepare(
                    "SELECT model_id, source, name, group_name, model_json
                     FROM provider_models WHERE provider_id = ?1 ORDER BY sort_order ASC, model_id ASC",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(params![provider_id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                    ))
                })
                .map_err(|e| e.to_string())?;

            let mut provider_models = Vec::new();
            let mut custom_models = Vec::new();
            for row in rows.flatten() {
                let (model_id, source, name, group_name, raw_json) = row;
                let mut obj = serde_json::from_str::<Value>(&raw_json).unwrap_or_else(|_| json!({}));
                let caps = self.resolve_model_capabilities(provider_id, &model_id);
                let enabled = status_map.get(&model_id).copied().unwrap_or(true);
                let map = obj.as_object_mut();
                if let Some(m) = map {
                    m.entry("id").or_insert_with(|| json!(model_id));
                    m.entry("name").or_insert_with(|| json!(name));
                    m.entry("group").or_insert_with(|| json!(group_name));
                    m.insert("providerId".into(), json!(provider_id));
                    m.insert("enabled".into(), json!(enabled));
                    m.insert("isCustom".into(), json!(source == "custom"));
                    m.entry("vision").or_insert_with(|| json!(caps.vision));
                    m.entry("functionCall").or_insert_with(|| json!(caps.function_call));
                    m.entry("reasoning").or_insert_with(|| json!(caps.reasoning));
                    m.entry("enableSearch").or_insert_with(|| json!(caps.enable_search));
                    m.entry("contextLength").or_insert_with(|| json!(caps.context_length));
                    m.entry("maxTokens").or_insert_with(|| json!(caps.max_tokens));
                    m.entry("type").or_insert_with(|| json!(caps.model_type));
                }
                if source == "custom" {
                    custom_models.push(obj);
                } else {
                    provider_models.push(obj);
                }
            }
            Ok((provider_models, custom_models))
        })
    }

    pub fn upsert_provider(&self, provider: &Value) -> Result<Value, String> {
        let id = provider
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| format!("custom-{}", uuid::Uuid::new_v4()));
        let name = provider
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&id)
            .to_string();
        let api_type = provider
            .get("apiType")
            .and_then(Value::as_str)
            .unwrap_or("openai-compatible")
            .to_string();
        let base_url = provider
            .get("baseUrl")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let enabled = provider
            .get("enable")
            .or_else(|| provider.get("enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let custom = provider.get("custom").and_then(Value::as_bool).unwrap_or(true);
        let api_key = provider.get("apiKey").and_then(Value::as_str).unwrap_or("");
        let enc_key = encrypt_secret(self.master_key.as_ref(), api_key);
        let cap_pid = provider
            .get("capabilityProviderId")
            .and_then(Value::as_str)
            .map(String::from);
        let now = now_ms();

        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.execute(
                "INSERT INTO providers (id, name, api_type, api_key, base_url, enabled, custom, capability_provider_id, provider_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)
                 ON CONFLICT(id) DO UPDATE SET
                   name = excluded.name,
                   api_type = excluded.api_type,
                   api_key = CASE WHEN excluded.api_key != '' THEN excluded.api_key ELSE providers.api_key END,
                   base_url = excluded.base_url,
                   enabled = excluded.enabled,
                   custom = excluded.custom,
                   capability_provider_id = excluded.capability_provider_id,
                   provider_json = excluded.provider_json,
                   updated_at = excluded.updated_at",
                params![
                    id,
                    name,
                    api_type,
                    enc_key,
                    base_url,
                    if enabled { 1 } else { 0 },
                    if custom { 1 } else { 0 },
                    cap_pid,
                    provider.to_string(),
                    now,
                ],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })?;
        Ok(self.format_provider_view(&id)?.unwrap_or_else(|| provider.clone()))
    }

    pub fn format_provider_view(&self, provider_id: &str) -> Result<Option<Value>, String> {
        let Some(p) = self.get_provider(provider_id)? else {
            return Ok(None);
        };
        Ok(Some(self.provider_to_json(&p)))
    }

    fn provider_to_json(&self, p: &ProviderRecord) -> Value {
        let mut obj = if let Some(m) = p.extra.as_object() {
            m.clone()
        } else {
            Map::new()
        };
        obj.insert("id".into(), json!(p.id));
        obj.insert("name".into(), json!(p.name));
        obj.insert("apiType".into(), json!(p.api_type));
        // Never leak raw secret in serialized provider summaries unless explicitly configured
        obj.insert("apiKey".into(), json!(if p.api_key.is_empty() { "" } else { "********" }));
        obj.insert("baseUrl".into(), json!(p.base_url));
        obj.insert("enable".into(), json!(p.enable));
        obj.insert("custom".into(), json!(p.custom));
        obj.insert(
            "storedCredentialConfigured".into(),
            json!(!self.resolve_provider_secret(p).is_empty()),
        );
        if let Some(cap) = &p.capability_provider_id {
            obj.insert("capabilityProviderId".into(), json!(cap));
        }
        Value::Object(obj)
    }

    fn provider_to_public_json(&self, p: &ProviderRecord, include_models: bool) -> Result<Value, String> {
        let configured = !self.resolve_provider_secret(p).is_empty();
        let mut obj = json!({
            "id": p.id,
            "name": p.name,
            "apiType": p.api_type,
            "enabled": p.enable,
            "custom": p.custom,
            "storedCredentialConfigured": configured,
        });
        if include_models {
            let (pm, cm) = self.list_models_for_provider(&p.id)?;
            let mut models = Vec::with_capacity(pm.len() + cm.len());
            for m in pm.into_iter().chain(cm.into_iter()) {
                models.push(json!({
                    "id": m.get("id").and_then(Value::as_str).unwrap_or(""),
                    "name": m.get("name").and_then(Value::as_str).unwrap_or(""),
                    "group": m.get("group").and_then(Value::as_str).unwrap_or("default"),
                    "enabled": m.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                    "custom": m.get("isCustom").and_then(Value::as_bool).unwrap_or(false),
                    "vision": m.get("vision").and_then(Value::as_bool).unwrap_or(false),
                    "functionCall": m.get("functionCall").and_then(Value::as_bool).unwrap_or(true),
                    "reasoning": m.get("reasoning").and_then(Value::as_bool).unwrap_or(false),
                    "enableSearch": m.get("enableSearch").and_then(Value::as_bool).unwrap_or(false),
                    "type": m.get("type").and_then(Value::as_str).unwrap_or("chat"),
                    "contextLength": m.get("contextLength").and_then(Value::as_u64).unwrap_or(128000),
                    "maxTokens": m.get("maxTokens").and_then(Value::as_u64).unwrap_or(8192),
                }));
            }
            obj["models"] = json!(models);
        }
        Ok(obj)
    }

    pub async fn test_connection(&self, provider_id: &str) -> Result<Value, String> {
        let Some(p) = self.get_provider(provider_id)? else {
            return Ok(json!({ "isOk": false, "errorMsg": format!("Provider not found: {provider_id}") }));
        };
        let secret = self.resolve_provider_secret(&p);
        let base = p.base_url.trim_end_matches('/');
        if base.is_empty() {
            return Ok(json!({ "isOk": false, "errorMsg": "Provider baseUrl is empty" }));
        }
        let probe_url = match p.api_type.as_str() {
            "ollama" => format!("{base}/api/tags"),
            "anthropic" => format!("{base}/v1/models"),
            "gemini" => format!("{base}/models?key={secret}"),
            _ => format!("{base}/models"),
        };
        let mut req = self.http.get(&probe_url);
        if !secret.is_empty() {
            if p.api_type == "anthropic" {
                req = req
                    .header("x-api-key", &secret)
                    .header("anthropic-version", "2023-06-01");
            } else if p.api_type != "gemini" {
                req = req.bearer_auth(&secret);
            }
        }
        match req.send().await {
            Ok(resp) if resp.status().is_success() => Ok(json!({ "isOk": true, "errorMsg": Value::Null })),
            Ok(resp) => Ok(json!({
                "isOk": false,
                "errorMsg": format!("HTTP {}", resp.status().as_u16()),
            })),
            Err(e) => Ok(json!({ "isOk": false, "errorMsg": e.to_string() })),
        }
    }

    pub async fn refresh_remote_models(&self, provider_id: &str) -> Result<Vec<Value>, String> {
        let Some(p) = self.get_provider(provider_id)? else {
            return Err(format!("Provider not found: {provider_id}"));
        };
        let secret = self.resolve_provider_secret(&p);
        let base = p.base_url.trim_end_matches('/');
        if base.is_empty() {
            return Ok(Vec::new());
        }
        let url = match p.api_type.as_str() {
            "ollama" => format!("{base}/api/tags"),
            "gemini" => format!("{base}/models?key={secret}"),
            _ => format!("{base}/models"),
        };
        let mut req = self.http.get(&url);
        if !secret.is_empty() && p.api_type != "gemini" {
            if p.api_type == "anthropic" {
                req = req
                    .header("x-api-key", &secret)
                    .header("anthropic-version", "2023-06-01");
            } else {
                req = req.bearer_auth(&secret);
            }
        }
        let resp = req.send().await.map_err(|e| format!("fetch models failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("fetch models HTTP {}", resp.status().as_u16()));
        }
        let body: Value = resp.json().await.map_err(|e| format!("invalid models json: {e}"))?;
        let mut ids: Vec<String> = Vec::new();
        if let Some(arr) = body.get("data").and_then(Value::as_array) {
            for item in arr {
                if let Some(id) = item.get("id").and_then(Value::as_str) {
                    ids.push(id.to_string());
                }
            }
        } else if let Some(arr) = body.get("models").and_then(Value::as_array) {
            for item in arr {
                if let Some(name) = item.get("name").and_then(Value::as_str) {
                    ids.push(name.trim_start_matches("models/").to_string());
                }
            }
        }
        let now = now_ms();
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            tx.execute(
                "DELETE FROM provider_models WHERE provider_id = ?1 AND source = 'provider'",
                params![provider_id],
            )
            .map_err(|e| e.to_string())?;
            for (idx, model_id) in ids.iter().enumerate() {
                let caps = self.resolve_model_capabilities(provider_id, model_id);
                let model_json = json!({
                    "id": model_id,
                    "name": model_id,
                    "group": "default",
                    "providerId": provider_id,
                    "vision": caps.vision,
                    "functionCall": caps.function_call,
                    "reasoning": caps.reasoning,
                    "enableSearch": caps.enable_search,
                    "contextLength": caps.context_length,
                    "maxTokens": caps.max_tokens,
                    "type": caps.model_type,
                });
                tx.execute(
                    "INSERT INTO provider_models (provider_id, model_id, source, name, group_name, sort_order, model_json, created_at, updated_at)
                     VALUES (?1, ?2, 'provider', ?2, 'default', ?3, ?4, ?5, ?5)",
                    params![provider_id, model_id, idx as i64, model_json.to_string(), now],
                )
                .map_err(|e| e.to_string())?;
            }
            tx.execute(
                "INSERT INTO provider_catalog_state (provider_id, revision, fetched_at, source, updated_at)
                 VALUES (?1, 1, ?2, 'remote', ?2)
                 ON CONFLICT(provider_id) DO UPDATE SET
                   revision = provider_catalog_state.revision + 1,
                   fetched_at = excluded.fetched_at,
                   source = excluded.source,
                   updated_at = excluded.updated_at",
                params![provider_id, now],
            )
            .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok(())
        })?;
        Ok(self.list_models_for_provider(provider_id)?.0)
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        match route {
            "providers.list" => Some(self.list_providers_raw().map(|ps| {
                json!({ "providers": ps.iter().map(|p| self.provider_to_json(p)).collect::<Vec<_>>() })
            })),
            "providers.listSummaries" => Some(self.list_providers_raw().map(|ps| {
                let items: Vec<Value> = ps
                    .iter()
                    .map(|p| {
                        json!({
                            "id": p.id,
                            "name": p.name,
                            "apiType": p.api_type,
                            "enable": p.enable,
                            "custom": p.custom,
                            "baseUrl": p.base_url,
                        })
                    })
                    .collect();
                json!({ "providers": items })
            })),
            "providers.listDefaults" => Some(self.list_providers_raw().map(|ps| {
                let items: Vec<Value> = ps
                    .iter()
                    .filter(|p| !p.custom)
                    .map(|p| {
                        let mut v = self.provider_to_json(p);
                        v["usesProviderDb"] = json!(true);
                        v
                    })
                    .collect();
                json!({ "providers": items })
            })),
            "providers.listPublic" => {
                let enabled_only = input.get("enabledOnly").and_then(Value::as_bool).unwrap_or(false);
                Some((|| {
                    let ps = self.list_providers_raw()?;
                    let mut out = Vec::new();
                    for p in &ps {
                        if enabled_only && !p.enable {
                            continue;
                        }
                        out.push(self.provider_to_public_json(p, true)?);
                    }
                    Ok(json!({ "providers": out }))
                })())
            }
            "providers.addPublic" => Some((|| {
                let created = self.upsert_provider(&json!({
                    "name": input.get("name").and_then(Value::as_str).unwrap_or("Custom Provider"),
                    "apiType": input.get("apiType").and_then(Value::as_str).unwrap_or("openai-compatible"),
                    "baseUrl": input.get("baseUrl").and_then(Value::as_str).unwrap_or(""),
                    "enable": input.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                    "custom": true,
                }))?;
                let id = created.get("id").and_then(Value::as_str).unwrap_or("");
                let p = self.get_provider(id)?.ok_or_else(|| "provider missing".to_string())?;
                Ok(json!({ "provider": self.provider_to_public_json(&p, false)? }))
            })()),
            "providers.updatePublic" => Some((|| {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let existing = self.get_provider(pid)?.ok_or_else(|| format!("provider not found: {pid}"))?;
                let updates = input.get("updates").cloned().unwrap_or_else(|| json!({}));
                let merged = json!({
                    "id": existing.id,
                    "name": updates.get("name").and_then(Value::as_str).unwrap_or(&existing.name),
                    "apiType": updates.get("apiType").and_then(Value::as_str).unwrap_or(&existing.api_type),
                    "baseUrl": updates.get("baseUrl").and_then(Value::as_str).unwrap_or(&existing.base_url),
                    "enable": updates.get("enabled").and_then(Value::as_bool).unwrap_or(existing.enable),
                    "custom": existing.custom,
                });
                let _ = self.upsert_provider(&merged)?;
                let p = self.get_provider(pid)?.ok_or_else(|| "provider missing".to_string())?;
                Ok(json!({
                    "provider": self.provider_to_public_json(&p, false)?,
                    "requiresRebuild": updates.get("baseUrl").is_some() || updates.get("apiType").is_some(),
                }))
            })()),
            "providers.setCredential" => Some((|| {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let action = input.get("action").and_then(Value::as_str).unwrap_or("clear");
                let enc = if action == "set" {
                    let raw = input.get("value").and_then(Value::as_str).unwrap_or("");
                    encrypt_secret(self.master_key.as_ref(), raw)
                } else {
                    String::new()
                };
                with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    conn.execute(
                        "UPDATE providers SET api_key = ?1, updated_at = ?2 WHERE id = ?3",
                        params![enc, now_ms(), pid],
                    )
                    .map_err(|e| e.to_string())?;
                    Ok(())
                })?;
                Ok(json!({
                    "providerId": pid,
                    "action": action,
                    "kind": "api-key",
                    "storedApiKeyConfigured": action == "set",
                }))
            })()),
            "providers.setById" | "providers.add" => {
                let prov = input.get("provider").unwrap_or(input);
                Some(self.upsert_provider(prov).map(|p| json!({ "provider": p })))
            }
            "providers.update" => Some((|| {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let existing = self.get_provider(pid)?.ok_or_else(|| format!("provider not found: {pid}"))?;
                let updates = input.get("updates").cloned().unwrap_or_else(|| json!({}));
                let mut base = self.provider_to_json(&existing);
                if let (Some(bm), Some(um)) = (base.as_object_mut(), updates.as_object()) {
                    for (k, v) in um {
                        bm.insert(k.clone(), v.clone());
                    }
                }
                if updates.get("apiKey").is_none() {
                    if let Some(bm) = base.as_object_mut() {
                        bm.insert("apiKey".into(), json!(""));
                    }
                }
                let updated = self.upsert_provider(&base)?;
                Ok(json!({
                    "provider": updated,
                    "requiresRebuild": updates.get("baseUrl").is_some() || updates.get("apiKey").is_some(),
                }))
            })()),
            "providers.remove" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let changes = conn
                        .execute("DELETE FROM providers WHERE id = ?1", params![pid])
                        .map_err(|e| e.to_string())?;
                    let _ = conn.execute("DELETE FROM provider_models WHERE provider_id = ?1", params![pid]);
                    Ok(json!({ "removed": changes > 0 }))
                }))
            }
            "providers.reorder" => {
                let ids: Vec<String> = input
                    .get("providerIds")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
                    .unwrap_or_default();
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    for (idx, id) in ids.iter().enumerate() {
                        let _ = conn.execute(
                            "UPDATE providers SET sort_order = ?1, updated_at = ?2 WHERE id = ?3",
                            params![idx as i64, now_ms(), id],
                        );
                    }
                    Ok(json!({ "reordered": true }))
                }))
            }
            "providers.listModels" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                Some(self.list_models_for_provider(pid).map(|(pm, cm)| {
                    json!({ "providerModels": pm, "customModels": cm })
                }))
            }
            "providers.testConnection" | "providers.testPublicConnection" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                Some(self.test_connection(pid).await)
            }
            "providers.refreshModels" | "providers.refreshCatalog" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let res = self.refresh_remote_models(pid).await;
                Some(match res {
                    Ok(models) => Ok(json!({
                        "providerId": pid,
                        "models": models,
                        "refreshed": true,
                    })),
                    Err(e) => Ok(json!({
                        "providerId": pid,
                        "models": [],
                        "refreshed": false,
                        "error": e,
                    })),
                })
            }
            "models.getProviderCatalog" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                Some(self.list_models_for_provider(pid).map(|(pm, cm)| {
                    json!({
                        "catalog": {
                            "providerId": pid,
                            "providerModels": pm,
                            "customModels": cm,
                            "revision": 1,
                            "fetchedAt": now_ms(),
                            "source": "cache",
                        }
                    })
                }))
            }
            "models.listRuntime" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                Some(self.list_models_for_provider(pid).map(|(mut pm, cm)| {
                    pm.extend(cm);
                    let enabled: Vec<Value> = pm
                        .into_iter()
                        .filter(|m| m.get("enabled").and_then(Value::as_bool).unwrap_or(true))
                        .collect();
                    json!({ "models": enabled })
                }))
            }
            "models.setStatus" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let mid = input.get("modelId").and_then(Value::as_str).unwrap_or("");
                let enabled = input.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                let key = format!("{pid}::{mid}");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    conn.execute(
                        "INSERT INTO model_status (status_key, provider_id, model_id, enabled, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5)
                         ON CONFLICT(status_key) DO UPDATE SET enabled = excluded.enabled, updated_at = excluded.updated_at",
                        params![key, pid, mid, if enabled { 1 } else { 0 }, now_ms()],
                    )
                    .map_err(|e| e.to_string())?;
                    Ok(json!({ "providerId": pid, "modelId": mid, "enabled": enabled }))
                }))
            }
            "models.addCustom" | "models.saveCustom" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let model = input.get("model").cloned().unwrap_or_else(|| json!({}));
                let mid = model.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                let name = model.get("name").and_then(Value::as_str).unwrap_or(&mid).to_string();
                let now = now_ms();
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    if let Some(orig) = input.get("originalModelId").and_then(Value::as_str) {
                        if orig != mid {
                            let _ = conn.execute(
                                "DELETE FROM provider_models WHERE provider_id = ?1 AND model_id = ?2 AND source = 'custom'",
                                params![pid, orig],
                            );
                        }
                    }
                    let mut saved = model.clone();
                    if let Some(m) = saved.as_object_mut() {
                        m.insert("providerId".into(), json!(pid));
                        m.insert("group".into(), json!("custom"));
                        m.insert("isCustom".into(), json!(true));
                    }
                    conn.execute(
                        "INSERT INTO provider_models (provider_id, model_id, source, name, group_name, sort_order, model_json, created_at, updated_at)
                         VALUES (?1, ?2, 'custom', ?3, 'custom', 0, ?4, ?5, ?5)
                         ON CONFLICT(provider_id, model_id, source) DO UPDATE SET
                           name = excluded.name, model_json = excluded.model_json, updated_at = excluded.updated_at",
                        params![pid, mid, name, saved.to_string(), now],
                    )
                    .map_err(|e| e.to_string())?;
                    if let Some(cfg) = input.get("config") {
                        let ck = format!("{pid}::{mid}");
                        let _ = conn.execute(
                            "INSERT INTO model_configs (cache_key, provider_id, model_id, source, config_json, created_at, updated_at)
                             VALUES (?1, ?2, ?3, 'user', ?4, ?5, ?5)
                             ON CONFLICT(cache_key) DO UPDATE SET config_json = excluded.config_json, updated_at = excluded.updated_at",
                            params![ck, pid, mid, cfg.to_string(), now],
                        );
                    }
                    Ok(json!({ "model": saved }))
                }))
            }
            "models.removeCustom" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let mid = input.get("modelId").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let changes = conn
                        .execute(
                            "DELETE FROM provider_models WHERE provider_id = ?1 AND model_id = ?2 AND source = 'custom'",
                            params![pid, mid],
                        )
                        .map_err(|e| e.to_string())?;
                    Ok(json!({ "removed": changes > 0 }))
                }))
            }
            "models.getConfig" | "models.getPublicConfig" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let mid = input.get("modelId").and_then(Value::as_str).unwrap_or("");
                let caps = self.resolve_model_capabilities(pid, mid);
                let ck = format!("{pid}::{mid}");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let stored: Option<String> = conn
                        .query_row(
                            "SELECT config_json FROM model_configs WHERE cache_key = ?1",
                            params![ck],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(|e| e.to_string())?;
                    let config = stored
                        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                        .unwrap_or_else(|| {
                            json!({
                                "maxTokens": caps.max_tokens,
                                "contextLength": caps.context_length,
                                "temperature": 0.6,
                                "vision": caps.vision,
                                "functionCall": caps.function_call,
                                "reasoning": caps.reasoning,
                                "enableSearch": caps.enable_search,
                                "type": caps.model_type,
                                "isUserDefined": false,
                            })
                        });
                    Ok(json!({ "config": config }))
                }))
            }
            "models.setConfig" | "models.setPublicConfig" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let mid = input.get("modelId").and_then(Value::as_str).unwrap_or("");
                let cfg = input.get("config").cloned().unwrap_or_else(|| json!({}));
                let ck = format!("{pid}::{mid}");
                let now = now_ms();
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    conn.execute(
                        "INSERT INTO model_configs (cache_key, provider_id, model_id, source, config_json, created_at, updated_at)
                         VALUES (?1, ?2, ?3, 'user', ?4, ?5, ?5)
                         ON CONFLICT(cache_key) DO UPDATE SET config_json = excluded.config_json, updated_at = excluded.updated_at",
                        params![ck, pid, mid, cfg.to_string(), now],
                    )
                    .map_err(|e| e.to_string())?;
                    Ok(json!({ "config": cfg }))
                }))
            }
            "models.getCapabilities" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let mid = input.get("modelId").and_then(Value::as_str).unwrap_or("");
                let caps = self.resolve_model_capabilities(pid, mid);
                Some(Ok(json!({ "capabilities": caps })))
            }
            _ => None,
        }
    }
}
