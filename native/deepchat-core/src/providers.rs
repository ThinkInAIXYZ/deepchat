use crate::oauth::{OAuthManager, sign_aws_sigv4};
use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{
    decrypt_secret, encrypt_secret, get_app_setting, now_ms, with_main_db,
};
use chrono::DateTime;
use deepchat_storage::StorageRuntime;
use regex::Regex;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;
use url::Url;

const MASKED_API_KEY: &str = "********";
const PROVIDER_DB_REMOTE_URL: &str =
    "https://raw.githubusercontent.com/ThinkInAIXYZ/PublicProviderConf/refs/heads/dev/dist/all.json";
const MAX_PROVIDER_DB_PAYLOAD_BYTES: usize = 16 * 1024 * 1024;
const PROVIDER_DB_SCHEMA_VERSION: u64 = 2;
const MAX_PROVIDER_REDIRECTS: usize = 20;

pub const DEFAULT_MODEL_CONTEXT_LENGTH: u64 = 1_000_000;
pub const DEFAULT_MODEL_MAX_TOKENS: u64 = 32_000;
pub const DERIVED_MODEL_MAX_TOKENS_CAP: u64 = 32_000;

const GUTSVERSE_MODEL_ALLOWLIST: &[&str] = &[
    "deepseek-v4-flash",
    "deepseek-v4-pro",
    "deepseek-v4.1-flash",
    "deepseek-v4.1-flash-1214",
    "glm-5.3",
    "glm-5.3-flash",
    "glm-5.4",
    "kimi-k3",
    "kimi-k3.1-pro",
    "minimax-m3.1-flash",
];

const API_KEY_REQUIRED_PRESET_IDS: &[&str] = &[
    "fluence",
    "beatapi",
    "gutsverse",
    "ainestra",
    "xindu",
    "scenepond",
];

const NO_EMBEDDING_PRESET_IDS: &[&str] = &[
    "dory2-metal",
    "openllm",
    "fluence",
    "beatapi",
    "gutsverse",
    "ainestra",
    "xindu",
    "scenepond",
];

const CROSS_ORIGIN_SENSITIVE_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "api-key",
    "x-api-key",
    "x-goog-api-key",
    "cookie",
    "host",
];

#[derive(Debug, Clone, Copy)]
struct BuiltinProviderWebsites {
    official: &'static str,
    api_key: &'static str,
    docs: &'static str,
    models: &'static str,
    default_base_url: &'static str,
}

#[derive(Debug, Clone, Copy)]
struct BuiltinProviderPreset {
    id: &'static str,
    name: &'static str,
    api_type: &'static str,
    base_url: &'static str,
    websites: Option<BuiltinProviderWebsites>,
}

const ATLASCLOUD_WEBSITES: BuiltinProviderWebsites = BuiltinProviderWebsites {
    official: "https://atlascloud.ai/?utm_source=github&utm_medium=link&utm_campaign=deepchat",
    api_key: "https://console.atlascloud.ai/api-keys?utm_source=github&utm_medium=link&utm_campaign=deepchat",
    docs: "https://docs.atlascloud.ai/",
    models: "https://console.atlascloud.ai/models?utm_source=github&utm_medium=link&utm_campaign=deepchat",
    default_base_url: "https://api.atlascloud.ai/v1",
};

const TOKENFLUX_DEFAULT_BASE_URL: &str = "https://tokenflux.ai/v1";

const BUILTIN_PROVIDER_PRESETS: &[BuiltinProviderPreset] = &[
    BuiltinProviderPreset { id: "openai", name: "OpenAI", api_type: "openai", base_url: "https://api.openai.com/v1", websites: None },
    BuiltinProviderPreset { id: "openai-responses", name: "OpenAI Responses", api_type: "openai-responses", base_url: "https://api.openai.com/v1", websites: None },
    BuiltinProviderPreset { id: "chatgpt", name: "ChatGPT", api_type: "chatgpt", base_url: "https://api.openai.com/v1", websites: None },
    BuiltinProviderPreset { id: "anthropic", name: "Anthropic", api_type: "anthropic", base_url: "https://api.anthropic.com", websites: None },
    BuiltinProviderPreset { id: "gemini", name: "Google Gemini", api_type: "gemini", base_url: "https://generativelanguage.googleapis.com", websites: None },
    BuiltinProviderPreset { id: "deepseek", name: "DeepSeek", api_type: "deepseek", base_url: "https://api.deepseek.com/v1", websites: None },
    BuiltinProviderPreset { id: "silicon", name: "SiliconFlow", api_type: "openai-compatible", base_url: "https://api.siliconflow.cn/v1", websites: None },
    BuiltinProviderPreset { id: "openrouter", name: "OpenRouter", api_type: "openai-compatible", base_url: "https://openrouter.ai/api/v1", websites: None },
    BuiltinProviderPreset { id: "ollama", name: "Ollama", api_type: "ollama", base_url: "http://localhost:11434", websites: None },
    BuiltinProviderPreset { id: "grok", name: "xAI Grok", api_type: "openai-compatible", base_url: "https://api.x.ai/v1", websites: None },
    BuiltinProviderPreset { id: "aws-bedrock", name: "AWS Bedrock", api_type: "aws-bedrock", base_url: "https://bedrock-runtime.us-east-1.amazonaws.com", websites: None },
    BuiltinProviderPreset { id: "azure-openai", name: "Azure OpenAI", api_type: "azure-openai", base_url: "", websites: None },
    BuiltinProviderPreset { id: "vertex", name: "Google Vertex AI", api_type: "vertex", base_url: "", websites: None },
    BuiltinProviderPreset { id: "github-copilot", name: "GitHub Copilot", api_type: "openai-compatible", base_url: "https://api.githubcopilot.com", websites: None },
    BuiltinProviderPreset { id: "new-api", name: "New API", api_type: "new-api", base_url: "", websites: None },
    BuiltinProviderPreset { id: "moonshot", name: "Moonshot", api_type: "openai-compatible", base_url: "https://api.moonshot.cn/v1", websites: None },
    BuiltinProviderPreset { id: "zhipu", name: "Zhipu AI", api_type: "openai-compatible", base_url: "https://open.bigmodel.cn/api/paas/v4", websites: None },
    BuiltinProviderPreset { id: "dashscope", name: "Alibaba DashScope", api_type: "openai-compatible", base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1", websites: None },
    BuiltinProviderPreset { id: "doubao", name: "Volcengine Doubao", api_type: "openai-compatible", base_url: "https://ark.cn-beijing.volces.com/api/v3", websites: None },
    BuiltinProviderPreset { id: "minimax", name: "MiniMax", api_type: "openai-compatible", base_url: "https://api.minimax.chat/v1", websites: None },
    BuiltinProviderPreset { id: "mistral", name: "Mistral", api_type: "openai-compatible", base_url: "https://api.mistral.ai/v1", websites: None },
    BuiltinProviderPreset { id: "groq", name: "Groq", api_type: "openai-compatible", base_url: "https://api.groq.com/openai/v1", websites: None },
    BuiltinProviderPreset { id: "together", name: "Together AI", api_type: "openai-compatible", base_url: "https://api.together.xyz/v1", websites: None },
    BuiltinProviderPreset { id: "perplexity", name: "Perplexity", api_type: "openai-compatible", base_url: "https://api.perplexity.ai", websites: None },
    BuiltinProviderPreset { id: "fireworks", name: "Fireworks AI", api_type: "openai-compatible", base_url: "https://api.fireworks.ai/inference/v1", websites: None },
    BuiltinProviderPreset { id: "poe", name: "Poe", api_type: "openai-compatible", base_url: "https://api.poe.com/v1", websites: None },
    BuiltinProviderPreset { id: "302ai", name: "302.AI", api_type: "openai-compatible", base_url: "https://api.302.ai/v1", websites: None },
    BuiltinProviderPreset { id: "aihubmix", name: "AIHubMix", api_type: "openai-compatible", base_url: "https://aihubmix.com/v1", websites: None },
    BuiltinProviderPreset { id: "modelscope", name: "ModelScope", api_type: "openai-compatible", base_url: "https://api-inference.modelscope.cn/v1", websites: None },
    BuiltinProviderPreset { id: "lmstudio", name: "LM Studio", api_type: "openai-compatible", base_url: "http://localhost:1234/v1", websites: None },
    BuiltinProviderPreset { id: "stepfun", name: "StepFun", api_type: "openai-compatible", base_url: "https://api.stepfun.com/v1", websites: None },
    BuiltinProviderPreset {
        id: "atlascloud",
        name: "Atlas Cloud",
        api_type: "openai-completions",
        base_url: "https://api.atlascloud.ai/v1",
        websites: Some(ATLASCLOUD_WEBSITES),
    },
    BuiltinProviderPreset {
        id: "tokenflux",
        name: "TokenFlux",
        api_type: "openai-completions",
        base_url: TOKENFLUX_DEFAULT_BASE_URL,
        websites: Some(BuiltinProviderWebsites {
            official: "https://tokenflux.ai/",
            api_key: "https://tokenflux.ai/dashboard/api-keys",
            docs: "https://docs.tokenflux.ai/",
            models: "https://docs.tokenflux.ai/api-reference",
            default_base_url: TOKENFLUX_DEFAULT_BASE_URL,
        }),
    },
    BuiltinProviderPreset {
        id: "dory2-metal",
        name: "dory2-metal",
        api_type: "openai-completions",
        base_url: "http://127.0.0.1:8427/v1",
        websites: Some(BuiltinProviderWebsites {
            official: "https://github.com/maralski/dory2-metal",
            api_key: "https://github.com/maralski/dory2-metal/blob/main/docs/api.md#security",
            docs: "https://github.com/maralski/dory2-metal#start",
            models: "https://github.com/maralski/dory2-metal/blob/main/docs/api.md#models-and-loops",
            default_base_url: "http://127.0.0.1:8427/v1",
        }),
    },
    BuiltinProviderPreset {
        id: "fluence",
        name: "Fluence",
        api_type: "openai-completions",
        base_url: "https://api.fluence.cloud/v1",
        websites: Some(BuiltinProviderWebsites {
            official: "https://inference.fluence.cloud",
            api_key: "https://inference.fluence.cloud/app/keys",
            docs: "https://inference.fluence.cloud/docs",
            models: "https://inference.fluence.cloud/docs#models",
            default_base_url: "https://api.fluence.cloud/v1",
        }),
    },
    BuiltinProviderPreset {
        id: "beatapi",
        name: "BeatAPI",
        api_type: "openai-completions",
        base_url: "https://api.beatapi.io/v1",
        websites: Some(BuiltinProviderWebsites {
            official: "https://beatapi.io",
            api_key: "https://beatapi.io/dashboard/apikeys",
            docs: "https://docs.beatapi.io",
            models: "https://beatapi.io/model",
            default_base_url: "https://api.beatapi.io/v1",
        }),
    },
    BuiltinProviderPreset {
        id: "gutsverse",
        name: "Guts Verse",
        api_type: "openai-completions",
        base_url: "https://api.gutsverse.com/v1",
        websites: Some(BuiltinProviderWebsites {
            official: "https://gutsverse.com",
            api_key: "https://gutsverse.com/console",
            docs: "https://gutsverse.com/docs",
            models: "https://gutsverse.com/models",
            default_base_url: "https://api.gutsverse.com/v1",
        }),
    },
    BuiltinProviderPreset {
        id: "ainestra",
        name: "Ainestra Cloud",
        api_type: "openai-completions",
        base_url: "https://api.ainestracloud.com/v1",
        websites: Some(BuiltinProviderWebsites {
            official: "https://ainestracloud.com",
            api_key: "https://api.ainestracloud.com/home",
            docs: "https://docs.ainestracloud.com",
            models: "https://ainestracloud.com/models/",
            default_base_url: "https://api.ainestracloud.com/v1",
        }),
    },
    BuiltinProviderPreset {
        id: "xindu",
        name: "Xindu",
        api_type: "openai-completions",
        base_url: "https://xindu.xyz/v1",
        websites: Some(BuiltinProviderWebsites {
            official: "https://xindu.xyz",
            api_key: "https://xindu.xyz/console/token",
            docs: "https://xindu.xyz",
            models: "https://xindu.xyz/pricing",
            default_base_url: "https://xindu.xyz/v1",
        }),
    },
    BuiltinProviderPreset {
        id: "scenepond",
        name: "Scenepond",
        api_type: "openai-completions",
        base_url: "https://open.scenepond.ai/v1",
        websites: Some(BuiltinProviderWebsites {
            official: "https://open.scenepond.ai",
            api_key: "https://open.scenepond.ai/keys",
            docs: "https://open.scenepond.ai/docs",
            models: "https://open.scenepond.ai/models",
            default_base_url: "https://open.scenepond.ai/v1",
        }),
    },
    BuiltinProviderPreset { id: "acp", name: "ACP", api_type: "acp", base_url: "", websites: None },
];

fn websites_to_json(w: BuiltinProviderWebsites) -> Value {
    json!({
        "official": w.official,
        "apiKey": w.api_key,
        "docs": w.docs,
        "models": w.models,
        "defaultBaseUrl": w.default_base_url,
    })
}

/// Only provider and catalog values are capped. Explicit user settings can exceed this limit.
pub fn resolve_derived_model_max_tokens(value: Option<u64>) -> Option<u64> {
    value.filter(|&v| v >= 1).map(|v| v.min(DERIVED_MODEL_MAX_TOKENS_CAP))
}

/// Resolves `(context_length, max_tokens)` using DeepChat defaults:
/// - Missing context defaults to `DEFAULT_MODEL_CONTEXT_LENGTH` (`1_000_000`).
/// - Missing output is derived as `max(1, min(DEFAULT_MODEL_MAX_TOKENS, context / 2))`.
/// - Explicit output (`>= 1`) is preserved without capping.
pub fn resolve_model_token_limits(context: Option<u64>, output: Option<u64>) -> (u64, u64) {
    let context_length = context
        .filter(|&v| v >= 1)
        .unwrap_or(DEFAULT_MODEL_CONTEXT_LENGTH);
    let max_tokens = match output.filter(|&v| v >= 1) {
        Some(explicit) => explicit,
        None => (context_length / 2).min(DEFAULT_MODEL_MAX_TOKENS).max(1),
    };
    (context_length, max_tokens)
}

/// Normalizes a New API gateway base URL to a `/v1` OpenAI-compatible base URL.
pub fn normalize_new_api_openai_base_url(
    provider_id: &str,
    custom: bool,
    base_url: Option<&str>,
) -> Result<String, String> {
    static VERSION_ONLY_PATH_RE: OnceLock<Regex> = OnceLock::new();
    static TRAILING_VERSION_RE: OnceLock<Regex> = OnceLock::new();

    let version_only = VERSION_ONLY_PATH_RE
        .get_or_init(|| Regex::new(r"(?i)^/(?:v1|v1beta\d*)?/*$").unwrap());
    let trailing_version = TRAILING_VERSION_RE
        .get_or_init(|| Regex::new(r"(?i)/(?:v1|v1beta\d*)$").unwrap());

    let trimmed = base_url.unwrap_or("").trim();
    if trimmed.is_empty() || version_only.is_match(trimmed) {
        if provider_id == "new-api" && !custom {
            return Ok("https://www.newapi.ai/v1".to_string());
        }
        return Err("New API gateway URL is required".to_string());
    }

    let mut parsed =
        Url::parse(trimmed).map_err(|_| "Invalid New API gateway URL".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err("Invalid New API gateway URL".to_string());
    }

    let trimmed_path = parsed.path().trim_end_matches('/');
    let prefix = trailing_version.replace(trimmed_path, "");
    parsed.set_path(&format!("{prefix}/v1"));
    Ok(parsed.to_string())
}

pub fn is_loopback_http_url(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw.trim()) else {
        return false;
    };
    if url.scheme() != "http" {
        return false;
    }
    matches!(
        url.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("localhost" | "127.0.0.1" | "[::1]" | "::1")
    )
}

pub fn is_keyless_local_provider(provider_id: &str, base_url: &str) -> bool {
    matches!(
        provider_id.trim().to_ascii_lowercase().as_str(),
        "openllm" | "rapid-mlx" | "dory2-metal" | "ollama"
    ) && is_loopback_http_url(base_url)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointFilterOutcome {
    pub include: bool,
    pub model_type: Option<&'static str>,
}

pub fn resolve_openai_catalog_endpoint_outcome(
    raw_endpoints: Option<&Value>,
    is_responses_transport: bool,
    supports_openai_embeddings: bool,
) -> EndpointFilterOutcome {
    let Some(arr) = raw_endpoints.and_then(Value::as_array) else {
        return EndpointFilterOutcome {
            include: true,
            model_type: None,
        };
    };

    let endpoints: Vec<String> = arr
        .iter()
        .filter_map(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    if endpoints.is_empty() {
        return EndpointFilterOutcome {
            include: false,
            model_type: None,
        };
    }

    let has_explicit_chat = !is_responses_transport
        && endpoints.iter().any(|e| {
            matches!(
                e.as_str(),
                "chat" | "chat-completions" | "chat_completions" | "chat/completions"
            )
        });
    let has_explicit_responses = is_responses_transport
        && endpoints.iter().any(|e| {
            matches!(
                e.as_str(),
                "openai-response" | "openai-responses" | "responses"
            )
        });

    if has_explicit_chat || has_explicit_responses {
        return EndpointFilterOutcome {
            include: true,
            model_type: None,
        };
    }

    let has_ambiguous_media = endpoints.iter().any(|e| {
        matches!(
            e.as_str(),
            "image-generation"
                | "image_generation"
                | "image"
                | "openai-image"
                | "dall-e-3"
                | "video-generation"
                | "video_generation"
                | "video"
                | "openai-video"
                | "sora-video"
                | "kling-video"
                | "jimeng-video"
        )
    });
    if endpoints.iter().any(|e| e == "openai") && !has_ambiguous_media {
        return EndpointFilterOutcome {
            include: true,
            model_type: None,
        };
    }

    if supports_openai_embeddings
        && endpoints.iter().any(|e| {
            matches!(
                e.as_str(),
                "embeddings" | "embedding" | "openai-embedding" | "openai-embeddings"
            )
        })
    {
        return EndpointFilterOutcome {
            include: true,
            model_type: Some("embedding"),
        };
    }

    EndpointFilterOutcome {
        include: false,
        model_type: None,
    }
}

fn is_html_content_type(content_type: &str) -> bool {
    static HTML_CT_RE: OnceLock<Regex> = OnceLock::new();
    let re = HTML_CT_RE
        .get_or_init(|| Regex::new(r"(?i)\b(?:text/html|application/xhtml\+xml)\b").unwrap());
    re.is_match(content_type)
}

fn is_html_payload(text: &str, content_type: &str) -> bool {
    static HTML_DOC_RE: OnceLock<Regex> = OnceLock::new();
    if is_html_content_type(content_type) {
        return true;
    }
    let re = HTML_DOC_RE
        .get_or_init(|| Regex::new(r"(?i)^\s*(?:<!doctype\s+html\b|<html[\s>])").unwrap());
    re.is_match(text)
}

pub fn format_provider_http_error_text(
    error_text: &str,
    content_type: &str,
    status: u16,
    status_reason: Option<&str>,
) -> String {
    static TITLE_RE: OnceLock<Regex> = OnceLock::new();
    static TAG_RE: OnceLock<Regex> = OnceLock::new();
    static WS_RE: OnceLock<Regex> = OnceLock::new();

    if is_html_payload(error_text, content_type) {
        let title_re = TITLE_RE.get_or_init(|| Regex::new(r"(?is)<title[^>]*>(.*?)</title>").unwrap());
        let tag_re = TAG_RE.get_or_init(|| Regex::new(r"<[^>]+>").unwrap());
        let ws_re = WS_RE.get_or_init(|| Regex::new(r"\s+").unwrap());

        if let Some(caps) = title_re.captures(error_text) {
            if let Some(m) = caps.get(1) {
                let stripped = tag_re.replace_all(m.as_str(), " ");
                let collapsed = ws_re.replace_all(&stripped, " ");
                let raw_title = collapsed.trim();
                if !raw_title.is_empty() {
                    let status_prefix = Regex::new(&format!(r"^{status}\s*[:\-–|]?\s*")).ok();
                    let cleaned = status_prefix
                        .as_ref()
                        .map(|re| re.replace(raw_title, "").trim().to_string())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| raw_title.to_string());
                    let truncated: String = cleaned.chars().take(120).collect();
                    return format!("HTTP {status}: {truncated}");
                }
            }
        }
        if let Some(reason) = status_reason.map(str::trim).filter(|s| !s.is_empty()) {
            return format!("HTTP {status}: {reason}");
        }
        return format!("Request failed with status {status}");
    }

    let trimmed = error_text.trim();
    if trimmed.is_empty() {
        format!("Request failed with status {status}")
    } else {
        trimmed.chars().take(400).collect()
    }
}

pub fn extract_gateway_error_from_payload(payload: &Value) -> Option<String> {
    let obj = payload.as_object()?;
    if let Some(err_val) = obj.get("error") {
        if !err_val.is_null() && err_val != &Value::Bool(false) {
            if let Some(s) = err_val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                return Some(s.to_string());
            }
            if let Some(err_obj) = err_val.as_object() {
                let msg = err_obj
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        err_obj
                            .get("code")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or("Provider returned an error response");
                return Some(msg.to_string());
            }
            return Some("Provider returned an error response".to_string());
        }
    }

    if obj.get("success") == Some(&Value::Bool(false)) {
        let msg = obj
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Provider returned an unsuccessful response");
        return Some(msg.to_string());
    }

    None
}

pub fn parse_provider_json_response(
    status: u16,
    status_reason: Option<&str>,
    content_type: &str,
    body_text: &str,
) -> Result<Value, String> {
    if !(200..300).contains(&status) {
        return Err(format_provider_http_error_text(
            body_text,
            content_type,
            status,
            status_reason,
        ));
    }

    let payload: Value = if is_html_content_type(content_type) {
        let trimmed = body_text.trim();
        let parsed = if trimmed.starts_with('{') || trimmed.starts_with('[') {
            serde_json::from_str::<Value>(trimmed)
                .ok()
                .filter(|v| v.is_object() || v.is_array())
        } else {
            None
        };
        parsed.ok_or_else(|| {
            "Expected JSON response from provider endpoint, but received HTML (check the API base URL)"
                .to_string()
        })?
    } else {
        match serde_json::from_str::<Value>(body_text) {
            Ok(v) => v,
            Err(_) => {
                if is_html_payload(body_text, content_type) {
                    return Err(
                        "Expected JSON response from provider endpoint, but received HTML (check the API base URL)"
                            .to_string(),
                    );
                }
                return Err(
                    "Invalid JSON response from provider endpoint (check the API base URL)"
                        .to_string(),
                );
            }
        }
    };

    if let Some(gateway_err) = extract_gateway_error_from_payload(&payload) {
        return Err(gateway_err);
    }

    Ok(payload)
}

pub fn extract_model_record_array(payload: &Value) -> Result<Vec<Value>, String> {
    if let Some(arr) = payload.as_array() {
        return Ok(arr.iter().filter(|v| v.is_object()).cloned().collect());
    }
    if let Some(obj) = payload.as_object() {
        for key in ["data", "body", "models"] {
            if let Some(arr) = obj.get(key).and_then(Value::as_array) {
                return Ok(arr.iter().filter(|v| v.is_object()).cloned().collect());
            }
        }
    }
    Err("Invalid model list JSON response: expected a models array".to_string())
}

fn parse_iso_timestamp_ms(value: Option<&Value>) -> Option<i64> {
    let raw = value?.as_str()?.trim();
    if raw.is_empty() {
        return None;
    }
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

fn should_prefer_bundled_catalog(
    bundled: Option<&Value>,
    cached: Option<&Value>,
    cache_meta_last_updated: Option<i64>,
) -> bool {
    let bundle_version = bundled.and_then(|v| parse_iso_timestamp_ms(v.get("updated_at")));
    let cache_version = cached.and_then(|v| parse_iso_timestamp_ms(v.get("updated_at")));
    let bundled_fetched_at = bundled
        .and_then(|v| v.get("fetched_at").and_then(Value::as_i64))
        .or(bundle_version)
        .unwrap_or(0);

    match (bundle_version, cache_version) {
        (Some(bv), Some(cv)) if bv != cv => bv > cv,
        _ => bundled_fetched_at > cache_meta_last_updated.or(cache_version).unwrap_or(0),
    }
}

fn should_reject_older_catalog_update(
    current_updated_at: Option<&str>,
    incoming_updated_at: Option<&str>,
) -> bool {
    let current = current_updated_at
        .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
        .map(|dt| dt.timestamp_millis());
    let incoming = incoming_updated_at
        .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
        .map(|dt| dt.timestamp_millis());
    matches!((current, incoming), (Some(c), Some(i)) if i < c)
}

fn positive_u64(val: Option<&Value>) -> Option<u64> {
    let v = val?;
    if let Some(n) = v.as_u64() {
        return (n >= 1).then_some(n);
    }
    if let Some(f) = v.as_f64() {
        if f.is_finite() && f >= 1.0 {
            return Some(f.round() as u64);
        }
    }
    None
}

fn extract_catalog_providers(raw: &Value) -> Option<(HashMap<String, Value>, Option<String>)> {
    let obj = raw.get("providers").and_then(Value::as_object)?;
    if obj.is_empty() {
        return None;
    }
    let mut map = HashMap::with_capacity(obj.len());
    for (k, v) in obj {
        map.insert(k.clone(), v.clone());
    }
    let updated_at = raw
        .get("updated_at")
        .and_then(Value::as_str)
        .filter(|s| DateTime::parse_from_rfc3339(s.trim()).is_ok())
        .map(String::from);
    Some((map, updated_at))
}

fn read_json_file(path: &Path) -> Option<Value> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str::<Value>(&raw).ok()
}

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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub derived_max_tokens: bool,
    pub model_type: String,
}

impl Default for ModelCapabilities {
    fn default() -> Self {
        Self {
            vision: false,
            function_call: true,
            reasoning: false,
            enable_search: false,
            context_length: DEFAULT_MODEL_CONTEXT_LENGTH,
            max_tokens: DEFAULT_MODEL_MAX_TOKENS,
            derived_max_tokens: true,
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
    updated_at: Option<String>,
    using_cached_file: bool,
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

    fn provider_db_dir(&self) -> std::path::PathBuf {
        self.ctx.user_data_dir.join("provider-db")
    }

    fn read_provider_db_meta(&self) -> Option<Value> {
        read_json_file(&self.provider_db_dir().join("meta.json"))
    }

    fn write_provider_db_meta(&self, meta: &Value) {
        let dir = self.provider_db_dir();
        let _ = fs::create_dir_all(&dir);
        let _ = fs::write(dir.join("meta.json"), meta.to_string());
    }

    fn load_provider_db(&self) -> Arc<ProviderDbCache> {
        if let Ok(guard) = self.provider_db.read() {
            if let Some(cache) = guard.as_ref() {
                return Arc::clone(cache);
            }
        }
        let user_cache = self.provider_db_dir().join("providers.json");
        let bundled_path = self.ctx.resolve_resource("model-db/providers.json");
        let bundled_val = bundled_path.as_deref().and_then(read_json_file);
        let cached_val = read_json_file(&user_cache);
        let meta = self.read_provider_db_meta();
        let meta_last_updated = meta
            .as_ref()
            .and_then(|m| m.get("lastUpdated").and_then(Value::as_i64));

        let prefer_bundle =
            should_prefer_bundled_catalog(bundled_val.as_ref(), cached_val.as_ref(), meta_last_updated);
        let order: [(Option<&Value>, bool); 2] = if prefer_bundle {
            [(bundled_val.as_ref(), false), (cached_val.as_ref(), true)]
        } else {
            [(cached_val.as_ref(), true), (bundled_val.as_ref(), false)]
        };

        let mut providers_map = HashMap::new();
        let mut updated_at = None;
        let mut using_cached_file = false;
        for (candidate, is_cached) in order {
            if let Some(val) = candidate {
                if let Some((map, ts)) = extract_catalog_providers(val) {
                    providers_map = map;
                    updated_at = ts;
                    using_cached_file = is_cached;
                    break;
                }
            }
        }

        let cache = Arc::new(ProviderDbCache {
            loaded_at: now_ms(),
            updated_at,
            using_cached_file,
            providers: providers_map,
        });
        if let Ok(mut guard) = self.provider_db.write() {
            *guard = Some(Arc::clone(&cache));
        }
        cache
    }

    pub async fn refresh_provider_db(&self) -> Result<Value, String> {
        self.refresh_provider_db_from_url(PROVIDER_DB_REMOTE_URL)
            .await
    }

    pub async fn refresh_provider_db_from_url(&self, url: &str) -> Result<Value, String> {
        let current_db = self.load_provider_db();
        let prev_meta = self.read_provider_db_meta();
        let prev_last_updated = prev_meta
            .as_ref()
            .and_then(|m| m.get("lastUpdated").and_then(Value::as_i64));
        let cache_dir = self.provider_db_dir();
        let _ = fs::create_dir_all(&cache_dir);
        let cache_file = cache_dir.join("providers.json");

        let client = self.ctx.http_client(30);
        let mut req = client.get(url);
        if current_db.using_cached_file {
            let schema_ok = prev_meta
                .as_ref()
                .and_then(|m| m.get("schemaVersion").and_then(Value::as_u64))
                == Some(PROVIDER_DB_SCHEMA_VERSION);
            if schema_ok {
                if let Some(etag) = prev_meta
                    .as_ref()
                    .and_then(|m| m.get("etag").and_then(Value::as_str))
                    .filter(|s| !s.is_empty())
                {
                    req = req.header("If-None-Match", etag);
                }
            }
        }

        match req.send().await {
            Ok(resp) if resp.status() == reqwest::StatusCode::NOT_MODIFIED => {
                let now = now_ms();
                if let Some(mut m) = prev_meta.clone() {
                    if let Some(obj) = m.as_object_mut() {
                        obj.insert("sourceUrl".into(), json!(url));
                        obj.insert("lastAttemptedAt".into(), json!(now));
                    }
                    self.write_provider_db_meta(&m);
                }
                Ok(json!({
                    "status": "not-modified",
                    "lastUpdated": prev_last_updated.unwrap_or(current_db.loaded_at),
                    "providersCount": current_db.providers.len(),
                }))
            }
            Ok(mut resp) if resp.status().is_success() => {
                if resp
                    .content_length()
                    .is_some_and(|len| len as usize > MAX_PROVIDER_DB_PAYLOAD_BYTES)
                {
                    return Ok(json!({
                        "status": "error",
                        "lastUpdated": prev_last_updated.map(|v| json!(v)).unwrap_or(Value::Null),
                        "providersCount": current_db.providers.len(),
                        "message": "Provider DB payload exceeds limit",
                    }));
                }
                let etag = resp
                    .headers()
                    .get("etag")
                    .and_then(|v| v.to_str().ok())
                    .map(String::from);
                let mut bytes: Vec<u8> = Vec::new();
                while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
                    if bytes.len().saturating_add(chunk.len()) > MAX_PROVIDER_DB_PAYLOAD_BYTES {
                        return Ok(json!({
                            "status": "error",
                            "lastUpdated": prev_last_updated.map(|v| json!(v)).unwrap_or(Value::Null),
                            "providersCount": current_db.providers.len(),
                            "message": "Provider DB payload exceeds limit",
                        }));
                    }
                    bytes.extend_from_slice(&chunk);
                }
                let text = String::from_utf8(bytes).map_err(|e| e.to_string())?;
                let parsed: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
                let Some((providers_map, incoming_updated_at)) = extract_catalog_providers(&parsed)
                else {
                    return Ok(json!({
                        "status": "error",
                        "lastUpdated": prev_last_updated.unwrap_or(current_db.loaded_at),
                        "providersCount": current_db.providers.len(),
                        "message": "Provider DB payload failed validation",
                    }));
                };

                let now = now_ms();
                if should_reject_older_catalog_update(
                    current_db.updated_at.as_deref(),
                    incoming_updated_at.as_deref(),
                ) {
                    if let Some(mut m) = prev_meta.clone() {
                        if let Some(obj) = m.as_object_mut() {
                            obj.insert("sourceUrl".into(), json!(url));
                            obj.insert("lastAttemptedAt".into(), json!(now));
                        }
                        self.write_provider_db_meta(&m);
                    }
                    return Ok(json!({
                        "status": "not-modified",
                        "lastUpdated": prev_last_updated.unwrap_or(current_db.loaded_at),
                        "providersCount": current_db.providers.len(),
                    }));
                }

                let count = providers_map.len();
                let tmp_file = cache_dir.join("providers.json.tmp");
                let _ = fs::write(&tmp_file, &text);
                if fs::rename(&tmp_file, &cache_file).is_err() {
                    let _ = fs::write(&cache_file, &text);
                    let _ = fs::remove_file(&tmp_file);
                }
                let mut meta = json!({
                    "schemaVersion": PROVIDER_DB_SCHEMA_VERSION,
                    "sourceUrl": url,
                    "lastUpdated": now,
                    "ttlHours": 4,
                    "lastAttemptedAt": now,
                });
                if let Some(tag) = etag {
                    meta["etag"] = json!(tag);
                }
                self.write_provider_db_meta(&meta);

                let next_cache = Arc::new(ProviderDbCache {
                    loaded_at: now,
                    updated_at: incoming_updated_at,
                    using_cached_file: true,
                    providers: providers_map,
                });
                if let Ok(mut guard) = self.provider_db.write() {
                    *guard = Some(next_cache);
                }
                self.ctx.emit(
                    "providers.catalog.changed",
                    json!({ "reason": "provider-db-updated", "providersCount": count }),
                );
                Ok(json!({
                    "status": "updated",
                    "lastUpdated": now,
                    "providersCount": count,
                }))
            }
            Ok(resp) => Ok(json!({
                "status": "error",
                "lastUpdated": prev_last_updated.unwrap_or(current_db.loaded_at),
                "providersCount": current_db.providers.len(),
                "message": format!("HTTP {}", resp.status().as_u16()),
            })),
            Err(e) => Ok(json!({
                "status": "error",
                "lastUpdated": prev_last_updated.unwrap_or(current_db.loaded_at),
                "providersCount": current_db.providers.len(),
                "message": e.to_string(),
            })),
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
                let raw_context = m.pointer("/limit/context").and_then(Value::as_u64);
                let raw_output =
                    resolve_derived_model_max_tokens(m.pointer("/limit/output").and_then(Value::as_u64));
                let (context_length, max_tokens) =
                    resolve_model_token_limits(raw_context, raw_output);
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
                        .filter(|s| {
                            matches!(
                                *s,
                                "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
                            )
                        })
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
        let now = now_ms();
        let _ = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let max_order: i64 = conn
                .query_row(
                    "SELECT COALESCE(MAX(sort_order), -1) FROM providers",
                    [],
                    |r| r.get(0),
                )
                .unwrap_or(-1);
            let mut next_order = max_order + 1;
            for preset in BUILTIN_PROVIDER_PRESETS {
                let provider_json = match preset.websites {
                    Some(w) => json!({ "websites": websites_to_json(w) }).to_string(),
                    None => "{}".to_string(),
                };
                let inserted = conn
                    .execute(
                        "INSERT OR IGNORE INTO providers (id, name, api_type, api_key, base_url, enabled, custom, sort_order, provider_json, created_at, updated_at)
                         VALUES (?1, ?2, ?3, '', ?4, 0, 0, ?5, ?6, ?7, ?7)",
                        params![
                            preset.id,
                            preset.name,
                            preset.api_type,
                            preset.base_url,
                            next_order,
                            provider_json,
                            now,
                        ],
                    )
                    .unwrap_or(0);
                if inserted > 0 {
                    next_order += 1;
                }
            }

            // Refresh Atlas Cloud UTM website links for existing built-in rows.
            if let Ok(Some(raw_json)) = conn
                .query_row(
                    "SELECT provider_json FROM providers WHERE id = 'atlascloud' AND custom = 0",
                    [],
                    |r| r.get::<_, String>(0),
                )
                .optional()
            {
                let mut val: Value =
                    serde_json::from_str(&raw_json).unwrap_or_else(|_| json!({}));
                let needs_update = val
                    .pointer("/websites/official")
                    .and_then(Value::as_str)
                    != Some(ATLASCLOUD_WEBSITES.official);
                if needs_update {
                    if let Some(obj) = val.as_object_mut() {
                        obj.insert("websites".into(), websites_to_json(ATLASCLOUD_WEBSITES));
                    }
                    let _ = conn.execute(
                        "UPDATE providers SET provider_json = ?1, updated_at = ?2 WHERE id = 'atlascloud' AND custom = 0",
                        params![val.to_string(), now],
                    );
                }
            }

            // Ensure TokenFlux has its default baseUrl when previously stored empty.
            let _ = conn.execute(
                "UPDATE providers SET base_url = ?1, updated_at = ?2 WHERE id = 'tokenflux' AND custom = 0 AND TRIM(base_url) = ''",
                params![TOKENFLUX_DEFAULT_BASE_URL, now],
            );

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
            let raw_context = raw.pointer("/limit/context").and_then(Value::as_u64);
            let raw_output = resolve_derived_model_max_tokens(
                raw.pointer("/limit/output").and_then(Value::as_u64),
            );
            let derived_max_tokens = raw_output.is_none();
            let (context_length, max_tokens) = resolve_model_token_limits(raw_context, raw_output);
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
                context_length,
                max_tokens,
                derived_max_tokens,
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
            let (ctx, max_tok) = resolve_model_token_limits(Some(1_000_000), None);
            caps.context_length = ctx;
            caps.max_tokens = max_tok;
            caps.derived_max_tokens = true;
            caps.enable_search = true;
        } else if effective_model.contains("claude") {
            let (ctx, max_tok) = resolve_model_token_limits(Some(200_000), None);
            caps.context_length = ctx;
            caps.max_tokens = max_tok;
            caps.derived_max_tokens = true;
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
        let saved_context = saved
            .get("contextLength")
            .and_then(Value::as_u64)
            .filter(|&v| v >= 1);
        let saved_derived = saved
            .get("derivedMaxTokens")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let saved_max_tokens = if saved_derived {
            None
        } else {
            saved
                .get("maxTokens")
                .and_then(Value::as_u64)
                .filter(|&v| v >= 1)
        };
        let fallback_output = if caps.derived_max_tokens {
            None
        } else {
            Some(caps.max_tokens)
        };
        let (context_length, max_tokens) = resolve_model_token_limits(
            saved_context.or(Some(caps.context_length)),
            saved_max_tokens.or(fallback_output),
        );
        EffectiveGenerationParams {
            temperature: if temperature_unsupported { None } else { saved_temp },
            top_p: saved.get("topP").and_then(Value::as_f64),
            max_tokens,
            context_length,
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
                    let explicit_ctx = positive_u64(m.get("contextLength"));
                    let explicit_out = positive_u64(m.get("maxTokens"));
                    let fallback_out = if caps.derived_max_tokens {
                        None
                    } else {
                        Some(caps.max_tokens)
                    };
                    let (ctx_len, max_tok) = resolve_model_token_limits(
                        explicit_ctx.or(Some(caps.context_length)),
                        explicit_out.or(fallback_out),
                    );
                    m.insert("contextLength".into(), json!(ctx_len));
                    m.insert("maxTokens".into(), json!(max_tok));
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
                let (ctx_len, max_tok) = resolve_model_token_limits(
                    m.get("contextLength").and_then(Value::as_u64),
                    m.get("maxTokens").and_then(Value::as_u64),
                );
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
                    "contextLength": ctx_len,
                    "maxTokens": max_tok,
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

    fn http_client_no_redirect(&self, timeout_secs: u64) -> reqwest::Client {
        let cfg = self.ctx.proxy_settings();
        let mut builder = reqwest::Client::builder()
            .timeout(Duration::from_secs(timeout_secs))
            .redirect(reqwest::redirect::Policy::none());
        match cfg.mode.as_str() {
            "none" => {
                builder = builder.no_proxy();
            }
            "custom" => {
                let trimmed = cfg.custom_proxy_url.trim();
                if !trimmed.is_empty() {
                    if let Ok(proxy) = reqwest::Proxy::all(trimmed) {
                        builder = builder.proxy(proxy);
                    }
                }
            }
            _ => {}
        }
        builder.build().unwrap_or_default()
    }

    fn resolve_provider_effective_base_url(&self, p: &ProviderRecord) -> Result<String, String> {
        if p.api_type == "new-api" || p.id == "new-api" {
            return normalize_new_api_openai_base_url(&p.id, p.custom, Some(&p.base_url));
        }
        let trimmed = p.base_url.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
        if p.id == "tokenflux" {
            return Ok(TOKENFLUX_DEFAULT_BASE_URL.to_string());
        }
        if let Some(default_url) = BUILTIN_PROVIDER_PRESETS
            .iter()
            .find(|preset| preset.id == p.id && !preset.base_url.is_empty())
            .map(|preset| preset.base_url)
        {
            return Ok(default_url.to_string());
        }
        Ok(String::new())
    }

    fn build_models_url(&self, p: &ProviderRecord, base: &str, secret: &str) -> Result<String, String> {
        let base_trimmed = base.trim_end_matches('/');
        match p.api_type.as_str() {
            "ollama" => Ok(format!("{base_trimmed}/api/tags")),
            "anthropic" => {
                if base_trimmed.ends_with("/v1") {
                    Ok(format!("{base_trimmed}/models"))
                } else {
                    Ok(format!("{base_trimmed}/v1/models"))
                }
            }
            "gemini" => Ok(format!(
                "{}/models?key={secret}",
                Self::normalized_gemini_base(base_trimmed)
            )),
            "azure-openai" => Ok(format!(
                "{base_trimmed}/openai/models?api-version={}",
                self.resolve_azure_api_version()
            )),
            _ => {
                let mut parsed = Url::parse(base.trim())
                    .map_err(|_| "Invalid provider API base URL".to_string())?;
                let mut path = parsed.path().trim_end_matches('/').to_string();
                if path.to_ascii_lowercase().ends_with("/chat/completions") {
                    let keep = path.len() - "/chat/completions".len();
                    path.truncate(keep);
                } else if p.api_type == "openai-responses"
                    && path.to_ascii_lowercase().ends_with("/responses")
                {
                    let keep = path.len() - "/responses".len();
                    path.truncate(keep);
                }
                parsed.set_path(&format!("{path}/models"));
                Ok(parsed.to_string())
            }
        }
    }

    fn build_initial_provider_headers(
        p: &ProviderRecord,
        secret: &str,
        initial_url: &Url,
    ) -> Vec<(String, String)> {
        let mut headers: Vec<(String, String)> = Vec::new();
        let set_header = |list: &mut Vec<(String, String)>, name: &str, value: String| {
            let lower = name.to_ascii_lowercase();
            list.retain(|(k, _)| k.to_ascii_lowercase() != lower);
            list.push((name.to_string(), value));
        };

        if !secret.is_empty() {
            match p.api_type.as_str() {
                "anthropic" => {
                    set_header(&mut headers, "x-api-key", secret.to_string());
                    set_header(&mut headers, "anthropic-version", "2023-06-01".to_string());
                }
                "azure-openai" => {
                    set_header(&mut headers, "api-key", secret.to_string());
                }
                "gemini" => {}
                _ => {
                    set_header(&mut headers, "authorization", format!("Bearer {secret}"));
                    if p.id == "github-copilot" {
                        set_header(
                            &mut headers,
                            "Copilot-Integration-Id",
                            "vscode-chat".to_string(),
                        );
                        set_header(
                            &mut headers,
                            "Editor-Version",
                            "vscode/1.96.0".to_string(),
                        );
                    }
                }
            }
        }

        let provider_origin = Url::parse(p.base_url.trim())
            .ok()
            .map(|u| u.origin())
            .or_else(|| Some(initial_url.origin()));
        let same_provider_origin = provider_origin.as_ref() == Some(&initial_url.origin());
        if same_provider_origin {
            for (hk, hv) in &p.custom_headers {
                let k = hk.trim();
                if !k.is_empty() {
                    set_header(&mut headers, k, hv.clone());
                }
            }
        }
        headers
    }

    async fn send_provider_get_with_safe_redirects(
        &self,
        p: &ProviderRecord,
        secret: &str,
        url: &str,
        timeout_secs: u64,
    ) -> Result<reqwest::Response, String> {
        let mut current_url =
            Url::parse(url).map_err(|_| "Invalid provider request URL".to_string())?;
        let mut headers = Self::build_initial_provider_headers(p, secret, &current_url);
        let custom_header_names: HashSet<String> = p
            .custom_headers
            .keys()
            .map(|k| k.trim().to_ascii_lowercase())
            .filter(|k| !k.is_empty())
            .collect();
        let client = self.http_client_no_redirect(timeout_secs);
        let mut crossed_origin = false;

        for redirect_count in 0..=MAX_PROVIDER_REDIRECTS {
            let mut req = client.get(current_url.as_str());
            for (hk, hv) in &headers {
                req = req.header(hk.as_str(), hv.as_str());
            }
            let resp = req.send().await.map_err(|e| e.to_string())?;
            let status = resp.status().as_u16();
            if !matches!(status, 301 | 302 | 303 | 307 | 308) {
                return Ok(resp);
            }
            if redirect_count >= MAX_PROVIDER_REDIRECTS {
                return Err("Provider request redirect limit exceeded".to_string());
            }
            let Some(location) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return Ok(resp);
            };
            let next_url = current_url
                .join(location)
                .map_err(|e| format!("Invalid redirect URL: {e}"))?;
            if next_url.origin() != current_url.origin() {
                crossed_origin = true;
            }
            if crossed_origin {
                // Once an external origin is visited, strip credentials & custom headers permanently
                // (never re-inject even if a later hop bounces back to the original origin).
                headers.retain(|(name, _)| {
                    let lower = name.to_ascii_lowercase();
                    !CROSS_ORIGIN_SENSITIVE_HEADERS.contains(&lower.as_str())
                        && !custom_header_names.contains(&lower)
                });
            }
            current_url = next_url;
        }
        Err("Provider request redirect limit exceeded".to_string())
    }

    async fn fetch_provider_json_checked(
        &self,
        p: &ProviderRecord,
        secret: &str,
        url: &str,
        timeout_secs: u64,
    ) -> Result<Value, String> {
        let resp = self
            .send_provider_get_with_safe_redirects(p, secret, url, timeout_secs)
            .await?;
        let status = resp.status();
        let status_code = status.as_u16();
        let status_reason = status.canonical_reason().map(String::from);
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let body_text = resp.text().await.map_err(|e| e.to_string())?;
        parse_provider_json_response(
            status_code,
            status_reason.as_deref(),
            &content_type,
            &body_text,
        )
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

    pub async fn get_key_status_for_provider(&self, p: &ProviderRecord) -> Result<Option<Value>, String> {
        if p.id == "gutsverse" {
            let secret = self.resolve_outbound_bearer(p).await?;
            if secret.trim().is_empty() {
                return Err("API key is required".to_string());
            }
            let base = self.resolve_provider_effective_base_url(p)?;
            if base.is_empty() {
                return Err("Provider baseUrl is empty".to_string());
            }
            let url = format!("{}/key", base.trim_end_matches('/'));
            let payload = self
                .fetch_provider_json_checked(p, &secret, &url, 20)
                .await?;
            let mut status = Map::new();
            if let Some(obj) = payload.as_object() {
                if let Some(rem) = obj.get("remainNum").and_then(Value::as_f64) {
                    status.insert("remainNum".into(), json!(rem));
                }
                if let Some(lr) = obj.get("limit_remaining").and_then(Value::as_str) {
                    status.insert("limit_remaining".into(), json!(lr));
                }
                if let Some(usage) = obj.get("usage").and_then(Value::as_str) {
                    status.insert("usage".into(), json!(usage));
                }
            }
            return Ok(Some(Value::Object(status)));
        }
        Ok(None)
    }

    pub async fn test_connection_for_provider(&self, p: &ProviderRecord) -> Result<Value, String> {
        if p.api_type == "acp" {
            return Ok(json!({ "isOk": true, "errorMsg": Value::Null }));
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

        let base = match self.resolve_provider_effective_base_url(p) {
            Ok(b) if !b.is_empty() => b,
            Ok(_) => return Ok(json!({ "isOk": false, "errorMsg": "Provider baseUrl is empty" })),
            Err(e) => return Ok(json!({ "isOk": false, "errorMsg": e })),
        };
        let secret = match self.resolve_outbound_bearer(p).await {
            Ok(s) => s,
            Err(e) => return Ok(json!({ "isOk": false, "errorMsg": e })),
        };

        if p.id == "gutsverse" {
            return match self.get_key_status_for_provider(p).await {
                Ok(Some(st)) => {
                    if let Some(rem) = st.get("remainNum").and_then(Value::as_f64) {
                        if rem <= 0.0 {
                            let lim = st
                                .get("limit_remaining")
                                .and_then(Value::as_str)
                                .unwrap_or("0");
                            return Ok(json!({
                                "isOk": false,
                                "errorMsg": format!("API key quota exhausted. Remaining: {lim}"),
                            }));
                        }
                    }
                    Ok(json!({ "isOk": true, "errorMsg": Value::Null }))
                }
                Ok(None) => Ok(json!({ "isOk": true, "errorMsg": Value::Null })),
                Err(e) => Ok(json!({ "isOk": false, "errorMsg": e })),
            };
        }

        if API_KEY_REQUIRED_PRESET_IDS.contains(&p.id.as_str())
            && secret.trim().is_empty()
            && !is_keyless_local_provider(&p.id, &base)
        {
            return Ok(json!({ "isOk": false, "errorMsg": "API key is required" }));
        }

        let probe_url = match self.build_models_url(p, &base, &secret) {
            Ok(u) => u,
            Err(e) => return Ok(json!({ "isOk": false, "errorMsg": e })),
        };

        match self
            .fetch_provider_json_checked(p, &secret, &probe_url, 20)
            .await
        {
            Ok(payload) => {
                if !matches!(p.api_type.as_str(), "ollama" | "gemini") {
                    if let Err(e) = extract_model_record_array(&payload) {
                        return Ok(json!({ "isOk": false, "errorMsg": e }));
                    }
                }
                Ok(json!({ "isOk": true, "errorMsg": Value::Null }))
            }
            Err(e) => Ok(json!({ "isOk": false, "errorMsg": e })),
        }
    }

    pub async fn test_connection(&self, provider_id: &str) -> Result<Value, String> {
        let Some(p) = self.get_provider(provider_id)? else {
            return Ok(json!({ "isOk": false, "errorMsg": format!("Provider not found: {provider_id}") }));
        };
        self.test_connection_for_provider(&p).await
    }

    pub fn discover_models_from_payload(
        &self,
        p: &ProviderRecord,
        payload: &Value,
    ) -> Result<Vec<Value>, String> {
        let provider_id = p.id.as_str();
        if matches!(p.api_type.as_str(), "ollama" | "gemini") {
            let arr = payload
                .get("models")
                .and_then(Value::as_array)
                .ok_or_else(|| "Invalid model list JSON response: expected a models array".to_string())?;
            let mut seen = HashSet::new();
            let mut out = Vec::new();
            for item in arr {
                let raw_name = item.get("name").and_then(Value::as_str).unwrap_or("").trim();
                let model_id = raw_name.trim_start_matches("models/").trim();
                if model_id.is_empty() || !seen.insert(model_id.to_string()) {
                    continue;
                }
                let caps = self.resolve_model_capabilities(provider_id, model_id);
                let mut m = json!({
                    "id": model_id,
                    "name": model_id,
                    "group": "default",
                    "providerId": provider_id,
                    "vision": caps.vision,
                    "functionCall": caps.function_call,
                    "reasoning": caps.reasoning,
                    "enableSearch": caps.enable_search,
                    "contextLength": caps.context_length,
                    "type": caps.model_type,
                });
                if !caps.derived_max_tokens {
                    m["maxTokens"] = json!(caps.max_tokens);
                }
                out.push(m);
            }
            return Ok(out);
        }

        let records = extract_model_record_array(payload)?;
        let mut seen: HashSet<String> = HashSet::new();
        let mut out: Vec<Value> = Vec::new();

        if matches!(provider_id, "dory2-metal" | "openllm") {
            for item in records {
                let model_id = item
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let capabilities: Vec<&str> = item
                    .get("capabilities")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                if model_id.is_empty()
                    || !capabilities.iter().any(|c| *c == "chat")
                    || !seen.insert(model_id.to_string())
                {
                    continue;
                }
                let display_name = item
                    .get("display_name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(model_id);
                let context_length = positive_u64(item.get("context_window"))
                    .or_else(|| positive_u64(item.get("max_input_tokens")));
                let max_tokens = positive_u64(item.get("max_output_tokens"));
                let mut entry = json!({
                    "id": model_id,
                    "name": display_name,
                    "group": "default",
                    "providerId": provider_id,
                    "vision": capabilities.iter().any(|c| *c == "vision"),
                    "functionCall": capabilities.iter().any(|c| *c == "tools"),
                    "reasoning": capabilities.iter().any(|c| *c == "reasoning"),
                    "enableSearch": false,
                    "type": "chat",
                });
                if let Some(ctx) = context_length {
                    entry["contextLength"] = json!(ctx);
                }
                if let Some(mt) = max_tokens {
                    entry["maxTokens"] = json!(mt);
                }
                if let Some(owned) = item
                    .get("owned_by")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    entry["ownedBy"] = json!(owned);
                }
                out.push(entry);
            }
            return Ok(out);
        }

        static FLUENCE_EXCLUDE_RE: OnceLock<Regex> = OnceLock::new();
        let fluence_exclude =
            FLUENCE_EXCLUDE_RE.get_or_init(|| Regex::new(r"(?i)image|video|embed").unwrap());
        let is_responses_transport = p.api_type == "openai-responses";
        let supports_openai_embeddings = !NO_EMBEDDING_PRESET_IDS.contains(&provider_id);

        for item in records {
            let model_id = item
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if model_id.is_empty() || seen.contains(model_id) {
                continue;
            }

            let endpoint_outcome = resolve_openai_catalog_endpoint_outcome(
                item.get("supported_endpoint_types"),
                is_responses_transport,
                supports_openai_embeddings,
            );
            if !endpoint_outcome.include {
                continue;
            }

            if provider_id == "fluence" {
                let has_chat_protocol = item
                    .get("protocols")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .any(|proto| proto == "chat/completions")
                    });
                if !has_chat_protocol || fluence_exclude.is_match(model_id) {
                    continue;
                }
            }

            if provider_id == "gutsverse" && !GUTSVERSE_MODEL_ALLOWLIST.contains(&model_id) {
                continue;
            }

            seen.insert(model_id.to_string());
            let caps = self.resolve_model_capabilities(provider_id, model_id);
            let model_type = endpoint_outcome
                .model_type
                .unwrap_or(caps.model_type.as_str());
            let mut entry = json!({
                "id": model_id,
                "name": model_id,
                "group": "default",
                "providerId": provider_id,
                "vision": caps.vision,
                "functionCall": caps.function_call,
                "reasoning": caps.reasoning,
                "enableSearch": caps.enable_search,
                "contextLength": caps.context_length,
                "type": model_type,
            });
            if !caps.derived_max_tokens {
                entry["maxTokens"] = json!(caps.max_tokens);
            }
            if let Some(owned) = item
                .get("owned_by")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                entry["ownedBy"] = json!(owned);
            }
            out.push(entry);
        }

        Ok(out)
    }

    pub async fn refresh_remote_models(&self, provider_id: &str) -> Result<Vec<Value>, String> {
        let Some(p) = self.get_provider(provider_id)? else {
            return Err(format!("Provider not found: {provider_id}"));
        };
        let base = self.resolve_provider_effective_base_url(&p)?;
        if base.is_empty() {
            return Ok(Vec::new());
        }
        let secret = self.resolve_outbound_bearer(&p).await?;
        let url = self.build_models_url(&p, &base, &secret)?;
        let body = self
            .fetch_provider_json_checked(&p, &secret, &url, 20)
            .await
            .map_err(|e| format!("fetch models failed: {e}"))?;
        let discovered = self.discover_models_from_payload(&p, &body)?;
        let now = now_ms();
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            tx.execute(
                "DELETE FROM provider_models WHERE provider_id = ?1 AND source = 'provider'",
                params![provider_id],
            )
            .map_err(|e| e.to_string())?;
            for (idx, model_json) in discovered.iter().enumerate() {
                let model_id = model_json
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let name = model_json
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(model_id);
                let group = model_json
                    .get("group")
                    .and_then(Value::as_str)
                    .unwrap_or("default");
                tx.execute(
                    "INSERT INTO provider_models (provider_id, model_id, source, name, group_name, sort_order, model_json, created_at, updated_at)
                     VALUES (?1, ?2, 'provider', ?3, ?4, ?5, ?6, ?7, ?7)",
                    params![
                        provider_id,
                        model_id,
                        name,
                        group,
                        idx as i64,
                        model_json.to_string(),
                        now
                    ],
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

    fn read_provider_model_facts(&self, pid: &str, mid: &str) -> Result<Option<(Value, bool)>, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let row: Option<(String, String)> = conn
                .query_row(
                    "SELECT source, model_json FROM provider_models
                     WHERE provider_id = ?1 AND model_id = ?2
                     ORDER BY CASE WHEN source = 'custom' THEN 0 ELSE 1 END, updated_at DESC
                     LIMIT 1",
                    params![pid, mid],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some((source, raw)) = row else {
                return Ok(None);
            };
            let parsed = serde_json::from_str::<Value>(&raw).unwrap_or_else(|_| json!({}));
            Ok(Some((parsed, source == "custom")))
        })
    }

    fn resolve_model_config(
        &self,
        pid: &str,
        mid: &str,
        route_override: Option<&Value>,
        is_public: bool,
    ) -> Result<Value, String> {
        let caps = self.resolve_model_capabilities(pid, mid);
        let provider_facts = self.read_provider_model_facts(pid, mid)?;
        let user_cfg = self.read_model_config_raw(pid, mid)?;

        let mut base = Map::new();
        base.insert("temperature".into(), json!(0.6));
        base.insert("vision".into(), json!(caps.vision));
        base.insert("functionCall".into(), json!(caps.function_call));
        base.insert("reasoning".into(), json!(caps.reasoning));
        base.insert("enableSearch".into(), json!(caps.enable_search));
        base.insert("type".into(), json!(caps.model_type));

        let mut base_context = Some(caps.context_length);
        let mut base_output = if caps.derived_max_tokens {
            None
        } else {
            Some(caps.max_tokens)
        };

        let user_derived_max_tokens = user_cfg
            .as_ref()
            .and_then(|u| u.get("derivedMaxTokens").and_then(Value::as_bool))
            == Some(true);

        if let Some((facts, is_custom)) = &provider_facts {
            if let Some(ctx) = positive_u64(facts.get("contextLength")) {
                base_context = Some(ctx);
            }
            if !(user_derived_max_tokens && *is_custom) {
                if let Some(mt) = resolve_derived_model_max_tokens(positive_u64(facts.get("maxTokens")))
                {
                    base_output = Some(mt);
                }
            }
            if let Some(v) = facts.get("vision").and_then(Value::as_bool) {
                base.insert("vision".into(), json!(v));
            }
            if let Some(v) = facts.get("functionCall").and_then(Value::as_bool) {
                base.insert("functionCall".into(), json!(v));
            }
            if let Some(v) = facts.get("reasoning").and_then(Value::as_bool) {
                base.insert("reasoning".into(), json!(v));
            }
            if let Some(v) = facts.get("enableSearch").and_then(Value::as_bool) {
                base.insert("enableSearch".into(), json!(v));
            }
            if let Some(t) = facts.get("type").and_then(Value::as_str) {
                base.insert("type".into(), json!(normalize_model_type(t)));
            }
            if let Some(et) = facts.get("endpointType").and_then(Value::as_str) {
                base.insert("endpointType".into(), json!(et));
            }
            if let Some(ob) = facts.get("ownedBy").and_then(Value::as_str) {
                base.insert("ownedBy".into(), json!(ob));
            }
        }

        if let Some(ro) = route_override.and_then(Value::as_object) {
            if let Some(t) = ro.get("type").and_then(Value::as_str) {
                base.insert("type".into(), json!(normalize_model_type(t)));
            }
            if let Some(et) = ro.get("endpointType").and_then(Value::as_str) {
                base.insert("endpointType".into(), json!(et));
            }
            if let Some(ae) = ro.get("apiEndpoint").and_then(Value::as_str) {
                base.insert("apiEndpoint".into(), json!(ae));
            }
            if let Some(ob) = ro.get("ownedBy").and_then(Value::as_str) {
                base.insert("ownedBy".into(), json!(ob));
            }
        }

        let mut merged = base;
        let mut user_context = None;
        let mut user_output = None;
        if let Some(uobj) = user_cfg.as_ref().and_then(Value::as_object) {
            user_context = positive_u64(uobj.get("contextLength"));
            user_output = positive_u64(uobj.get("maxTokens"));
            for (k, v) in uobj {
                if !v.is_null() {
                    merged.insert(k.clone(), v.clone());
                }
            }
        }

        // Route overrides take precedence for routing attributes when explicitly supplied.
        if let Some(ro) = route_override.and_then(Value::as_object) {
            for key in ["apiEndpoint", "endpointType", "ownedBy", "type"] {
                if let Some(val) = ro.get(key).filter(|v| !v.is_null()) {
                    if key == "type" {
                        if let Some(t) = val.as_str() {
                            merged.insert(key.into(), json!(normalize_model_type(t)));
                        }
                    } else {
                        merged.insert(key.into(), val.clone());
                    }
                }
            }
        }

        let effective_context = user_context.or(base_context);
        let output_max_tokens = if user_derived_max_tokens {
            base_output
        } else {
            user_output.or(base_output)
        };
        let derived_max_tokens = output_max_tokens.is_none();
        let (final_context_length, final_max_tokens) =
            resolve_model_token_limits(effective_context, output_max_tokens);

        merged.insert("contextLength".into(), json!(final_context_length));
        merged.insert("maxTokens".into(), json!(final_max_tokens));
        merged.insert("isUserDefined".into(), json!(user_cfg.is_some()));
        if derived_max_tokens {
            merged.insert("derivedMaxTokens".into(), json!(true));
        } else {
            merged.remove("derivedMaxTokens");
        }

        if is_public {
            merged.remove("conversationId");
            merged.remove("ownedBy");
            merged.remove("derivedMaxTokens");
        }

        Ok(Value::Object(merged))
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
            "providers.getKeyStatus" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                Some(async move {
                    let Some(p) = self.get_provider(pid)? else {
                        return Ok(json!({ "status": Value::Null }));
                    };
                    let status = self.get_key_status_for_provider(&p).await?;
                    Ok(json!({ "status": status.unwrap_or(Value::Null) }))
                }.await)
            }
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
                let route_override = input.get("routeOverride");
                let is_public = route == "models.getPublicConfig";
                Some(
                    self.resolve_model_config(pid, mid, route_override, is_public)
                        .map(|config| json!({ "config": config })),
                )
            }
            "models.setConfig" | "models.setPublicConfig" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let mid = input.get("modelId").and_then(Value::as_str).unwrap_or("");
                let mut cfg = input.get("config").cloned().unwrap_or_else(|| json!({}));
                if let Some(m) = cfg.as_object_mut() {
                    m.insert("isUserDefined".into(), json!(true));
                    if m.get("derivedMaxTokens").and_then(Value::as_bool) != Some(true) {
                        m.remove("derivedMaxTokens");
                    }
                }
                let ck = format!("{pid}::{mid}");
                let envelope = json!({ "id": mid, "providerId": pid, "config": cfg, "source": "user" });
                let now = now_ms();
                let is_public = route == "models.setPublicConfig";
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
                    let mut out_cfg = cfg;
                    if is_public {
                        if let Some(m) = out_cfg.as_object_mut() {
                            m.remove("conversationId");
                            m.remove("ownedBy");
                            m.remove("derivedMaxTokens");
                        }
                    }
                    Ok(json!({ "config": out_cfg }))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime_ctx::StandaloneHostBridge;
    use crate::schema::open_main_db_handle;
    use axum::Router;
    use axum::http::{HeaderMap, HeaderValue, StatusCode};
    use axum::routing::get;
    use std::sync::Mutex;

    fn make_test_provider_service(dir: &Path) -> Arc<ProviderCatalogService> {
        let storage = Arc::new(StorageRuntime::start(dir.to_path_buf()).unwrap());
        let handle = open_main_db_handle(&storage, None, Some(&[9u8; 32])).unwrap();
        let ctx = Arc::new(CoreRuntimeContext::new(
            dir.to_path_buf(),
            dir.to_path_buf(),
            dir.join("resources"),
            "1.2.1-test".into(),
            Some([9u8; 32]),
            Arc::new(|_, _| {}),
            Arc::new(StandaloneHostBridge),
        ));
        let oauth = Arc::new(OAuthManager::new(
            Arc::clone(&storage),
            handle.clone(),
            Arc::clone(&ctx),
        ));
        Arc::new(ProviderCatalogService::new(storage, handle, ctx, oauth))
    }

    #[test]
    fn builtin_presets_include_seven_new_providers_atlas_utm_and_tokenflux() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = make_test_provider_service(tmp.path());
        let providers = svc.list_providers_raw().unwrap();

        let expected = [
            ("dory2-metal", "dory2-metal", "http://127.0.0.1:8427/v1"),
            ("fluence", "Fluence", "https://api.fluence.cloud/v1"),
            ("beatapi", "BeatAPI", "https://api.beatapi.io/v1"),
            ("gutsverse", "Guts Verse", "https://api.gutsverse.com/v1"),
            ("ainestra", "Ainestra Cloud", "https://api.ainestracloud.com/v1"),
            ("xindu", "Xindu", "https://xindu.xyz/v1"),
            ("scenepond", "Scenepond", "https://open.scenepond.ai/v1"),
        ];

        for (id, name, base_url) in expected {
            let p = providers
                .iter()
                .find(|p| p.id == id)
                .unwrap_or_else(|| panic!("missing built-in provider {id}"));
            assert_eq!(p.name, name);
            assert_eq!(p.api_type, "openai-completions");
            assert_eq!(p.base_url, base_url);
            assert_eq!(p.api_key, "");
            assert!(!p.enable);
            assert!(!p.custom);
            assert_eq!(
                p.extra.pointer("/websites/defaultBaseUrl").and_then(Value::as_str),
                Some(base_url)
            );
        }

        let atlas = providers.iter().find(|p| p.id == "atlascloud").unwrap();
        for field in ["official", "apiKey", "models"] {
            let url = atlas
                .extra
                .pointer(&format!("/websites/{field}"))
                .and_then(Value::as_str)
                .unwrap();
            assert!(
                url.contains("utm_source=github&utm_medium=link&utm_campaign=deepchat"),
                "atlascloud websites.{field} missing UTM params: {url}"
            );
        }

        let tokenflux = providers.iter().find(|p| p.id == "tokenflux").unwrap();
        assert_eq!(tokenflux.base_url, "https://tokenflux.ai/v1");
    }

    #[test]
    fn new_api_base_url_normalization() {
        assert_eq!(
            normalize_new_api_openai_base_url("new-api", false, Some("")).unwrap(),
            "https://www.newapi.ai/v1"
        );
        assert_eq!(
            normalize_new_api_openai_base_url("new-api", false, Some("   ")).unwrap(),
            "https://www.newapi.ai/v1"
        );
        assert_eq!(
            normalize_new_api_openai_base_url("new-api", false, Some("/v1")).unwrap(),
            "https://www.newapi.ai/v1"
        );
        assert_eq!(
            normalize_new_api_openai_base_url("new-api", false, Some("/v1beta1/")).unwrap(),
            "https://www.newapi.ai/v1"
        );
        assert_eq!(
            normalize_new_api_openai_base_url("custom-new-api", true, Some(""))
                .unwrap_err(),
            "New API gateway URL is required"
        );
        assert_eq!(
            normalize_new_api_openai_base_url("custom-new-api", true, Some("/v1"))
                .unwrap_err(),
            "New API gateway URL is required"
        );
        assert_eq!(
            normalize_new_api_openai_base_url("new-api", true, Some("/v1beta"))
                .unwrap_err(),
            "New API gateway URL is required"
        );
        assert_eq!(
            normalize_new_api_openai_base_url(
                "custom-new-api",
                true,
                Some("https://gw.example.com/proxy/v1beta2/")
            )
            .unwrap(),
            "https://gw.example.com/proxy/v1"
        );
        assert_eq!(
            normalize_new_api_openai_base_url(
                "new-api",
                false,
                Some("http://127.0.0.1:3000/v1/")
            )
            .unwrap(),
            "http://127.0.0.1:3000/v1"
        );
        for bad in [
            "ftp://gw.example.com/v1",
            "https://user:pass@gw.example.com/v1",
            "https://gw.example.com/v1?x=1",
            "https://gw.example.com/v1#frag",
            "not-a-url",
        ] {
            assert_eq!(
                normalize_new_api_openai_base_url("new-api", false, Some(bad)).unwrap_err(),
                "Invalid New API gateway URL",
                "expected invalid for {bad}"
            );
        }
    }

    #[test]
    fn model_token_limits_and_derived_max_tokens_config() {
        assert_eq!(resolve_model_token_limits(None, None), (1_000_000, 32_000));
        assert_eq!(resolve_model_token_limits(Some(8_192), None), (8_192, 4_096));
        assert_eq!(resolve_model_token_limits(Some(128_000), None), (128_000, 32_000));
        assert_eq!(resolve_model_token_limits(Some(1), None), (1, 1));
        assert_eq!(resolve_model_token_limits(None, Some(64_000)), (1_000_000, 64_000));
        assert_eq!(resolve_derived_model_max_tokens(Some(64_000)), Some(32_000));
        assert_eq!(resolve_derived_model_max_tokens(Some(0)), None);

        let tmp = tempfile::tempdir().unwrap();
        let svc = make_test_provider_service(tmp.path());

        let rt = tokio::runtime::Runtime::new().unwrap();
        let res = rt
            .block_on(svc.handle_route(
                "models.getConfig",
                &json!({
                    "providerId": "openai",
                    "modelId": "unknown-custom-model",
                    "routeOverride": { "endpointType": "openai-response", "ownedBy": "openai" }
                }),
            ))
            .unwrap()
            .unwrap();
        assert_eq!(res["config"]["contextLength"], 1_000_000);
        assert_eq!(res["config"]["maxTokens"], 32_000);
        assert_eq!(res["config"]["derivedMaxTokens"], true);
        assert_eq!(res["config"]["endpointType"], "openai-response");
        assert_eq!(res["config"]["ownedBy"], "openai");

        let pub_res = rt
            .block_on(svc.handle_route(
                "models.getPublicConfig",
                &json!({ "providerId": "openai", "modelId": "unknown-custom-model" }),
            ))
            .unwrap()
            .unwrap();
        assert!(pub_res["config"].get("derivedMaxTokens").is_none());
        assert!(pub_res["config"].get("ownedBy").is_none());

        // Explicit user output clears derivedMaxTokens.
        let _ = rt
            .block_on(svc.handle_route(
                "models.setConfig",
                &json!({
                    "providerId": "openai",
                    "modelId": "unknown-custom-model",
                    "config": {
                        "contextLength": 64_000,
                        "maxTokens": 48_000,
                        "vision": false,
                        "functionCall": true,
                        "reasoning": false,
                        "type": "chat"
                    }
                }),
            ))
            .unwrap()
            .unwrap();
        let explicit_res = rt
            .block_on(svc.handle_route(
                "models.getConfig",
                &json!({ "providerId": "openai", "modelId": "unknown-custom-model" }),
            ))
            .unwrap()
            .unwrap();
        assert_eq!(explicit_res["config"]["contextLength"], 64_000);
        assert_eq!(explicit_res["config"]["maxTokens"], 48_000);
        assert!(explicit_res["config"].get("derivedMaxTokens").is_none());
    }

    #[test]
    fn supported_endpoint_types_and_provider_discovery_filters() {
        assert_eq!(
            resolve_openai_catalog_endpoint_outcome(None, false, true),
            EndpointFilterOutcome { include: true, model_type: None }
        );
        assert_eq!(
            resolve_openai_catalog_endpoint_outcome(Some(&json!([])), false, true),
            EndpointFilterOutcome { include: false, model_type: None }
        );
        assert_eq!(
            resolve_openai_catalog_endpoint_outcome(Some(&json!(["chat/completions"])), false, true),
            EndpointFilterOutcome { include: true, model_type: None }
        );
        assert_eq!(
            resolve_openai_catalog_endpoint_outcome(Some(&json!(["openai-response"])), true, true),
            EndpointFilterOutcome { include: true, model_type: None }
        );
        assert_eq!(
            resolve_openai_catalog_endpoint_outcome(Some(&json!(["openai-response"])), false, true),
            EndpointFilterOutcome { include: false, model_type: None }
        );
        assert_eq!(
            resolve_openai_catalog_endpoint_outcome(Some(&json!(["openai"])), false, false),
            EndpointFilterOutcome { include: true, model_type: None }
        );
        assert_eq!(
            resolve_openai_catalog_endpoint_outcome(
                Some(&json!(["openai", "image-generation"])),
                false,
                true
            ),
            EndpointFilterOutcome { include: false, model_type: None }
        );
        assert_eq!(
            resolve_openai_catalog_endpoint_outcome(Some(&json!(["embeddings"])), false, true),
            EndpointFilterOutcome { include: true, model_type: Some("embedding") }
        );
        assert_eq!(
            resolve_openai_catalog_endpoint_outcome(Some(&json!(["embeddings"])), false, false),
            EndpointFilterOutcome { include: false, model_type: None }
        );

        let tmp = tempfile::tempdir().unwrap();
        let svc = make_test_provider_service(tmp.path());

        // dory2-metal discovery
        let dory2 = svc.get_provider("dory2-metal").unwrap().unwrap();
        let dory2_models = svc
            .discover_models_from_payload(
                &dory2,
                &json!({
                    "data": [
                        {
                            "id": "dory2-4b",
                            "display_name": "Dory2 4B",
                            "capabilities": ["chat", "tools", "reasoning"],
                            "context_window": 32768,
                            "max_output_tokens": 4096,
                            "owned_by": "nemotron"
                        },
                        {
                            "id": "embed-only",
                            "capabilities": ["embeddings"],
                            "context_window": 8192
                        }
                    ]
                }),
            )
            .unwrap();
        assert_eq!(dory2_models.len(), 1);
        assert_eq!(dory2_models[0]["id"], "dory2-4b");
        assert_eq!(dory2_models[0]["name"], "Dory2 4B");
        assert_eq!(dory2_models[0]["contextLength"], 32768);
        assert_eq!(dory2_models[0]["maxTokens"], 4096);
        assert_eq!(dory2_models[0]["functionCall"], true);
        assert_eq!(dory2_models[0]["reasoning"], true);
        assert_eq!(dory2_models[0]["vision"], false);
        assert_eq!(dory2_models[0]["ownedBy"], "nemotron");

        // fluence discovery
        let fluence = svc.get_provider("fluence").unwrap().unwrap();
        let fluence_models = svc
            .discover_models_from_payload(
                &fluence,
                &json!({
                    "data": [
                        { "id": "llama-3.3-70b", "protocols": ["chat/completions"] },
                        { "id": "llama-3.3-70b", "protocols": ["chat/completions"] },
                        { "id": "flux-image-gen", "protocols": ["chat/completions"] },
                        { "id": "whisper-audio", "protocols": ["audio/transcriptions"] }
                    ]
                }),
            )
            .unwrap();
        assert_eq!(fluence_models.len(), 1);
        assert_eq!(fluence_models[0]["id"], "llama-3.3-70b");

        // gutsverse allowlist discovery
        let gutsverse = svc.get_provider("gutsverse").unwrap().unwrap();
        let gutsverse_models = svc
            .discover_models_from_payload(
                &gutsverse,
                &json!({
                    "data": [
                        { "id": "deepseek-v4-pro" },
                        { "id": "glm-5.4" },
                        { "id": "unlisted-model" }
                    ]
                }),
            )
            .unwrap();
        assert_eq!(gutsverse_models.len(), 2);
        assert_eq!(gutsverse_models[0]["id"], "deepseek-v4-pro");
        assert_eq!(gutsverse_models[1]["id"], "glm-5.4");
    }

    #[test]
    fn html_error_and_gateway_envelope_hardening() {
        let html_err = format_provider_http_error_text(
            "<!DOCTYPE html><html><head><title>502 Bad Gateway</title></head><body>oops</body></html>",
            "text/html; charset=utf-8",
            502,
            Some("Bad Gateway"),
        );
        assert_eq!(html_err, "HTTP 502: Bad Gateway");

        assert!(parse_provider_json_response(
            200,
            Some("OK"),
            "text/html",
            "<!doctype html><html><body>Login</body></html>"
        )
        .is_err());

        // Mislabeled valid JSON served with text/html is still accepted.
        let mislabeled = parse_provider_json_response(
            200,
            Some("OK"),
            "text/html",
            r#"{"data":[{"id":"gpt-5"}]}"#,
        )
        .unwrap();
        assert_eq!(extract_model_record_array(&mislabeled).unwrap().len(), 1);

        // HTTP 200 gateway error envelopes are rejected.
        assert_eq!(
            parse_provider_json_response(
                200,
                Some("OK"),
                "application/json",
                r#"{"error":{"message":"invalid key"}}"#
            )
            .unwrap_err(),
            "invalid key"
        );
        assert_eq!(
            parse_provider_json_response(
                200,
                Some("OK"),
                "application/json",
                r#"{"success":false,"message":"quota exceeded"}"#
            )
            .unwrap_err(),
            "quota exceeded"
        );
    }

    #[test]
    fn catalog_freshness_prefers_newer_and_blocks_downgrade() {
        let older = json!({ "updated_at": "2026-12-10T00:00:00Z", "fetched_at": 100 });
        let newer = json!({ "updated_at": "2026-12-20T00:00:00Z", "fetched_at": 200 });
        assert!(should_prefer_bundled_catalog(Some(&newer), Some(&older), Some(500)));
        assert!(!should_prefer_bundled_catalog(Some(&older), Some(&newer), Some(50)));
        assert!(should_reject_older_catalog_update(
            Some("2026-12-20T00:00:00Z"),
            Some("2026-12-10T00:00:00Z")
        ));
        assert!(!should_reject_older_catalog_update(
            Some("2026-12-10T00:00:00Z"),
            Some("2026-12-20T00:00:00Z")
        ));
    }

    #[tokio::test]
    async fn cross_origin_bounce_back_redirect_strips_credentials_permanently() {
        let captured: Arc<Mutex<Vec<(String, HashMap<String, String>)>>> =
            Arc::new(Mutex::new(Vec::new()));

        let listener_a = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_a = listener_a.local_addr().unwrap();
        let listener_b = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_b = listener_b.local_addr().unwrap();

        let cap_a = Arc::clone(&captured);
        let url_b_bounce = format!("http://{addr_b}/bounce");
        let app_a = Router::new()
            .route(
                "/v1/models",
                get(move |headers: HeaderMap| {
                    let cap = Arc::clone(&cap_a);
                    let loc = url_b_bounce.clone();
                    async move {
                        let map: HashMap<String, String> = headers
                            .iter()
                            .filter_map(|(k, v)| {
                                v.to_str().ok().map(|s| (k.as_str().to_lowercase(), s.to_string()))
                            })
                            .collect();
                        cap.lock().unwrap().push(("hop1".into(), map));
                        let mut resp_headers = HeaderMap::new();
                        resp_headers.insert(
                            axum::http::header::LOCATION,
                            HeaderValue::from_str(&loc).unwrap(),
                        );
                        (StatusCode::FOUND, resp_headers, "")
                    }
                }),
            )
            .route(
                "/v1/final",
                get({
                    let cap_final = Arc::clone(&captured);
                    move |headers: HeaderMap| {
                        let cap = Arc::clone(&cap_final);
                        async move {
                            let map: HashMap<String, String> = headers
                                .iter()
                                .filter_map(|(k, v)| {
                                    v.to_str()
                                        .ok()
                                        .map(|s| (k.as_str().to_lowercase(), s.to_string()))
                                })
                                .collect();
                            cap.lock().unwrap().push(("hop3_bounce_back".into(), map));
                            (StatusCode::OK, r#"{"data":[{"id":"m1"}]}"#)
                        }
                    }
                }),
            );

        let cap_b = Arc::clone(&captured);
        let url_a_final = format!("http://{addr_a}/v1/final");
        let app_b = Router::new().route(
            "/bounce",
            get(move |headers: HeaderMap| {
                let cap = Arc::clone(&cap_b);
                let loc = url_a_final.clone();
                async move {
                    let map: HashMap<String, String> = headers
                        .iter()
                        .filter_map(|(k, v)| {
                            v.to_str().ok().map(|s| (k.as_str().to_lowercase(), s.to_string()))
                        })
                        .collect();
                    cap.lock().unwrap().push(("hop2_cross_origin".into(), map));
                    let mut resp_headers = HeaderMap::new();
                    resp_headers.insert(
                        axum::http::header::LOCATION,
                        HeaderValue::from_str(&loc).unwrap(),
                    );
                    (StatusCode::FOUND, resp_headers, "")
                }
            }),
        );

        let srv_a = tokio::spawn(async move { axum::serve(listener_a, app_a).await.unwrap() });
        let srv_b = tokio::spawn(async move { axum::serve(listener_b, app_b).await.unwrap() });

        let tmp = tempfile::tempdir().unwrap();
        let svc = make_test_provider_service(tmp.path());
        let mut custom_headers = HashMap::new();
        custom_headers.insert("X-Tenant-Secret".into(), "secret-tenant".into());
        custom_headers.insert("x-api-key".into(), "extra-api-key".into());
        let provider = ProviderRecord {
            id: "xindu".into(),
            name: "Xindu".into(),
            api_type: "openai-completions".into(),
            api_key: "sk-live-secret".into(),
            base_url: format!("http://{addr_a}/v1"),
            enable: true,
            custom: false,
            capability_provider_id: None,
            custom_headers,
            extra: json!({}),
        };

        let check = svc.test_connection_for_provider(&provider).await.unwrap();
        assert_eq!(check["isOk"], true);

        let hops = captured.lock().unwrap().clone();
        assert_eq!(hops.len(), 3);
        assert_eq!(
            hops[0].1.get("authorization").map(String::as_str),
            Some("Bearer sk-live-secret")
        );
        assert_eq!(
            hops[0].1.get("x-tenant-secret").map(String::as_str),
            Some("secret-tenant")
        );
        // Cross-origin hop AND bounce-back hop must NOT carry credentials or custom headers!
        for hop in &hops[1..] {
            assert!(!hop.1.contains_key("authorization"));
            assert!(!hop.1.contains_key("x-api-key"));
            assert!(!hop.1.contains_key("x-tenant-secret"));
        }

        srv_a.abort();
        srv_b.abort();
    }

    #[tokio::test]
    async fn gutsverse_key_check_and_dory2_keyless_loopback() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route(
                "/v1/key",
                get(|headers: HeaderMap| async move {
                    if headers.get("authorization").and_then(|v| v.to_str().ok())
                        == Some("Bearer gv-good-key")
                    {
                        (StatusCode::OK, r#"{"remainNum":10,"limit_remaining":"$10.00"}"#)
                    } else {
                        (StatusCode::UNAUTHORIZED, r#"{"error":{"message":"invalid api key"}}"#)
                    }
                }),
            )
            .route(
                "/v1/models",
                get(|| async {
                    (
                        StatusCode::OK,
                        r#"{"data":[{"id":"dory2-4b","capabilities":["chat"]}]}"#,
                    )
                }),
            );
        let srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let tmp = tempfile::tempdir().unwrap();
        let svc = make_test_provider_service(tmp.path());

        let gv_missing = ProviderRecord {
            id: "gutsverse".into(),
            name: "Guts Verse".into(),
            api_type: "openai-completions".into(),
            api_key: String::new(),
            base_url: format!("http://{addr}/v1"),
            enable: false,
            custom: false,
            capability_provider_id: None,
            custom_headers: HashMap::new(),
            extra: json!({}),
        };
        let res_missing = svc.test_connection_for_provider(&gv_missing).await.unwrap();
        assert_eq!(res_missing["isOk"], false);

        let gv_ok = ProviderRecord {
            api_key: "gv-good-key".into(),
            ..gv_missing.clone()
        };
        let res_ok = svc.test_connection_for_provider(&gv_ok).await.unwrap();
        assert_eq!(res_ok["isOk"], true);
        let key_status = svc.get_key_status_for_provider(&gv_ok).await.unwrap().unwrap();
        assert_eq!(key_status["limit_remaining"], "$10.00");

        let dory2 = ProviderRecord {
            id: "dory2-metal".into(),
            name: "dory2-metal".into(),
            api_type: "openai-completions".into(),
            api_key: String::new(),
            base_url: format!("http://{addr}/v1"),
            enable: false,
            custom: false,
            capability_provider_id: None,
            custom_headers: HashMap::new(),
            extra: json!({}),
        };
        assert!(is_keyless_local_provider(&dory2.id, &dory2.base_url));
        assert!(!is_keyless_local_provider(
            "dory2-metal",
            "http://mac-studio.local:8427/v1"
        ));
        let dory2_res = svc.test_connection_for_provider(&dory2).await.unwrap();
        assert_eq!(dory2_res["isOk"], true);

        srv.abort();
    }
}
