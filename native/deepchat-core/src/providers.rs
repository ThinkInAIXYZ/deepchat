use crate::oauth::{OAuthManager, sign_aws_sigv4};
use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{
    decrypt_secret, encrypt_secret, get_app_setting, now_ms, with_main_db,
};
use deepchat_storage::StorageRuntime;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::fs;
use std::sync::{Arc, RwLock};

const MASKED_API_KEY: &str = "********";
const PROVIDER_DB_REMOTE_URL: &str =
    "https://raw.githubusercontent.com/ThinkInAIXYZ/PublicProviderConf/refs/heads/dev/dist/all.json";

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

struct ProviderDbCache {
    loaded_at: i64,
    providers: HashMap<String, Value>,
}

pub struct ProviderCatalogService {
    storage: Arc<StorageRuntime>,
    main_db_handle: String,
    ctx: Arc<CoreRuntimeContext>,
    oauth: Arc<OAuthManager>,
    provider_db: RwLock<Option<Arc<ProviderDbCache>>>,
}

impl ProviderCatalogService {
    pub fn new(
        storage: Arc<StorageRuntime>,
        main_db_handle: String,
        ctx: Arc<CoreRuntimeContext>,
        oauth: Arc<OAuthManager>,
    ) -> Self {
        let svc = Self {
            storage,
            main_db_handle,
            ctx,
            oauth,
            provider_db: RwLock::new(None),
        };
        svc.ensure_default_providers();
        svc
    }

    fn load_provider_db(&self) -> Arc<ProviderDbCache> {
        if let Ok(guard) = self.provider_db.read() {
            if let Some(cache) = guard.as_ref() {
                return Arc::clone(cache);
            }
        }
        let mut providers_map = HashMap::new();
        let user_cache = self
            .ctx
            .user_data_dir
            .join("provider-db")
            .join("providers.json");
        let source_path = if user_cache.exists() {
            Some(user_cache)
        } else {
            self.ctx.resolve_resource("model-db/providers.json")
        };
        if let Some(path) = source_path {
            if let Ok(raw) = fs::read_to_string(&path) {
                if let Ok(parsed) = serde_json::from_str::<Value>(&raw) {
                    if let Some(obj) = parsed.get("providers").and_then(Value::as_object) {
                        for (k, v) in obj {
                            providers_map.insert(k.clone(), v.clone());
                        }
                    }
                }
            }
        }
        let cache = Arc::new(ProviderDbCache {
            loaded_at: now_ms(),
            providers: providers_map,
        });
        if let Ok(mut guard) = self.provider_db.write() {
            *guard = Some(Arc::clone(&cache));
        }
        cache
    }

    pub async fn refresh_provider_db(&self) -> Result<Value, String> {
        let client = self.ctx.http_client(30);
        let cache_dir = self.ctx.user_data_dir.join("provider-db");
        let _ = fs::create_dir_all(&cache_dir);
        let cache_file = cache_dir.join("providers.json");
        match client.get(PROVIDER_DB_REMOTE_URL).send().await {
            Ok(resp) if resp.status().is_success() => {
                let text = resp.text().await.map_err(|e| e.to_string())?;
                if text.len() > 15 * 1024 * 1024 {
                    return Ok(json!({
                        "status": "error",
                        "lastUpdated": Value::Null,
                        "providersCount": self.load_provider_db().providers.len(),
                        "message": "Provider DB payload exceeds limit",
                    }));
                }
                let parsed: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
                let count = parsed
                    .get("providers")
                    .and_then(Value::as_object)
                    .map(|m| m.len())
                    .unwrap_or(0);
                let _ = fs::write(&cache_file, &text);
                if let Ok(mut guard) = self.provider_db.write() {
                    *guard = None;
                }
                let _ = self.load_provider_db();
                self.ctx.emit(
                    "providers.catalog.changed",
                    json!({ "reason": "provider-db-updated", "providersCount": count }),
                );
                Ok(json!({
                    "status": "updated",
                    "lastUpdated": now_ms(),
                    "providersCount": count,
                }))
            }
            Ok(resp) => {
                let db = self.load_provider_db();
                Ok(json!({
                    "status": "error",
                    "lastUpdated": db.loaded_at,
                    "providersCount": db.providers.len(),
                    "message": format!("HTTP {}", resp.status().as_u16()),
                }))
            }
            Err(e) => {
                let db = self.load_provider_db();
                Ok(json!({
                    "status": "error",
                    "lastUpdated": db.loaded_at,
                    "providersCount": db.providers.len(),
                    "message": e.to_string(),
                }))
            }
        }
    }

    fn resolve_db_provider_id<'a>(&self, provider_id: &'a str) -> &'a str {
        match provider_id {
            "silicon" | "siliconflow" => "siliconflow",
            "openai-responses" | "chatgpt" => "openai",
            "grok" | "xai-grok" => "xai",
            "gemini" => "google",
            "aws-bedrock" => "amazon-bedrock",
            "azure-openai" => "azure",
            other => other,
        }
    }

    fn db_models_for_provider(&self, provider_id: &str) -> Vec<Value> {
        let db = self.load_provider_db();
        let lookup_id = self.resolve_db_provider_id(provider_id);
        let entry = db
            .providers
            .get(provider_id)
            .or_else(|| db.providers.get(lookup_id));
        let Some(models) = entry.and_then(|e| e.get("models")).and_then(Value::as_array) else {
            return Vec::new();
        };
        models
            .iter()
            .filter_map(|m| {
                let id = m.get("id").and_then(Value::as_str)?;
                let name = m
                    .get("display_name")
                    .or_else(|| m.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or(id);
                let modalities = m
                    .pointer("/modalities/input")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>())
                    .unwrap_or_default();
                let vision = modalities.iter().any(|x| *x == "image");
                let function_call = m.get("tool_call").and_then(Value::as_bool).unwrap_or(true);
                let reasoning = m
                    .pointer("/reasoning/supported")
                    .and_then(Value::as_bool)
                    .or_else(|| m.get("reasoning").and_then(Value::as_bool))
                    .unwrap_or(false);
                let context_length = m
                    .pointer("/limit/context")
                    .and_then(Value::as_u64)
                    .unwrap_or(128_000);
                let max_tokens = m
                    .pointer("/limit/output")
                    .and_then(Value::as_u64)
                    .unwrap_or(8_192);
                let model_type = normalize_model_type(
                    m.get("type").and_then(Value::as_str).unwrap_or("chat"),
                );
                let mut summary = json!({
                    "id": id,
                    "name": name,
                    "group": m.get("group").and_then(Value::as_str).unwrap_or("default"),
                    "providerId": provider_id,
                    "enabled": false,
                    "isCustom": false,
                    "vision": vision,
                    "functionCall": function_call,
                    "reasoning": reasoning,
                    "enableSearch": m.pointer("/search/supported").and_then(Value::as_bool).unwrap_or(false),
                    "type": model_type,
                    "contextLength": context_length,
                    "maxTokens": max_tokens,
                });
                if let Some(opts) = m
                    .pointer("/extra_capabilities/reasoning/effort_options")
                    .and_then(Value::as_array)
                {
                    let valid: Vec<Value> = opts
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|s| matches!(*s, "minimal" | "low" | "medium" | "high" | "xhigh"))
                        .map(|s| json!(s))
                        .collect();
                    if !valid.is_empty() {
                        summary["reasoningEffortOptions"] = Value::Array(valid);
                    }
                }
                Some(summary)
            })
            .collect()
    }

    fn lookup_db_raw_model(&self, provider_id: &str, model_id: &str) -> Option<(String, Value)> {
        let db = self.load_provider_db();
        let candidates = [provider_id, self.resolve_db_provider_id(provider_id)];
        for pid in candidates {
            if let Some(models) = db
                .providers
                .get(pid)
                .and_then(|e| e.get("models"))
                .and_then(Value::as_array)
            {
                if let Some(found) = models
                    .iter()
                    .find(|m| m.get("id").and_then(Value::as_str) == Some(model_id))
                {
                    return Some((pid.to_string(), found.clone()));
                }
            }
        }
        // Aggregator 2-stage lookup (e.g. openrouter `anthropic/claude-sonnet-4`)
        if let Some((upstream, sub_model)) = model_id.split_once('/') {
            let up_id = self.resolve_db_provider_id(upstream);
            if let Some(models) = db
                .providers
                .get(up_id)
                .and_then(|e| e.get("models"))
                .and_then(Value::as_array)
            {
                if let Some(found) = models
                    .iter()
                    .find(|m| m.get("id").and_then(Value::as_str) == Some(sub_model))
                {
                    return Some((up_id.to_string(), found.clone()));
                }
            }
        }
        None
    }

    fn ensure_default_providers(&self) {
        let defaults: &[(&str, &str, &str, &str)] = &[
            ("openai", "OpenAI", "openai", "https://api.openai.com/v1"),
            ("openai-responses", "OpenAI Responses", "openai-responses", "https://api.openai.com/v1"),
            ("chatgpt", "ChatGPT", "chatgpt", "https://api.openai.com/v1"),
            ("anthropic", "Anthropic", "anthropic", "https://api.anthropic.com"),
            ("gemini", "Google Gemini", "gemini", "https://generativelanguage.googleapis.com"),
            ("deepseek", "DeepSeek", "deepseek", "https://api.deepseek.com/v1"),
            ("silicon", "SiliconFlow", "openai-compatible", "https://api.siliconflow.cn/v1"),
            ("openrouter", "OpenRouter", "openai-compatible", "https://openrouter.ai/api/v1"),
            ("ollama", "Ollama", "ollama", "http://localhost:11434"),
            ("grok", "xAI Grok", "openai-compatible", "https://api.x.ai/v1"),
            ("aws-bedrock", "AWS Bedrock", "aws-bedrock", "https://bedrock-runtime.us-east-1.amazonaws.com"),
            ("azure-openai", "Azure OpenAI", "azure-openai", ""),
            ("vertex", "Google Vertex AI", "vertex", ""),
            ("github-copilot", "GitHub Copilot", "openai-compatible", "https://api.githubcopilot.com"),
            ("new-api", "New API", "new-api", ""),
            ("moonshot", "Moonshot", "openai-compatible", "https://api.moonshot.cn/v1"),
            ("zhipu", "Zhipu AI", "openai-compatible", "https://open.bigmodel.cn/api/paas/v4"),
            ("dashscope", "Alibaba DashScope", "openai-compatible", "https://dashscope.aliyuncs.com/compatible-mode/v1"),
            ("doubao", "Volcengine Doubao", "openai-compatible", "https://ark.cn-beijing.volces.com/api/v3"),
            ("minimax", "MiniMax", "openai-compatible", "https://api.minimax.chat/v1"),
            ("mistral", "Mistral", "openai-compatible", "https://api.mistral.ai/v1"),
            ("groq", "Groq", "openai-compatible", "https://api.groq.com/openai/v1"),
            ("together", "Together AI", "openai-compatible", "https://api.together.xyz/v1"),
            ("perplexity", "Perplexity", "openai-compatible", "https://api.perplexity.ai"),
            ("fireworks", "Fireworks AI", "openai-compatible", "https://api.fireworks.ai/inference/v1"),
            ("poe", "Poe", "openai-compatible", "https://api.poe.com/v1"),
            ("302ai", "302.AI", "openai-compatible", "https://api.302.ai/v1"),
            ("aihubmix", "AIHubMix", "openai-compatible", "https://aihubmix.com/v1"),
            ("modelscope", "ModelScope", "openai-compatible", "https://api-inference.modelscope.cn/v1"),
            ("lmstudio", "LM Studio", "openai-compatible", "http://localhost:1234/v1"),
            ("stepfun", "StepFun", "openai-compatible", "https://api.stepfun.com/v1"),
            ("acp", "ACP", "acp", ""),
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

    pub fn resolve_model_capabilities(
        &self,
        provider_id: &str,
        model_id: &str,
    ) -> ModelCapabilities {
        if let Some((_, raw)) = self.lookup_db_raw_model(provider_id, model_id) {
            let modalities = raw
                .pointer("/modalities/input")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>())
                .unwrap_or_default();
            return ModelCapabilities {
                vision: modalities.iter().any(|x| *x == "image"),
                function_call: raw.get("tool_call").and_then(Value::as_bool).unwrap_or(true),
                reasoning: raw
                    .pointer("/reasoning/supported")
                    .and_then(Value::as_bool)
                    .or_else(|| raw.get("reasoning").and_then(Value::as_bool))
                    .unwrap_or(false),
                enable_search: raw
                    .pointer("/search/supported")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                context_length: raw
                    .pointer("/limit/context")
                    .and_then(Value::as_u64)
                    .unwrap_or(128_000),
                max_tokens: raw
                    .pointer("/limit/output")
                    .and_then(Value::as_u64)
                    .unwrap_or(8_192),
                model_type: normalize_model_type(
                    raw.get("type").and_then(Value::as_str).unwrap_or("chat"),
                )
                .to_string(),
            };
        }

        let lower = model_id.to_ascii_lowercase();
        let effective_model = if matches!(
            provider_id,
            "openrouter" | "silicon" | "siliconflow" | "new-api" | "aihubmix"
        ) {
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
        if effective_model.contains("embed")
            || effective_model.contains("bge-")
            || effective_model.contains("text-embedding")
        {
            caps.model_type = "embedding".into();
            caps.function_call = false;
        } else if effective_model.contains("rerank") {
            caps.model_type = "rerank".into();
            caps.function_call = false;
        } else if effective_model.contains("dall-e")
            || effective_model.contains("gpt-image")
            || effective_model.contains("imagen")
        {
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

    /// Returns the full Zod-compliant `ModelCapabilitiesSchema` object (`domainSchemas.ts:487-531`).
    pub fn build_full_model_capabilities_json(&self, provider_id: &str, model_id: &str) -> Value {
        let matched = self.lookup_db_raw_model(provider_id, model_id);
        let caps = self.resolve_model_capabilities(provider_id, model_id);
        let lower = model_id.to_ascii_lowercase();
        let temp_unsupported =
            lower.starts_with("o1") || lower.starts_with("o3") || lower.starts_with("o4");
        let supports_audio = matched
            .as_ref()
            .and_then(|(_, raw)| raw.pointer("/modalities/input").and_then(Value::as_array))
            .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some("audio")));

        let effort_options: Vec<Value> = matched
            .as_ref()
            .and_then(|(_, raw)| {
                raw.pointer("/extra_capabilities/reasoning/effort_options")
                    .and_then(Value::as_array)
            })
            .map(|opts| {
                opts.iter()
                    .filter_map(Value::as_str)
                    .filter(|s| matches!(*s, "minimal" | "low" | "medium" | "high" | "xhigh"))
                    .map(|s| json!(s))
                    .collect()
            })
            .unwrap_or_else(|| {
                if caps.reasoning && (lower.contains("o1") || lower.contains("o3") || lower.contains("o4") || lower.contains("gpt-5")) {
                    vec![json!("low"), json!("medium"), json!("high")]
                } else {
                    Vec::new()
                }
            });
        let supports_effort = !effort_options.is_empty();

        let identity = if let Some((cat_pid, raw)) = &matched {
            let cat_mid = raw
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or(model_id);
            json!({
                "providerId": cat_pid,
                "requestModelId": model_id,
                "catalogMatched": true,
                "catalogModelId": cat_mid,
            })
        } else {
            json!({
                "providerId": provider_id,
                "requestModelId": model_id,
                "catalogMatched": false,
                "catalogModelId": Value::Null,
            })
        };

        let reasoning_portrait = if caps.reasoning {
            let mut rp = json!({
                "supported": true,
                "defaultEnabled": true,
                "mode": if supports_effort { "effort" } else { "budget" },
            });
            if supports_effort {
                rp["effortOptions"] = Value::Array(effort_options);
                rp["effort"] = json!("medium");
            }
            rp
        } else {
            Value::Null
        };

        let ml = model_id.to_ascii_lowercase();
        let supports_image_gen = ml.contains("image") || ml.contains("dall-e") || ml.contains("flux") || ml.contains("imagen");
        let supports_video_gen = ml.contains("video") || ml.contains("sora") || ml.contains("veo") || ml.contains("kling");

        let mut out = json!({
            "identity": identity,
            "mediaSettings": {
                "image": supports_image_gen,
                "video": supports_video_gen,
            },
            "requestPolicy": {
                "temperature": if temp_unsupported { json!({ "mode": "omit" }) } else { json!({ "mode": "passthrough" }) },
                "topP": if temp_unsupported { json!({ "mode": "omit" }) } else { json!({ "mode": "passthrough" }) },
                "reasoning": if caps.reasoning { json!({ "mode": "passthrough" }) } else { json!({ "mode": "omit" }) },
            },
            "supportsAudioInput": supports_audio,
            "supportsReasoning": caps.reasoning,
            "reasoningPortrait": reasoning_portrait,
            "thinkingBudgetRange": if caps.reasoning && !supports_effort {
                json!({ "min": 1024, "max": 32768, "default": 4096 })
            } else {
                json!({})
            },
            "supportsSearch": caps.enable_search,
            "searchDefaults": if caps.enable_search {
                json!({ "default": false, "forced": false })
            } else {
                json!({})
            },
            "supportsTemperatureControl": !temp_unsupported,
            "temperatureCapability": !temp_unsupported,
            "supportsReasoningEffort": supports_effort,
            "supportsVerbosity": false,
        });
        if supports_effort {
            out["reasoningEffortDefault"] = json!("medium");
        }
        out
    }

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
        EffectiveGenerationParams {
            temperature: if temperature_unsupported { None } else { saved_temp },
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
                    let mut extra: Value =
                        serde_json::from_str(&extra_str).unwrap_or_else(|_| json!({}));
                    if let Some(m) = extra.as_object_mut() {
                        m.remove("apiKey");
                    }
                    let custom_headers: HashMap<String, String> = extra
                        .get("customHeaders")
                        .and_then(|v| serde_json::from_value(v.clone()).ok())
                        .unwrap_or_default();
                    Ok(ProviderRecord {
                        id: r.get(0)?,
                        name: r.get(1)?,
                        api_type: r.get(2)?,
                        api_key: decrypt_secret(self.ctx.master_key.as_ref(), &raw_key),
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
        if provider.id == "github-copilot" {
            if let Some(tok) = self.oauth.load_tokens("github-copilot") {
                if !tok.access_token.is_empty() && provider.api_key.is_empty() {
                    return tok.access_token;
                }
            }
        }
        provider.api_key.clone()
    }

    pub async fn resolve_outbound_bearer(&self, provider: &ProviderRecord) -> Result<String, String> {
        let secret = self.resolve_provider_secret(provider);
        if provider.id == "github-copilot" && !secret.is_empty() {
            return self.oauth.exchange_copilot_session_token(&secret).await;
        }
        Ok(secret)
    }

    fn load_model_status_map(&self, provider_id: &str) -> Result<HashMap<String, bool>, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut status_map: HashMap<String, bool> = HashMap::new();
            if let Ok(mut stmt) = conn.prepare(
                "SELECT model_id, enabled FROM model_status WHERE provider_id = ?1 ORDER BY updated_at ASC",
            ) {
                if let Ok(rows) = stmt.query_map(params![provider_id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0))
                }) {
                    for (mid, en) in rows.flatten() {
                        status_map.insert(mid, en);
                    }
                }
            }
            Ok(status_map)
        })
    }

    pub fn list_models_for_provider(
        &self,
        provider_id: &str,
    ) -> Result<(Vec<Value>, Vec<Value>), String> {
        let status_map = self.load_model_status_map(provider_id)?;
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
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
                let mut obj =
                    serde_json::from_str::<Value>(&raw_json).unwrap_or_else(|_| json!({}));
                let caps = self.resolve_model_capabilities(provider_id, &model_id);
                let enabled = status_map
                    .get(&model_id)
                    .copied()
                    .unwrap_or(source == "custom");
                if let Some(m) = obj.as_object_mut() {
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
                    let mt = m
                        .get("type")
                        .and_then(Value::as_str)
                        .map(normalize_model_type)
                        .unwrap_or(&caps.model_type)
                        .to_string();
                    m.insert("type".into(), json!(mt));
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

    pub fn upsert_provider(&self, provider: &Value, explicit_key_action: Option<&str>) -> Result<Value, String> {
        let id = provider
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .unwrap_or_else(|| format!("custom-{}", uuid::Uuid::new_v4()));
        let existing = self.get_provider(&id)?;
        let name = provider
            .get("name")
            .and_then(Value::as_str)
            .or_else(|| existing.as_ref().map(|e| e.name.as_str()))
            .unwrap_or(&id)
            .to_string();
        let api_type = provider
            .get("apiType")
            .and_then(Value::as_str)
            .or_else(|| existing.as_ref().map(|e| e.api_type.as_str()))
            .unwrap_or("openai-compatible")
            .to_string();
        let base_url = provider
            .get("baseUrl")
            .and_then(Value::as_str)
            .or_else(|| existing.as_ref().map(|e| e.base_url.as_str()))
            .unwrap_or("")
            .to_string();
        let enabled = provider
            .get("enable")
            .or_else(|| provider.get("enabled"))
            .and_then(Value::as_bool)
            .or_else(|| existing.as_ref().map(|e| e.enable))
            .unwrap_or(true);
        let custom = provider
            .get("custom")
            .and_then(Value::as_bool)
            .or_else(|| existing.as_ref().map(|e| e.custom))
            .unwrap_or(existing.is_none());
        let cap_pid = provider
            .get("capabilityProviderId")
            .and_then(Value::as_str)
            .map(String::from)
            .or_else(|| existing.as_ref().and_then(|e| e.capability_provider_id.clone()));

        // Determine the final encrypted api_key safely:
        // - explicit_key_action == Some("") clears the key!
        // - masked sentinel "********" preserves existing key!
        // - never persist plaintext apiKey inside provider_json!
        let next_plain_key = match explicit_key_action {
            Some("") => String::new(),
            Some(MASKED_API_KEY) => existing.as_ref().map(|e| e.api_key.clone()).unwrap_or_default(),
            Some(raw) => raw.to_string(),
            None => match provider.get("apiKey").and_then(Value::as_str) {
                Some("") => String::new(),
                Some(MASKED_API_KEY) | None => existing
                    .as_ref()
                    .map(|e| e.api_key.clone())
                    .unwrap_or_default(),
                Some(raw) => raw.to_string(),
            },
        };
        let enc_key = if next_plain_key.is_empty() {
            String::new()
        } else {
            encrypt_secret(self.ctx.master_key.as_ref(), &next_plain_key)
        };

        // Merge existing extra metadata so partial updates never wipe customHeaders/rateLimit/websites
        let mut sanitized = existing
            .as_ref()
            .and_then(|e| e.extra.as_object().cloned())
            .unwrap_or_default();
        if let Some(m) = provider.as_object() {
            for (k, v) in m {
                if k == "apiKey" {
                    continue;
                }
                sanitized.insert(k.clone(), v.clone());
            }
        }
        sanitized.remove("apiKey");
        let sanitized_json = Value::Object(sanitized).to_string();
        let now = now_ms();

        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            conn.execute(
                "INSERT INTO providers (id, name, api_type, api_key, base_url, enabled, custom, capability_provider_id, provider_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)
                 ON CONFLICT(id) DO UPDATE SET
                   name = excluded.name,
                   api_type = excluded.api_type,
                   api_key = excluded.api_key,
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
                    sanitized_json,
                    now,
                ],
            )
            .map_err(|e| e.to_string())?;
            Ok(())
        })?;
        self.ctx
            .emit("providers.changed", json!({ "providerIds": [id.clone()] }));
        Ok(self
            .format_provider_view(&id)?
            .unwrap_or_else(|| provider.clone()))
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
        obj.insert(
            "apiKey".into(),
            json!(if p.api_key.is_empty() { "" } else { MASKED_API_KEY }),
        );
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

    fn provider_to_summary_json(&self, p: &ProviderRecord) -> Value {
        let mut v = self.provider_to_json(p);
        if let Some(m) = v.as_object_mut() {
            m.remove("models");
            m.remove("customModels");
            m.remove("enabledModels");
            m.remove("disabledModels");
        }
        v
    }

    fn provider_to_public_json(
        &self,
        p: &ProviderRecord,
        include_models: bool,
    ) -> Result<Value, String> {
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
                    "enabled": m.get("enabled").and_then(Value::as_bool).unwrap_or(false),
                    "custom": m.get("isCustom").and_then(Value::as_bool).unwrap_or(false),
                    "vision": m.get("vision").and_then(Value::as_bool).unwrap_or(false),
                    "functionCall": m.get("functionCall").and_then(Value::as_bool).unwrap_or(true),
                    "reasoning": m.get("reasoning").and_then(Value::as_bool).unwrap_or(false),
                    "enableSearch": m.get("enableSearch").and_then(Value::as_bool).unwrap_or(false),
                    "type": normalize_model_type(m.get("type").and_then(Value::as_str).unwrap_or("chat")),
                    "contextLength": m.get("contextLength").and_then(Value::as_u64).unwrap_or(128000),
                    "maxTokens": m.get("maxTokens").and_then(Value::as_u64).unwrap_or(8192),
                }));
            }
            obj["models"] = json!(models);
        }
        Ok(obj)
    }

    fn normalized_gemini_base(base: &str) -> String {
        let trimmed = base.trim_end_matches('/');
        if trimmed.ends_with("/v1beta") || trimmed.ends_with("/v1") {
            trimmed.to_string()
        } else {
            format!("{trimmed}/v1beta")
        }
    }

    fn build_provider_request(
        &self,
        p: &ProviderRecord,
        secret: &str,
        url: &str,
    ) -> reqwest::RequestBuilder {
        let client = self.ctx.http_client(20);
        let mut req = client.get(url);
        for (hk, hv) in &p.custom_headers {
            req = req.header(hk.as_str(), hv.as_str());
        }
        if !secret.is_empty() {
            match p.api_type.as_str() {
                "anthropic" => {
                    req = req
                        .header("x-api-key", secret)
                        .header("anthropic-version", "2023-06-01");
                }
                "azure-openai" => {
                    req = req.header("api-key", secret);
                }
                "gemini" => {}
                _ => {
                    req = req.bearer_auth(secret);
                    if p.id == "github-copilot" {
                        req = req
                            .header("Copilot-Integration-Id", "vscode-chat")
                            .header("Editor-Version", "vscode/1.96.0");
                    }
                }
            }
        }
        req
    }

    fn resolve_azure_api_version(&self) -> String {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(get_app_setting(conn, "azureApiVersion")
                .and_then(|v| v.as_str().map(String::from))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "2024-10-21".to_string()))
        })
        .unwrap_or_else(|_| "2024-10-21".to_string())
    }

    pub async fn test_connection_for_provider(&self, p: &ProviderRecord) -> Result<Value, String> {
        if p.api_type == "acp" {
            return Ok(json!({ "isOk": true, "errorMsg": Value::Null }));
        }
        let base = p.base_url.trim_end_matches('/');
        if base.is_empty() && p.api_type != "aws-bedrock" {
            return Ok(json!({ "isOk": false, "errorMsg": "Provider baseUrl is empty" }));
        }
        if p.api_type == "aws-bedrock" {
            let cred = p.extra.get("credential").unwrap_or(&p.extra);
            let region = cred
                .get("region")
                .and_then(Value::as_str)
                .unwrap_or("us-east-1");
            let ak = cred.get("accessKeyId").and_then(Value::as_str).unwrap_or("");
            let sk = cred
                .get("secretAccessKey")
                .and_then(Value::as_str)
                .unwrap_or("");
            if ak.is_empty() || sk.is_empty() {
                return Ok(json!({ "isOk": false, "errorMsg": "Missing AWS Bedrock credentials" }));
            }
            let url = format!("https://bedrock.{region}.amazonaws.com/foundation-models");
            let headers = sign_aws_sigv4("GET", &url, region, "bedrock", ak, sk, None, b"")?;
            let client = self.ctx.http_client(20);
            let mut req = client.get(&url);
            for (k, v) in headers {
                req = req.header(k, v);
            }
            return match req.send().await {
                Ok(r) if r.status().is_success() => Ok(json!({ "isOk": true, "errorMsg": Value::Null })),
                Ok(r) => Ok(json!({ "isOk": false, "errorMsg": format!("HTTP {}", r.status().as_u16()) })),
                Err(e) => Ok(json!({ "isOk": false, "errorMsg": e.to_string() })),
            };
        }
        let secret = match self.resolve_outbound_bearer(p).await {
            Ok(s) => s,
            Err(e) => return Ok(json!({ "isOk": false, "errorMsg": e })),
        };
        let probe_url = match p.api_type.as_str() {
            "ollama" => format!("{base}/api/tags"),
            "anthropic" => {
                if base.ends_with("/v1") {
                    format!("{base}/models")
                } else {
                    format!("{base}/v1/models")
                }
            }
            "gemini" => format!("{}/models?key={secret}", Self::normalized_gemini_base(base)),
            "azure-openai" => format!(
                "{base}/openai/models?api-version={}",
                self.resolve_azure_api_version()
            ),
            _ => format!("{base}/models"),
        };
        let req = self.build_provider_request(p, &secret, &probe_url);
        match req.send().await {
            Ok(resp) if resp.status().is_success() => {
                Ok(json!({ "isOk": true, "errorMsg": Value::Null }))
            }
            Ok(resp) => Ok(json!({
                "isOk": false,
                "errorMsg": format!("HTTP {}", resp.status().as_u16()),
            })),
            Err(e) => Ok(json!({ "isOk": false, "errorMsg": e.to_string() })),
        }
    }

    pub async fn test_connection(&self, provider_id: &str) -> Result<Value, String> {
        let Some(p) = self.get_provider(provider_id)? else {
            return Ok(json!({ "isOk": false, "errorMsg": format!("Provider not found: {provider_id}") }));
        };
        self.test_connection_for_provider(&p).await
    }

    pub async fn refresh_remote_models(&self, provider_id: &str) -> Result<Vec<Value>, String> {
        let Some(p) = self.get_provider(provider_id)? else {
            return Err(format!("Provider not found: {provider_id}"));
        };
        let base = p.base_url.trim_end_matches('/');
        if base.is_empty() {
            return Ok(Vec::new());
        }
        let secret = self.resolve_outbound_bearer(&p).await?;
        let url = match p.api_type.as_str() {
            "ollama" => format!("{base}/api/tags"),
            "anthropic" => {
                if base.ends_with("/v1") {
                    format!("{base}/models")
                } else {
                    format!("{base}/v1/models")
                }
            }
            "gemini" => format!("{}/models?key={secret}", Self::normalized_gemini_base(base)),
            "azure-openai" => format!(
                "{base}/openai/models?api-version={}",
                self.resolve_azure_api_version()
            ),
            _ => format!("{base}/models"),
        };
        let resp = self
            .build_provider_request(&p, &secret, &url)
            .send()
            .await
            .map_err(|e| format!("fetch models failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("fetch models HTTP {}", resp.status().as_u16()));
        }
        let body: Value = resp
            .json()
            .await
            .map_err(|e| format!("invalid models json: {e}"))?;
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
        self.ctx.emit(
            "models.changed",
            json!({ "providerId": provider_id }),
        );
        self.ctx.emit(
            "providers.catalog.changed",
            json!({ "providerId": provider_id }),
        );
        Ok(self.list_models_for_provider(provider_id)?.0)
    }

    fn build_catalog_snapshot(&self, provider_id: &str) -> Result<Value, String> {
        let (pm, cm) = self.list_models_for_provider(provider_id)?;
        let mut models = pm;
        if models.is_empty() {
            models = self.db_models_for_provider(provider_id);
        }
        models.extend(cm);
        let (revision, fetched_at, source, last_error_code) =
            with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let row: Option<(i64, Option<i64>, Option<String>, Option<String>)> = conn
                    .query_row(
                        "SELECT revision, fetched_at, source, last_error_code FROM provider_catalog_state WHERE provider_id = ?1",
                        params![provider_id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                Ok(row.unwrap_or((1, None, Some("provider-db".into()), None)))
            })?;
        let status = if last_error_code.is_some() {
            "error"
        } else if fetched_at.is_some() {
            "fresh"
        } else {
            "unknown"
        };
        let valid_source = match source.as_deref() {
            Some("remote" | "provider-db" | "config" | "runtime" | "ollama" | "acp") => {
                source.unwrap()
            }
            _ => "provider-db".to_string(),
        };
        Ok(json!({
            "providerId": provider_id,
            "revision": revision.max(0),
            "status": status,
            "fetchedAt": fetched_at,
            "source": valid_source,
            "lastErrorCode": last_error_code,
            "models": models,
        }))
    }

    fn read_model_config_raw(&self, pid: &str, mid: &str) -> Result<Option<Value>, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let ck = format!("{pid}::{mid}");
            let stored: Option<String> = conn
                .query_row(
                    "SELECT config_json FROM model_configs WHERE (provider_id = ?1 AND model_id = ?2) OR cache_key = ?3 ORDER BY updated_at DESC LIMIT 1",
                    params![pid, mid, ck],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some(raw) = stored else {
                return Ok(None);
            };
            let parsed: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
            // Unwrap Electron `IModelConfig` envelope `{ id, providerId, config, source }` if present
            if let Some(inner) = parsed.get("config").filter(|v| v.is_object()) {
                Ok(Some(inner.clone()))
            } else {
                Ok(Some(parsed))
            }
        })
    }

    pub async fn handle_route(&self, route: &str, input: &Value) -> Option<Result<Value, String>> {
        match route {
            "providers.list" => Some(self.list_providers_raw().map(|ps| {
                json!({ "providers": ps.iter().map(|p| self.provider_to_json(p)).collect::<Vec<_>>() })
            })),
            "providers.listSummaries" => Some(self.list_providers_raw().map(|ps| {
                json!({ "providers": ps.iter().map(|p| self.provider_to_summary_json(p)).collect::<Vec<_>>() })
            })),
            "providers.listDefaults" => Some(self.list_providers_raw().map(|ps| {
                let db = self.load_provider_db();
                let items: Vec<Value> = ps
                    .iter()
                    .filter(|p| !p.custom)
                    .map(|p| {
                        let mut v = self.provider_to_json(p);
                        let has_db = db.providers.contains_key(&p.id)
                            || db.providers.contains_key(self.resolve_db_provider_id(&p.id));
                        v["usesProviderDb"] = json!(has_db);
                        v
                    })
                    .collect();
                json!({ "providers": items })
            })),
            "providers.listPublic" => {
                let enabled_only = input
                    .get("enabledOnly")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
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
                let created = self.upsert_provider(
                    &json!({
                        "name": input.get("name").and_then(Value::as_str).unwrap_or("Custom Provider"),
                        "apiType": input.get("apiType").and_then(Value::as_str).unwrap_or("openai-compatible"),
                        "baseUrl": input.get("baseUrl").and_then(Value::as_str).unwrap_or(""),
                        "enable": input.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                        "custom": true,
                    }),
                    None,
                )?;
                let id = created.get("id").and_then(Value::as_str).unwrap_or("");
                let p = self
                    .get_provider(id)?
                    .ok_or_else(|| "provider missing".to_string())?;
                Ok(json!({ "provider": self.provider_to_public_json(&p, false)? }))
            })()),
            "providers.updatePublic" => Some((|| {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let existing = self
                    .get_provider(pid)?
                    .ok_or_else(|| format!("provider not found: {pid}"))?;
                let updates = input.get("updates").cloned().unwrap_or_else(|| json!({}));
                let mut merged = json!({
                    "id": existing.id,
                    "name": updates.get("name").and_then(Value::as_str).unwrap_or(&existing.name),
                    "apiType": updates.get("apiType").and_then(Value::as_str).unwrap_or(&existing.api_type),
                    "baseUrl": updates.get("baseUrl").and_then(Value::as_str).unwrap_or(&existing.base_url),
                    "enable": updates.get("enabled").and_then(Value::as_bool).unwrap_or(existing.enable),
                    "custom": existing.custom,
                });
                if let Some(m) = merged.as_object_mut() {
                    m.remove("apiKey");
                }
                let _ = self.upsert_provider(&merged, Some(MASKED_API_KEY))?;
                let p = self
                    .get_provider(pid)?
                    .ok_or_else(|| "provider missing".to_string())?;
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
                    encrypt_secret(self.ctx.master_key.as_ref(), raw)
                } else {
                    String::new()
                };
                let changed = with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    conn.execute(
                        "UPDATE providers SET api_key = ?1, updated_at = ?2 WHERE id = ?3",
                        params![enc, now_ms(), pid],
                    )
                    .map_err(|e| e.to_string())
                })?;
                if changed == 0 {
                    return Err(format!("provider not found: {pid}"));
                }
                self.ctx
                    .emit("providers.changed", json!({ "providerIds": [pid] }));
                Ok(json!({
                    "providerId": pid,
                    "action": action,
                    "kind": "api-key",
                    "storedApiKeyConfigured": action == "set" && !enc.is_empty(),
                }))
            })()),
            "providers.setById" | "providers.add" => {
                let mut prov = input.get("provider").unwrap_or(input).clone();
                if let Some(pid) = input.get("providerId").and_then(Value::as_str) {
                    if let Some(m) = prov.as_object_mut() {
                        m.insert("id".into(), json!(pid));
                    }
                }
                Some(self.upsert_provider(&prov, None).map(|p| json!({ "provider": p })))
            }
            "providers.update" => Some((|| {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let existing = self
                    .get_provider(pid)?
                    .ok_or_else(|| format!("provider not found: {pid}"))?;
                let updates = input.get("updates").cloned().unwrap_or_else(|| json!({}));
                let mut base = self.provider_to_json(&existing);
                if let (Some(bm), Some(um)) = (base.as_object_mut(), updates.as_object()) {
                    for (k, v) in um {
                        bm.insert(k.clone(), v.clone());
                    }
                }
                let explicit_key = updates
                    .get("apiKey")
                    .and_then(Value::as_str)
                    .or(Some(MASKED_API_KEY));
                let updated = self.upsert_provider(&base, explicit_key)?;
                Ok(json!({
                    "provider": updated,
                    "requiresRebuild": updates.get("baseUrl").is_some() || updates.get("apiKey").is_some(),
                }))
            })()),
            "providers.validateDraft" => {
                let prov = input.get("provider").cloned().unwrap_or_else(|| json!({}));
                let rec = ProviderRecord {
                    id: prov.get("id").and_then(Value::as_str).unwrap_or("draft").into(),
                    name: prov.get("name").and_then(Value::as_str).unwrap_or("Draft").into(),
                    api_type: prov.get("apiType").and_then(Value::as_str).unwrap_or("openai-compatible").into(),
                    api_key: prov.get("apiKey").and_then(Value::as_str).unwrap_or("").into(),
                    base_url: prov.get("baseUrl").and_then(Value::as_str).unwrap_or("").into(),
                    enable: true,
                    custom: true,
                    capability_provider_id: None,
                    custom_headers: prov
                        .get("customHeaders")
                        .and_then(|v| serde_json::from_value(v.clone()).ok())
                        .unwrap_or_default(),
                    extra: prov,
                };
                Some(async move {
                    let check = self.test_connection_for_provider(&rec).await?;
                    Ok(json!({
                        "isOk": check.get("isOk").and_then(Value::as_bool).unwrap_or(false),
                        "errorMsg": check.get("errorMsg").cloned().unwrap_or(Value::Null),
                        "models": [],
                    }))
                }.await)
            }
            "providers.remove" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let changes = conn
                        .execute("DELETE FROM providers WHERE id = ?1 AND custom = 1", params![pid])
                        .map_err(|e| e.to_string())?;
                    if changes > 0 {
                        let _ = conn.execute("DELETE FROM provider_models WHERE provider_id = ?1", params![pid]);
                        let _ = conn.execute("DELETE FROM model_status WHERE provider_id = ?1", params![pid]);
                        let _ = conn.execute("DELETE FROM model_configs WHERE provider_id = ?1", params![pid]);
                        let _ = conn.execute("DELETE FROM provider_catalog_state WHERE provider_id = ?1", params![pid]);
                        self.ctx.emit("providers.changed", json!({ "providerIds": [pid] }));
                    }
                    Ok(json!({ "removed": changes > 0 }))
                }))
            }
            "providers.reorder" => {
                let ids: Vec<String> = input
                    .get("providers")
                    .and_then(Value::as_array)
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.get("id").and_then(Value::as_str).or_else(|| v.as_str()))
                            .map(String::from)
                            .collect()
                    })
                    .or_else(|| {
                        input.get("providerIds").and_then(Value::as_array).map(|a| {
                            a.iter().filter_map(Value::as_str).map(String::from).collect()
                        })
                    })
                    .unwrap_or_default();
                Some((|| {
                    with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        for (idx, id) in ids.iter().enumerate() {
                            let _ = conn.execute(
                                "UPDATE providers SET sort_order = ?1, updated_at = ?2 WHERE id = ?3",
                                params![idx as i64, now_ms(), id],
                            );
                        }
                        Ok(())
                    })?;
                    self.ctx.emit("providers.changed", json!({ "providerIds": ids }));
                    let ps = self.list_providers_raw()?;
                    Ok(json!({
                        "providers": ps.iter().map(|p| self.provider_to_json(p)).collect::<Vec<_>>()
                    }))
                })())
            }
            "providers.getRateLimitStatus" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                Some((|| {
                    let p = self.get_provider(pid)?;
                    let rl = p.as_ref().and_then(|x| x.extra.get("rateLimit"));
                    let enabled = rl.and_then(|x| x.get("enabled")).and_then(Value::as_bool).unwrap_or(false);
                    let qps = rl.and_then(|x| x.get("qpsLimit")).and_then(Value::as_f64).unwrap_or(10.0);
                    Ok(json!({
                        "status": {
                            "config": { "enabled": enabled, "qpsLimit": qps },
                            "currentQps": 0,
                            "queueLength": 0,
                            "lastRequestTime": 0,
                        }
                    }))
                })())
            }
            "providers.updateRateLimit" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let enabled = input.get("enabled").and_then(Value::as_bool).unwrap_or(false);
                let qps = input.get("qpsLimit").and_then(Value::as_f64).unwrap_or(10.0).max(0.1);
                Some((|| {
                    let cfg = json!({ "enabled": enabled, "qpsLimit": qps });
                    if let Some(existing) = self.get_provider(pid)? {
                        let mut view = self.provider_to_json(&existing);
                        view["rateLimit"] = cfg.clone();
                        view["rateLimitConfig"] = cfg.clone();
                        let _ = self.upsert_provider(&view, Some(MASKED_API_KEY))?;
                    }
                    self.ctx.emit(
                        "providers.rateLimit.configUpdated",
                        json!({ "providerId": pid, "config": cfg }),
                    );
                    Ok(json!({ "config": cfg }))
                })())
            }
            "providers.getKeyStatus" => Some(Ok(json!({ "status": Value::Null }))),
            "providers.getEmbeddingDimensions" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let mid = input.get("modelId").and_then(Value::as_str).unwrap_or("");
                let dims = if mid.contains("3-large") { 3072 } else if mid.contains("3-small") || mid.contains("ada") { 1536 } else { 1024 };
                Some(Ok(json!({
                    "result": {
                        "data": {
                            "providerId": pid,
                            "modelId": mid,
                            "dimensions": dims,
                            "normalized": true,
                        }
                    }
                })))
            }
            "providers.syncModelScopeMcpServers" => Some(Ok(json!({
                "result": {
                    "syncedCount": 0,
                    "addedCount": 0,
                    "updatedCount": 0,
                    "skippedCount": 0,
                    "servers": [],
                }
            }))),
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
            "providers.refreshModels" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                Some(Ok(json!({ "refreshed": self.refresh_remote_models(pid).await.is_ok() })))
            }
            "providers.catalog.get" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                Some(self.build_catalog_snapshot(pid).map(|c| json!({ "catalog": c })))
            }
            "providers.catalog.list" => {
                let filter_ids: Option<Vec<String>> = input
                    .get("providerIds")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect());
                Some((|| {
                    let ids: Vec<String> = match filter_ids {
                        Some(v) => v,
                        None => self
                            .list_providers_raw()?
                            .into_iter()
                            .map(|p| p.id)
                            .collect(),
                    };
                    let mut catalogs = Vec::new();
                    for pid in ids {
                        if let Ok(snap) = self.build_catalog_snapshot(&pid) {
                            catalogs.push(snap);
                        }
                    }
                    Ok(json!({ "catalogs": catalogs }))
                })())
            }
            "providers.catalog.refresh" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                Some(async move {
                    let res = self.refresh_remote_models(pid).await;
                    let catalog = self.build_catalog_snapshot(pid)?;
                    let rev = catalog.get("revision").and_then(Value::as_i64).unwrap_or(1);
                    let fetched = catalog.get("fetchedAt").cloned().unwrap_or(Value::Null);
                    Ok(json!({
                        "result": {
                            "providerId": pid,
                            "status": if res.is_ok() { "ok" } else { "failed" },
                            "revision": rev,
                            "fetchedAt": fetched,
                            "added": [],
                            "removed": [],
                            "errorCode": if res.is_ok() { Value::Null } else { json!("network") },
                        },
                        "catalog": catalog,
                    }))
                }.await)
            }
            "providers.catalog.ensureFresh" => Some(Ok(json!({ "scheduled": false }))),
            "providers.listOllamaModels" | "providers.listOllamaRunningModels" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("ollama");
                let running = route == "providers.listOllamaRunningModels";
                Some(async move {
                    let base = self
                        .get_provider(pid)?
                        .map(|p| p.base_url)
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "http://localhost:11434".into());
                    let endpoint = if running { "/api/ps" } else { "/api/tags" };
                    let url = format!("{}{endpoint}", base.trim_end_matches('/'));
                    let client = self.ctx.http_client(10);
                    let models = match client.get(&url).send().await {
                        Ok(r) if r.status().is_success() => r
                            .json::<Value>()
                            .await
                            .ok()
                            .and_then(|v| v.get("models").and_then(Value::as_array).cloned())
                            .unwrap_or_default(),
                        _ => Vec::new(),
                    };
                    Ok(json!({ "models": models }))
                }.await)
            }
            "providers.pullOllamaModel" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("ollama");
                let model_name = input.get("modelName").and_then(Value::as_str).unwrap_or("");
                Some(async move {
                    let base = self
                        .get_provider(pid)?
                        .map(|p| p.base_url)
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "http://localhost:11434".into());
                    let url = format!("{}/api/pull", base.trim_end_matches('/'));
                    let client = self.ctx.http_client(300);
                    let resp = client
                        .post(&url)
                        .json(&json!({ "name": model_name, "stream": false }))
                        .send()
                        .await;
                    let ok = resp.as_ref().is_ok_and(|r| r.status().is_success());
                    self.ctx.emit(
                        "providers.ollama.pull.progress",
                        json!({
                            "providerId": pid,
                            "modelName": model_name,
                            "status": if ok { "success" } else { "error" },
                            "completed": if ok { 100 } else { 0 },
                            "total": 100,
                        }),
                    );
                    Ok(json!({ "success": ok }))
                }.await)
            }
            "providers.import.scan" => {
                let session_id = uuid::Uuid::new_v4().to_string();
                Some(Ok(json!({
                    "sessionId": session_id,
                    "sourceOrder": [],
                    "sources": [],
                    "providers": [],
                })))
            }
            "providers.import.apply" => Some(Ok(json!({
                "summary": {
                    "imported": 0,
                    "created": 0,
                    "updated": 0,
                    "skipped": 0,
                    "overwritten": 0,
                    "models": 0,
                },
                "results": [],
            }))),
            "providers.runAcpDebugAction" => Some(Ok(json!({
                "result": {
                    "status": "error",
                    "error": "ACP debug action requires an active ACP agent runtime",
                    "events": [],
                }
            }))),
            "providers.warmupAcpProcess" => Some(Ok(json!({ "warmedUp": false }))),
            "providers.getAcpProcessConfigOptions" => Some(Ok(json!({ "state": Value::Null }))),

            // === Models ===
            "models.getProviderCatalog" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                Some((|| {
                    let (pm, cm) = self.list_models_for_provider(pid)?;
                    let db_models = self.db_models_for_provider(pid);
                    let status_map = self.load_model_status_map(pid)?;
                    Ok(json!({
                        "catalog": {
                            "providerModels": pm,
                            "customModels": cm,
                            "dbProviderModels": db_models,
                            "modelStatusMap": status_map,
                        }
                    }))
                })())
            }
            "models.listRuntime" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                Some((|| {
                    let (mut pm, cm) = self.list_models_for_provider(pid)?;
                    if pm.is_empty() {
                        let status_map = self.load_model_status_map(pid)?;
                        for mut m in self.db_models_for_provider(pid) {
                            let mid = m.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                            if status_map.get(&mid).copied().unwrap_or(false) {
                                m["enabled"] = json!(true);
                                pm.push(m);
                            }
                        }
                    }
                    pm.extend(cm);
                    let enabled: Vec<Value> = pm
                        .into_iter()
                        .filter(|m| m.get("enabled").and_then(Value::as_bool).unwrap_or(false))
                        .collect();
                    Ok(json!({ "models": enabled }))
                })())
            }
            "models.setStatus" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let mid = input.get("modelId").and_then(Value::as_str).unwrap_or("");
                let enabled = input.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                let key = format!("model_status_v2_{pid}|{mid}");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let _ = conn.execute(
                        "DELETE FROM model_status WHERE provider_id = ?1 AND model_id = ?2",
                        params![pid, mid],
                    );
                    conn.execute(
                        "INSERT INTO model_status (status_key, provider_id, model_id, enabled, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![key, pid, mid, if enabled { 1 } else { 0 }, now_ms()],
                    )
                    .map_err(|e| e.to_string())?;
                    self.ctx.emit(
                        "models.status.changed",
                        json!({ "providerId": pid, "modelId": mid, "enabled": enabled }),
                    );
                    Ok(json!({ "providerId": pid, "modelId": mid, "enabled": enabled }))
                }))
            }
            "models.setBatchStatus" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let updates = input
                    .get("updates")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let now = now_ms();
                    let mut results = Vec::new();
                    for u in &updates {
                        let mid = u.get("modelId").and_then(Value::as_str).unwrap_or("");
                        let enabled = u.get("enabled").and_then(Value::as_bool).unwrap_or(true);
                        if mid.is_empty() {
                            continue;
                        }
                        let _ = conn.execute(
                            "DELETE FROM model_status WHERE provider_id = ?1 AND model_id = ?2",
                            params![pid, mid],
                        );
                        let key = format!("model_status_v2_{pid}|{mid}");
                        let _ = conn.execute(
                            "INSERT INTO model_status (status_key, provider_id, model_id, enabled, updated_at)
                             VALUES (?1, ?2, ?3, ?4, ?5)",
                            params![key, pid, mid, if enabled { 1 } else { 0 }, now],
                        );
                        results.push(json!({ "modelId": mid, "enabled": enabled }));
                    }
                    self.ctx.emit(
                        "models.batchStatus.changed",
                        json!({ "providerId": pid, "results": results }),
                    );
                    Ok(json!({ "results": results }))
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
                        let envelope = json!({ "id": mid, "providerId": pid, "config": cfg, "source": "user" });
                        let _ = conn.execute(
                            "INSERT INTO model_configs (cache_key, provider_id, model_id, source, config_json, created_at, updated_at)
                             VALUES (?1, ?2, ?3, 'user', ?4, ?5, ?5)
                             ON CONFLICT(cache_key) DO UPDATE SET config_json = excluded.config_json, updated_at = excluded.updated_at",
                            params![ck, pid, mid, envelope.to_string(), now],
                        );
                    }
                    self.ctx.emit("models.changed", json!({ "providerId": pid }));
                    Ok(json!({ "model": saved }))
                }))
            }
            "models.updateCustom" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let mid = input.get("modelId").and_then(Value::as_str).unwrap_or("");
                let updates = input.get("updates").cloned().unwrap_or_else(|| json!({}));
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let existing: Option<String> = conn
                        .query_row(
                            "SELECT model_json FROM provider_models WHERE provider_id = ?1 AND model_id = ?2 AND source = 'custom'",
                            params![pid, mid],
                            |r| r.get(0),
                        )
                        .optional()
                        .map_err(|e| e.to_string())?;
                    let Some(raw) = existing else {
                        return Ok(json!({ "updated": false }));
                    };
                    let mut merged: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
                    if let (Some(bm), Some(um)) = (merged.as_object_mut(), updates.as_object()) {
                        for (k, v) in um {
                            bm.insert(k.clone(), v.clone());
                        }
                    }
                    let name = merged.get("name").and_then(Value::as_str).unwrap_or(mid).to_string();
                    conn.execute(
                        "UPDATE provider_models SET name = ?1, model_json = ?2, updated_at = ?3 WHERE provider_id = ?4 AND model_id = ?5 AND source = 'custom'",
                        params![name, merged.to_string(), now_ms(), pid, mid],
                    )
                    .map_err(|e| e.to_string())?;
                    self.ctx.emit("models.changed", json!({ "providerId": pid }));
                    Ok(json!({ "updated": true }))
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
                    if changes > 0 {
                        self.ctx.emit("models.changed", json!({ "providerId": pid }));
                    }
                    Ok(json!({ "removed": changes > 0 }))
                }))
            }
            "models.getConfig" | "models.getPublicConfig" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let mid = input.get("modelId").and_then(Value::as_str).unwrap_or("");
                let caps = self.resolve_model_capabilities(pid, mid);
                Some((|| {
                    let mut config = self
                        .read_model_config_raw(pid, mid)?
                        .unwrap_or_else(|| {
                            json!({
                                "maxTokens": caps.max_tokens.max(1),
                                "contextLength": caps.context_length.max(1),
                                "temperature": 0.6,
                                "vision": caps.vision,
                                "functionCall": caps.function_call,
                                "reasoning": caps.reasoning,
                                "enableSearch": caps.enable_search,
                                "type": caps.model_type,
                                "isUserDefined": false,
                            })
                        });
                    if route == "models.getPublicConfig" {
                        if let Some(m) = config.as_object_mut() {
                            m.remove("conversationId");
                            m.remove("ownedBy");
                        }
                    }
                    Ok(json!({ "config": config }))
                })())
            }
            "models.setConfig" | "models.setPublicConfig" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let mid = input.get("modelId").and_then(Value::as_str).unwrap_or("");
                let mut cfg = input.get("config").cloned().unwrap_or_else(|| json!({}));
                if let Some(m) = cfg.as_object_mut() {
                    m.insert("isUserDefined".into(), json!(true));
                }
                let ck = format!("{pid}::{mid}");
                let envelope = json!({ "id": mid, "providerId": pid, "config": cfg, "source": "user" });
                let now = now_ms();
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    conn.execute(
                        "INSERT INTO model_configs (cache_key, provider_id, model_id, source, config_json, created_at, updated_at)
                         VALUES (?1, ?2, ?3, 'user', ?4, ?5, ?5)
                         ON CONFLICT(cache_key) DO UPDATE SET config_json = excluded.config_json, source = 'user', updated_at = excluded.updated_at",
                        params![ck, pid, mid, envelope.to_string(), now],
                    )
                    .map_err(|e| e.to_string())?;
                    self.ctx.emit(
                        "models.config.changed",
                        json!({ "providerId": pid, "modelId": mid, "config": cfg }),
                    );
                    Ok(json!({ "config": cfg }))
                }))
            }
            "models.resetConfig" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let mid = input.get("modelId").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let changes = conn
                        .execute(
                            "DELETE FROM model_configs WHERE (provider_id = ?1 AND model_id = ?2) OR cache_key = ?3",
                            params![pid, mid, format!("{pid}::{mid}")],
                        )
                        .map_err(|e| e.to_string())?;
                    Ok(json!({ "reset": changes > 0 }))
                }))
            }
            "models.getProviderConfigs" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let mut stmt = conn
                        .prepare("SELECT model_id, config_json FROM model_configs WHERE provider_id = ?1")
                        .map_err(|e| e.to_string())?;
                    let rows = stmt
                        .query_map(params![pid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                        .map_err(|e| e.to_string())?;
                    let mut configs = Vec::new();
                    for (mid, raw) in rows.flatten() {
                        let parsed: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
                        let cfg = parsed.get("config").cloned().unwrap_or(parsed);
                        configs.push(json!({ "modelId": mid, "config": cfg }));
                    }
                    Ok(json!({ "configs": configs }))
                }))
            }
            "models.hasUserConfig" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let mid = input.get("modelId").and_then(Value::as_str).unwrap_or("");
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let exists: bool = conn
                        .query_row(
                            "SELECT 1 FROM model_configs WHERE ((provider_id = ?1 AND model_id = ?2) OR cache_key = ?3) AND COALESCE(source, 'user') = 'user' LIMIT 1",
                            params![pid, mid, format!("{pid}::{mid}")],
                            |_| Ok(true),
                        )
                        .optional()
                        .map_err(|e| e.to_string())?
                        .unwrap_or(false);
                    Ok(json!({ "hasConfig": exists }))
                }))
            }
            "models.exportConfigs" => Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let mut stmt = conn
                    .prepare("SELECT cache_key, provider_id, model_id, source, config_json FROM model_configs")
                    .map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, Option<String>>(3)?,
                            r.get::<_, String>(4)?,
                        ))
                    })
                    .map_err(|e| e.to_string())?;
                let mut map = Map::new();
                for (ck, pid, mid, src, raw) in rows.flatten() {
                    if mid.is_empty() {
                        continue;
                    }
                    let parsed: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
                    let cfg = parsed.get("config").cloned().unwrap_or(parsed);
                    map.insert(
                        ck,
                        json!({
                            "id": mid,
                            "providerId": pid,
                            "config": cfg,
                            "source": src.unwrap_or_else(|| "user".into()),
                        }),
                    );
                }
                Ok(json!({ "configs": Value::Object(map) }))
            })),
            "models.importConfigs" => {
                let overwrite = input.get("overwrite").and_then(Value::as_bool).unwrap_or(false);
                let configs = input.get("configs").and_then(Value::as_object).cloned().unwrap_or_default();
                let now = now_ms();
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    for (ck, entry) in configs {
                        let pid = entry.get("providerId").and_then(Value::as_str).unwrap_or("");
                        let mid = entry.get("id").and_then(Value::as_str).unwrap_or("");
                        let src = entry.get("source").and_then(Value::as_str).unwrap_or("user");
                        let sql = if overwrite {
                            "INSERT INTO model_configs (cache_key, provider_id, model_id, source, config_json, created_at, updated_at)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)
                             ON CONFLICT(cache_key) DO UPDATE SET config_json=excluded.config_json, source=excluded.source, updated_at=excluded.updated_at"
                        } else {
                            "INSERT OR IGNORE INTO model_configs (cache_key, provider_id, model_id, source, config_json, created_at, updated_at)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)"
                        };
                        let _ = conn.execute(sql, params![ck, pid, mid, src, entry.to_string(), now]);
                    }
                    Ok(json!({ "imported": true, "overwrite": overwrite }))
                }))
            }
            "models.getCapabilities" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let mid = input.get("modelId").and_then(Value::as_str).unwrap_or("");
                Some(Ok(json!({
                    "capabilities": self.build_full_model_capabilities_json(pid, mid)
                })))
            }
            "models.transcribeAudio" => Some(Err("Audio transcription requires an audio-capable provider endpoint".into())),
            _ => None,
        }
    }
}

fn normalize_model_type(raw: &str) -> &'static str {
    match raw {
        "embedding" => "embedding",
        "rerank" => "rerank",
        "imageGeneration" | "image" => "imageGeneration",
        "videoGeneration" | "video" => "videoGeneration",
        "tts" | "speech" => "tts",
        "judgment" => "judgment",
        _ => "chat",
    }
}
