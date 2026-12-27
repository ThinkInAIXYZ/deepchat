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
    "aistupidlevel",
    "anonrouter",
    "cheaper-inference",
    "api-route",
    "atlascloud",
    "amd-developer",
    "apimart",
    "alibaba-token-plan",
    "alibaba-token-plan-cn",
    "anthropic",
    "fireworks",
    "futureinfra",
    "atmorouter",
    "cheapaimodel",
    "jembatanai",
    "synap",
    "apistore",
    "teamorouter",
    "llmtr",
    "yapi",
    "xxapi",
    "worldrouter",
    "aigrow",
    "llmbuzz",
    "apimodels",
    "gemini",
    "greenpt",
    "huggingface",
    "kimi-for-coding",
    "astrlink",
    "magpie",
    "mistral",
    "minimax",
    "minimax-global",
    "moonshot-ai",
    "nvidia",
    "opencode-go",
    "opper",
    "trustedrouter",
    "straitly",
    "morse",
    "impact-relay",
    "brocoding",
    "ruapi",
    "airub",
    "xiuai",
    "fluence",
    "heabsy",
    "hopscotch",
    "amuxai",
    "topxai",
    "lunomi",
    "inferencenet",
    "bf16",
    "kunavo",
    "hopbase",
    "scrokroad",
    "beatapi",
    "gutsverse",
    "ainestra",
    "xindu",
    "scenepond",
    "droprouter",
    "cysuo",
    "assetfeed",
    "atlara",
    "genmagic",
    "lazu",
    "uncensoredlabs",
    "infer",
    "standardcompute",
    "runcrate",
    "cloudgpu",
    "wally",
    "uberllm",
    "wiro",
    "obscurify",
    "requesty",
    "demonroute",
    "stepfun",
    "stepfun-step-plan",
    "tokenlab",
    "upstage",
];

const NO_EMBEDDING_PRESET_IDS: &[&str] = &[
    "cheaper-inference",
    "api-route",
    "atlascloud",
    "anthropic",
    "aws-bedrock",
    "chatgpt",
    "fireworks",
    "futureinfra",
    "atmorouter",
    "cheapaimodel",
    "jembatanai",
    "synap",
    "apistore",
    "teamorouter",
    "llmtr",
    "yapi",
    "xxapi",
    "worldrouter",
    "aigrow",
    "llmbuzz",
    "apimodels",
    "kimi-for-coding",
    "astrlink",
    "magpie",
    "minimax",
    "minimax-global",
    "opencode-go",
    "trustedrouter",
    "straitly",
    "morse",
    "impact-relay",
    "brocoding",
    "ruapi",
    "airub",
    "xiuai",
    "fluence",
    "heabsy",
    "hopscotch",
    "topxai",
    "lunomi",
    "inferencenet",
    "bf16",
    "kunavo",
    "hopbase",
    "scrokroad",
    "beatapi",
    "gutsverse",
    "ainestra",
    "xindu",
    "scenepond",
    "droprouter",
    "cysuo",
    "genmagic",
    "uncensoredlabs",
    "infer",
    "standardcompute",
    "cloudgpu",
    "wally",
    "uberllm",
    "wiro",
    "obscurify",
    "dory2-metal",
    "openllm",
];

const DEFAULT_BASE_URL_FALLBACKS: &[(&str, &str)] = &[
    ("ruapi", "https://www.ruapi.ai/v1"),
    ("airub", "https://api.airub.ru/v1"),
    ("xiuai", "https://router-api.xiu.ai/v1"),
    ("fluence", "https://api.fluence.cloud/v1"),
    ("heabsy", "https://api.heabsy.com/v1"),
    ("hopscotch", "https://api.hopscotchlabs.ai/v1"),
    ("amuxai", "https://gateway.amux.ai/v1"),
    ("topxai", "https://api.topxai.xyz/v1"),
    ("lunomi", "https://api.lunomi.io/v1"),
    ("kunavo", "https://api.kunavo.com/v1"),
    ("hopbase", "https://api.hop-base.com/v1"),
    ("scrokroad", "https://api.scrokroad.com/v1"),
    ("beatapi", "https://api.beatapi.io/v1"),
    ("gutsverse", "https://api.gutsverse.com/v1"),
    ("ainestra", "https://api.ainestracloud.com/v1"),
    ("xindu", "https://xindu.xyz/v1"),
    ("scenepond", "https://open.scenepond.ai/v1"),
    ("droprouter", "https://droprouter.com/v1"),
    ("assetfeed", "https://api.assetfeed.com/api/v1/models"),
    ("tokenflux", TOKENFLUX_DEFAULT_BASE_URL),
];

const GENERATE_TEXT_CHECK_PROVIDERS: &[(&str, &str)] = &[
    ("alibaba-token-plan", "deepseek-v4-flash"),
    ("alibaba-token-plan-cn", "deepseek-v4-flash"),
    ("anthropic", "claude-sonnet-5-5"),
    ("fireworks", "accounts/fireworks/models/gpt-oss-120b"),
    ("synap", "qwen3-coder-30b"),
    ("apistore", "claude-haiku-5-5"),
    ("llmtr", "qwen/qwen3.8-27b-free"),
    ("apimodels", "gpt-5.6-luna"),
    ("gemini", "gemini-3.8-flash"),
    ("huggingface", "Qwen/Qwen3-Coder-Next"),
    ("kimi-for-coding", "kimi-for-coding"),
    ("mistral", "mistral-small-latest"),
    ("minimax", "claude-sonnet-4-5-20250929"),
    ("minimax-global", "MiniMax-M2.1"),
    ("moonshot-ai", "kimi-k2-0905-preview"),
    ("nvidia", "microsoft/phi-4-mini-instruct"),
    ("opencode-go", "kimi-k2.7-code"),
    ("trustedrouter", "trustedrouter/auto"),
    ("straitly", "claude-haiku-5-5"),
    ("morse", "deepseek/deepseek-v4.1-flash"),
    ("inferencenet", "deepseek-v4.1-flash-1017"),
    ("bf16", "deepseek/deepseek-v4.1-flash-uncensored"),
    ("droprouter", "deepseek-v4.1-flash"),
    ("uncensoredlabs", "deepseek-v4.1-flash-fast"),
    ("standardcompute", "StandardCompute"),
    ("runcrate", "deepseek-ai/DeepSeek-V4.1-Flash"),
    ("cloudgpu", "deepseek-v4.1-flash"),
    ("wally", "deepseek-v4.1-flash"),
    ("obscurify", "meta-llama/llama-3.3-70b-instruct"),
    ("stepfun", "step-3.5-flash"),
    ("stepfun-step-plan", "step-3.7-flash"),
    ("tokenlab", "gpt-5.4-mini"),
    ("upstage", "solar-mini"),
];

const KEY_STATUS_CHECK_PROVIDERS: &[&str] = &[
    "302ai",
    "cherryin",
    "deepseek",
    "modelscope",
    "openrouter",
    "amuxai",
    "gutsverse",
    "genmagic",
    "uberllm",
    "ppio",
    "tokenflux",
];

const PROVIDER_DB_BACKED_PROVIDERS: &[(&str, &str, &str)] = &[
    ("alibaba-token-plan", "alibaba-token-plan", "Token Plan"),
    ("alibaba-token-plan-cn", "alibaba-token-plan-cn", "Token Plan"),
    ("doubao", "doubao", "default"),
    ("fireworks", "fireworks-ai", "default"),
    ("huggingface", "huggingface", "default"),
    ("kimi-for-coding", "kimi-for-coding", "Kimi Code"),
    ("mistral", "mistral", "default"),
    ("minimax", "minimax", "default"),
    ("minimax-global", "minimax", "default"),
    ("moonshot-ai", "moonshot-ai", "default"),
    ("nvidia", "nvidia", "default"),
    ("o3fan", "o3fan", "o3fan"),
    ("stepfun", "stepfun", "default"),
    ("stepfun-step-plan", "stepfun-step-plan", "Token Plan"),
    ("upstage", "upstage", "default"),
    ("zhipu", "zhipuai", "zhipu"),
    ("xiaomi-token-plan-cn", "xiaomi-token-plan-cn", "token-plan"),
    ("xiaomi-token-plan-sgp", "xiaomi-token-plan-sgp", "token-plan"),
    ("xiaomi-token-plan-ams", "xiaomi-token-plan-ams", "token-plan"),
];

const NON_CHAT_MODEL_ID_PATTERNS: &[&str] = &[
    "embed", "rerank", "image", "flux-", "audio", "speech", "tts", "whisper", "-asr", "transcri",
];

const ASTRAFLOW_NON_CHAT_PATTERNS: &[&str] = &[
    "embedding", "reranker", "speech", "suno-", "whisper", "-codex", "tts-", "uploads",
];

const GREENPT_RECOMMENDED_MODEL_IDS: &[&str] = &[
    "glm-5.2",
    "kimi-k2.7-code",
    "green-embedding",
    "green-rerank",
];

const GREENPT_NON_OPENAI_MODEL_IDS: &[&str] = &["green-s", "green-s-pro"];

const WORKERS_AI_BASE_URL_ERROR: &str =
    "Cloudflare base URL must look like https://api.cloudflare.com/client/v4/accounts/<ACCOUNT_ID>/ai/v1";
const WORKERS_AI_JEV_MODEL_ID: &str = "typesafe/jev";
const JEV_DEFAULT_BASE_URL: &str = "https://api.typesafe.ai/v1/systemone";
const JEV_BASE_URL_ERROR: &str =
    "System One endpoint must look like https://api.typesafe.ai/v1/systemone";
const VOICEAI_DEFAULT_BASE_URL: &str = "https://dev.voice.ai";
const APIMART_DEFAULT_BASE_URL: &str = "https://api.apimart.ai/v1";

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
    default_api_key: &'static str,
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

#[allow(clippy::too_many_arguments)]
const fn preset(
    id: &'static str,
    name: &'static str,
    api_type: &'static str,
    base_url: &'static str,
    official: &'static str,
    api_key: &'static str,
    docs: &'static str,
    models: &'static str,
    default_base_url: &'static str,
) -> BuiltinProviderPreset {
    BuiltinProviderPreset {
        id,
        name,
        api_type,
        base_url,
        default_api_key: "",
        websites: Some(BuiltinProviderWebsites {
            official,
            api_key,
            docs,
            models,
            default_base_url,
        }),
    }
}

#[allow(clippy::too_many_arguments)]
const fn preset_with_key(
    id: &'static str,
    name: &'static str,
    api_type: &'static str,
    base_url: &'static str,
    default_api_key: &'static str,
    official: &'static str,
    api_key: &'static str,
    docs: &'static str,
    models: &'static str,
    default_base_url: &'static str,
) -> BuiltinProviderPreset {
    BuiltinProviderPreset {
        id,
        name,
        api_type,
        base_url,
        default_api_key,
        websites: Some(BuiltinProviderWebsites {
            official,
            api_key,
            docs,
            models,
            default_base_url,
        }),
    }
}

const BUILTIN_PROVIDER_PRESETS: &[BuiltinProviderPreset] = &[
    preset("typesafe", "TypeSafe", "jev", "https://api.typesafe.ai/v1/systemone", "https://typesafe.ai/", "https://console.typesafe.ai/keys", "https://docs.typesafe.ai/introduction", "https://docs.typesafe.ai/models", "https://api.typesafe.ai/v1/systemone"),
    preset("cloudflare", "Cloudflare", "workers-ai", "", "https://www.cloudflare.com/", "https://dash.cloudflare.com/?to=/:account/ai/workers-ai", "https://developers.cloudflare.com/workers-ai/", "https://developers.cloudflare.com/workers-ai/models/", "https://api.cloudflare.com/client/v4/accounts/<ACCOUNT_ID>/ai/v1"),
    preset("ollama", "Ollama", "ollama", "http://localhost:11434", "https://ollama.com/", "", "https://github.com/ollama/ollama/tree/main/docs", "https://ollama.com/library", "http://localhost:11434"),
    preset("astrlink", "AstrLink", "openai-completions", "http://127.0.0.1:18317/v1", "https://github.com/Calcium-Ion/AstrLink", "https://github.com/Calcium-Ion/AstrLink#2-create-an-access-token", "https://github.com/Calcium-Ion/AstrLink#3-connect-your-ai-agent", "https://github.com/Calcium-Ion/AstrLink#3-connect-your-ai-agent", "http://127.0.0.1:18317/v1"),
    preset_with_key("magpie", "Magpie", "openai-completions", "http://127.0.0.1:3425/v1", "magpie", "https://usemagpie.ai/", "https://usemagpie.ai/docs/zh/integrate#gateway", "https://usemagpie.ai/docs/zh/integrate#gateway", "https://usemagpie.ai/docs/zh/integrate#gateway", "http://127.0.0.1:3425/v1"),
    preset("deepseek", "Deepseek", "deepseek", "https://api.deepseek.com/v1", "https://deepseek.com/", "https://platform.deepseek.com/api_keys", "https://platform.deepseek.com/api-docs/", "https://platform.deepseek.com/api-docs/", "https://api.deepseek.com/v1"),
    preset("cheaper-inference", "Cheaper Inference", "openai-completions", "https://api.cheaperinference.com/v1", "https://www.cheaperinference.com/", "https://www.cheaperinference.com/dashboard/keys", "https://www.cheaperinference.com/docs", "https://www.cheaperinference.com/markets", "https://api.cheaperinference.com/v1"),
    preset("futureinfra", "FutureInfra", "openai-completions", "https://futureinfra.ai/v1/ai", "https://futureinfra.ai/ai/", "https://futureinfra.ai/console/?screen=ai-router", "https://futureinfra.ai/docs/", "https://futureinfra.ai/ai/", "https://futureinfra.ai/v1/ai"),
    preset("atmorouter", "AtmoRouter", "openai-completions", "https://atmorouter.dev/v1", "https://atmorouter.dev", "https://atmorouter.dev/dashboard/keys", "https://atmorouter.dev/docs", "https://atmorouter.dev/models", "https://atmorouter.dev/v1"),
    preset("yapi", "Y-API", "openai-completions", "https://api.y-api.bestvirtualgoods.com/v1", "https://y-api.bestvirtualgoods.com/", "https://y-api.bestvirtualgoods.com/app/keys", "https://y-api.bestvirtualgoods.com/docs", "https://y-api.bestvirtualgoods.com/models", "https://api.y-api.bestvirtualgoods.com/v1"),
    preset("xxapi", "xxapi", "openai-completions", "https://xxapi.ai/v1", "https://xxapi.ai/", "https://xxapi.ai/keys", "https://docs.xxapi.ai/getting-started", "https://xxapi.ai/pricing", "https://xxapi.ai/v1"),
    preset("llmbuzz", "llm.buzz", "openai-completions", "https://api.llm.buzz/api/v1", "https://llm.buzz/", "https://app.llm.buzz", "https://llm.buzz", "https://api.llm.buzz/api/v1/models", "https://api.llm.buzz/api/v1"),
    preset("apimodels", "apimodels.app", "openai-completions", "https://api.apimodels.app/v1", "https://apimodels.app/", "https://apimodels.app/console/api-keys", "https://apimodels.app/docs", "https://apimodels.app/models", "https://api.apimodels.app/v1"),
    preset("api-route", "API Route", "openai-completions", "https://global.api-route.com/v1", "https://www.api-route.com/", "https://www.api-route.com/api-keys", "https://www.api-route.com/docs/quickstart", "https://www.api-route.com/pricing", "https://global.api-route.com/v1"),
    preset("greenpt", "GreenPT", "openai-completions", "https://api.greenpt.ai/v1", "https://greenpt.com/", "https://account.greenpt.ai/api/keys", "https://docs.greenpt.ai/get-started", "https://api.greenpt.ai/v1/models", "https://api.greenpt.ai/v1"),
    preset("amd-developer", "AMD GPU Cloud", "openai-completions", "https://developer.amd.com.cn/radeon/api/v1", "https://developer.amd.com.cn/radeon/", "https://developer.amd.com.cn/radeon/tokenfactory?source=deepchat", "https://developer.amd.com.cn/radeon/", "https://developer.amd.com.cn/radeon/tokenfactory?source=deepchat", "https://developer.amd.com.cn/radeon/api/v1"),
    preset("apimart", "APIMart", "apimart", "https://api.apimart.ai/v1", "https://apimart.ai/zh", "https://apimart.ai/zh/keys", "https://docs.apimart.ai/cn", "https://docs.apimart.ai/cn/api-reference/texts/models/list", "https://api.apimart.ai/v1"),
    preset("qiniu", "Qiniu", "openai-completions", "https://api.qnaigc.com/v1", "https://www.qiniu.com", "https://developer.qiniu.com/aitokenapi/12884/how-to-get-api-key", "https://developer.qiniu.com/aitokenapi", "https://developer.qiniu.com/aitokenapi/12883/model-list", "https://api.qnaigc.com/v1"),
    preset("silicon", "SiliconFlow", "silicon", "https://api.siliconflow.cn/v1", "https://www.siliconflow.cn/", "https://cloud.siliconflow.cn/account/ak", "https://docs.siliconflow.cn/", "https://docs.siliconflow.cn/docs/model-names", "https://api.siliconflow.cn/v1"),
    preset("ppio", "PPIO", "openai-completions", "https://api.ppinfra.com/v3/openai", "https://ppinfra.com/", "https://ppinfra.com/settings/key-management", "https://ppinfra.com/docs/get-started/quickstart.html", "https://ppinfra.com/model-api/console", "https://api.ppinfra.com/v3/openai"),
    preset("jiekou", "JieKou.AI", "jiekou", "https://api.jiekou.ai/openai", "https://jiekou.ai?utm_source=github_deepchat", "https://jiekou.ai/settings/key-management?utm_source=github_deepchat", "https://docs.jiekou.ai/docs/support/quickstart?utm_source=github_deepchat", "https://jiekou.ai/?utm_source=github_deepchat", "https://api.jiekou.ai/openai"),
    preset("zenmux", "ZenMux", "zenmux", "https://zenmux.ai/api/v1/", "https://zenmux.ai/", "https://zenmux.ai/settings/keys", "https://docs.zenmux.ai/api/openai/create-chat-completion.html", "https://docs.zenmux.ai/api/openai/create-chat-completion.html", "https://zenmux.ai/api/v1/"),
    preset("tokenflux", "TokenFlux", "openai-completions", "https://tokenflux.ai/v1", "https://tokenflux.ai/", "https://tokenflux.ai/dashboard/api-keys", "https://docs.tokenflux.ai/", "https://docs.tokenflux.ai/api-reference", "https://tokenflux.ai/v1"),
    preset("tokenlab", "TokenLab", "openai-completions", "https://api.tokenlab.sh/v1", "https://tokenlab.sh/", "https://tokenlab.sh/dashboard", "https://tokenlab.sh/docs", "https://api.tokenlab.sh/v1/models", "https://api.tokenlab.sh/v1"),
    preset("burncloud", "BurnCloud", "openai-completions", "https://ai.burncloud.com", "https://www.burncloud.com/", "https://ai.burncloud.com/api/usage/token/", "https://docs.burncloud.com", "https://ai.burncloud.com/v1/models", "https://ai.burncloud.com"),
    preset("openai-responses", "OpenAI Responses", "openai-responses", "https://api.openai.com/v1", "https://openai.com/", "https://platform.openai.com/api-keys", "https://platform.openai.com/docs/api-reference/responses", "https://platform.openai.com/docs/models", "https://api.openai.com/v1"),
    preset("chatgpt", "ChatGPT", "chatgpt", "https://api.openai.com/v1", "https://chatgpt.com/", "https://chatgpt.com/settings/usage", "https://developers.openai.com/siwc", "https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference", "https://api.openai.com/v1"),
    preset("acp", "ACP", "acp", "", "https://agentclientprotocol.com", "", "https://agentclientprotocol.com", "https://agentclientprotocol.com", ""),
    preset("cherryin", "CherryIn", "cherryin", "https://open.cherryin.ai/v1", "https://open.cherryin.ai/console", "https://open.cherryin.ai/console", "https://docs.newapi.pro/api/openai-responses/", "https://docs.newapi.pro/api/openai-responses/", "https://open.cherryin.ai/v1"),
    preset("new-api", "New API", "new-api", "https://www.newapi.ai", "https://www.newapi.ai/", "https://www.newapi.ai/token", "https://www.newapi.ai/zh/docs/api", "https://www.newapi.ai/zh/docs/api", "https://www.newapi.ai"),
    preset("openai", "OpenAI", "openai", "https://api.openai.com/v1", "https://openai.com/", "https://platform.openai.com/api-keys", "https://platform.openai.com/docs", "https://platform.openai.com/docs/models", "https://api.openai.com/v1"),
    preset("voiceai", "Voice.ai", "voiceai", "https://dev.voice.ai", "https://voice.ai/", "https://voice.ai/app/dashboard/developers", "https://voice.ai/docs/introduction", "https://voice.ai/docs/api-reference/text-to-speech/list-voices", "https://dev.voice.ai"),
    preset("gemini", "Gemini", "gemini", "https://generativelanguage.googleapis.com", "https://gemini.google.com/", "https://aistudio.google.com/app/apikey", "https://ai.google.dev/gemini-api/docs", "https://ai.google.dev/gemini-api/docs/models/gemini", "https://generativelanguage.googleapis.com"),
    preset("vertex", "Vertex AI", "vertex", "", "https://cloud.google.com/vertex-ai", "https://console.cloud.google.com/apis/credentials", "https://cloud.google.com/vertex-ai/generative-ai/docs", "https://cloud.google.com/vertex-ai/generative-ai/docs/model-reference/gemini", "https://aiplatform.googleapis.com"),
    preset("anthropic", "Anthropic", "anthropic", "https://api.anthropic.com", "https://www.anthropic.com/", "https://console.anthropic.com/settings/keys", "https://docs.anthropic.com/", "https://docs.anthropic.com/claude/docs/models-overview", "https://api.anthropic.com"),
    preset("anonrouter", "AnonRouter", "openai-completions", "https://api.anonrouter.ai/v1", "https://anonrouter.ai/", "https://anonrouter.ai/home/api-keys", "https://docs.anonrouter.ai/quickstart", "https://anonrouter.ai/models", "https://api.anonrouter.ai/v1"),
    preset("openrouter", "OpenRouter", "openai-completions", "https://openrouter.ai/api/v1/", "https://openrouter.ai/", "https://openrouter.ai/settings/keys", "https://openrouter.ai/docs/quick-start", "https://openrouter.ai/docs/models", "https://openrouter.ai/api/v1/"),
    preset("atlascloud", "Atlas Cloud", "openai-completions", "https://api.atlascloud.ai/v1", ATLASCLOUD_WEBSITES.official, ATLASCLOUD_WEBSITES.api_key, ATLASCLOUD_WEBSITES.docs, ATLASCLOUD_WEBSITES.models, ATLASCLOUD_WEBSITES.default_base_url),
    preset("requesty", "Requesty", "openai-completions", "https://router.requesty.ai/v1", "https://www.requesty.ai/", "https://app.requesty.ai/api-keys", "https://docs.requesty.ai", "https://www.requesty.ai/models", "https://router.requesty.ai/v1"),
    preset("litellm", "LiteLLM", "openai-completions", "http://localhost:4000/v1", "https://www.litellm.ai/", "https://docs.litellm.ai/docs/proxy/virtual_keys", "https://docs.litellm.ai/docs/simple_proxy", "https://docs.litellm.ai/docs/providers", "http://localhost:4000/v1"),
    preset("rapid-mlx", "Rapid-MLX", "openai-completions", "http://localhost:8000/v1", "https://rapidmlx.com", "https://github.com/raullenchai/Rapid-MLX/blob/main/docs/guides/server.md", "https://github.com/raullenchai/Rapid-MLX#readme", "https://github.com/raullenchai/Rapid-MLX#choose-your-model", "http://localhost:8000/v1"),
    preset("dory2-metal", "dory2-metal", "openai-completions", "http://127.0.0.1:8427/v1", "https://github.com/maralski/dory2-metal", "https://github.com/maralski/dory2-metal/blob/main/docs/api.md#security", "https://github.com/maralski/dory2-metal#start", "https://github.com/maralski/dory2-metal/blob/main/docs/api.md#models-and-loops", "http://127.0.0.1:8427/v1"),
    preset("openllm", "OpenLLM", "openai-completions", "http://127.0.0.1:8787/v1", "https://www.openllm.sh", "https://www.openllm.sh/sign-in", "https://docs.openllm.sh", "https://docs.openllm.sh/routing", "http://127.0.0.1:8787/v1"),
    preset("opper", "Opper", "openai-completions", "https://api.opper.ai/v3/compat", "https://opper.ai/", "https://platform.opper.ai", "https://docs.opper.ai", "https://opper.ai/models", "https://api.opper.ai/v3/compat"),
    preset("trustedrouter", "TrustedRouter", "openai-completions", "https://api.trustedrouter.com/v1", "https://trustedrouter.com/", "https://trustedrouter.com/keys", "https://trustedrouter.com/docs", "https://trustedrouter.com/models", "https://api.trustedrouter.com/v1"),
    preset("standardcompute", "Standard Compute", "openai-completions", "https://api.stdcmpt.com/v1", "https://standardcompute.com/", "https://standardcompute.com/dashboard/api-keys", "https://docs.standardcompute.com/", "https://standardcompute.com/models", "https://api.stdcmpt.com/v1"),
    preset("runcrate", "Runcrate", "openai-completions", "https://api.runcrate.ai/v1", "https://www.runcrate.ai/?utm_source=deepchat", "https://www.runcrate.ai/dashboard/api-keys?utm_source=deepchat", "https://www.runcrate.ai/docs?utm_source=deepchat", "https://www.runcrate.ai/inference?utm_source=deepchat", "https://api.runcrate.ai/v1"),
    preset("cloudgpu", "CloudGPU", "openai-completions", "https://cloudgpu.app/v1", "https://cloudgpu.app/?utm_source=deepchat", "https://cloudgpu.app/api/console?utm_source=deepchat", "https://cloudgpu.app/api/docs?utm_source=deepchat", "https://cloudgpu.app/api?utm_source=deepchat", "https://cloudgpu.app/v1"),
    preset("wally", "Wally", "openai-completions", "https://inference.runanywhere.ai/v1", "https://www.runwally.com/", "https://console.runanywhere.ai/", "https://docs.runanywhere.ai/wally-cloud/api", "https://www.runwally.com/pricing", "https://inference.runanywhere.ai/v1"),
    preset("uberllm", "MartLLM", "openai-completions", "https://api.martllm.com/v1", "https://martllm.com/?ref=agent:deepchat", "https://martllm.com/signup?ref=agent:deepchat&next=/dashboard/keys", "https://martllm.com/docs/quickstart", "https://martllm.com/models", "https://api.martllm.com/v1"),
    preset("wiro", "Wiro AI", "openai-completions", "https://llm.wiro.ai/v1", "https://wiro.ai/", "https://wiro.ai/panel/project/new", "https://wiro.ai/docs/completions-api", "https://wiro.ai/models?categories=llm-tool-call", "https://llm.wiro.ai/v1"),
    preset("cheapaimodel", "cheapaimodel", "openai-completions", "https://api.cheapaimodel.ai/v1", "https://cheapaimodel.ai/?utm_source=deepchat", "https://console.cheapaimodel.ai/keys?utm_source=deepchat", "https://cheapaimodel.ai/docs?utm_source=deepchat", "https://cheapaimodel.ai/models?utm_source=deepchat", "https://api.cheapaimodel.ai/v1"),
    preset("jembatanai", "JembatanAI", "openai-completions", "https://freeai.jembatanai.com/v1", "https://jembatanai.com/en/", "https://jembatanai.com/en/checkout.html", "https://jembatanai.com/en/docs.html", "https://jembatanai.com/en/models.html", "https://freeai.jembatanai.com/v1"),
    preset("synap", "Synap", "openai-completions", "https://synap402.com/v1", "https://synap402.com/", "https://synap402.com/ai/account.html#keys", "https://synap402.com/docs.html", "https://synap402.com/models.html", "https://synap402.com/v1"),
    preset("apistore", "API Store", "openai-completions", "https://api.apistore.cloud/v1", "https://apistore.cloud/", "https://apistore.cloud/keys", "https://apistore.cloud/docs", "https://apistore.cloud/models", "https://api.apistore.cloud/v1"),
    preset("llmtr", "LLMTR", "openai-completions", "https://llmtr.com/v1", "https://llmtr.com/?utm_source=deepchat", "https://llmtr.com/dashboard/keys?utm_source=deepchat", "https://llmtr.com/docs/?utm_source=deepchat", "https://llmtr.com/models?utm_source=deepchat", "https://llmtr.com/v1"),
    preset("teamorouter", "TeamoRouter", "openai-completions", "https://api.teamorouter.com/v1", "https://teamorouter.com/?utm_source=deepchat", "https://teamorouter.com/dashboard?utm_source=deepchat", "https://teamorouter.com/docs?utm_source=deepchat", "https://teamorouter.com/models?utm_source=deepchat", "https://api.teamorouter.com/v1"),
    preset("straitly", "Straitly", "openai-completions", "https://api.straitly.ai/v1", "https://straitly.ai/", "https://straitly.ai/app/keys", "https://straitly.ai/docs/quickstart", "https://straitly.ai/models", "https://api.straitly.ai/v1"),
    preset("morse", "Morse", "openai-completions", "https://inference.trymorse.ai/v1", "https://trymorse.ai/inference", "https://console.trymorse.ai", "https://trymorse.ai/inference/docs", "https://trymorse.ai/inference/models", "https://inference.trymorse.ai/v1"),
    preset("impact-relay", "Impact Relay", "openai-completions", "https://api.impact-relay.com/v1", "https://impact-relay.com", "https://impact-relay.com/api-keys", "https://impact-relay.com/docs", "https://impact-relay.com/models", "https://api.impact-relay.com/v1"),
    preset("brocoding", "Brocoding", "openai-completions", "https://brocod.ing/v1", "https://brocod.ing", "https://brocod.ing/keys", "https://brocod.ing/docs", "https://brocod.ing/models", "https://brocod.ing/v1"),
    preset("ruapi", "RuAPI", "openai-completions", "https://www.ruapi.ai/v1", "https://www.ruapi.ai/?lng=en&utm_source=deepchat", "https://www.ruapi.ai/register?lng=en&utm_source=deepchat", "https://docs.ruapi.ai/en?utm_source=deepchat", "https://www.ruapi.ai/pricing?lng=en&utm_source=deepchat", "https://www.ruapi.ai/v1"),
    preset("airub", "airub", "openai-completions", "https://api.airub.ru/v1", "https://airub.ru", "https://airub.ru/cabinet/keys", "https://airub.ru/docs", "https://airub.ru/models", "https://api.airub.ru/v1"),
    preset("xiuai", "XiuAI", "openai-completions", "https://router-api.xiu.ai/v1", "https://xiu.ai", "https://router.xiu.ai/console/token", "https://docs.xiu.ai/en/router/integrations/", "https://xiu.ai/pricing", "https://router-api.xiu.ai/v1"),
    preset("fluence", "Fluence", "openai-completions", "https://api.fluence.cloud/v1", "https://inference.fluence.cloud", "https://inference.fluence.cloud/app/keys", "https://inference.fluence.cloud/docs", "https://inference.fluence.cloud/docs#models", "https://api.fluence.cloud/v1"),
    preset("heabsy", "Heabsy", "openai-completions", "https://api.heabsy.com/v1", "https://heabsy.com", "https://platform.heabsy.com/keys", "https://api.heabsy.com/docs", "https://heabsy.com/models", "https://api.heabsy.com/v1"),
    preset("hopscotch", "Hopscotch", "openai-completions", "https://api.hopscotchlabs.ai/v1", "https://hopscotchlabs.ai", "https://platform.hopscotchlabs.ai/keys", "https://docs.hopscotchlabs.ai/integrations/overview", "https://hopscotchlabs.ai/models", "https://api.hopscotchlabs.ai/v1"),
    preset("amuxai", "Amux AI", "openai-completions", "https://gateway.amux.ai/v1", "https://amux.ai", "https://amux.ai/keys", "https://amux.ai/docs", "https://amux.ai/models", "https://gateway.amux.ai/v1"),
    preset("topxai", "TopxAI", "openai-completions", "https://api.topxai.xyz/v1", "https://api.topxai.xyz", "https://api.topxai.xyz/keys", "https://api.topxai.xyz/docs/create-an-api-key-and-choose-a-route", "https://api.topxai.xyz/pricing", "https://api.topxai.xyz/v1"),
    preset("lunomi", "Lunomi", "openai-completions", "https://api.lunomi.io/v1", "https://lunomi.io", "https://lunomi.io/keys", "https://lunomi.io/docs", "https://lunomi.io/pricing", "https://api.lunomi.io/v1"),
    preset("inferencenet", "Inference.net", "openai-completions", "https://api.inference.net/v1", "https://inference.net", "https://inference.net/dashboard/api-keys", "https://inference.net/docs", "https://inference.net/models", "https://api.inference.net/v1"),
    preset("bf16", "bf16.ai", "openai-completions", "https://api.bf16.ai/v1", "https://bf16.ai", "https://bf16.ai/dashboard/keys", "https://bf16.ai/docs", "https://bf16.ai/models", "https://api.bf16.ai/v1"),
    preset("kunavo", "Kunavo", "openai-completions", "https://api.kunavo.com/v1", "https://kunavo.com", "https://kunavo.com/app/keys", "https://kunavo.com/docs/chat", "https://kunavo.com/models", "https://api.kunavo.com/v1"),
    preset("hopbase", "HopBase", "openai-completions", "https://api.hop-base.com/v1", "https://hop-base.com", "https://api.hop-base.com/login", "https://hop-base.com/en/docs", "https://hop-base.com/models", "https://api.hop-base.com/v1"),
    preset("scrokroad", "Scrokroad", "openai-completions", "https://api.scrokroad.com/v1", "https://scrokroad.com/?utm_source=deepchat", "https://scrokroad.com/dashboard/keys?utm_source=deepchat", "https://scrokroad.com/docs?utm_source=deepchat", "https://scrokroad.com/models?utm_source=deepchat", "https://api.scrokroad.com/v1"),
    preset("beatapi", "BeatAPI", "openai-completions", "https://api.beatapi.io/v1", "https://beatapi.io", "https://beatapi.io/dashboard/apikeys", "https://docs.beatapi.io", "https://beatapi.io/model", "https://api.beatapi.io/v1"),
    preset("gutsverse", "Guts Verse", "openai-completions", "https://api.gutsverse.com/v1", "https://gutsverse.com", "https://gutsverse.com/console", "https://gutsverse.com/docs", "https://gutsverse.com/models", "https://api.gutsverse.com/v1"),
    preset("ainestra", "Ainestra Cloud", "openai-completions", "https://api.ainestracloud.com/v1", "https://ainestracloud.com", "https://api.ainestracloud.com/home", "https://docs.ainestracloud.com", "https://ainestracloud.com/models/", "https://api.ainestracloud.com/v1"),
    preset("xindu", "Xindu", "openai-completions", "https://xindu.xyz/v1", "https://xindu.xyz", "https://xindu.xyz/console/token", "https://xindu.xyz", "https://xindu.xyz/pricing", "https://xindu.xyz/v1"),
    preset("scenepond", "Scenepond", "openai-completions", "https://open.scenepond.ai/v1", "https://open.scenepond.ai", "https://open.scenepond.ai/keys", "https://open.scenepond.ai/docs", "https://open.scenepond.ai/models", "https://open.scenepond.ai/v1"),
    preset("droprouter", "DropRouter", "openai-completions", "https://droprouter.com/v1", "https://droprouter.com", "https://droprouter.com/#api-keys", "https://droprouter.com/docs", "https://droprouter.com/models", "https://droprouter.com/v1"),
    preset("cysuo", "Cysuo", "openai-completions", "https://api.cysuo.com/v1", "https://cysuo.com", "https://cysuo.com/docs/userguide/apikey", "https://cysuo.com/docs/api-reference/guide", "https://cysuo.com/model-market", "https://api.cysuo.com/v1"),
    preset("assetfeed", "AssetFeed", "openai-completions", "https://api.assetfeed.com/api/v1/models", "https://assetfeed.com", "https://assetfeed.com/api-keys", "https://assetfeed.com/models/embeddings/api", "https://assetfeed.com/models", "https://api.assetfeed.com/api/v1/models"),
    preset("atlara", "Atlara", "openai-completions", "https://api.atlara.ai/v1", "https://atlara.ai", "https://cloud.atlara.ai", "https://cloud.atlara.ai/docs", "https://api.atlara.ai/v1/model-catalogue", "https://api.atlara.ai/v1"),
    preset("genmagic", "GenMagic", "openai-completions", "https://www.genmagic.co/api/v1", "https://genmagic.co", "https://genmagic.co/get-api-key", "https://genmagic.co/developers", "https://genmagic.co/models", "https://www.genmagic.co/api/v1"),
    preset("lazu", "Lazu", "openai-completions", "https://api.lazu.ai/v1", "https://lazu.ai", "https://lazu.ai/console/token", "https://lazu.ai/docs", "https://lazu.ai/models", "https://api.lazu.ai/v1"),
    preset("uncensoredlabs", "UncensoredLabs", "openai-completions", "https://uncensoredlabs.dev/v1", "https://uncensoredlabs.dev", "https://uncensoredlabs.dev/dashboard/keys", "https://uncensoredlabs.dev/docs", "https://uncensoredlabs.dev/models", "https://uncensoredlabs.dev/v1"),
    preset("infer", "Infer", "openai-responses", "https://infer.flow7.org/v1", "https://infer.flow7.org", "https://infer.flow7.org/app#/keys", "https://infer.flow7.org/docs", "https://infer.flow7.org/models", "https://infer.flow7.org/v1"),
    preset("obscurify", "Obscurify.ai", "openai-completions", "https://obscurify.ai/v1", "https://obscurify.ai/?utm_source=deepchat", "https://obscurify.ai/account", "https://obscurify.ai/api-docs", "https://obscurify.ai/model_cards", "https://obscurify.ai/v1"),
    preset("aistupidlevel", "AI Stupid Level", "openai-completions", "https://aistupidlevel.info/v1", "https://aistupidlevel.info/", "https://aistupidlevel.info/router/keys", "https://aistupidlevel.info/router/docs", "https://aistupidlevel.info/router/docs#strategies", "https://aistupidlevel.info/v1"),
    preset("demonroute", "DemonRoute", "openai-completions", "https://api.demonroute.com/v1", "https://demonroute.com/", "https://demonroute.com/", "https://demonroute.com/integrations", "https://demonroute.com/models", "https://api.demonroute.com/v1"),
    preset("orcarouter", "OrcaRouter", "openai-completions", "https://api.orcarouter.ai/v1", "https://www.orcarouter.ai/", "https://www.orcarouter.ai/console/token", "https://docs.orcarouter.ai", "https://www.orcarouter.ai/models", "https://api.orcarouter.ai/v1"),
    preset("synthorai", "Synthorai", "openai-completions", "https://synthorai.io/v1", "https://synthorai.io/", "https://synthorai.io/console/api-keys", "https://synthorai.io/docs/", "https://synthorai.io/models/", "https://synthorai.io/v1"),
    preset("opencode-go", "OpenCode Go", "openai-completions", "https://opencode.ai/zen/go/v1", "https://opencode.ai/auth", "https://opencode.ai/auth", "https://opencode.ai/docs/zh-cn/go/", "https://opencode.ai/zen/go/v1/models", "https://opencode.ai/zen/go/v1"),
    preset("routerra", "Routerra", "openai-completions", "https://routerra.ai/v1", "https://routerra.ai/", "https://routerra.ai/", "", "https://routerra.ai/v1/models", "https://routerra.ai/v1"),
    preset("modelsell", "Modelsell", "openai-completions", "https://modelsell.com/v1", "https://modelsell.com/", "https://modelsell.com/console/token", "https://modelsell.com/docs/api-reference", "https://modelsell.com/v1/models", "https://modelsell.com/v1"),
    preset("poe", "Poe", "poe", "https://api.poe.com/v1", "https://poe.com/", "https://poe.com/api_key", "https://creator.poe.com/docs/external-applications/openai-compatible-api", "https://api.poe.com/v1/models", "https://api.poe.com/v1"),
    preset("302ai", "302.AI", "openai-completions", "https://api.302.ai/v1", "https://302ai.cn/", "https://dash.302.ai/apis/list", "https://302ai.apifox.cn/doc-3704971", "https://302ai.cn/pricing/", "https://api.302.ai/v1"),
    preset("nvidia", "NVIDIA", "openai-completions", "https://integrate.api.nvidia.com/v1", "https://build.nvidia.com/", "https://build.nvidia.com/settings/api-keys", "https://docs.api.nvidia.com/nim/", "https://build.nvidia.com/explore/discover", "https://integrate.api.nvidia.com/v1"),
    preset("huggingface", "Hugging Face", "openai-completions", "https://router.huggingface.co/v1", "https://huggingface.co/", "https://huggingface.co/settings/tokens", "https://huggingface.co/docs/inference-providers", "https://huggingface.co/inference/models", "https://router.huggingface.co/v1"),
    preset("vercel-ai-gateway", "Vercel AI Gateway", "vercel-ai-gateway", "https://ai-gateway.vercel.sh/v1", "https://vercel.com/ai", "https://vercel.com/dashboard", "https://vercel.com/docs/ai-gateway", "https://vercel.com/docs/ai-gateway/models-and-providers", "https://ai-gateway.vercel.sh/v1"),
    preset("together", "Together", "together", "https://api.together.xyz/v1", "https://www.together.ai/", "https://api.together.ai/settings/api-keys", "https://docs.together.ai/docs/introduction", "https://docs.together.ai/docs/chat-models", "https://api.together.xyz/v1"),
    preset("github-copilot", "GitHub Copilot", "github-copilot", "https://api.githubcopilot.com", "https://github.com/features/copilot", "https://github.com/settings/tokens", "https://docs.github.com/en/copilot", "https://docs.github.com/en/copilot/using-github-copilot/using-github-copilot-chat-in-your-ide", "https://api.githubcopilot.com"),
    preset("doubao", "Doubao", "doubao", "https://ark.cn-beijing.volces.com/api/v3", "https://console.volcengine.com/ark/", "https://console.volcengine.com/ark/region:ark+cn-beijing/apiKey", "https://www.volcengine.com/docs/82379/1182403", "https://console.volcengine.com/ark/region:ark+cn-beijing/endpoint", "https://ark.cn-beijing.volces.com/api/v3"),
    preset("minimax", "MiniMax", "anthropic", "https://api.minimaxi.com/anthropic", "https://platform.minimaxi.com/", "https://platform.minimaxi.com/user-center/basic-information/interface-key", "https://platform.minimax.io/docs/api-reference/text-anthropic-api", "https://platform.minimaxi.com/document/Models", "https://api.minimax.io/anthropic"),
    preset("minimax-global", "MiniMax Global", "anthropic", "https://api.minimax.io/anthropic/v1", "https://www.minimax.io/", "https://platform.minimax.io/user-center/basic-information/interface-key", "https://platform.minimax.io/docs/api-reference/text-anthropic-api", "https://platform.minimax.io/docs/api-reference/models/anthropic/list-models", "https://api.minimax.io/anthropic/v1"),
    preset("fireworks", "Fireworks", "fireworks", "https://api.fireworks.ai/inference/v1", "https://fireworks.ai/", "https://fireworks.ai/account/api-keys", "https://docs.fireworks.ai/getting-started/introduction", "https://fireworks.ai/dashboard/models", "https://api.fireworks.ai/inference/v1"),
    preset("zhipu", "Zhipu", "zhipu", "https://open.bigmodel.cn/api/paas/v4/", "https://open.bigmodel.cn/", "https://open.bigmodel.cn/usercenter/apikeys", "https://docs.bigmodel.cn", "https://open.bigmodel.cn/modelcenter/square", "https://open.bigmodel.cn/api/paas/v4/"),
    preset("moonshot", "Moonshot", "openai-completions", "https://api.moonshot.cn/v1", "https://moonshot.ai/", "https://platform.moonshot.cn/console/api-keys", "https://platform.moonshot.cn/docs/", "https://platform.moonshot.cn/docs/intro#%E6%A8%A1%E5%9E%8B%E5%88%97%E8%A1%A8", "https://api.moonshot.cn/v1"),
    preset("moonshot-ai", "Moonshot AI", "openai-completions", "https://api.moonshot.ai/v1", "https://www.moonshot.ai/", "https://platform.kimi.ai/console/api-keys", "https://platform.moonshot.ai/docs/api/chat", "https://platform.moonshot.ai/docs/models", "https://api.moonshot.ai/v1"),
    preset("kimi-for-coding", "Kimi For Coding", "anthropic", "https://api.kimi.com/coding/", "https://www.kimi.com/code", "https://www.kimi.com/code/console", "https://www.kimi.com/code/docs/en/third-party-tools/other-coding-agents.html", "https://www.kimi.com/code/docs/en/third-party-tools/other-coding-agents.html", "https://api.kimi.com/coding/"),
    preset("dashscope", "DashScope", "dashscope", "https://dashscope.aliyuncs.com/compatible-mode/v1/", "https://www.aliyun.com/product/bailian", "https://bailian.console.aliyun.com/?apiKey=1#/api-key", "https://help.aliyun.com/zh/model-studio/getting-started/", "https://bailian.console.aliyun.com/model-market#/model-market", "https://dashscope.aliyuncs.com/compatible-mode/v1/"),
    preset("alibaba-token-plan", "Alibaba Token Plan", "openai-completions", "https://token-plan.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1", "https://www.alibabacloud.com/product/modelstudio", "https://modelstudio.console.alibabacloud.com/", "https://www.alibabacloud.com/help/en/model-studio/token-plan-overview", "https://www.alibabacloud.com/help/en/model-studio/token-plan-overview", "https://token-plan.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1"),
    preset("alibaba-token-plan-cn", "Alibaba Token Plan (China)", "openai-completions", "https://token-plan.cn-beijing.maas.aliyuncs.com/compatible-mode/v1", "https://www.aliyun.com/product/bailian", "https://bailian.console.aliyun.com/?apiKey=1#/api-key", "https://www.alibabacloud.com/help/zh/model-studio/token-plan-overview", "https://www.alibabacloud.com/help/zh/model-studio/token-plan-overview", "https://token-plan.cn-beijing.maas.aliyuncs.com/compatible-mode/v1"),
    preset("lmstudio", "LM Studio", "lmstudio", "http://127.0.0.1:1234/v1", "https://lmstudio.ai/docs/app", "https://lmstudio.ai/docs/app", "https://lmstudio.ai/docs/app", "https://lmstudio.ai/models", "http://127.0.0.1:1234/v1"),
    preset("stepfun", "StepFun", "openai-completions", "https://api.stepfun.com/v1", "https://platform.stepfun.com/", "https://platform.stepfun.com/interface-key", "https://platform.stepfun.com/docs/zh/overview/concept", "https://platform.stepfun.com/docs/zh/llm/text", "https://api.stepfun.com/v1"),
    preset("stepfun-step-plan", "StepFun Token Plan", "openai-completions", "https://api.stepfun.com/step_plan/v1", "https://platform.stepfun.com/step-plan", "https://platform.stepfun.com/interface-key", "https://platform.stepfun.com/docs/zh/step-plan/quick-start", "https://platform.stepfun.com/docs/zh/step-plan/integrations/reasoning-api", "https://api.stepfun.com/step_plan/v1"),
    preset("groq", "Groq", "groq", "https://api.groq.com/openai/v1", "https://groq.com/", "https://console.groq.com/keys", "https://console.groq.com/docs/quickstart", "https://console.groq.com/docs/models", "https://api.groq.com/openai/v1"),
    preset("mistral", "Mistral", "mistral", "https://api.mistral.ai/v1", "https://mistral.ai", "https://console.mistral.ai/api-keys/", "https://docs.mistral.ai/", "https://docs.mistral.ai/getting-started/models/", "https://api.mistral.ai/v1"),
    preset("grok", "Grok", "grok", "https://api.x.ai/v1", "https://x.ai/", "https://console.x.ai", "https://docs.x.ai/", "https://docs.x.ai/docs#getting-started", "https://api.x.ai/v1"),
    preset("upstage", "Upstage", "openai-completions", "https://api.upstage.ai/v1/solar", "https://www.upstage.ai/", "https://console.upstage.ai/api-keys?api=chat", "https://developers.upstage.ai/docs/apis/chat", "https://developers.upstage.ai/docs/getting-started/models", "https://api.upstage.ai/v1/solar"),
    preset("aihubmix", "AIHubMix", "openai-completions", "https://aihubmix.com/v1", "https://aihubmix.com", "https://aihubmix.com/token", "https://doc.aihubmix.com/", "https://docs.aihubmix.com/cn/api/Model-Information", "https://aihubmix.com/v1"),
    preset("hunyuan", "Hunyuan", "openai-completions", "https://api.hunyuan.cloud.tencent.com/v1", "https://cloud.tencent.com/product/hunyuan", "https://console.cloud.tencent.com/hunyuan/api-key", "https://cloud.tencent.com/document/product/1729/111007", "https://cloud.tencent.com/document/product/1729/104753", "https://api.hunyuan.cloud.tencent.com/v1"),
    preset("azure-openai", "Azure OpenAI", "azure-openai", "", "https://azure.microsoft.com/en-us/products/ai-services/openai-service", "https://portal.azure.com/#view/Microsoft_Azure_ProjectOxford/CognitiveServicesHub/~/OpenAI", "https://learn.microsoft.com/en-us/azure/ai-services/openai/", "https://learn.microsoft.com/en-us/azure/ai-services/openai/concepts/models", "https://your-resource-name.openai.azure.com/openai/deployments/your-deployment-name"),
    preset("modelscope", "ModelScope", "openai-completions", "https://api-inference.modelscope.cn/v1/", "https://modelscope.cn/", "https://modelscope.cn/my/myaccesstoken", "https://modelscope.cn/docs/modelscope_agent/api_service", "https://modelscope.cn/models", "https://api-inference.modelscope.cn/v1/"),
    preset("aws-bedrock", "AWS Bedrock", "aws-bedrock", "", "https://aws.amazon.com/bedrock/", "https://console.aws.amazon.com/iam/", "https://docs.aws.amazon.com/bedrock/latest/userguide/what-is-bedrock.html", "https://docs.aws.amazon.com/bedrock/latest/userguide/models-supported.html", ""),
    preset("xiaomi", "Xiaomi", "openai-completions", "https://api.xiaomimimo.com/v1", "https://platform.xiaomimimo.com/#/docs/quick-start/first-api-call", "https://platform.xiaomimimo.com/#/console/api-keys", "https://platform.xiaomimimo.com/#/docs", "https://platform.xiaomimimo.com/#/docs", "https://api.xiaomimimo.com/v1"),
    preset("xiaomi-token-plan-cn", "Xiaomi Token Plan (China)", "openai-completions", "https://token-plan-cn.xiaomimimo.com/v1", "https://platform.xiaomimimo.com/", "https://platform.xiaomimimo.com/#/console/plan-manage", "https://platform.xiaomimimo.com/#/docs", "https://platform.xiaomimimo.com/#/docs", "https://token-plan-cn.xiaomimimo.com/v1"),
    preset("xiaomi-token-plan-sgp", "Xiaomi Token Plan (Singapore)", "openai-completions", "https://token-plan-sgp.xiaomimimo.com/v1", "https://platform.xiaomimimo.com/", "https://platform.xiaomimimo.com/#/console/plan-manage", "https://platform.xiaomimimo.com/#/docs", "https://platform.xiaomimimo.com/#/docs", "https://token-plan-sgp.xiaomimimo.com/v1"),
    preset("xiaomi-token-plan-ams", "Xiaomi Token Plan (Europe)", "openai-completions", "https://token-plan-ams.xiaomimimo.com/v1", "https://platform.xiaomimimo.com/", "https://platform.xiaomimimo.com/#/console/plan-manage", "https://platform.xiaomimimo.com/#/docs", "https://platform.xiaomimimo.com/#/docs", "https://token-plan-ams.xiaomimimo.com/v1"),
    preset("o3fan", "o3.fan", "o3fan", "https://api.o3.fan/v1", "https://o3.fan", "https://o3.fan/token", "https://o3.fan", "https://o3.fan/info/models", "https://api.o3.fan/v1"),
    preset("novita", "Novita AI", "openai-completions", "https://api.novita.ai/openai", "https://novita.ai/", "https://novita.ai/", "https://novita.ai/docs", "https://novita.ai/models", "https://api.novita.ai/openai"),
    preset("astraflow", "Astraflow (Global)", "openai-completions", "https://api-us-ca.umodelverse.ai/v1", "https://astraflow.ucloud.cn/", "https://astraflow.ucloud.cn/modelverse/api-keys", "https://astraflow.ucloud.cn/docs", "https://astraflow.ucloud.cn/modelverse/playground", "https://api-us-ca.umodelverse.ai/v1"),
    preset("astraflow-cn", "Astraflow CN", "openai-completions", "https://api.modelverse.cn/v1", "https://astraflow.ucloud.cn/", "https://astraflow.ucloud.cn/modelverse/api-keys", "https://astraflow.ucloud.cn/docs", "https://astraflow.ucloud.cn/modelverse/playground", "https://api.modelverse.cn/v1"),
    preset("worldrouter", "WorldRouter", "openai-completions", "https://inference-api.worldrouter.ai/v1", "https://www.worldrouter.ai/", "https://www.worldrouter.ai/", "https://www.worldrouter.ai/docs/quickstart", "https://www.worldrouter.ai/models", "https://inference-api.worldrouter.ai/v1"),
    preset("aigrow", "AIGROW", "openai-completions", "https://aigrow.gg/v1", "https://aigrow.gg/ai-api", "https://aigrow.gg/dashboard/api", "https://aigrow.gg/ai-api/guide", "https://aigrow.gg/ai-api", "https://aigrow.gg/v1"),
    preset("perplexity", "Perplexity", "openai-compatible", "https://api.perplexity.ai", "https://www.perplexity.ai/", "https://www.perplexity.ai/settings/api", "https://docs.perplexity.ai/", "https://docs.perplexity.ai/guides/model-cards", "https://api.perplexity.ai"),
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
        "ollama" | "lmstudio" | "dory2-metal" | "rapid-mlx" | "openllm" | "magpie"
    ) && is_loopback_http_url(base_url)
}

pub fn resolve_db_provider_id_alias(provider_id: &str) -> &str {
    match provider_id {
        "silicon" | "siliconflow" => "siliconflow",
        "openai-responses" | "chatgpt" => "openai",
        "grok" | "xai-grok" => "xai",
        "gemini" => "google",
        "aws-bedrock" => "amazon-bedrock",
        "azure-openai" => "azure",
        "dashscope" => "alibaba-cn",
        "zhipu" => "zhipuai",
        "vertex" => "google-vertex",
        "together" => "togetherai",
        "ppio" => "ppinfra",
        "fireworks" => "fireworks-ai",
        "minimax-global" => "minimax",
        other => other,
    }
}

pub fn default_base_url_for_provider(provider_id: &str) -> Option<&'static str> {
    let lower = provider_id.trim().to_ascii_lowercase();
    if let Some((_, url)) = DEFAULT_BASE_URL_FALLBACKS
        .iter()
        .find(|(id, _)| *id == lower)
    {
        return Some(*url);
    }
    BUILTIN_PROVIDER_PRESETS
        .iter()
        .find(|preset| preset.id == lower && !preset.base_url.is_empty())
        .map(|preset| preset.base_url)
}

pub fn normalize_fireworks_base_url(base_url: &str) -> String {
    static FIREWORKS_INFERENCE_RE: OnceLock<Regex> = OnceLock::new();
    let trimmed = base_url.trim();
    let re = FIREWORKS_INFERENCE_RE
        .get_or_init(|| Regex::new(r"^https://api\.fireworks\.ai/inference/?$").unwrap());
    if re.is_match(trimmed) {
        "https://api.fireworks.ai/inference/v1".to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn normalize_apimart_base_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return APIMART_DEFAULT_BASE_URL.to_string();
    }
    if trimmed.to_ascii_lowercase().ends_with("/v1") {
        trimmed.to_string()
    } else {
        format!("{trimmed}/v1")
    }
}

pub fn resolve_workers_ai_api_root(base_url: &str) -> Result<String, String> {
    static WORKERS_AI_PATH_RE: OnceLock<Regex> = OnceLock::new();
    let raw = base_url.trim().trim_end_matches('/');
    if raw.is_empty() || raw.contains('<') || raw.contains('>') {
        return Err(WORKERS_AI_BASE_URL_ERROR.to_string());
    }
    let parsed = Url::parse(raw).map_err(|_| WORKERS_AI_BASE_URL_ERROR.to_string())?;
    let is_loopback = parsed
        .host_str()
        .is_some_and(|h| matches!(h.to_ascii_lowercase().as_str(), "localhost" | "127.0.0.1" | "[::1]" | "::1"));
    if parsed.scheme() != "https" && !(parsed.scheme() == "http" && is_loopback) {
        return Err(WORKERS_AI_BASE_URL_ERROR.to_string());
    }
    let path = parsed.path().trim_end_matches('/');
    let re = WORKERS_AI_PATH_RE
        .get_or_init(|| Regex::new(r"/accounts/[^/]+/ai/v1$").unwrap());
    if parsed.query().is_some() || parsed.fragment().is_some() || !re.is_match(path) {
        return Err(WORKERS_AI_BASE_URL_ERROR.to_string());
    }
    let root_path = path.strip_suffix("/v1").unwrap_or(path);
    Ok(format!("{}{root_path}", parsed.origin().ascii_serialization()))
}

pub fn resolve_jev_catalog_url(endpoint: &str) -> Option<String> {
    let mut parsed = Url::parse(endpoint.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let trimmed_path = parsed.path().trim_end_matches('/');
    let mut segments: Vec<&str> = trimmed_path.split('/').collect();
    if segments.len() < 2 {
        return None;
    }
    *segments.last_mut().unwrap() = "models";
    parsed.set_path(&segments.join("/"));
    parsed.set_query(None);
    parsed.set_fragment(None);
    Some(parsed.to_string())
}

pub fn default_provider_headers(provider_id: &str) -> &'static [(&'static str, &'static str)] {
    if provider_id.trim().eq_ignore_ascii_case("aihubmix") {
        &[("APP-Code", "SMUE7630")]
    } else {
        &[]
    }
}

pub fn is_text_only_input_provider(provider_id: &str) -> bool {
    provider_id.trim().eq_ignore_ascii_case("aistupidlevel")
}

pub fn is_zenmux_anthropic_route(provider_id: &str, model_id: &str) -> bool {
    provider_id.trim().eq_ignore_ascii_case("zenmux")
        && model_id.trim().to_ascii_lowercase().starts_with("anthropic/")
}

pub fn is_opencode_go_anthropic_route(provider_id: &str, model_id: &str) -> bool {
    provider_id.trim().eq_ignore_ascii_case("opencode-go")
        && matches!(
            model_id.trim().to_ascii_lowercase().as_str(),
            "minimax-m3"
                | "minimax-m2.7"
                | "minimax-m2.5"
                | "qwen3.7-max"
                | "qwen3.7-plus"
                | "qwen3.6-plus"
        )
}

pub fn is_apimart_responses_route(provider_id: &str, api_type: &str, model_id: &str) -> bool {
    if !(provider_id.trim().eq_ignore_ascii_case("apimart")
        || api_type.trim().eq_ignore_ascii_case("apimart"))
    {
        return false;
    }
    let lower = model_id.trim().to_ascii_lowercase();
    let short = lower.rsplit_once('/').map(|(_, tail)| tail).unwrap_or(&lower);
    short == "gpt-5" || short.starts_with("gpt-5-") || short.starts_with("gpt-5.")
}

pub fn is_jev_judgment_model_id(model_id: &str) -> bool {
    let normalized = model_id.trim().to_ascii_lowercase();
    normalized == WORKERS_AI_JEV_MODEL_ID
        || normalized == "jev"
        || normalized.starts_with("jev-")
        || normalized.starts_with("typesafe/jev-")
}

fn is_non_chat_catalog_model_id(model_id: &str) -> bool {
    let lower = model_id.to_ascii_lowercase();
    NON_CHAT_MODEL_ID_PATTERNS
        .iter()
        .any(|pattern| lower.contains(pattern))
}

fn provider_db_backed_config(provider_id: &str) -> Option<(&'static str, &'static str)> {
    let lower = provider_id.trim().to_ascii_lowercase();
    PROVIDER_DB_BACKED_PROVIDERS
        .iter()
        .find(|(id, _, _)| *id == lower)
        .map(|(_, src, grp)| (*src, *grp))
}

fn bundled_preset_models_for_provider(provider_id: &str) -> Vec<Value> {
    match provider_id.trim().to_ascii_lowercase().as_str() {
        "typesafe" => vec![
            json!({
                "id": "jev-latest",
                "name": "Jev (latest)",
                "group": "default",
                "providerId": provider_id,
                "enabled": false,
                "isCustom": false,
                "vision": false,
                "functionCall": false,
                "reasoning": false,
                "enableSearch": false,
                "type": "judgment",
                "contextLength": 64000,
                "maxTokens": DEFAULT_MODEL_MAX_TOKENS,
                "description": "System One decision model. Tracks the newest Jev release.",
            }),
            json!({
                "id": "jev-1.13.0",
                "name": "Jev 1.13.0",
                "group": "default",
                "providerId": provider_id,
                "enabled": false,
                "isCustom": false,
                "vision": false,
                "functionCall": false,
                "reasoning": false,
                "enableSearch": false,
                "type": "judgment",
                "contextLength": 64000,
                "maxTokens": DEFAULT_MODEL_MAX_TOKENS,
                "description": "Pinned System One decision model. Use when thresholds must stay reproducible.",
            }),
        ],
        "cloudflare" => vec![json!({
            "id": WORKERS_AI_JEV_MODEL_ID,
            "name": "Jev",
            "group": "default",
            "providerId": provider_id,
            "enabled": false,
            "isCustom": false,
            "vision": false,
            "functionCall": false,
            "reasoning": false,
            "enableSearch": false,
            "type": "judgment",
            "contextLength": 32000,
            "maxTokens": 16000,
            "description": "TypeSafe's System One decision model, served through Workers AI.",
        })],
        _ => Vec::new(),
    }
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
        resolve_db_provider_id_alias(provider_id)
    }

    fn db_models_for_provider(&self, provider_id: &str) -> Vec<Value> {
        let bundled = bundled_preset_models_for_provider(provider_id);
        let db = self.load_provider_db();
        let (source_id, default_group) = provider_db_backed_config(provider_id)
            .unwrap_or((provider_id, "default"));
        let lookup_id = self.resolve_db_provider_id(source_id);
        let entry = db
            .providers
            .get(source_id)
            .or_else(|| db.providers.get(provider_id))
            .or_else(|| db.providers.get(lookup_id));
        let Some(models) = entry.and_then(|e| e.get("models")).and_then(Value::as_array) else {
            return bundled;
        };
        let text_only = is_text_only_input_provider(provider_id);
        let mut out: Vec<Value> = models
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
                let vision = !text_only && modalities.iter().any(|x| *x == "image");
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
                    "group": m.get("group").and_then(Value::as_str).unwrap_or(default_group),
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
            .collect();
        if provider_id.eq_ignore_ascii_case("kimi-for-coding") {
            if let Some(stable) = out
                .iter()
                .find(|m| m.get("id").and_then(Value::as_str) == Some("kimi-for-coding"))
                .cloned()
            {
                return vec![stable];
            }
        }
        if out.is_empty() {
            out = bundled;
        }
        out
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
                let initial_api_key = if preset.default_api_key.is_empty() {
                    String::new()
                } else {
                    encrypt_secret(self.ctx.master_key.as_ref(), preset.default_api_key)
                };
                let inserted = conn
                    .execute(
                        "INSERT OR IGNORE INTO providers (id, name, api_type, api_key, base_url, enabled, custom, sort_order, provider_json, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, 0, 0, ?6, ?7, ?8, ?8)",
                        params![
                            preset.id,
                            preset.name,
                            preset.api_type,
                            initial_api_key,
                            preset.base_url,
                            next_order,
                            provider_json,
                            now,
                        ],
                    )
                    .unwrap_or(0);
                if inserted > 0 {
                    next_order += 1;
                } else if let Some(w) = preset.websites {
                    // Backfill missing websites metadata for previously-seeded built-in rows.
                    if let Ok(Some(raw_json)) = conn
                        .query_row(
                            "SELECT provider_json FROM providers WHERE id = ?1 AND custom = 0",
                            params![preset.id],
                            |r| r.get::<_, String>(0),
                        )
                        .optional()
                    {
                        let mut val: Value =
                            serde_json::from_str(&raw_json).unwrap_or_else(|_| json!({}));
                        if val.get("websites").is_none() {
                            if let Some(obj) = val.as_object_mut() {
                                obj.insert("websites".into(), websites_to_json(w));
                            }
                            let _ = conn.execute(
                                "UPDATE providers SET provider_json = ?1, updated_at = ?2 WHERE id = ?3 AND custom = 0",
                                params![val.to_string(), now, preset.id],
                            );
                        }
                    }
                }
            }

            // Migrate legacy MiniMax default (openai-compatible -> anthropic) and LM Studio loopback URL.
            let _ = conn.execute(
                "UPDATE providers SET api_type = 'anthropic', base_url = 'https://api.minimaxi.com/anthropic', updated_at = ?1
                 WHERE id = 'minimax' AND custom = 0 AND api_type = 'openai-compatible' AND base_url = 'https://api.minimax.chat/v1'",
                params![now],
            );
            let _ = conn.execute(
                "UPDATE providers SET base_url = 'http://127.0.0.1:1234/v1', updated_at = ?1
                 WHERE id = 'lmstudio' AND custom = 0 AND base_url = 'http://localhost:1234/v1'",
                params![now],
            );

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
                vision: !is_text_only_input_provider(provider_id)
                    && modalities.iter().any(|x| *x == "image"),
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
        if is_text_only_input_provider(provider_id) {
            caps.vision = false;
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
            .unwrap_or(false)
            || matches!(saved.get("persistedMaxTokens"), Some(Value::Null));
        let saved_max_tokens = if saved_derived {
            None
        } else {
            saved
                .get("persistedMaxTokens")
                .and_then(Value::as_u64)
                .filter(|&v| v >= 1)
                .or_else(|| {
                    saved
                        .get("maxTokens")
                        .and_then(Value::as_u64)
                        .filter(|&v| v >= 1)
                })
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
        if provider.id == "github-copilot" || provider.api_type == "github-copilot" {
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
        if (provider.id == "github-copilot" || provider.api_type == "github-copilot") && !secret.is_empty() {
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
        if p.id == "apimart" || p.api_type == "apimart" {
            return Ok(normalize_apimart_base_url(&p.base_url));
        }
        let trimmed = p.base_url.trim();
        let resolved = if !trimmed.is_empty() {
            trimmed.to_string()
        } else if let Some(default_url) = default_base_url_for_provider(&p.id) {
            default_url.to_string()
        } else if p.api_type == "jev" {
            JEV_DEFAULT_BASE_URL.to_string()
        } else if p.api_type == "voiceai" {
            VOICEAI_DEFAULT_BASE_URL.to_string()
        } else {
            String::new()
        };
        if p.id == "fireworks" || p.api_type == "fireworks" {
            return Ok(normalize_fireworks_base_url(&resolved));
        }
        Ok(resolved)
    }

    fn build_models_url(&self, p: &ProviderRecord, base: &str, secret: &str) -> Result<String, String> {
        let base_trimmed = base.trim_end_matches('/');
        if p.api_type == "azure-openai" || p.id == "azure-openai" {
            return Ok(format!(
                "{base_trimmed}/openai/models?api-version={}",
                self.resolve_azure_api_version()
            ));
        }
        if p.api_type == "jev" || p.id == "typesafe" {
            return resolve_jev_catalog_url(base_trimmed)
                .ok_or_else(|| JEV_BASE_URL_ERROR.to_string());
        }
        if p.api_type == "voiceai" || p.id == "voiceai" {
            return Ok(format!("{base_trimmed}/api/v1/tts/voices"));
        }
        if p.api_type == "apimart" || p.id == "apimart" {
            return Ok(format!(
                "{}/models?expand=parameters",
                normalize_apimart_base_url(base_trimmed)
            ));
        }
        if p.id == "genmagic" {
            return Ok(format!("{base_trimmed}/models?category=text"));
        }
        if p.id == "lazu" {
            let root = base_trimmed.strip_suffix("/v1").unwrap_or(base_trimmed);
            return Ok(format!("{root}/api/models/catalog"));
        }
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
            _ => {
                let mut parsed = Url::parse(base.trim())
                    .map_err(|_| "Invalid provider API base URL".to_string())?;
                let mut path = parsed.path().trim_end_matches('/').to_string();
                if path.to_ascii_lowercase().ends_with("/chat/completions") {
                    let keep = path.len() - "/chat/completions".len();
                    path.truncate(keep);
                } else if (p.api_type == "openai-responses" || p.id == "infer")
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

        for (hk, hv) in default_provider_headers(&p.id) {
            set_header(&mut headers, hk, (*hv).to_string());
        }

        if !secret.is_empty() {
            if p.api_type == "azure-openai" || p.id == "azure-openai" {
                set_header(&mut headers, "api-key", secret.to_string());
            } else {
                match p.api_type.as_str() {
                    "anthropic" => {
                        set_header(&mut headers, "x-api-key", secret.to_string());
                        set_header(&mut headers, "anthropic-version", "2023-06-01".to_string());
                    }
                    "gemini" => {
                        set_header(&mut headers, "x-goog-api-key", secret.to_string());
                    }
                    _ => {
                        set_header(&mut headers, "authorization", format!("Bearer {secret}"));
                        if p.id == "github-copilot" || p.api_type == "github-copilot" {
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
        }

        let provider_origin = Url::parse(p.base_url.trim())
            .ok()
            .map(|u| u.origin())
            .or_else(|| {
                default_base_url_for_provider(&p.id)
                    .and_then(|u| Url::parse(u).ok())
                    .map(|u| u.origin())
            })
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

    async fn send_provider_request_with_safe_redirects(
        &self,
        p: &ProviderRecord,
        secret: &str,
        method: reqwest::Method,
        url: &str,
        body_json: Option<&Value>,
        extra_headers: &[(&str, &str)],
        timeout_secs: u64,
    ) -> Result<reqwest::Response, String> {
        let mut current_url =
            Url::parse(url).map_err(|_| "Invalid provider request URL".to_string())?;
        let mut headers = Self::build_initial_provider_headers(p, secret, &current_url);
        for (hk, hv) in extra_headers {
            let lower = hk.to_ascii_lowercase();
            headers.retain(|(k, _)| k.to_ascii_lowercase() != lower);
            headers.push(((*hk).to_string(), (*hv).to_string()));
        }
        let custom_header_names: HashSet<String> = p
            .custom_headers
            .keys()
            .map(|k| k.trim().to_ascii_lowercase())
            .filter(|k| !k.is_empty())
            .collect();
        let client = self.http_client_no_redirect(timeout_secs);
        let mut crossed_origin = false;
        let mut current_method = method;
        let mut current_body = body_json.cloned();

        for redirect_count in 0..=MAX_PROVIDER_REDIRECTS {
            let mut req = client.request(current_method.clone(), current_url.as_str());
            for (hk, hv) in &headers {
                req = req.header(hk.as_str(), hv.as_str());
            }
            if let Some(body) = &current_body {
                req = req.json(body);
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
            if matches!(status, 301 | 302 | 303) && current_method == reqwest::Method::POST {
                current_method = reqwest::Method::GET;
                current_body = None;
            }
            current_url = next_url;
        }
        Err("Provider request redirect limit exceeded".to_string())
    }

    async fn send_provider_json_checked_with_status(
        &self,
        p: &ProviderRecord,
        secret: &str,
        method: reqwest::Method,
        url: &str,
        body_json: Option<&Value>,
        extra_headers: &[(&str, &str)],
        timeout_secs: u64,
    ) -> Result<Value, (Option<u16>, String)> {
        let resp = self
            .send_provider_request_with_safe_redirects(
                p,
                secret,
                method,
                url,
                body_json,
                extra_headers,
                timeout_secs,
            )
            .await
            .map_err(|e| (None, e))?;
        let status = resp.status();
        let status_code = status.as_u16();
        let status_reason = status.canonical_reason().map(String::from);
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        let body_text = resp.text().await.map_err(|e| (Some(status_code), e.to_string()))?;
        parse_provider_json_response(
            status_code,
            status_reason.as_deref(),
            &content_type,
            &body_text,
        )
        .map_err(|e| (Some(status_code), e))
    }

    async fn fetch_provider_json_checked(
        &self,
        p: &ProviderRecord,
        secret: &str,
        url: &str,
        timeout_secs: u64,
    ) -> Result<Value, String> {
        self.send_provider_json_checked_with_status(
            p,
            secret,
            reqwest::Method::GET,
            url,
            None,
            &[],
            timeout_secs,
        )
        .await
        .map_err(|(_, e)| e)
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

    fn litellm_proxy_root(base: &str) -> String {
        let trimmed = base.trim().trim_end_matches('/');
        if let Some(stripped) = trimmed
            .strip_suffix("/v1")
            .or_else(|| trimmed.strip_suffix("/V1"))
        {
            stripped.to_string()
        } else {
            trimmed.to_string()
        }
    }

    fn format_usd(value: f64) -> String {
        if value.abs() < 0.01 {
            format!("${value:.6}")
        } else {
            format!("${value:.2}")
        }
    }

    pub async fn get_key_status_for_provider(&self, p: &ProviderRecord) -> Result<Option<Value>, String> {
        let pid = p.id.trim().to_ascii_lowercase();
        let secret = self.resolve_outbound_bearer(p).await?;
        let base = self.resolve_provider_effective_base_url(p)?;
        let base_trimmed = base.trim_end_matches('/');

        match pid.as_str() {
            "openrouter" => {
                if secret.trim().is_empty() {
                    return Err("API key is required".to_string());
                }
                let url = if base_trimmed.is_empty()
                    || base_trimmed.starts_with("https://openrouter.ai")
                {
                    "https://openrouter.ai/api/v1/key".to_string()
                } else {
                    format!("{base_trimmed}/key")
                };
                let payload = self
                    .fetch_provider_json_checked(p, &secret, &url, 20)
                    .await?;
                let data = payload
                    .get("data")
                    .and_then(Value::as_object)
                    .ok_or_else(|| "Invalid OpenRouter key status response".to_string())?;
                let usage = data.get("usage").and_then(Value::as_f64).unwrap_or(0.0);
                let mut status = Map::new();
                status.insert("usage".into(), json!(format!("${usage}")));
                if let Some(rem) = data.get("limit_remaining").and_then(Value::as_f64) {
                    status.insert("limit_remaining".into(), json!(format!("${rem}")));
                    status.insert("remainNum".into(), json!(rem));
                }
                Ok(Some(Value::Object(status)))
            }
            "deepseek" => {
                if secret.trim().is_empty() {
                    return Err("API key is required".to_string());
                }
                let url = if base_trimmed.is_empty()
                    || base_trimmed.starts_with("https://api.deepseek.com")
                {
                    "https://api.deepseek.com/user/balance".to_string()
                } else {
                    let root = base_trimmed.strip_suffix("/v1").unwrap_or(base_trimmed);
                    format!("{root}/user/balance")
                };
                let payload = self
                    .send_provider_json_checked_with_status(
                        p,
                        &secret,
                        reqwest::Method::GET,
                        &url,
                        None,
                        &[("Accept", "application/json")],
                        20,
                    )
                    .await
                    .map_err(|(_, e)| e)?;
                if payload.get("is_available").and_then(Value::as_bool) != Some(true) {
                    return Err("DeepSeek API key is not available".to_string());
                }
                let infos = payload
                    .get("balance_infos")
                    .and_then(Value::as_array)
                    .ok_or_else(|| "No balance information available".to_string())?;
                let info = infos
                    .iter()
                    .find(|i| i.get("currency").and_then(Value::as_str) == Some("CNY"))
                    .or_else(|| {
                        infos
                            .iter()
                            .find(|i| i.get("currency").and_then(Value::as_str) == Some("USD"))
                    })
                    .or_else(|| infos.first())
                    .ok_or_else(|| "No balance information available".to_string())?;
                let currency = info.get("currency").and_then(Value::as_str).unwrap_or("CNY");
                let total_balance: f64 = info
                    .get("total_balance")
                    .and_then(|v| {
                        v.as_str()
                            .and_then(|s| s.parse::<f64>().ok())
                            .or_else(|| v.as_f64())
                    })
                    .unwrap_or(0.0);
                let sym = if currency == "USD" { "$" } else { "¥" };
                Ok(Some(json!({
                    "limit_remaining": format!("{sym}{total_balance}"),
                    "remainNum": total_balance,
                })))
            }
            "ppio" => {
                if secret.trim().is_empty() {
                    return Err("API key is required".to_string());
                }
                let url = if base_trimmed.is_empty()
                    || base_trimmed.starts_with("https://api.ppinfra.com")
                {
                    "https://api.ppinfra.com/v3/user".to_string()
                } else {
                    let root = base_trimmed
                        .strip_suffix("/openai")
                        .unwrap_or(base_trimmed);
                    format!("{root}/user")
                };
                // PPIO expects raw `Authorization: <apiKey>` without a Bearer prefix.
                let payload = self
                    .send_provider_json_checked_with_status(
                        p,
                        &secret,
                        reqwest::Method::GET,
                        &url,
                        None,
                        &[("Authorization", secret.as_str())],
                        20,
                    )
                    .await
                    .map_err(|(_, e)| e)?;
                let credit = payload
                    .get("credit_balance")
                    .and_then(Value::as_f64)
                    .ok_or_else(|| "Invalid PPIO balance response".to_string())?;
                Ok(Some(json!({
                    "limit_remaining": format!("¥{}", credit / 10000.0),
                    "remainNum": credit,
                })))
            }
            "302ai" => {
                if secret.trim().is_empty() {
                    return Err("API key is required".to_string());
                }
                let url = if base_trimmed.is_empty()
                    || base_trimmed.starts_with("https://api.302.ai")
                {
                    "https://api.302.ai/dashboard/balance".to_string()
                } else {
                    let root = base_trimmed.strip_suffix("/v1").unwrap_or(base_trimmed);
                    format!("{root}/dashboard/balance")
                };
                let payload = self
                    .fetch_provider_json_checked(p, &secret, &url, 20)
                    .await?;
                let bal_str = payload
                    .pointer("/data/balance")
                    .and_then(|v| {
                        v.as_str()
                            .map(String::from)
                            .or_else(|| v.as_f64().map(|n| n.to_string()))
                    })
                    .ok_or_else(|| "Invalid 302AI balance response".to_string())?;
                let remain = bal_str.parse::<f64>().unwrap_or(0.0);
                Ok(Some(json!({
                    "limit_remaining": format!("${bal_str}"),
                    "remainNum": remain,
                })))
            }
            "cherryin" => {
                if secret.trim().is_empty() {
                    return Err("API key is required".to_string());
                }
                let eff = if base_trimmed.is_empty() {
                    "https://open.cherryin.ai/v1"
                } else {
                    base_trimmed
                };
                let url = format!("{eff}/dashboard/billing/usage");
                let payload = self
                    .fetch_provider_json_checked(p, &secret, &url, 20)
                    .await?;
                let total_usage = payload
                    .get("total_usage")
                    .and_then(Value::as_f64)
                    .filter(|n| n.is_finite())
                    .unwrap_or(0.0);
                Ok(Some(json!({
                    "usage": format!("${:.2}", total_usage / 100.0),
                })))
            }
            "litellm" => {
                if secret.trim().is_empty() {
                    return Ok(None);
                }
                let root = Self::litellm_proxy_root(base_trimmed);
                if root.is_empty() {
                    return Ok(None);
                }
                let url = format!("{root}/key/info");
                match self
                    .send_provider_json_checked_with_status(
                        p,
                        &secret,
                        reqwest::Method::GET,
                        &url,
                        None,
                        &[],
                        20,
                    )
                    .await
                {
                    Ok(payload) => {
                        let spend = payload
                            .pointer("/info/spend")
                            .and_then(Value::as_f64)
                            .unwrap_or(0.0);
                        let mut status = Map::new();
                        status.insert("usage".into(), json!(Self::format_usd(spend)));
                        if let Some(budget) = payload.pointer("/info/max_budget").and_then(Value::as_f64) {
                            let remaining = budget - spend;
                            status.insert("limit_remaining".into(), json!(Self::format_usd(remaining)));
                            status.insert("remainNum".into(), json!(remaining));
                        }
                        Ok(Some(Value::Object(status)))
                    }
                    Err((Some(404), _)) => Ok(None),
                    Err((_, e)) => Err(e),
                }
            }
            "tokenflux" => {
                if secret.trim().is_empty() {
                    return Err("API key is required".to_string());
                }
                let eff = if base_trimmed.is_empty() {
                    TOKENFLUX_DEFAULT_BASE_URL
                } else {
                    base_trimmed
                };
                let url = format!("{eff}/models");
                let _ = self
                    .fetch_provider_json_checked(p, &secret, &url, 20)
                    .await?;
                Ok(Some(json!({
                    "limit_remaining": "Available",
                })))
            }
            "modelscope" => {
                if secret.trim().is_empty() {
                    return Err("API key is required".to_string());
                }
                let url = self.build_models_url(p, base_trimmed, &secret)?;
                let payload = self
                    .fetch_provider_json_checked(p, &secret, &url, 10)
                    .await?;
                let records = extract_model_record_array(&payload)?;
                Ok(Some(json!({
                    "limit_remaining": "Available",
                    "remainNum": records.len(),
                })))
            }
            "gutsverse" => {
                if secret.trim().is_empty() {
                    return Err("API key is required".to_string());
                }
                if base_trimmed.is_empty() {
                    return Err("Provider baseUrl is empty".to_string());
                }
                let url = format!("{base_trimmed}/key");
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
                Ok(Some(Value::Object(status)))
            }
            "amuxai" => {
                if secret.trim().is_empty() {
                    return Err("API key is required".to_string());
                }
                let url = format!("{base_trimmed}/usage");
                let payload = self
                    .fetch_provider_json_checked(p, &secret, &url, 20)
                    .await?;
                if payload.get("isValid").and_then(Value::as_bool) != Some(true) {
                    return Err("Invalid Amux AI usage response".to_string());
                }
                let remaining = payload
                    .get("remaining")
                    .and_then(Value::as_f64)
                    .filter(|n| n.is_finite())
                    .or_else(|| {
                        payload
                            .get("balance")
                            .and_then(Value::as_f64)
                            .filter(|n| n.is_finite())
                    });
                let lr = remaining
                    .map(|r| format!("${r:.2}"))
                    .unwrap_or_else(|| "Available".to_string());
                Ok(Some(json!({ "limit_remaining": lr })))
            }
            "genmagic" => {
                if secret.trim().is_empty() {
                    return Err("API key is required".to_string());
                }
                let eff = if base_trimmed.is_empty() {
                    "https://www.genmagic.co/api/v1"
                } else {
                    base_trimmed
                };
                let url = format!("{eff}/usage");
                let payload = self
                    .fetch_provider_json_checked(p, &secret, &url, 20)
                    .await?;
                let balance = payload
                    .get("balance_usd")
                    .and_then(Value::as_f64)
                    .filter(|n| n.is_finite())
                    .ok_or_else(|| "Invalid GenMagic usage response".to_string())?;
                let mut status = Map::new();
                status.insert("limit_remaining".into(), json!(format!("${balance:.2}")));
                if let Some(spent) = payload
                    .get("spent_usd")
                    .and_then(Value::as_f64)
                    .filter(|n| n.is_finite())
                {
                    status.insert("usage".into(), json!(format!("${spent:.2}")));
                }
                Ok(Some(Value::Object(status)))
            }
            "uberllm" => {
                if secret.trim().is_empty() {
                    return Err("API key is required".to_string());
                }
                let url = format!("{base_trimmed}/balance");
                let payload = self
                    .fetch_provider_json_checked(p, &secret, &url, 20)
                    .await?;
                let avail = payload
                    .get("available_usd")
                    .and_then(Value::as_f64)
                    .filter(|n| n.is_finite())
                    .ok_or_else(|| "Invalid MartLLM balance response".to_string())?;
                Ok(Some(json!({ "limit_remaining": format!("${avail}") })))
            }
            _ => Ok(None),
        }
    }

    async fn run_generate_text_probe(
        &self,
        p: &ProviderRecord,
        base: &str,
        secret: &str,
        check_model_id: &str,
    ) -> Result<(), String> {
        let base_trimmed = base.trim_end_matches('/');
        let (url, body) = if p.api_type == "anthropic" {
            let url = if base_trimmed.ends_with("/v1/messages") || base_trimmed.ends_with("/messages") {
                base_trimmed.to_string()
            } else if base_trimmed.ends_with("/v1") {
                format!("{base_trimmed}/messages")
            } else {
                format!("{base_trimmed}/v1/messages")
            };
            let body = json!({
                "model": check_model_id,
                "messages": [{ "role": "user", "content": "Hello" }],
                "max_tokens": 16,
            });
            (url, body)
        } else if p.api_type == "gemini" {
            let url = format!(
                "{}/models/{check_model_id}:generateContent",
                Self::normalized_gemini_base(base_trimmed)
            );
            let body = json!({
                "contents": [{ "role": "user", "parts": [{ "text": "Hello" }] }],
                "generationConfig": { "maxOutputTokens": 16, "temperature": 0.2 },
            });
            (url, body)
        } else {
            let url = if base_trimmed.ends_with("/chat/completions") {
                base_trimmed.to_string()
            } else {
                format!("{base_trimmed}/chat/completions")
            };
            let body = json!({
                "model": check_model_id,
                "messages": [{ "role": "user", "content": "Hello" }],
                "max_tokens": 16,
                "temperature": 0.2,
                "stream": false,
            });
            (url, body)
        };
        let _ = self
            .send_provider_json_checked_with_status(
                p,
                secret,
                reqwest::Method::POST,
                &url,
                Some(&body),
                &[],
                20,
            )
            .await
            .map_err(|(_, e)| e)?;
        Ok(())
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
        if p.api_type == "vertex" || p.id == "vertex" {
            let project_id = p.extra.get("projectId").and_then(Value::as_str).unwrap_or("").trim();
            let location = p.extra.get("location").and_then(Value::as_str).unwrap_or("").trim();
            let client_email = p
                .extra
                .get("accountClientEmail")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let private_key = p
                .extra
                .get("accountPrivateKey")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let secret = self.resolve_provider_secret(p);
            let has_creds = !secret.trim().is_empty()
                || (!client_email.is_empty() && !private_key.is_empty());
            if project_id.is_empty() || location.is_empty() || !has_creds {
                return Ok(json!({
                    "isOk": false,
                    "errorMsg": "projectId, location, and API credentials are required for Vertex AI",
                }));
            }
            return Ok(json!({ "isOk": true, "errorMsg": Value::Null }));
        }

        let secret = match self.resolve_outbound_bearer(p).await {
            Ok(s) => s,
            Err(e) => return Ok(json!({ "isOk": false, "errorMsg": e })),
        };

        if p.api_type == "workers-ai" || p.id == "cloudflare" {
            if secret.trim().is_empty() {
                return Ok(json!({ "isOk": false, "errorMsg": "API key is required" }));
            }
            let api_root = match resolve_workers_ai_api_root(&p.base_url) {
                Ok(r) => r,
                Err(e) => return Ok(json!({ "isOk": false, "errorMsg": e })),
            };
            let url = format!("{api_root}/models/search?per_page=100&page=1");
            return match self
                .send_provider_json_checked_with_status(
                    p,
                    &secret,
                    reqwest::Method::GET,
                    &url,
                    None,
                    &[],
                    20,
                )
                .await
            {
                Ok(payload) => {
                    if let Err(e) = assert_workers_ai_success(&payload) {
                        Ok(json!({ "isOk": false, "errorMsg": e }))
                    } else {
                        Ok(json!({ "isOk": true, "errorMsg": Value::Null }))
                    }
                }
                Err((Some(status), detail)) => {
                    let short: String = detail.chars().take(200).collect();
                    let msg = if short.is_empty() {
                        format!("Cloudflare model search failed (HTTP {status})")
                    } else {
                        format!("Cloudflare model search failed (HTTP {status}): {short}")
                    };
                    Ok(json!({ "isOk": false, "errorMsg": msg }))
                }
                Err((None, e)) => Ok(json!({ "isOk": false, "errorMsg": e })),
            };
        }

        let base = match self.resolve_provider_effective_base_url(p) {
            Ok(b) if !b.is_empty() => b,
            Ok(_) => return Ok(json!({ "isOk": false, "errorMsg": "Provider baseUrl is empty" })),
            Err(e) => return Ok(json!({ "isOk": false, "errorMsg": e })),
        };

        if p.api_type == "jev" || p.id == "typesafe" {
            if secret.trim().is_empty() {
                return Ok(json!({ "isOk": false, "errorMsg": "API key is required" }));
            }
            let Some(catalog_url) = resolve_jev_catalog_url(&base) else {
                return Ok(json!({ "isOk": false, "errorMsg": JEV_BASE_URL_ERROR }));
            };
            return match self
                .send_provider_json_checked_with_status(
                    p,
                    &secret,
                    reqwest::Method::GET,
                    &catalog_url,
                    None,
                    &[],
                    20,
                )
                .await
            {
                Ok(_) => Ok(json!({ "isOk": true, "errorMsg": Value::Null })),
                Err((Some(404 | 405), _)) => Ok(json!({ "isOk": true, "errorMsg": Value::Null })),
                Err((_, e)) => Ok(json!({ "isOk": false, "errorMsg": e })),
            };
        }

        if p.api_type == "voiceai" || p.id == "voiceai" {
            if secret.trim().is_empty() {
                return Ok(json!({ "isOk": false, "errorMsg": "API key is required" }));
            }
            let url = format!("{}/api/v1/tts/voices", base.trim_end_matches('/'));
            return match self.fetch_provider_json_checked(p, &secret, &url, 20).await {
                Ok(_) => Ok(json!({ "isOk": true, "errorMsg": Value::Null })),
                Err(e) => Ok(json!({ "isOk": false, "errorMsg": e })),
            };
        }

        let pid_lower = p.id.trim().to_ascii_lowercase();

        if pid_lower == "assetfeed" {
            if secret.trim().is_empty() {
                return Ok(json!({ "isOk": false, "errorMsg": "API key is required" }));
            }
            let url = format!("{}/embeddings", base.trim_end_matches('/'));
            let body = json!({
                "model": "assetfeed/assetfeed-embed-v1.3",
                "input": ["ping"],
                "input_type": "query",
                "dimensions": 256,
            });
            return match self
                .send_provider_json_checked_with_status(
                    p,
                    &secret,
                    reqwest::Method::POST,
                    &url,
                    Some(&body),
                    &[],
                    20,
                )
                .await
            {
                Ok(payload) => {
                    let valid = payload
                        .get("data")
                        .and_then(Value::as_array)
                        .filter(|arr| arr.len() == 1)
                        .and_then(|arr| arr[0].get("embedding").and_then(Value::as_array))
                        .is_some_and(|vec| {
                            vec.len() == 256
                                && vec.iter().all(|v| v.as_f64().is_some_and(f64::is_finite))
                        });
                    if valid {
                        Ok(json!({ "isOk": true, "errorMsg": Value::Null }))
                    } else {
                        Ok(json!({ "isOk": false, "errorMsg": "Invalid embedding response" }))
                    }
                }
                Err((Some(status @ (401 | 403)), _)) => Ok(json!({
                    "isOk": false,
                    "errorMsg": format!("Authentication failed (HTTP {status}): check the API key"),
                })),
                Err((Some(status), _)) => Ok(json!({
                    "isOk": false,
                    "errorMsg": format!("Provider check failed (HTTP {status})"),
                })),
                Err((None, _)) => Ok(json!({
                    "isOk": false,
                    "errorMsg": "Provider check failed",
                })),
            };
        }

        if KEY_STATUS_CHECK_PROVIDERS.contains(&pid_lower.as_str()) {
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

        if let Some((_, check_model_id)) = GENERATE_TEXT_CHECK_PROVIDERS
            .iter()
            .find(|(id, _)| *id == pid_lower)
        {
            if secret.trim().is_empty() && !is_keyless_local_provider(&p.id, &base) {
                return Ok(json!({ "isOk": false, "errorMsg": "API key is required" }));
            }
            return match self
                .run_generate_text_probe(p, &base, &secret, check_model_id)
                .await
            {
                Ok(()) => Ok(json!({ "isOk": true, "errorMsg": Value::Null })),
                Err(e) => Ok(json!({ "isOk": false, "errorMsg": e })),
            };
        }

        if API_KEY_REQUIRED_PRESET_IDS.contains(&pid_lower.as_str())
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
        let pid_lower = provider_id.trim().to_ascii_lowercase();

        if p.api_type == "jev" || pid_lower == "typesafe" {
            let models = payload
                .get("models")
                .and_then(Value::as_array)
                .ok_or_else(|| "Invalid TypeSafe model catalog response".to_string())?;
            let mut seen = HashSet::new();
            let mut out = Vec::new();
            for item in models {
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if name.is_empty() || !seen.insert(name.to_string()) {
                    continue;
                }
                let mut m = json!({
                    "id": name,
                    "name": name,
                    "group": "default",
                    "providerId": provider_id,
                    "vision": false,
                    "functionCall": false,
                    "reasoning": false,
                    "enableSearch": false,
                    "contextLength": 64000,
                    "type": "judgment",
                });
                if let Some(desc) = item
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    m["description"] = json!(desc);
                }
                out.push(m);
            }
            return Ok(out);
        }

        if p.api_type == "workers-ai" || pid_lower == "cloudflare" {
            assert_workers_ai_success(payload)?;
            let mut out = Vec::new();
            let mut seen = HashSet::new();
            if let Some(arr) = payload.get("result").and_then(Value::as_array) {
                for item in arr {
                    let name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("");
                    if name.is_empty() || !seen.insert(name.to_string()) {
                        continue;
                    }
                    let task_raw = item
                        .get("task")
                        .and_then(|t| {
                            t.as_str().or_else(|| {
                                t.get("name")
                                    .and_then(Value::as_str)
                                    .or_else(|| t.get("id").and_then(Value::as_str))
                            })
                        })
                        .unwrap_or("");
                    let task_norm = task_raw
                        .replace(['-', '_'], " ")
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .to_ascii_lowercase();
                    let model_type = if is_jev_judgment_model_id(name) {
                        Some("judgment")
                    } else if task_norm == "text generation" {
                        Some("chat")
                    } else if task_norm == "text embeddings" {
                        Some("embedding")
                    } else {
                        None
                    };
                    let Some(mt) = model_type else { continue };
                    let mut m = json!({
                        "id": name,
                        "name": name,
                        "group": "default",
                        "providerId": provider_id,
                        "type": mt,
                    });
                    if mt == "judgment" {
                        m["contextLength"] = json!(32000);
                    }
                    if let Some(desc) = item
                        .get("description")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        m["description"] = json!(desc);
                    }
                    out.push(m);
                }
            }
            if !seen.contains(WORKERS_AI_JEV_MODEL_ID) {
                out.extend(bundled_preset_models_for_provider("cloudflare"));
            }
            return Ok(out);
        }

        if p.api_type == "voiceai" || pid_lower == "voiceai" {
            let arr = payload.as_array().cloned().unwrap_or_default();
            let mut out = vec![json!({
                "id": "default",
                "name": "Default Voice",
                "group": "default",
                "providerId": provider_id,
                "type": "tts",
            })];
            let mut seen = HashSet::from(["default".to_string()]);
            for item in arr {
                let vid = item
                    .get("voice_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if vid.is_empty() || !seen.insert(vid.to_string()) {
                    continue;
                }
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(vid);
                out.push(json!({
                    "id": vid,
                    "name": name,
                    "group": "default",
                    "providerId": provider_id,
                    "type": "tts",
                }));
            }
            return Ok(out);
        }

        if p.api_type == "apimart" || pid_lower == "apimart" {
            return self.discover_apimart_models(provider_id, payload);
        }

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

        if matches!(pid_lower.as_str(), "dory2-metal" | "openllm") {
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

        if pid_lower == "rapid-mlx" {
            for item in records {
                let model_id = item
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if model_id.is_empty() || !seen.insert(model_id.to_string()) {
                    continue;
                }
                let raw_caps = item.get("capabilities");
                let capabilities: Vec<&str> = raw_caps
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                if raw_caps.is_some() && !capabilities.iter().any(|c| *c == "text") {
                    continue;
                }
                let mut entry = json!({
                    "id": model_id,
                    "name": model_id,
                    "group": "default",
                    "providerId": provider_id,
                    "type": "chat",
                    "vision": capabilities.iter().any(|c| *c == "vision"),
                    "functionCall": capabilities.iter().any(|c| *c == "tools"),
                });
                if let Some(ctx) = positive_u64(item.get("max_model_len"))
                    .or_else(|| positive_u64(item.get("context_window")))
                {
                    entry["contextLength"] = json!(ctx);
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

        if pid_lower == "litellm" {
            if records.iter().any(|r| r.get("model_name").is_some()) {
                return Ok(Self::discover_litellm_info_records(provider_id, &records));
            }
            // Fall through to standard OpenAI filter, stripping wildcard `*` entries below.
        }

        if pid_lower == "runcrate" {
            for item in records {
                let model_id = item
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let output_mods: Vec<&str> = item
                    .get("output_modalities")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                let input_mods: Vec<&str> = item
                    .get("input_modalities")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                if model_id.is_empty()
                    || !output_mods.iter().any(|m| *m == "text")
                    || !input_mods.iter().any(|m| *m == "text")
                    || !seen.insert(model_id.to_string())
                {
                    continue;
                }
                let mut entry = json!({
                    "id": model_id,
                    "name": model_id,
                    "group": "default",
                    "providerId": provider_id,
                    "type": "chat",
                    "vision": input_mods.iter().any(|m| *m == "image"),
                });
                if let Some(features) = item.get("supported_features").and_then(Value::as_array) {
                    let f: Vec<&str> = features.iter().filter_map(Value::as_str).collect();
                    entry["functionCall"] = json!(f.iter().any(|x| *x == "tools"));
                    entry["reasoning"] = json!(f.iter().any(|x| *x == "reasoning"));
                }
                if let Some(ctx) = positive_u64(item.get("context_length")) {
                    entry["contextLength"] = json!(ctx);
                }
                if let Some(mt) = positive_u64(item.get("max_output_length")) {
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

        if pid_lower == "amuxai" {
            for item in records {
                let model_id = item
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if model_id.is_empty() || !seen.insert(model_id.to_string()) {
                    continue;
                }
                let model_type_str = item
                    .get("model_type")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let protocols: Option<Vec<&str>> = item
                    .get("protocols")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).collect());
                let resolved_type = if model_type_str == "chat" {
                    if let Some(protos) = &protocols {
                        if !protos.iter().any(|x| *x == "openai_chat") {
                            continue;
                        }
                    }
                    "chat"
                } else if model_type_str == "embedding" {
                    if let Some(protos) = &protocols {
                        if !protos.iter().any(|x| *x == "openai_embeddings") {
                            continue;
                        }
                    }
                    "embedding"
                } else {
                    continue;
                };
                let display_name = item
                    .get("display_name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(model_id);
                let mut entry = json!({
                    "id": model_id,
                    "name": display_name,
                    "group": "default",
                    "providerId": provider_id,
                    "type": resolved_type,
                });
                if let Some(ctx) = positive_u64(item.get("context_length")) {
                    entry["contextLength"] = json!(ctx);
                }
                if let Some(mt) = positive_u64(item.get("max_output")) {
                    entry["maxTokens"] = json!(mt);
                }
                if resolved_type == "chat" {
                    if let Some(caps_obj) = item.get("capabilities").and_then(Value::as_object) {
                        if let Some(v) = caps_obj.get("vision").and_then(Value::as_bool) {
                            entry["vision"] = json!(v);
                        }
                        if let Some(v) = caps_obj.get("tools").and_then(Value::as_bool) {
                            entry["functionCall"] = json!(v);
                        }
                        if let Some(v) = caps_obj.get("reasoning").and_then(Value::as_bool) {
                            entry["reasoning"] = json!(v);
                        }
                    }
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

        if pid_lower == "genmagic" {
            for item in records {
                let model_id = item
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if model_id.is_empty() || !seen.insert(model_id.to_string()) {
                    continue;
                }
                if let Some(cat) = item.get("category").and_then(Value::as_str) {
                    if cat != "text" {
                        continue;
                    }
                }
                let name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(model_id);
                let mut entry = json!({
                    "id": model_id,
                    "name": name,
                    "group": "default",
                    "providerId": provider_id,
                    "type": "chat",
                });
                if let Some(ctx) = positive_u64(item.get("context_length")) {
                    entry["contextLength"] = json!(ctx);
                }
                if let Some(mt) = positive_u64(item.get("max_output_tokens")) {
                    entry["maxTokens"] = json!(mt);
                }
                if let Some(caps_obj) = item.get("capabilities").and_then(Value::as_object) {
                    if let Some(v) = caps_obj.get("vision").and_then(Value::as_bool) {
                        entry["vision"] = json!(v);
                    }
                    if let Some(v) = caps_obj.get("tools").and_then(Value::as_bool) {
                        entry["functionCall"] = json!(v);
                    }
                    if let Some(v) = caps_obj.get("reasoning").and_then(Value::as_bool) {
                        entry["reasoning"] = json!(v);
                    }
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

        if pid_lower == "lazu" {
            for item in records {
                let model_id = item
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let Some(endpoints) = item
                    .get("supported_endpoint_types")
                    .and_then(Value::as_array)
                else {
                    continue;
                };
                if model_id.is_empty() || !seen.insert(model_id.to_string()) {
                    continue;
                }
                let ep_strs: Vec<&str> = endpoints.iter().filter_map(Value::as_str).collect();
                let is_embedding = ep_strs.iter().any(|e| *e == "embeddings");
                let has_text_out = item
                    .pointer("/modality/output")
                    .and_then(Value::as_array)
                    .is_some_and(|a| a.iter().any(|x| x.as_str() == Some("text")));
                if !is_embedding && !(ep_strs.iter().any(|e| *e == "openai") && has_text_out) {
                    continue;
                }
                let mut entry = json!({
                    "id": model_id,
                    "name": model_id,
                    "group": "default",
                    "providerId": provider_id,
                    "type": if is_embedding { "embedding" } else { "chat" },
                });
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

        if pid_lower == "assetfeed" {
            for item in records {
                let model_id = item
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if model_id.is_empty() || !seen.insert(model_id.to_string()) {
                    continue;
                }
                let mt = if model_id.contains("embed") {
                    "embedding"
                } else if model_id.contains("rerank") {
                    "rerank"
                } else {
                    continue;
                };
                out.push(json!({
                    "id": model_id,
                    "name": model_id,
                    "group": mt,
                    "providerId": provider_id,
                    "type": mt,
                }));
            }
            return Ok(out);
        }

        if pid_lower == "greenpt" {
            for item in records {
                let model_id = item
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if model_id.is_empty()
                    || GREENPT_NON_OPENAI_MODEL_IDS.contains(&model_id)
                    || !seen.insert(model_id.to_string())
                {
                    continue;
                }
                let mt = if model_id.contains("embedding") {
                    "embedding"
                } else if model_id.contains("rerank") {
                    "rerank"
                } else {
                    "chat"
                };
                let mut entry = json!({
                    "id": model_id,
                    "name": model_id,
                    "group": if mt == "chat" { "Chat" } else { mt },
                    "providerId": provider_id,
                    "type": mt,
                });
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
            out.sort_by_key(|m| {
                let id = m.get("id").and_then(Value::as_str).unwrap_or("");
                GREENPT_RECOMMENDED_MODEL_IDS
                    .iter()
                    .position(|r| *r == id)
                    .unwrap_or(usize::MAX)
            });
            return Ok(out);
        }

        if pid_lower == "requesty" {
            for item in records {
                let model_id = item
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let api = item.get("api").and_then(Value::as_str).unwrap_or("chat");
                if model_id.is_empty()
                    || !matches!(api, "chat" | "embedding")
                    || !seen.insert(model_id.to_string())
                {
                    continue;
                }
                let mut entry = json!({
                    "id": model_id,
                    "name": model_id,
                    "group": "default",
                    "providerId": provider_id,
                    "type": if api == "embedding" { "embedding" } else { "chat" },
                });
                if let Some(ctx) = positive_u64(item.get("context_window")) {
                    entry["contextLength"] = json!(ctx);
                }
                if let Some(mt) = positive_u64(item.get("max_output_tokens")) {
                    entry["maxTokens"] = json!(mt);
                }
                if let Some(v) = item.get("supports_vision").and_then(Value::as_bool) {
                    entry["vision"] = json!(v);
                }
                if let Some(v) = item.get("supports_tool_calling").and_then(Value::as_bool) {
                    entry["functionCall"] = json!(v);
                }
                if let Some(v) = item.get("supports_reasoning").and_then(Value::as_bool) {
                    entry["reasoning"] = json!(v);
                }
                out.push(entry);
            }
            return Ok(out);
        }

        if pid_lower == "opencode-go" {
            for item in records {
                let model_id = item
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if model_id.is_empty() || !seen.insert(model_id.to_string()) {
                    continue;
                }
                let is_anthropic = is_opencode_go_anthropic_route(provider_id, model_id);
                let endpoint_type = if is_anthropic { "anthropic" } else { "openai" };
                let caps = self.resolve_model_capabilities(provider_id, model_id);
                let mut entry = json!({
                    "id": model_id,
                    "name": model_id,
                    "group": if is_anthropic { "Messages" } else { "Chat Completions" },
                    "providerId": provider_id,
                    "endpointType": endpoint_type,
                    "supportedEndpointTypes": [endpoint_type],
                    "ownedBy": item.get("owned_by").and_then(Value::as_str).unwrap_or("opencode"),
                    "vision": caps.vision,
                    "functionCall": caps.function_call,
                    "reasoning": caps.reasoning,
                    "enableSearch": caps.enable_search,
                    "contextLength": caps.context_length,
                    "type": "chat",
                });
                if !caps.derived_max_tokens {
                    entry["maxTokens"] = json!(caps.max_tokens);
                }
                out.push(entry);
            }
            return Ok(out);
        }

        if matches!(pid_lower.as_str(), "openrouter" | "ppio" | "groq" | "tokenflux" | "302ai") {
            return Ok(self.discover_openai_derived_models(provider_id, &pid_lower, &records));
        }

        static FLUENCE_EXCLUDE_RE: OnceLock<Regex> = OnceLock::new();
        static RUAPI_EXCLUDE_RE: OnceLock<Regex> = OnceLock::new();
        static AIRUB_EXCLUDE_RE: OnceLock<Regex> = OnceLock::new();
        static XIUAI_EXCLUDE_RE: OnceLock<Regex> = OnceLock::new();
        static INFER_ALLOW_RE: OnceLock<Regex> = OnceLock::new();
        let fluence_exclude =
            FLUENCE_EXCLUDE_RE.get_or_init(|| Regex::new(r"(?i)image|video|embed").unwrap());
        let ruapi_exclude = RUAPI_EXCLUDE_RE
            .get_or_init(|| Regex::new(r"(?i)image|banana|seedance|video|embed").unwrap());
        let airub_exclude = AIRUB_EXCLUDE_RE.get_or_init(|| {
            Regex::new(r"(?i)image|banana|video|veo|vidu|kling|pixverse|embed").unwrap()
        });
        let xiuai_exclude = XIUAI_EXCLUDE_RE
            .get_or_init(|| Regex::new(r"(?i)image|seedance|minimax-h\d|video|embed").unwrap());
        let infer_allow =
            INFER_ALLOW_RE.get_or_init(|| Regex::new(r"(?i)^infer/gpt-\d").unwrap());

        let is_responses_transport = p.api_type == "openai-responses" || pid_lower == "infer";
        let supports_openai_embeddings = !NO_EMBEDDING_PRESET_IDS.contains(&pid_lower.as_str());

        for item in records {
            let model_id = item
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if model_id.is_empty() || seen.contains(model_id) {
                continue;
            }
            if pid_lower == "litellm" && model_id.contains('*') {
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

            if pid_lower == "droprouter" && item.get("type").and_then(Value::as_str) != Some("chat") {
                continue;
            }

            if pid_lower == "hopscotch" {
                let has_chat = item
                    .pointer("/uniblock/endpoint_families")
                    .and_then(Value::as_array)
                    .is_some_and(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .any(|f| f == "chat_completions")
                    });
                if !has_chat {
                    continue;
                }
            }

            if pid_lower == "kunavo"
                && item.pointer("/kunavo/endpoint").and_then(Value::as_str) != Some("chat")
            {
                continue;
            }

            if pid_lower == "heabsy" {
                if let Some(t) = item.get("type").and_then(Value::as_str) {
                    if t != "chat" {
                        continue;
                    }
                }
            }

            if pid_lower == "ruapi" && ruapi_exclude.is_match(model_id) {
                continue;
            }
            if pid_lower == "airub" && airub_exclude.is_match(model_id) {
                continue;
            }
            if pid_lower == "xiuai" && xiuai_exclude.is_match(model_id) {
                continue;
            }
            if matches!(pid_lower.as_str(), "astraflow" | "astraflow-cn") {
                let lower = model_id.to_ascii_lowercase();
                if ASTRAFLOW_NON_CHAT_PATTERNS.iter().any(|pat| lower.contains(pat)) {
                    continue;
                }
            }
            if pid_lower == "cloudgpu" && is_non_chat_catalog_model_id(model_id) {
                continue;
            }
            if pid_lower == "obscurify"
                && (item.get("decisions").and_then(Value::as_bool) == Some(true)
                    || is_jev_judgment_model_id(model_id)
                    || is_non_chat_catalog_model_id(model_id))
            {
                continue;
            }
            if pid_lower == "together"
                && !matches!(
                    item.get("type").and_then(Value::as_str),
                    Some("chat" | "language")
                )
            {
                continue;
            }
            if pid_lower == "apimodels"
                && item.get("modality").and_then(Value::as_str) != Some("chat")
            {
                continue;
            }
            if pid_lower == "apistore" && item.get("kind").and_then(Value::as_str) != Some("chat") {
                continue;
            }

            if pid_lower == "fluence" {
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

            if pid_lower == "gutsverse" && !GUTSVERSE_MODEL_ALLOWLIST.contains(&model_id) {
                continue;
            }

            if pid_lower == "infer" {
                let is_relay_gen = item
                    .pointer("/relay/generation")
                    .is_some_and(|v| !v.is_null() && v != &Value::Bool(false) && v != &json!(0) && v != &json!(""));
                if !infer_allow.is_match(model_id) || is_relay_gen {
                    continue;
                }
            }

            seen.insert(model_id.to_string());
            let caps = self.resolve_model_capabilities(provider_id, model_id);
            let model_type = endpoint_outcome
                .model_type
                .unwrap_or(caps.model_type.as_str());
            let group = if pid_lower == "zenmux" {
                "ZenMux"
            } else {
                "default"
            };
            let display_name = if matches!(pid_lower.as_str(), "impact-relay" | "uncensoredlabs") {
                item.get("display_name")
                    .or_else(|| item.get("name"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(model_id)
            } else {
                model_id
            };
            let mut entry = json!({
                "id": model_id,
                "name": display_name,
                "group": group,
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
            if matches!(
                pid_lower.as_str(),
                "apistore" | "obscurify" | "demonroute" | "impact-relay" | "uncensoredlabs" | "wiro"
            ) {
                if let Some(ctx) = positive_u64(item.get("context_length"))
                    .or_else(|| positive_u64(item.get("context_window")))
                {
                    entry["contextLength"] = json!(ctx);
                }
                if let Some(mt) = positive_u64(item.get("max_output_tokens"))
                    .or_else(|| positive_u64(item.get("max_tokens")))
                {
                    entry["maxTokens"] = json!(mt);
                }
            }
            if pid_lower == "obscurify" {
                if let Some(tools) = item.get("tools").and_then(Value::as_bool) {
                    entry["functionCall"] = json!(tools);
                }
            }
            if pid_lower == "wiro" {
                if let Some(caps_obj) = item.get("capabilities").and_then(Value::as_object) {
                    if let Some(mods) = caps_obj.get("input_modalities").and_then(Value::as_array) {
                        entry["vision"] = json!(mods.iter().any(|m| m.as_str() == Some("image")));
                    }
                    if let Some(ft) = caps_obj.get("function_tools").and_then(Value::as_bool) {
                        entry["functionCall"] = json!(ft);
                    }
                }
            }
            if matches!(pid_lower.as_str(), "impact-relay" | "uncensoredlabs") {
                if let Some(cap_arr) = item.get("capabilities").and_then(Value::as_array) {
                    let cs: Vec<&str> = cap_arr.iter().filter_map(Value::as_str).collect();
                    entry["vision"] = json!(cs.iter().any(|c| *c == "images" || *c == "vision"));
                    entry["functionCall"] = json!(cs.iter().any(|c| *c == "tools"));
                    entry["reasoning"] = json!(cs.iter().any(|c| *c == "reasoning"));
                }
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

    fn discover_apimart_models(&self, provider_id: &str, payload: &Value) -> Result<Vec<Value>, String> {
        let Some(root) = payload.as_object() else {
            return Err("Invalid APIMart model catalog response".to_string());
        };
        if root.get("success") == Some(&Value::Bool(false)) {
            return Err("Invalid APIMart model catalog response".to_string());
        }
        if let Some(obj) = root.get("object").and_then(Value::as_str) {
            if obj != "list" {
                return Err("Invalid APIMart model catalog response".to_string());
            }
        }
        let Some(arr) = root.get("data").and_then(Value::as_array) else {
            return Err("Invalid APIMart model catalog response".to_string());
        };
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for record in arr {
            let id = record
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if id.is_empty() || id.to_ascii_lowercase().contains("moderation") || !seen.insert(id.to_string()) {
                continue;
            }
            let lower = id.to_ascii_lowercase();
            let category = record
                .get("category")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "unknown".to_string());
            let operation = record
                .pointer("/parameters/operation")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase());
            let endpoint = record
                .pointer("/parameters/endpoint")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase());
            let cap_tags: Vec<String> = record
                .get("capability_tags")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(|s| s.trim().to_ascii_lowercase())
                        .collect()
                })
                .unwrap_or_default();

            let model_type = if category == "image"
                || operation.as_deref() == Some("image_generation")
                || endpoint.as_deref().is_some_and(|e| e.ends_with("/images/generations"))
            {
                "imageGeneration"
            } else if category == "video"
                || operation.as_deref() == Some("video_generation")
                || endpoint.as_deref().is_some_and(|e| e.ends_with("/videos/generations"))
            {
                "videoGeneration"
            } else if cap_tags.iter().any(|t| t == "embedding") || lower.contains("embedding") {
                "embedding"
            } else if endpoint.as_deref().is_some_and(|e| e.ends_with("/audio/speech"))
                || lower.contains("tts")
                || lower.starts_with("speech-")
            {
                "tts"
            } else {
                "chat"
            };

            if category == "audio"
                && model_type != "tts"
                && !lower.contains("whisper")
                && !lower.contains("transcri")
            {
                continue;
            }

            let endpoint_type = if model_type == "imageGeneration" {
                "image-generation"
            } else if model_type == "videoGeneration" {
                "video-generation"
            } else if model_type != "chat" {
                "openai"
            } else if endpoint.as_deref().is_some_and(|e| e.ends_with("/responses"))
                || is_apimart_responses_route("apimart", "apimart", id)
            {
                "openai-response"
            } else if endpoint.as_deref().is_some_and(|e| e.ends_with("/messages")) {
                "anthropic"
            } else if endpoint
                .as_deref()
                .is_some_and(|e| e.contains("/v1beta") && e.contains("/models/"))
            {
                "gemini"
            } else {
                "openai"
            };

            let group = if category == "unknown" {
                "APIMart".to_string()
            } else {
                let mut chars = category.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                    None => "APIMart".to_string(),
                }
            };
            let name = record
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(id);
            let mut entry = json!({
                "id": id,
                "name": name,
                "group": group,
                "providerId": provider_id,
                "type": model_type,
                "endpointType": endpoint_type,
            });
            if cap_tags.iter().any(|t| t == "vision" || t == "omni") {
                entry["vision"] = json!(true);
            }
            if let Some(ctx) = positive_u64(record.get("context_length"))
                .or_else(|| positive_u64(record.get("input_token_limit")))
            {
                entry["contextLength"] = json!(ctx);
            }
            if let Some(mt) = positive_u64(record.get("max_tokens"))
                .or_else(|| positive_u64(record.get("max_output_tokens")))
                .or_else(|| positive_u64(record.get("output_token_limit")))
            {
                entry["maxTokens"] = json!(mt);
            }
            if let Some(owned) = record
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

    fn discover_litellm_info_records(provider_id: &str, records: &[Value]) -> Vec<Value> {
        let mut by_id: HashMap<String, Value> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        for record in records {
            let model_id = record
                .get("model_name")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if model_id.is_empty() || model_id.contains('*') {
                continue;
            }
            let info = record.get("model_info").and_then(Value::as_object);
            let mode = info
                .and_then(|i| i.get("mode").and_then(Value::as_str))
                .unwrap_or("chat");
            let model_type = match mode {
                "chat" | "responses" => "chat",
                "embedding" => "embedding",
                "image_generation" => "imageGeneration",
                "video_generation" => "videoGeneration",
                "audio_speech" => "tts",
                _ => continue,
            };
            let ctx = info.and_then(|i| positive_u64(i.get("max_input_tokens")));
            let mt = info.and_then(|i| positive_u64(i.get("max_output_tokens")));
            let vision = info.and_then(|i| i.get("supports_vision").and_then(Value::as_bool));
            let fn_call =
                info.and_then(|i| i.get("supports_function_calling").and_then(Value::as_bool));
            let reasoning = info.and_then(|i| i.get("supports_reasoning").and_then(Value::as_bool));

            if let Some(existing) = by_id.get_mut(model_id) {
                if let Some(c) = ctx {
                    let prev = existing.get("contextLength").and_then(Value::as_u64).unwrap_or(c);
                    existing["contextLength"] = json!(prev.min(c));
                }
                if let Some(m) = mt {
                    let prev = existing.get("maxTokens").and_then(Value::as_u64).unwrap_or(m);
                    existing["maxTokens"] = json!(prev.min(m));
                }
                existing["vision"] = json!(
                    existing.get("vision").and_then(Value::as_bool) == Some(true)
                        && vision == Some(true)
                );
                existing["functionCall"] = json!(
                    existing.get("functionCall").and_then(Value::as_bool) == Some(true)
                        && fn_call == Some(true)
                );
                existing["reasoning"] = json!(
                    existing.get("reasoning").and_then(Value::as_bool) == Some(true)
                        && reasoning == Some(true)
                );
                continue;
            }

            let raw_group = info
                .and_then(|i| i.get("litellm_provider").and_then(Value::as_str))
                .unwrap_or("default");
            let stripped = raw_group
                .strip_prefix("text-completion-")
                .unwrap_or(raw_group);
            let group = stripped
                .split('-')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or("default");

            let mut entry = json!({
                "id": model_id,
                "name": model_id,
                "group": group,
                "providerId": provider_id,
                "type": model_type,
            });
            if let Some(c) = ctx {
                entry["contextLength"] = json!(c);
            }
            if let Some(m) = mt {
                entry["maxTokens"] = json!(m);
            }
            if let Some(v) = vision {
                entry["vision"] = json!(v);
            }
            if let Some(v) = fn_call {
                entry["functionCall"] = json!(v);
            }
            if let Some(v) = reasoning {
                entry["reasoning"] = json!(v);
            }
            order.push(model_id.to_string());
            by_id.insert(model_id.to_string(), entry);
        }
        order.into_iter().filter_map(|id| by_id.remove(&id)).collect()
    }

    fn discover_openai_derived_models(
        &self,
        provider_id: &str,
        strategy: &str,
        records: &[Value],
    ) -> Vec<Value> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for model in records {
            let model_id = model
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if model_id.is_empty() || !seen.insert(model_id.to_string()) {
                continue;
            }
            if strategy == "groq" {
                let inactive = model.get("status").and_then(Value::as_i64) == Some(0)
                    || model.get("active").and_then(Value::as_bool) == Some(false);
                if inactive {
                    continue;
                }
            }
            let features: Option<Vec<&str>> = model
                .get("features")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect());
            let supported_params: Option<Vec<&str>> = model
                .get("supported_parameters")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect());
            let input_modalities: Option<Vec<&str>> = model
                .pointer("/architecture/input_modalities")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect());

            let context_length = match strategy {
                "openrouter" => positive_u64(model.get("context_length"))
                    .or_else(|| positive_u64(model.pointer("/top_provider/context_length"))),
                "ppio" => positive_u64(model.get("context_size")),
                "groq" => positive_u64(model.get("context_size"))
                    .or_else(|| positive_u64(model.get("context_window"))),
                "tokenflux" => positive_u64(model.get("context_length")),
                _ => positive_u64(model.get("content_length")),
            };
            let max_tokens = match strategy {
                "openrouter" => positive_u64(model.pointer("/top_provider/max_completion_tokens")),
                "ppio" => positive_u64(model.get("max_output_tokens")),
                "groq" => positive_u64(model.get("max_output_tokens"))
                    .or_else(|| positive_u64(model.get("max_tokens"))),
                "tokenflux" => None,
                _ => positive_u64(model.get("max_completion_tokens")),
            };
            let fn_call = match strategy {
                "openrouter" => supported_params
                    .as_ref()
                    .map(|p| p.iter().any(|x| *x == "tools")),
                "ppio" | "groq" => features
                    .as_ref()
                    .map(|f| f.iter().any(|x| *x == "function-calling")),
                "tokenflux" => None,
                _ => model.get("supported_tools").and_then(Value::as_bool),
            };
            let vision = match strategy {
                "openrouter" => input_modalities
                    .as_ref()
                    .map(|m| m.iter().any(|x| *x == "image")),
                "ppio" | "groq" => features.as_ref().map(|f| f.iter().any(|x| *x == "vision")),
                "tokenflux" => model.get("supports_vision").and_then(Value::as_bool),
                _ => model.get("supports_vision").and_then(Value::as_bool).or_else(|| {
                    input_modalities
                        .as_ref()
                        .map(|m| m.iter().any(|x| *x == "image"))
                }),
            };
            let reasoning = if strategy == "openrouter" {
                supported_params.as_ref().map(|p| {
                    p.iter()
                        .any(|x| *x == "reasoning" || *x == "include_reasoning")
                })
            } else {
                None
            };
            let display_name = match strategy {
                "ppio" | "groq" => model
                    .get("display_name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(model_id),
                "tokenflux" | "openrouter" => model
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(model_id),
                _ => model_id,
            };

            let caps = self.resolve_model_capabilities(provider_id, model_id);
            let mut entry = json!({
                "id": model_id,
                "name": display_name,
                "group": "default",
                "providerId": provider_id,
                "vision": vision.unwrap_or(caps.vision),
                "functionCall": fn_call.unwrap_or(caps.function_call),
                "reasoning": reasoning.unwrap_or(caps.reasoning),
                "enableSearch": caps.enable_search,
                "contextLength": context_length.unwrap_or(caps.context_length),
                "type": caps.model_type,
            });
            if let Some(mt) = max_tokens {
                entry["maxTokens"] = json!(mt);
            } else if !caps.derived_max_tokens {
                entry["maxTokens"] = json!(caps.max_tokens);
            }
            if let Some(desc) = model.get("description").and_then(Value::as_str) {
                entry["description"] = json!(desc);
            }
            out.push(entry);
        }
        out
    }

    fn persist_discovered_models(
        &self,
        provider_id: &str,
        discovered: &[Value],
        catalog_source: &str,
    ) -> Result<(), String> {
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
                 VALUES (?1, 1, ?2, ?3, ?2)
                 ON CONFLICT(provider_id) DO UPDATE SET
                   revision = provider_catalog_state.revision + 1,
                   fetched_at = excluded.fetched_at,
                   source = excluded.source,
                   updated_at = excluded.updated_at",
                params![provider_id, now, catalog_source],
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
        Ok(())
    }

    pub async fn refresh_remote_models(&self, provider_id: &str) -> Result<Vec<Value>, String> {
        let Some(p) = self.get_provider(provider_id)? else {
            return Err(format!("Provider not found: {provider_id}"));
        };
        let pid_lower = p.id.trim().to_ascii_lowercase();

        // 19 provider-db-backed built-in providers use the bundled/cached provider-db catalog directly.
        if !p.custom && provider_db_backed_config(&pid_lower).is_some() {
            let db_models = self.db_models_for_provider(provider_id);
            self.persist_discovered_models(provider_id, &db_models, "provider-db")?;
            return Ok(self.list_models_for_provider(provider_id)?.0);
        }

        // Cloudflare Workers AI paginated model search + guaranteed typesafe/jev judgment model.
        if p.api_type == "workers-ai" || pid_lower == "cloudflare" {
            let secret = self.resolve_outbound_bearer(&p).await?;
            let fallback = bundled_preset_models_for_provider("cloudflare");
            if secret.trim().is_empty() {
                self.persist_discovered_models(provider_id, &fallback, "provider-db")?;
                return Ok(self.list_models_for_provider(provider_id)?.0);
            }
            let discovered = match resolve_workers_ai_api_root(&p.base_url) {
                Ok(api_root) => {
                    let mut all_records: Vec<Value> = Vec::new();
                    for page in 1..=5 {
                        let url = format!("{api_root}/models/search?per_page=100&page={page}");
                        match self.fetch_provider_json_checked(&p, &secret, &url, 20).await {
                            Ok(payload) => {
                                if assert_workers_ai_success(&payload).is_err() {
                                    break;
                                }
                                let page_items = payload
                                    .get("result")
                                    .and_then(Value::as_array)
                                    .cloned()
                                    .unwrap_or_default();
                                let count = page_items.len();
                                all_records.extend(page_items);
                                let total_pages = payload
                                    .pointer("/result_info/total_pages")
                                    .and_then(Value::as_u64);
                                if count == 0 || total_pages.is_some_and(|tp| page >= tp) {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    if all_records.is_empty() {
                        fallback
                    } else {
                        self.discover_models_from_payload(&p, &json!({ "result": all_records }))
                            .unwrap_or(fallback)
                    }
                }
                Err(_) => fallback,
            };
            self.persist_discovered_models(provider_id, &discovered, "remote")?;
            return Ok(self.list_models_for_provider(provider_id)?.0);
        }

        let base = self.resolve_provider_effective_base_url(&p)?;
        if base.is_empty() {
            let fallback = self.db_models_for_provider(provider_id);
            if !fallback.is_empty() {
                self.persist_discovered_models(provider_id, &fallback, "provider-db")?;
                return Ok(self.list_models_for_provider(provider_id)?.0);
            }
            return Ok(Vec::new());
        }
        let secret = self.resolve_outbound_bearer(&p).await?;

        // TypeSafe (jev): fall back to bundled jev-latest / jev-1.13.0 if unauthenticated or catalog missing.
        if p.api_type == "jev" || pid_lower == "typesafe" {
            let fallback = bundled_preset_models_for_provider("typesafe");
            if secret.trim().is_empty() {
                self.persist_discovered_models(provider_id, &fallback, "provider-db")?;
                return Ok(self.list_models_for_provider(provider_id)?.0);
            }
            let discovered = match self.build_models_url(&p, &base, &secret) {
                Ok(url) => match self.fetch_provider_json_checked(&p, &secret, &url, 20).await {
                    Ok(body) => {
                        let parsed = self.discover_models_from_payload(&p, &body).unwrap_or_default();
                        if parsed.is_empty() { fallback } else { parsed }
                    }
                    Err(_) => fallback,
                },
                Err(_) => fallback,
            };
            self.persist_discovered_models(provider_id, &discovered, "remote")?;
            return Ok(self.list_models_for_provider(provider_id)?.0);
        }

        // LiteLLM: try `/model/info` first, falling back to `/models` on 401/403/404 or empty list.
        if pid_lower == "litellm" {
            let info_url = format!("{}/model/info", Self::litellm_proxy_root(&base));
            let info_models = match self
                .send_provider_json_checked_with_status(
                    &p,
                    &secret,
                    reqwest::Method::GET,
                    &info_url,
                    None,
                    &[],
                    20,
                )
                .await
            {
                Ok(payload) => self.discover_models_from_payload(&p, &payload).unwrap_or_default(),
                Err((Some(401 | 403 | 404), _)) => Vec::new(),
                Err((_, e)) => return Err(format!("fetch models failed: {e}")),
            };
            let discovered = if !info_models.is_empty() {
                info_models
            } else {
                let url = self.build_models_url(&p, &base, &secret)?;
                let body = self
                    .fetch_provider_json_checked(&p, &secret, &url, 20)
                    .await
                    .map_err(|e| format!("fetch models failed: {e}"))?;
                self.discover_models_from_payload(&p, &body)?
            };
            self.persist_discovered_models(provider_id, &discovered, "remote")?;
            return Ok(self.list_models_for_provider(provider_id)?.0);
        }

        // Requesty: merge `/models/managed` (group "Managed") ahead of `/models`.
        if pid_lower == "requesty" {
            let url = self.build_models_url(&p, &base, &secret)?;
            let catalog_body = self
                .fetch_provider_json_checked(&p, &secret, &url, 20)
                .await
                .map_err(|e| format!("fetch models failed: {e}"))?;
            let catalog_models = self.discover_models_from_payload(&p, &catalog_body)?;
            let managed_url = format!("{}/models/managed", base.trim_end_matches('/'));
            let mut combined: Vec<Value> = Vec::new();
            let mut seen = HashSet::new();
            if let Ok(managed_body) = self
                .fetch_provider_json_checked(&p, &secret, &managed_url, 20)
                .await
            {
                if let Ok(managed_models) = self.discover_models_from_payload(&p, &managed_body) {
                    for mut m in managed_models {
                        if let Some(id) = m.get("id").and_then(Value::as_str).map(String::from) {
                            if seen.insert(id) {
                                m["group"] = json!("Managed");
                                combined.push(m);
                            }
                        }
                    }
                }
            }
            for m in catalog_models {
                if let Some(id) = m.get("id").and_then(Value::as_str).map(String::from) {
                    if seen.insert(id) {
                        combined.push(m);
                    }
                }
            }
            self.persist_discovered_models(provider_id, &combined, "remote")?;
            return Ok(self.list_models_for_provider(provider_id)?.0);
        }

        let url = self.build_models_url(&p, &base, &secret)?;
        let body = match self.fetch_provider_json_checked(&p, &secret, &url, 20).await {
            Ok(b) => b,
            Err(e) => {
                if !p.custom && matches!(pid_lower.as_str(), "anthropic" | "gemini" | "vertex") {
                    let fallback = self.db_models_for_provider(provider_id);
                    if !fallback.is_empty() {
                        self.persist_discovered_models(provider_id, &fallback, "provider-db")?;
                        return Ok(self.list_models_for_provider(provider_id)?.0);
                    }
                }
                return Err(format!("fetch models failed: {e}"));
            }
        };
        let mut discovered = self.discover_models_from_payload(&p, &body)?;

        // TopxAI: cross-filter `/v1/models` against `/api/pricing` (`topx_models` text + openai).
        if pid_lower == "topxai" && !discovered.is_empty() {
            let root = base
                .trim_end_matches('/')
                .strip_suffix("/v1")
                .unwrap_or(base.trim_end_matches('/'));
            let pricing_url = format!("{root}/api/pricing");
            if let Ok(pricing) = self
                .fetch_provider_json_checked(&p, &secret, &pricing_url, 20)
                .await
            {
                if let Some(entries) = pricing.get("topx_models").and_then(Value::as_array) {
                    let by_id: HashMap<String, Value> = discovered
                        .iter()
                        .filter_map(|m| {
                            m.get("id")
                                .and_then(Value::as_str)
                                .map(|id| (id.to_string(), m.clone()))
                        })
                        .collect();
                    let mut filtered = Vec::new();
                    for entry in entries {
                        let is_text = entry.get("kind").and_then(Value::as_str) == Some("text");
                        let has_openai = entry
                            .get("supported_endpoint_types")
                            .and_then(Value::as_array)
                            .is_some_and(|a| a.iter().any(|x| x.as_str() == Some("openai")));
                        let Some(model_name) = entry.get("model_name").and_then(Value::as_str) else {
                            continue;
                        };
                        if !is_text || !has_openai {
                            continue;
                        }
                        if let Some(mut m) = by_id.get(model_name).cloned() {
                            m["type"] = json!("chat");
                            if let Some(dn) = entry
                                .get("display_name")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                m["name"] = json!(dn);
                            }
                            if let Some(ctx) = positive_u64(entry.get("context_window")) {
                                m["contextLength"] = json!(ctx);
                            }
                            if let Some(mt) = positive_u64(entry.get("max_output")) {
                                m["maxTokens"] = json!(mt);
                            }
                            if let Some(vis) = entry.pointer("/capabilities/vision").and_then(Value::as_bool) {
                                m["vision"] = json!(vis);
                            }
                            filtered.push(m);
                        }
                    }
                    if !filtered.is_empty() {
                        discovered = filtered;
                    }
                }
            }
        }

        self.persist_discovered_models(provider_id, &discovered, "remote")?;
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

        if is_text_only_input_provider(pid) {
            merged.insert("vision".into(), json!(false));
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

fn assert_workers_ai_success(payload: &Value) -> Result<(), String> {
    let Some(obj) = payload.as_object() else {
        return Ok(());
    };
    if obj.get("success") != Some(&Value::Bool(false)) {
        return Ok(());
    }
    let messages: Vec<&str> = obj
        .get("errors")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|e| e.get("message").and_then(Value::as_str).map(str::trim))
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    if messages.is_empty() {
        Err("Cloudflare reported an unsuccessful response".to_string())
    } else {
        Err(messages.join("; "))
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

    #[test]
    fn synced_builtin_presets_have_137_active_and_exclude_defunct() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = make_test_provider_service(tmp.path());
        let providers = svc.list_providers_raw().unwrap();

        assert_eq!(BUILTIN_PROVIDER_PRESETS.len(), 137);
        assert_eq!(providers.len(), 137);

        let mut seen = HashSet::new();
        for p in &providers {
            assert!(seen.insert(p.id.clone()), "duplicate preset id: {}", p.id);
            assert!(!p.name.trim().is_empty(), "empty name for {}", p.id);
        }

        // Key active presets must be present with accurate metadata.
        for id in [
            "nvidia",
            "huggingface",
            "cloudflare",
            "vercel-ai-gateway",
            "litellm",
            "scrokroad",
            "droprouter",
            "rapid-mlx",
            "openllm",
            "magpie",
            "astrlink",
            "upstage",
            "hunyuan",
            "minimax",
            "minimax-global",
            "moonshot-ai",
            "kimi-for-coding",
            "alibaba-token-plan",
            "alibaba-token-plan-cn",
            "stepfun-step-plan",
            "qiniu",
            "ppio",
            "xiaomi",
            "xiaomi-token-plan-cn",
            "xiaomi-token-plan-sgp",
            "xiaomi-token-plan-ams",
            "astraflow",
            "astraflow-cn",
            "amd-developer",
            "novita",
            "typesafe",
            "voiceai",
            "apimart",
            "uberllm",
            "github-copilot",
            "perplexity",
        ] {
            assert!(seen.contains(id), "missing expected active preset: {id}");
        }

        // Defunct providers must be excluded.
        for dead in ["straico", "github", "runinfra", "daoxe", "onomeo"] {
            assert!(!seen.contains(dead), "defunct preset should be excluded: {dead}");
        }

        // Shared drift fixes & special defaults.
        let minimax = providers.iter().find(|p| p.id == "minimax").unwrap();
        assert_eq!(minimax.api_type, "anthropic");
        assert_eq!(minimax.base_url, "https://api.minimaxi.com/anthropic");
        assert_eq!(
            minimax.extra.pointer("/websites/defaultBaseUrl").and_then(Value::as_str),
            Some("https://api.minimax.io/anthropic")
        );

        let minimax_global = providers.iter().find(|p| p.id == "minimax-global").unwrap();
        assert_eq!(minimax_global.api_type, "anthropic");
        assert_eq!(minimax_global.base_url, "https://api.minimax.io/anthropic/v1");

        let lmstudio = providers.iter().find(|p| p.id == "lmstudio").unwrap();
        assert_eq!(lmstudio.base_url, "http://127.0.0.1:1234/v1");

        let magpie = providers.iter().find(|p| p.id == "magpie").unwrap();
        assert_eq!(magpie.api_key, "magpie");
        assert!(is_keyless_local_provider("magpie", "http://127.0.0.1:3425/v1"));
        assert!(is_keyless_local_provider("lmstudio", "http://127.0.0.1:1234/v1"));
        assert!(is_keyless_local_provider("ollama", "http://localhost:11434"));
        assert!(is_keyless_local_provider("rapid-mlx", "http://localhost:8000/v1"));
        assert!(is_keyless_local_provider("openllm", "http://127.0.0.1:8787/v1"));
        assert!(!is_keyless_local_provider("magpie", "https://remote.example.com/v1"));

        let martllm = providers.iter().find(|p| p.id == "uberllm").unwrap();
        assert_eq!(martllm.name, "MartLLM");
        assert_eq!(API_KEY_REQUIRED_PRESET_IDS.len(), 83);
        assert_eq!(NO_EMBEDDING_PRESET_IDS.len(), 63);
        assert_eq!(GENERATE_TEXT_CHECK_PROVIDERS.len(), 33);
        assert_eq!(PROVIDER_DB_BACKED_PROVIDERS.len(), 19);
        assert_eq!(DEFAULT_BASE_URL_FALLBACKS.len(), 20);
    }

    #[test]
    fn db_provider_aliases_fireworks_url_and_aihubmix_headers() {
        assert_eq!(resolve_db_provider_id_alias("dashscope"), "alibaba-cn");
        assert_eq!(resolve_db_provider_id_alias("zhipu"), "zhipuai");
        assert_eq!(resolve_db_provider_id_alias("vertex"), "google-vertex");
        assert_eq!(resolve_db_provider_id_alias("together"), "togetherai");
        assert_eq!(resolve_db_provider_id_alias("ppio"), "ppinfra");
        assert_eq!(resolve_db_provider_id_alias("fireworks"), "fireworks-ai");
        assert_eq!(resolve_db_provider_id_alias("minimax-global"), "minimax");

        assert_eq!(
            normalize_fireworks_base_url("https://api.fireworks.ai/inference"),
            "https://api.fireworks.ai/inference/v1"
        );
        assert_eq!(
            normalize_fireworks_base_url("https://api.fireworks.ai/inference/"),
            "https://api.fireworks.ai/inference/v1"
        );
        assert_eq!(
            normalize_fireworks_base_url("https://api.fireworks.ai/inference/v1"),
            "https://api.fireworks.ai/inference/v1"
        );

        let aihubmix = ProviderRecord {
            id: "aihubmix".into(),
            name: "AIHubMix".into(),
            api_type: "openai-completions".into(),
            api_key: "sk-test".into(),
            base_url: "https://aihubmix.com/v1".into(),
            enable: true,
            custom: false,
            capability_provider_id: None,
            custom_headers: HashMap::new(),
            extra: json!({}),
        };
        let url = Url::parse("https://aihubmix.com/v1/models").unwrap();
        let headers = ProviderCatalogService::build_initial_provider_headers(&aihubmix, "sk-test", &url);
        assert!(headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("APP-Code") && v == "SMUE7630"));

        // aistupidlevel text-only guard disables vision
        let tmp = tempfile::tempdir().unwrap();
        let svc = make_test_provider_service(tmp.path());
        let caps = svc.resolve_model_capabilities("aistupidlevel", "gpt-4o");
        assert!(!caps.vision);
    }

    #[test]
    fn provider_discovery_filters_for_routers_and_aggregators() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = make_test_provider_service(tmp.path());

        let make = |id: &str, api_type: &str| ProviderRecord {
            id: id.into(),
            name: id.into(),
            api_type: api_type.into(),
            api_key: String::new(),
            base_url: String::new(),
            enable: false,
            custom: false,
            capability_provider_id: None,
            custom_headers: HashMap::new(),
            extra: json!({}),
        };

        // droprouter: only type == "chat"
        let dr = svc
            .discover_models_from_payload(
                &make("droprouter", "openai-completions"),
                &json!({ "data": [
                    { "id": "deepseek-v4.1-flash", "type": "chat" },
                    { "id": "flux-pro", "type": "image" },
                    { "id": "embed-1", "type": "embedding" }
                ]}),
            )
            .unwrap();
        assert_eq!(dr.len(), 1);
        assert_eq!(dr[0]["id"], "deepseek-v4.1-flash");

        // hopscotch: uniblock.endpoint_families includes "chat_completions"
        let hs = svc
            .discover_models_from_payload(
                &make("hopscotch", "openai-completions"),
                &json!({ "data": [
                    { "id": "m-chat", "uniblock": { "endpoint_families": ["chat_completions"] } },
                    { "id": "m-img", "uniblock": { "endpoint_families": ["images"] } }
                ]}),
            )
            .unwrap();
        assert_eq!(hs.len(), 1);
        assert_eq!(hs[0]["id"], "m-chat");

        // kunavo: kunavo.endpoint == "chat"
        let kv = svc
            .discover_models_from_payload(
                &make("kunavo", "openai-completions"),
                &json!({ "data": [
                    { "id": "k-chat", "kunavo": { "endpoint": "chat" } },
                    { "id": "k-music", "kunavo": { "endpoint": "music" } }
                ]}),
            )
            .unwrap();
        assert_eq!(kv.len(), 1);
        assert_eq!(kv[0]["id"], "k-chat");

        // ruapi / airub / xiuai: exclude non-chat patterns
        let ru = svc
            .discover_models_from_payload(
                &make("ruapi", "openai-completions"),
                &json!({ "data": [{ "id": "gpt-5" }, { "id": "nano-banana-pro" }, { "id": "seedance-1" }]}),
            )
            .unwrap();
        assert_eq!(ru.len(), 1);
        assert_eq!(ru[0]["id"], "gpt-5");

        let ai = svc
            .discover_models_from_payload(
                &make("airub", "openai-completions"),
                &json!({ "data": [{ "id": "claude-4" }, { "id": "kling-v2" }, { "id": "veo-3" }]}),
            )
            .unwrap();
        assert_eq!(ai.len(), 1);
        assert_eq!(ai[0]["id"], "claude-4");

        let xiu = svc
            .discover_models_from_payload(
                &make("xiuai", "openai-completions"),
                &json!({ "data": [{ "id": "deepseek-v4" }, { "id": "minimax-h2" }, { "id": "text-embed" }]}),
            )
            .unwrap();
        assert_eq!(xiu.len(), 1);
        assert_eq!(xiu[0]["id"], "deepseek-v4");

        // infer: ^infer/gpt-\d and not relay.generation
        let inf = svc
            .discover_models_from_payload(
                &make("infer", "openai-responses"),
                &json!({ "data": [
                    { "id": "infer/gpt-5.4" },
                    { "id": "infer/gpt-5.4-img", "relay": { "generation": true } },
                    { "id": "infer/claude-4" }
                ]}),
            )
            .unwrap();
        assert_eq!(inf.len(), 1);
        assert_eq!(inf[0]["id"], "infer/gpt-5.4");

        // amuxai: chat + openai_chat & embedding + openai_embeddings
        let amux = svc
            .discover_models_from_payload(
                &make("amuxai", "openai-completions"),
                &json!({ "data": [
                    { "id": "a-chat", "display_name": "Amux Chat", "model_type": "chat", "protocols": ["openai_chat"], "context_length": 64000, "max_output": 8192 },
                    { "id": "a-emb", "model_type": "embedding", "protocols": ["openai_embeddings"] },
                    { "id": "a-img", "model_type": "image", "protocols": ["openai_images"] }
                ]}),
            )
            .unwrap();
        assert_eq!(amux.len(), 2);
        assert_eq!(amux[0]["name"], "Amux Chat");
        assert_eq!(amux[1]["type"], "embedding");
    }

    #[tokio::test]
    async fn droprouter_generate_text_and_ppio_raw_auth_checks() {
        use axum::routing::post;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new()
            .route(
                "/v1/chat/completions",
                post(|headers: HeaderMap, body: String| async move {
                    let ok_auth = headers.get("authorization").and_then(|v| v.to_str().ok())
                        == Some("Bearer dr-secret");
                    let parsed: Value = serde_json::from_str(&body).unwrap_or_default();
                    if ok_auth && parsed["model"] == "deepseek-v4.1-flash" {
                        (StatusCode::OK, r#"{"choices":[{"message":{"content":"hi"}}]}"#)
                    } else {
                        (StatusCode::UNAUTHORIZED, r#"{"error":{"message":"bad auth or model"}}"#)
                    }
                }),
            )
            .route(
                "/v3/user",
                get(|headers: HeaderMap| async move {
                    // PPIO expects raw key without `Bearer ` prefix.
                    if headers.get("authorization").and_then(|v| v.to_str().ok())
                        == Some("ppio-raw-key")
                    {
                        (StatusCode::OK, r#"{"credit_balance":25000}"#)
                    } else {
                        (StatusCode::UNAUTHORIZED, r#"{"error":{"message":"invalid key"}}"#)
                    }
                }),
            );
        let srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let tmp = tempfile::tempdir().unwrap();
        let svc = make_test_provider_service(tmp.path());

        let droprouter = ProviderRecord {
            id: "droprouter".into(),
            name: "DropRouter".into(),
            api_type: "openai-completions".into(),
            api_key: "dr-secret".into(),
            base_url: format!("http://{addr}/v1"),
            enable: false,
            custom: false,
            capability_provider_id: None,
            custom_headers: HashMap::new(),
            extra: json!({}),
        };
        let dr_check = svc.test_connection_for_provider(&droprouter).await.unwrap();
        assert_eq!(dr_check["isOk"], true);

        let ppio = ProviderRecord {
            id: "ppio".into(),
            name: "PPIO".into(),
            api_type: "openai-completions".into(),
            api_key: "ppio-raw-key".into(),
            base_url: format!("http://{addr}/v3/openai"),
            enable: false,
            custom: false,
            capability_provider_id: None,
            custom_headers: HashMap::new(),
            extra: json!({}),
        };
        let ppio_status = svc.get_key_status_for_provider(&ppio).await.unwrap().unwrap();
        assert_eq!(ppio_status["limit_remaining"], "¥2.5");
        assert_eq!(ppio_status["remainNum"], 25000.0);

        srv.abort();
    }
}
