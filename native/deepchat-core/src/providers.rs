use crate::oauth::{OAuthManager, sign_aws_sigv4};
use crate::runtime_ctx::CoreRuntimeContext;
use crate::schema::{decrypt_secret, encrypt_secret, get_app_setting, now_ms, with_main_db};
use chrono::DateTime;
use deepchat_storage::StorageRuntime;
use regex::Regex;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, RwLock, Weak};
use std::time::Duration;
use url::Url;

const MASKED_API_KEY: &str = "********";
const PROVIDER_DB_REMOTE_URL: &str = "https://raw.githubusercontent.com/ThinkInAIXYZ/PublicProviderConf/refs/heads/dev/dist/all.json";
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

pub(crate) const TOKENDANCE_GATEWAY: &str = "https://tokendance.space/gateway/v1";
pub(crate) const TOKENDANCE_APP_URL: &str = "https://deepchatai.cn";
pub(crate) const TOKENDANCE_PORTAL: &str = "https://tokendance.space/portal/api/v1";

const API_KEY_REQUIRED_PRESET_IDS: &[&str] = &[
    "aistupidlevel",
    "aiapi-network",
    "tokendance",
    "quicksilverpro",
    "stochedge",
    "lxmone",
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
    "bullmodel",
    "beatapi",
    "gutsverse",
    "ainestra",
    "xindu",
    "scenepond",
    "droprouter",
    "voight",
    "llmhub",
    "nodecode",
    "trace-engine",
    "oaklm",
    "haryai",
    "spicyapi",
    "sidehop",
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
    "hips",
];

const NO_EMBEDDING_PRESET_IDS: &[&str] = &[
    "tokendance",
    "lxmone",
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
    "bullmodel",
    "beatapi",
    "gutsverse",
    "ainestra",
    "xindu",
    "scenepond",
    "droprouter",
    "voight",
    "llmhub",
    "nodecode",
    "trace-engine",
    "oaklm",
    "haryai",
    "stochedge",
    "sidehop",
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
    ("bullmodel", "https://api.bullmodel.com/v1"),
    ("aiapi-network", "https://api.aiapi.network/v1"),
    ("tokendance", TOKENDANCE_GATEWAY),
    ("beatapi", "https://api.beatapi.io/v1"),
    ("gutsverse", "https://api.gutsverse.com/v1"),
    ("ainestra", "https://api.ainestracloud.com/v1"),
    ("xindu", "https://xindu.xyz/v1"),
    ("scenepond", "https://open.scenepond.ai/v1"),
    ("droprouter", "https://droprouter.com/v1"),
    ("voight", "https://gateway.voight.xyz/v1"),
    ("oaklm", "https://api.oaklm.com/v1"),
    ("haryai", "https://api.haryai.com/v1"),
    ("spicyapi", "https://api.spicyapi.ai/v1"),
    ("sidehop", "https://api.sidehop.com/v1"),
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
    ("voight", "z-ai/glm-5.3-flash"),
    ("sidehop", "gpt-oss-20b"),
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
    (
        "alibaba-token-plan-cn",
        "alibaba-token-plan-cn",
        "Token Plan",
    ),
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
    (
        "xiaomi-token-plan-sgp",
        "xiaomi-token-plan-sgp",
        "token-plan",
    ),
    (
        "xiaomi-token-plan-ams",
        "xiaomi-token-plan-ams",
        "token-plan",
    ),
];

const NON_CHAT_MODEL_ID_PATTERNS: &[&str] = &[
    "embed", "rerank", "image", "flux-", "audio", "speech", "tts", "whisper", "-asr", "transcri",
];

const ASTRAFLOW_NON_CHAT_PATTERNS: &[&str] = &[
    "embedding",
    "reranker",
    "speech",
    "suno-",
    "whisper",
    "-codex",
    "tts-",
    "uploads",
];

const GREENPT_RECOMMENDED_MODEL_IDS: &[&str] = &[
    "glm-5.2",
    "kimi-k2.7-code",
    "green-embedding",
    "green-rerank",
];

const GREENPT_NON_OPENAI_MODEL_IDS: &[&str] = &["green-s", "green-s-pro"];

const WORKERS_AI_BASE_URL_ERROR: &str = "Cloudflare base URL must look like https://api.cloudflare.com/client/v4/accounts/<ACCOUNT_ID>/ai/v1";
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
    preset(
        "typesafe",
        "TypeSafe",
        "jev",
        "https://api.typesafe.ai/v1/systemone",
        "https://typesafe.ai/",
        "https://console.typesafe.ai/keys",
        "https://docs.typesafe.ai/introduction",
        "https://docs.typesafe.ai/models",
        "https://api.typesafe.ai/v1/systemone",
    ),
    preset(
        "cloudflare",
        "Cloudflare",
        "workers-ai",
        "",
        "https://www.cloudflare.com/",
        "https://dash.cloudflare.com/?to=/:account/ai/workers-ai",
        "https://developers.cloudflare.com/workers-ai/",
        "https://developers.cloudflare.com/workers-ai/models/",
        "https://api.cloudflare.com/client/v4/accounts/<ACCOUNT_ID>/ai/v1",
    ),
    preset(
        "ollama",
        "Ollama",
        "ollama",
        "http://localhost:11434",
        "https://ollama.com/",
        "",
        "https://github.com/ollama/ollama/tree/main/docs",
        "https://ollama.com/library",
        "http://localhost:11434",
    ),
    preset(
        "astrlink",
        "AstrLink",
        "openai-completions",
        "http://127.0.0.1:18317/v1",
        "https://github.com/Calcium-Ion/AstrLink",
        "https://github.com/Calcium-Ion/AstrLink#2-create-an-access-token",
        "https://github.com/Calcium-Ion/AstrLink#3-connect-your-ai-agent",
        "https://github.com/Calcium-Ion/AstrLink#3-connect-your-ai-agent",
        "http://127.0.0.1:18317/v1",
    ),
    preset_with_key(
        "magpie",
        "Magpie",
        "openai-completions",
        "http://127.0.0.1:3425/v1",
        "magpie",
        "https://usemagpie.ai/",
        "https://usemagpie.ai/docs/zh/integrate#gateway",
        "https://usemagpie.ai/docs/zh/integrate#gateway",
        "https://usemagpie.ai/docs/zh/integrate#gateway",
        "http://127.0.0.1:3425/v1",
    ),
    preset(
        "deepseek",
        "Deepseek",
        "deepseek",
        "https://api.deepseek.com/v1",
        "https://deepseek.com/",
        "https://platform.deepseek.com/api_keys",
        "https://platform.deepseek.com/api-docs/",
        "https://platform.deepseek.com/api-docs/",
        "https://api.deepseek.com/v1",
    ),
    preset(
        "cheaper-inference",
        "Cheaper Inference",
        "openai-completions",
        "https://api.cheaperinference.com/v1",
        "https://www.cheaperinference.com/",
        "https://www.cheaperinference.com/dashboard/keys",
        "https://www.cheaperinference.com/docs",
        "https://www.cheaperinference.com/markets",
        "https://api.cheaperinference.com/v1",
    ),
    preset(
        "futureinfra",
        "FutureInfra",
        "openai-completions",
        "https://futureinfra.ai/v1/ai",
        "https://futureinfra.ai/ai/",
        "https://futureinfra.ai/console/?screen=ai-router",
        "https://futureinfra.ai/docs/",
        "https://futureinfra.ai/ai/",
        "https://futureinfra.ai/v1/ai",
    ),
    preset(
        "atmorouter",
        "AtmoRouter",
        "openai-completions",
        "https://atmorouter.dev/v1",
        "https://atmorouter.dev",
        "https://atmorouter.dev/dashboard/keys",
        "https://atmorouter.dev/docs",
        "https://atmorouter.dev/models",
        "https://atmorouter.dev/v1",
    ),
    preset(
        "yapi",
        "Y-API",
        "openai-completions",
        "https://api.y-api.bestvirtualgoods.com/v1",
        "https://y-api.bestvirtualgoods.com/",
        "https://y-api.bestvirtualgoods.com/app/keys",
        "https://y-api.bestvirtualgoods.com/docs",
        "https://y-api.bestvirtualgoods.com/models",
        "https://api.y-api.bestvirtualgoods.com/v1",
    ),
    preset(
        "xxapi",
        "xxapi",
        "openai-completions",
        "https://xxapi.ai/v1",
        "https://xxapi.ai/",
        "https://xxapi.ai/keys",
        "https://docs.xxapi.ai/getting-started",
        "https://xxapi.ai/pricing",
        "https://xxapi.ai/v1",
    ),
    preset(
        "llmbuzz",
        "llm.buzz",
        "openai-completions",
        "https://api.llm.buzz/api/v1",
        "https://llm.buzz/",
        "https://app.llm.buzz",
        "https://llm.buzz",
        "https://api.llm.buzz/api/v1/models",
        "https://api.llm.buzz/api/v1",
    ),
    preset(
        "apimodels",
        "apimodels.app",
        "openai-completions",
        "https://api.apimodels.app/v1",
        "https://apimodels.app/",
        "https://apimodels.app/console/api-keys",
        "https://apimodels.app/docs",
        "https://apimodels.app/models",
        "https://api.apimodels.app/v1",
    ),
    preset(
        "api-route",
        "API Route",
        "openai-completions",
        "https://global.api-route.com/v1",
        "https://www.api-route.com/",
        "https://www.api-route.com/api-keys",
        "https://www.api-route.com/docs/quickstart",
        "https://www.api-route.com/pricing",
        "https://global.api-route.com/v1",
    ),
    preset(
        "greenpt",
        "GreenPT",
        "openai-completions",
        "https://api.greenpt.ai/v1",
        "https://greenpt.com/",
        "https://account.greenpt.ai/api/keys",
        "https://docs.greenpt.ai/get-started",
        "https://api.greenpt.ai/v1/models",
        "https://api.greenpt.ai/v1",
    ),
    preset(
        "amd-developer",
        "AMD GPU Cloud",
        "openai-completions",
        "https://developer.amd.com.cn/radeon/api/v1",
        "https://developer.amd.com.cn/radeon/",
        "https://developer.amd.com.cn/radeon/tokenfactory?source=deepchat",
        "https://developer.amd.com.cn/radeon/",
        "https://developer.amd.com.cn/radeon/tokenfactory?source=deepchat",
        "https://developer.amd.com.cn/radeon/api/v1",
    ),
    preset(
        "apimart",
        "APIMart",
        "apimart",
        "https://api.apimart.ai/v1",
        "https://apimart.ai/zh",
        "https://apimart.ai/zh/keys",
        "https://docs.apimart.ai/cn",
        "https://docs.apimart.ai/cn/api-reference/texts/models/list",
        "https://api.apimart.ai/v1",
    ),
    preset(
        "qiniu",
        "Qiniu",
        "openai-completions",
        "https://api.qnaigc.com/v1",
        "https://www.qiniu.com",
        "https://developer.qiniu.com/aitokenapi/12884/how-to-get-api-key",
        "https://developer.qiniu.com/aitokenapi",
        "https://developer.qiniu.com/aitokenapi/12883/model-list",
        "https://api.qnaigc.com/v1",
    ),
    preset(
        "silicon",
        "SiliconFlow",
        "silicon",
        "https://api.siliconflow.cn/v1",
        "https://www.siliconflow.cn/",
        "https://cloud.siliconflow.cn/account/ak",
        "https://docs.siliconflow.cn/",
        "https://docs.siliconflow.cn/docs/model-names",
        "https://api.siliconflow.cn/v1",
    ),
    preset(
        "ppio",
        "PPIO",
        "openai-completions",
        "https://api.ppinfra.com/v3/openai",
        "https://ppinfra.com/",
        "https://ppinfra.com/settings/key-management",
        "https://ppinfra.com/docs/get-started/quickstart.html",
        "https://ppinfra.com/model-api/console",
        "https://api.ppinfra.com/v3/openai",
    ),
    preset(
        "jiekou",
        "JieKou.AI",
        "jiekou",
        "https://api.jiekou.ai/openai",
        "https://jiekou.ai?utm_source=github_deepchat",
        "https://jiekou.ai/settings/key-management?utm_source=github_deepchat",
        "https://docs.jiekou.ai/docs/support/quickstart?utm_source=github_deepchat",
        "https://jiekou.ai/?utm_source=github_deepchat",
        "https://api.jiekou.ai/openai",
    ),
    preset(
        "zenmux",
        "ZenMux",
        "zenmux",
        "https://zenmux.ai/api/v1/",
        "https://zenmux.ai/",
        "https://zenmux.ai/settings/keys",
        "https://docs.zenmux.ai/api/openai/create-chat-completion.html",
        "https://docs.zenmux.ai/api/openai/create-chat-completion.html",
        "https://zenmux.ai/api/v1/",
    ),
    preset(
        "tokenflux",
        "TokenFlux",
        "openai-completions",
        "https://tokenflux.ai/v1",
        "https://tokenflux.ai/",
        "https://tokenflux.ai/dashboard/api-keys",
        "https://docs.tokenflux.ai/",
        "https://docs.tokenflux.ai/api-reference",
        "https://tokenflux.ai/v1",
    ),
    preset(
        "tokenlab",
        "TokenLab",
        "openai-completions",
        "https://api.tokenlab.sh/v1",
        "https://tokenlab.sh/",
        "https://tokenlab.sh/dashboard",
        "https://tokenlab.sh/docs",
        "https://api.tokenlab.sh/v1/models",
        "https://api.tokenlab.sh/v1",
    ),
    preset(
        "burncloud",
        "BurnCloud",
        "openai-completions",
        "https://ai.burncloud.com",
        "https://www.burncloud.com/",
        "https://ai.burncloud.com/api/usage/token/",
        "https://docs.burncloud.com",
        "https://ai.burncloud.com/v1/models",
        "https://ai.burncloud.com",
    ),
    preset(
        "openai-responses",
        "OpenAI Responses",
        "openai-responses",
        "https://api.openai.com/v1",
        "https://openai.com/",
        "https://platform.openai.com/api-keys",
        "https://platform.openai.com/docs/api-reference/responses",
        "https://platform.openai.com/docs/models",
        "https://api.openai.com/v1",
    ),
    preset(
        "chatgpt",
        "ChatGPT",
        "chatgpt",
        "https://api.openai.com/v1",
        "https://chatgpt.com/",
        "https://chatgpt.com/settings/usage",
        "https://developers.openai.com/siwc",
        "https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference",
        "https://api.openai.com/v1",
    ),
    preset(
        "acp",
        "ACP",
        "acp",
        "",
        "https://agentclientprotocol.com",
        "",
        "https://agentclientprotocol.com",
        "https://agentclientprotocol.com",
        "",
    ),
    preset(
        "cherryin",
        "CherryIn",
        "cherryin",
        "https://open.cherryin.ai/v1",
        "https://open.cherryin.ai/console",
        "https://open.cherryin.ai/console",
        "https://docs.newapi.pro/api/openai-responses/",
        "https://docs.newapi.pro/api/openai-responses/",
        "https://open.cherryin.ai/v1",
    ),
    preset(
        "new-api",
        "New API",
        "new-api",
        "https://www.newapi.ai",
        "https://www.newapi.ai/",
        "https://www.newapi.ai/token",
        "https://www.newapi.ai/zh/docs/api",
        "https://www.newapi.ai/zh/docs/api",
        "https://www.newapi.ai",
    ),
    preset(
        "openai",
        "OpenAI",
        "openai",
        "https://api.openai.com/v1",
        "https://openai.com/",
        "https://platform.openai.com/api-keys",
        "https://platform.openai.com/docs",
        "https://platform.openai.com/docs/models",
        "https://api.openai.com/v1",
    ),
    preset(
        "voiceai",
        "Voice.ai",
        "voiceai",
        "https://dev.voice.ai",
        "https://voice.ai/",
        "https://voice.ai/app/dashboard/developers",
        "https://voice.ai/docs/introduction",
        "https://voice.ai/docs/api-reference/text-to-speech/list-voices",
        "https://dev.voice.ai",
    ),
    preset(
        "gemini",
        "Gemini",
        "gemini",
        "https://generativelanguage.googleapis.com",
        "https://gemini.google.com/",
        "https://aistudio.google.com/app/apikey",
        "https://ai.google.dev/gemini-api/docs",
        "https://ai.google.dev/gemini-api/docs/models/gemini",
        "https://generativelanguage.googleapis.com",
    ),
    preset(
        "vertex",
        "Vertex AI",
        "vertex",
        "",
        "https://cloud.google.com/vertex-ai",
        "https://console.cloud.google.com/apis/credentials",
        "https://cloud.google.com/vertex-ai/generative-ai/docs",
        "https://cloud.google.com/vertex-ai/generative-ai/docs/model-reference/gemini",
        "https://aiplatform.googleapis.com",
    ),
    preset(
        "anthropic",
        "Anthropic",
        "anthropic",
        "https://api.anthropic.com",
        "https://www.anthropic.com/",
        "https://console.anthropic.com/settings/keys",
        "https://docs.anthropic.com/",
        "https://docs.anthropic.com/claude/docs/models-overview",
        "https://api.anthropic.com",
    ),
    preset(
        "anonrouter",
        "AnonRouter",
        "openai-completions",
        "https://api.anonrouter.ai/v1",
        "https://anonrouter.ai/",
        "https://anonrouter.ai/home/api-keys",
        "https://docs.anonrouter.ai/quickstart",
        "https://anonrouter.ai/models",
        "https://api.anonrouter.ai/v1",
    ),
    preset(
        "openrouter",
        "OpenRouter",
        "openai-completions",
        "https://openrouter.ai/api/v1/",
        "https://openrouter.ai/",
        "https://openrouter.ai/settings/keys",
        "https://openrouter.ai/docs/quick-start",
        "https://openrouter.ai/docs/models",
        "https://openrouter.ai/api/v1/",
    ),
    preset(
        "atlascloud",
        "Atlas Cloud",
        "openai-completions",
        "https://api.atlascloud.ai/v1",
        ATLASCLOUD_WEBSITES.official,
        ATLASCLOUD_WEBSITES.api_key,
        ATLASCLOUD_WEBSITES.docs,
        ATLASCLOUD_WEBSITES.models,
        ATLASCLOUD_WEBSITES.default_base_url,
    ),
    preset(
        "requesty",
        "Requesty",
        "openai-completions",
        "https://router.requesty.ai/v1",
        "https://www.requesty.ai/",
        "https://app.requesty.ai/api-keys",
        "https://docs.requesty.ai",
        "https://www.requesty.ai/models",
        "https://router.requesty.ai/v1",
    ),
    preset(
        "litellm",
        "LiteLLM",
        "openai-completions",
        "http://localhost:4000/v1",
        "https://www.litellm.ai/",
        "https://docs.litellm.ai/docs/proxy/virtual_keys",
        "https://docs.litellm.ai/docs/simple_proxy",
        "https://docs.litellm.ai/docs/providers",
        "http://localhost:4000/v1",
    ),
    preset(
        "rapid-mlx",
        "Rapid-MLX",
        "openai-completions",
        "http://localhost:8000/v1",
        "https://rapidmlx.com",
        "https://github.com/raullenchai/Rapid-MLX/blob/main/docs/guides/server.md",
        "https://github.com/raullenchai/Rapid-MLX#readme",
        "https://github.com/raullenchai/Rapid-MLX#choose-your-model",
        "http://localhost:8000/v1",
    ),
    preset(
        "dory2-metal",
        "dory2-metal",
        "openai-completions",
        "http://127.0.0.1:8427/v1",
        "https://github.com/maralski/dory2-metal",
        "https://github.com/maralski/dory2-metal/blob/main/docs/api.md#security",
        "https://github.com/maralski/dory2-metal#start",
        "https://github.com/maralski/dory2-metal/blob/main/docs/api.md#models-and-loops",
        "http://127.0.0.1:8427/v1",
    ),
    preset(
        "openllm",
        "OpenLLM",
        "openai-completions",
        "http://127.0.0.1:8787/v1",
        "https://www.openllm.sh",
        "https://www.openllm.sh/sign-in",
        "https://docs.openllm.sh",
        "https://docs.openllm.sh/routing",
        "http://127.0.0.1:8787/v1",
    ),
    preset(
        "opper",
        "Opper",
        "openai-completions",
        "https://api.opper.ai/v3/compat",
        "https://opper.ai/",
        "https://platform.opper.ai",
        "https://docs.opper.ai",
        "https://opper.ai/models",
        "https://api.opper.ai/v3/compat",
    ),
    preset(
        "trustedrouter",
        "TrustedRouter",
        "openai-completions",
        "https://api.trustedrouter.com/v1",
        "https://trustedrouter.com/",
        "https://trustedrouter.com/keys",
        "https://trustedrouter.com/docs",
        "https://trustedrouter.com/models",
        "https://api.trustedrouter.com/v1",
    ),
    preset(
        "standardcompute",
        "Standard Compute",
        "openai-completions",
        "https://api.stdcmpt.com/v1",
        "https://standardcompute.com/",
        "https://standardcompute.com/dashboard/api-keys",
        "https://docs.standardcompute.com/",
        "https://standardcompute.com/models",
        "https://api.stdcmpt.com/v1",
    ),
    preset(
        "runcrate",
        "Runcrate",
        "openai-completions",
        "https://api.runcrate.ai/v1",
        "https://www.runcrate.ai/?utm_source=deepchat",
        "https://www.runcrate.ai/dashboard/api-keys?utm_source=deepchat",
        "https://www.runcrate.ai/docs?utm_source=deepchat",
        "https://www.runcrate.ai/inference?utm_source=deepchat",
        "https://api.runcrate.ai/v1",
    ),
    preset(
        "cloudgpu",
        "CloudGPU",
        "openai-completions",
        "https://cloudgpu.app/v1",
        "https://cloudgpu.app/?utm_source=deepchat",
        "https://cloudgpu.app/api/console?utm_source=deepchat",
        "https://cloudgpu.app/api/docs?utm_source=deepchat",
        "https://cloudgpu.app/api?utm_source=deepchat",
        "https://cloudgpu.app/v1",
    ),
    preset(
        "wally",
        "Wally",
        "openai-completions",
        "https://inference.runanywhere.ai/v1",
        "https://www.runwally.com/",
        "https://console.runanywhere.ai/",
        "https://docs.runanywhere.ai/wally-cloud/api",
        "https://www.runwally.com/pricing",
        "https://inference.runanywhere.ai/v1",
    ),
    preset(
        "uberllm",
        "MartLLM",
        "openai-completions",
        "https://api.martllm.com/v1",
        "https://martllm.com/?ref=agent:deepchat",
        "https://martllm.com/signup?ref=agent:deepchat&next=/dashboard/keys",
        "https://martllm.com/docs/quickstart",
        "https://martllm.com/models",
        "https://api.martllm.com/v1",
    ),
    preset(
        "wiro",
        "Wiro AI",
        "openai-completions",
        "https://llm.wiro.ai/v1",
        "https://wiro.ai/",
        "https://wiro.ai/panel/project/new",
        "https://wiro.ai/docs/completions-api",
        "https://wiro.ai/models?categories=llm-tool-call",
        "https://llm.wiro.ai/v1",
    ),
    preset(
        "cheapaimodel",
        "cheapaimodel",
        "openai-completions",
        "https://api.cheapaimodel.ai/v1",
        "https://cheapaimodel.ai/?utm_source=deepchat",
        "https://console.cheapaimodel.ai/keys?utm_source=deepchat",
        "https://cheapaimodel.ai/docs?utm_source=deepchat",
        "https://cheapaimodel.ai/models?utm_source=deepchat",
        "https://api.cheapaimodel.ai/v1",
    ),
    preset(
        "jembatanai",
        "JembatanAI",
        "openai-completions",
        "https://freeai.jembatanai.com/v1",
        "https://jembatanai.com/en/",
        "https://jembatanai.com/en/checkout.html",
        "https://jembatanai.com/en/docs.html",
        "https://jembatanai.com/en/models.html",
        "https://freeai.jembatanai.com/v1",
    ),
    preset(
        "synap",
        "Synap",
        "openai-completions",
        "https://synap402.com/v1",
        "https://synap402.com/",
        "https://synap402.com/ai/account.html#keys",
        "https://synap402.com/docs.html",
        "https://synap402.com/models.html",
        "https://synap402.com/v1",
    ),
    preset(
        "apistore",
        "API Store",
        "openai-completions",
        "https://api.apistore.cloud/v1",
        "https://apistore.cloud/",
        "https://apistore.cloud/keys",
        "https://apistore.cloud/docs",
        "https://apistore.cloud/models",
        "https://api.apistore.cloud/v1",
    ),
    preset(
        "llmtr",
        "LLMTR",
        "openai-completions",
        "https://llmtr.com/v1",
        "https://llmtr.com/?utm_source=deepchat",
        "https://llmtr.com/dashboard/keys?utm_source=deepchat",
        "https://llmtr.com/docs/?utm_source=deepchat",
        "https://llmtr.com/models?utm_source=deepchat",
        "https://llmtr.com/v1",
    ),
    preset(
        "teamorouter",
        "TeamoRouter",
        "openai-completions",
        "https://api.teamorouter.com/v1",
        "https://teamorouter.com/?utm_source=deepchat",
        "https://teamorouter.com/dashboard?utm_source=deepchat",
        "https://teamorouter.com/docs?utm_source=deepchat",
        "https://teamorouter.com/models?utm_source=deepchat",
        "https://api.teamorouter.com/v1",
    ),
    preset(
        "straitly",
        "Straitly",
        "openai-completions",
        "https://api.straitly.ai/v1",
        "https://straitly.ai/",
        "https://straitly.ai/app/keys",
        "https://straitly.ai/docs/quickstart",
        "https://straitly.ai/models",
        "https://api.straitly.ai/v1",
    ),
    preset(
        "morse",
        "Morse",
        "openai-completions",
        "https://inference.trymorse.ai/v1",
        "https://trymorse.ai/inference",
        "https://console.trymorse.ai",
        "https://trymorse.ai/inference/docs",
        "https://trymorse.ai/inference/models",
        "https://inference.trymorse.ai/v1",
    ),
    preset(
        "impact-relay",
        "Impact Relay",
        "openai-completions",
        "https://api.impact-relay.com/v1",
        "https://impact-relay.com",
        "https://impact-relay.com/api-keys",
        "https://impact-relay.com/docs",
        "https://impact-relay.com/models",
        "https://api.impact-relay.com/v1",
    ),
    preset(
        "brocoding",
        "Brocoding",
        "openai-completions",
        "https://brocod.ing/v1",
        "https://brocod.ing",
        "https://brocod.ing/keys",
        "https://brocod.ing/docs",
        "https://brocod.ing/models",
        "https://brocod.ing/v1",
    ),
    preset(
        "ruapi",
        "RuAPI",
        "openai-completions",
        "https://www.ruapi.ai/v1",
        "https://www.ruapi.ai/?lng=en&utm_source=deepchat",
        "https://www.ruapi.ai/register?lng=en&utm_source=deepchat",
        "https://docs.ruapi.ai/en?utm_source=deepchat",
        "https://www.ruapi.ai/pricing?lng=en&utm_source=deepchat",
        "https://www.ruapi.ai/v1",
    ),
    preset(
        "airub",
        "airub",
        "openai-completions",
        "https://api.airub.ru/v1",
        "https://airub.ru",
        "https://airub.ru/cabinet/keys",
        "https://airub.ru/docs",
        "https://airub.ru/models",
        "https://api.airub.ru/v1",
    ),
    preset(
        "xiuai",
        "XiuAI",
        "openai-completions",
        "https://router-api.xiu.ai/v1",
        "https://xiu.ai",
        "https://router.xiu.ai/console/token",
        "https://docs.xiu.ai/en/router/integrations/",
        "https://xiu.ai/pricing",
        "https://router-api.xiu.ai/v1",
    ),
    preset(
        "fluence",
        "Fluence",
        "openai-completions",
        "https://api.fluence.cloud/v1",
        "https://inference.fluence.cloud",
        "https://inference.fluence.cloud/app/keys",
        "https://inference.fluence.cloud/docs",
        "https://inference.fluence.cloud/docs#models",
        "https://api.fluence.cloud/v1",
    ),
    preset(
        "heabsy",
        "Heabsy",
        "openai-completions",
        "https://api.heabsy.com/v1",
        "https://heabsy.com",
        "https://platform.heabsy.com/keys",
        "https://api.heabsy.com/docs",
        "https://heabsy.com/models",
        "https://api.heabsy.com/v1",
    ),
    preset(
        "hopscotch",
        "Hopscotch",
        "openai-completions",
        "https://api.hopscotchlabs.ai/v1",
        "https://hopscotchlabs.ai",
        "https://platform.hopscotchlabs.ai/keys",
        "https://docs.hopscotchlabs.ai/integrations/overview",
        "https://hopscotchlabs.ai/models",
        "https://api.hopscotchlabs.ai/v1",
    ),
    preset(
        "amuxai",
        "Amux AI",
        "openai-completions",
        "https://gateway.amux.ai/v1",
        "https://amux.ai",
        "https://amux.ai/keys",
        "https://amux.ai/docs",
        "https://amux.ai/models",
        "https://gateway.amux.ai/v1",
    ),
    preset(
        "topxai",
        "TopxAI",
        "openai-completions",
        "https://api.topxai.xyz/v1",
        "https://api.topxai.xyz",
        "https://api.topxai.xyz/keys",
        "https://api.topxai.xyz/docs/create-an-api-key-and-choose-a-route",
        "https://api.topxai.xyz/pricing",
        "https://api.topxai.xyz/v1",
    ),
    preset(
        "lunomi",
        "Lunomi",
        "openai-completions",
        "https://api.lunomi.io/v1",
        "https://lunomi.io",
        "https://lunomi.io/keys",
        "https://lunomi.io/docs",
        "https://lunomi.io/pricing",
        "https://api.lunomi.io/v1",
    ),
    preset(
        "inferencenet",
        "Inference.net",
        "openai-completions",
        "https://api.inference.net/v1",
        "https://inference.net",
        "https://inference.net/dashboard/api-keys",
        "https://inference.net/docs",
        "https://inference.net/models",
        "https://api.inference.net/v1",
    ),
    preset(
        "bf16",
        "bf16.ai",
        "openai-completions",
        "https://api.bf16.ai/v1",
        "https://bf16.ai",
        "https://bf16.ai/dashboard/keys",
        "https://bf16.ai/docs",
        "https://bf16.ai/models",
        "https://api.bf16.ai/v1",
    ),
    preset(
        "kunavo",
        "Kunavo",
        "openai-completions",
        "https://api.kunavo.com/v1",
        "https://kunavo.com",
        "https://kunavo.com/app/keys",
        "https://kunavo.com/docs/chat",
        "https://kunavo.com/models",
        "https://api.kunavo.com/v1",
    ),
    preset(
        "hopbase",
        "HopBase",
        "openai-completions",
        "https://api.hop-base.com/v1",
        "https://hop-base.com",
        "https://api.hop-base.com/login",
        "https://hop-base.com/en/docs",
        "https://hop-base.com/models",
        "https://api.hop-base.com/v1",
    ),
    preset(
        "scrokroad",
        "Scrokroad",
        "openai-completions",
        "https://api.scrokroad.com/v1",
        "https://scrokroad.com/?utm_source=deepchat",
        "https://scrokroad.com/dashboard/keys?utm_source=deepchat",
        "https://scrokroad.com/docs?utm_source=deepchat",
        "https://scrokroad.com/models?utm_source=deepchat",
        "https://api.scrokroad.com/v1",
    ),
    preset(
        "bullmodel",
        "BullModel",
        "openai-completions",
        "https://api.bullmodel.com/v1",
        "https://www.bullmodel.com",
        "https://www.bullmodel.com/console/",
        "https://www.bullmodel.com/docs",
        "https://www.bullmodel.com/models",
        "https://api.bullmodel.com/v1",
    ),
    preset(
        "aiapi-network",
        "AI API (aiapi.network)",
        "openai-completions",
        "https://api.aiapi.network/v1",
        "https://aiapi.network",
        "https://aiapi.network/keys",
        "https://docs.aiapi.network",
        "https://aiapi.network/models",
        "https://api.aiapi.network/v1",
    ),
    preset(
        "tokendance",
        "TokenDance",
        "openai-completions",
        TOKENDANCE_GATEWAY,
        "https://tokendance.space",
        "https://tokendance.space/keys",
        "https://tokendance.space/docs/quickstart",
        "https://tokendance.space/models",
        TOKENDANCE_GATEWAY,
    ),
    preset(
        "quicksilverpro",
        "QuickSilver Pro",
        "openai-completions",
        "https://api.quicksilverpro.io/v1",
        "https://quicksilverpro.io",
        "https://quicksilverpro.io/dashboard/",
        "https://quicksilverpro.io/docs/",
        "https://quicksilverpro.io/models/",
        "https://api.quicksilverpro.io/v1",
    ),
    preset(
        "stochedge",
        "StochEdge",
        "openai-completions",
        "https://api.stochedge.com/v1",
        "https://www.stochedge.com",
        "https://www.stochedge.com/tokens",
        "https://docs.stochedge.com",
        "https://www.stochedge.com/models",
        "https://api.stochedge.com/v1",
    ),
    preset(
        "lxmone",
        "lxmone.xyz",
        "openai-completions",
        "https://lxmone.xyz/v1",
        "https://lxmone.xyz",
        "https://lxmone.xyz/keys",
        "https://lxmone.xyz/docs/",
        "https://lxmone.xyz/model-plaza",
        "https://lxmone.xyz/v1",
    ),
    preset(
        "hips",
        "HIPS",
        "openai-completions",
        "https://ai.hips.com/v1",
        "https://hips.com",
        "https://console.hips.com",
        "https://hips.com/docs",
        "https://hips.com/pricing",
        "https://ai.hips.com/v1",
    ),
    preset(
        "beatapi",
        "BeatAPI",
        "openai-completions",
        "https://api.beatapi.io/v1",
        "https://beatapi.io",
        "https://beatapi.io/dashboard/apikeys",
        "https://docs.beatapi.io",
        "https://beatapi.io/model",
        "https://api.beatapi.io/v1",
    ),
    preset(
        "gutsverse",
        "Guts Verse",
        "openai-completions",
        "https://api.gutsverse.com/v1",
        "https://gutsverse.com",
        "https://gutsverse.com/console",
        "https://gutsverse.com/docs",
        "https://gutsverse.com/models",
        "https://api.gutsverse.com/v1",
    ),
    preset(
        "ainestra",
        "Ainestra Cloud",
        "openai-completions",
        "https://api.ainestracloud.com/v1",
        "https://ainestracloud.com",
        "https://api.ainestracloud.com/home",
        "https://docs.ainestracloud.com",
        "https://ainestracloud.com/models/",
        "https://api.ainestracloud.com/v1",
    ),
    preset(
        "xindu",
        "Xindu",
        "openai-completions",
        "https://xindu.xyz/v1",
        "https://xindu.xyz",
        "https://xindu.xyz/console/token",
        "https://xindu.xyz",
        "https://xindu.xyz/pricing",
        "https://xindu.xyz/v1",
    ),
    preset(
        "scenepond",
        "Scenepond",
        "openai-completions",
        "https://open.scenepond.ai/v1",
        "https://open.scenepond.ai",
        "https://open.scenepond.ai/keys",
        "https://open.scenepond.ai/docs",
        "https://open.scenepond.ai/models",
        "https://open.scenepond.ai/v1",
    ),
    preset(
        "droprouter",
        "DropRouter",
        "openai-completions",
        "https://droprouter.com/v1",
        "https://droprouter.com",
        "https://droprouter.com/#api-keys",
        "https://droprouter.com/docs",
        "https://droprouter.com/models",
        "https://droprouter.com/v1",
    ),
    preset(
        "voight",
        "Voight",
        "openai-completions",
        "https://gateway.voight.xyz/v1",
        "https://voight.xyz",
        "https://dashboard.voight.xyz/keys",
        "https://docs.voight.xyz/gateway/quickstart",
        "https://voight.xyz/models",
        "https://gateway.voight.xyz/v1",
    ),
    preset(
        "llmhub",
        "LLM Hub",
        "openai-completions",
        "https://api.llmhub.com.cn/v1",
        "https://www.llmhub.com.cn/",
        "https://www.llmhub.com.cn/keys",
        "https://docs.llmhub.com.cn/395160172e0",
        "https://www.llmhub.com.cn/pricing",
        "https://api.llmhub.com.cn/v1",
    ),
    preset(
        "nodecode",
        "Nodecode",
        "openai-completions",
        "https://api.nodecode.ai/v1",
        "https://nodecode.ai",
        "https://nodecode.ai/account/keys",
        "https://nodecode.ai/docs/cyber",
        "https://nodecode.ai/cyber",
        "https://api.nodecode.ai/v1",
    ),
    preset(
        "trace-engine",
        "Trace Engine",
        "openai-completions",
        "http://127.0.0.1:47631/v1",
        "https://yourtraceapp.com/engine",
        "https://github.com/YourTraceApps/trace-engine#connect-an-app",
        "https://github.com/YourTraceApps/trace-engine#readme",
        "https://github.com/YourTraceApps/trace-engine#what-it-does",
        "http://127.0.0.1:47631/v1",
    ),
    preset(
        "oaklm",
        "OakLM",
        "openai-completions",
        "https://api.oaklm.com/v1",
        "https://oaklm.com",
        "https://oaklm.com/#keys",
        "https://oaklm.com/docs",
        "https://oaklm.com/models",
        "https://api.oaklm.com/v1",
    ),
    preset(
        "spicyapi",
        "SpicyAPI",
        "openai-completions",
        "https://api.spicyapi.ai/v1",
        "https://spicyapi.ai",
        "https://spicyapi.ai/console/keys",
        "https://docs.spicyapi.ai/docs/migrate-from-openai",
        "https://spicyapi.ai/models",
        "https://api.spicyapi.ai/v1",
    ),
    preset(
        "haryai",
        "HaryAI",
        "openai-completions",
        "https://api.haryai.com/v1",
        "https://haryai.com/en",
        "https://haryai.com/en/dashboard",
        "https://haryai.com/en/docs/api",
        "https://haryai.com/en/pricing",
        "https://api.haryai.com/v1",
    ),
    preset(
        "sidehop",
        "Sidehop",
        "openai-completions",
        "https://api.sidehop.com/v1",
        "https://sidehop.com",
        "https://sidehop.com/dashboard/keys/",
        "https://sidehop.com/docs/",
        "https://sidehop.com/models/",
        "https://api.sidehop.com/v1",
    ),
    preset(
        "cysuo",
        "Cysuo",
        "openai-completions",
        "https://api.cysuo.com/v1",
        "https://cysuo.com",
        "https://cysuo.com/docs/userguide/apikey",
        "https://cysuo.com/docs/api-reference/guide",
        "https://cysuo.com/model-market",
        "https://api.cysuo.com/v1",
    ),
    preset(
        "assetfeed",
        "AssetFeed",
        "openai-completions",
        "https://api.assetfeed.com/api/v1/models",
        "https://assetfeed.com",
        "https://assetfeed.com/api-keys",
        "https://assetfeed.com/models/embeddings/api",
        "https://assetfeed.com/models",
        "https://api.assetfeed.com/api/v1/models",
    ),
    preset(
        "atlara",
        "Atlara",
        "openai-completions",
        "https://api.atlara.ai/v1",
        "https://atlara.ai",
        "https://cloud.atlara.ai",
        "https://cloud.atlara.ai/docs",
        "https://api.atlara.ai/v1/model-catalogue",
        "https://api.atlara.ai/v1",
    ),
    preset(
        "genmagic",
        "GenMagic",
        "openai-completions",
        "https://www.genmagic.co/api/v1",
        "https://genmagic.co",
        "https://genmagic.co/get-api-key",
        "https://genmagic.co/developers",
        "https://genmagic.co/models",
        "https://www.genmagic.co/api/v1",
    ),
    preset(
        "lazu",
        "Lazu",
        "openai-completions",
        "https://api.lazu.ai/v1",
        "https://lazu.ai",
        "https://lazu.ai/console/token",
        "https://lazu.ai/docs",
        "https://lazu.ai/models",
        "https://api.lazu.ai/v1",
    ),
    preset(
        "uncensoredlabs",
        "UncensoredLabs",
        "openai-completions",
        "https://uncensoredlabs.dev/v1",
        "https://uncensoredlabs.dev",
        "https://uncensoredlabs.dev/dashboard/keys",
        "https://uncensoredlabs.dev/docs",
        "https://uncensoredlabs.dev/models",
        "https://uncensoredlabs.dev/v1",
    ),
    preset(
        "infer",
        "Infer",
        "openai-responses",
        "https://infer.flow7.org/v1",
        "https://infer.flow7.org",
        "https://infer.flow7.org/app#/keys",
        "https://infer.flow7.org/docs",
        "https://infer.flow7.org/models",
        "https://infer.flow7.org/v1",
    ),
    preset(
        "obscurify",
        "Obscurify.ai",
        "openai-completions",
        "https://obscurify.ai/v1",
        "https://obscurify.ai/?utm_source=deepchat",
        "https://obscurify.ai/account",
        "https://obscurify.ai/api-docs",
        "https://obscurify.ai/model_cards",
        "https://obscurify.ai/v1",
    ),
    preset(
        "aistupidlevel",
        "AI Stupid Level",
        "openai-completions",
        "https://aistupidlevel.info/v1",
        "https://aistupidlevel.info/",
        "https://aistupidlevel.info/router/keys",
        "https://aistupidlevel.info/router/docs",
        "https://aistupidlevel.info/router/docs#strategies",
        "https://aistupidlevel.info/v1",
    ),
    preset(
        "demonroute",
        "DemonRoute",
        "openai-completions",
        "https://api.demonroute.com/v1",
        "https://demonroute.com/",
        "https://demonroute.com/",
        "https://demonroute.com/integrations",
        "https://demonroute.com/models",
        "https://api.demonroute.com/v1",
    ),
    preset(
        "orcarouter",
        "OrcaRouter",
        "openai-completions",
        "https://api.orcarouter.ai/v1",
        "https://www.orcarouter.ai/",
        "https://www.orcarouter.ai/console/token",
        "https://docs.orcarouter.ai",
        "https://www.orcarouter.ai/models",
        "https://api.orcarouter.ai/v1",
    ),
    preset(
        "synthorai",
        "Synthorai",
        "openai-completions",
        "https://synthorai.io/v1",
        "https://synthorai.io/",
        "https://synthorai.io/console/api-keys",
        "https://synthorai.io/docs/",
        "https://synthorai.io/models/",
        "https://synthorai.io/v1",
    ),
    preset(
        "opencode-go",
        "OpenCode Go",
        "openai-completions",
        "https://opencode.ai/zen/go/v1",
        "https://opencode.ai/auth",
        "https://opencode.ai/auth",
        "https://opencode.ai/docs/zh-cn/go/",
        "https://opencode.ai/zen/go/v1/models",
        "https://opencode.ai/zen/go/v1",
    ),
    preset(
        "routerra",
        "Routerra",
        "openai-completions",
        "https://routerra.ai/v1",
        "https://routerra.ai/",
        "https://routerra.ai/",
        "",
        "https://routerra.ai/v1/models",
        "https://routerra.ai/v1",
    ),
    preset(
        "modelsell",
        "Modelsell",
        "openai-completions",
        "https://modelsell.com/v1",
        "https://modelsell.com/",
        "https://modelsell.com/console/token",
        "https://modelsell.com/docs/api-reference",
        "https://modelsell.com/v1/models",
        "https://modelsell.com/v1",
    ),
    preset(
        "poe",
        "Poe",
        "poe",
        "https://api.poe.com/v1",
        "https://poe.com/",
        "https://poe.com/api_key",
        "https://creator.poe.com/docs/external-applications/openai-compatible-api",
        "https://api.poe.com/v1/models",
        "https://api.poe.com/v1",
    ),
    preset(
        "302ai",
        "302.AI",
        "openai-completions",
        "https://api.302.ai/v1",
        "https://302ai.cn/",
        "https://dash.302.ai/apis/list",
        "https://302ai.apifox.cn/doc-3704971",
        "https://302ai.cn/pricing/",
        "https://api.302.ai/v1",
    ),
    preset(
        "nvidia",
        "NVIDIA",
        "openai-completions",
        "https://integrate.api.nvidia.com/v1",
        "https://build.nvidia.com/",
        "https://build.nvidia.com/settings/api-keys",
        "https://docs.api.nvidia.com/nim/",
        "https://build.nvidia.com/explore/discover",
        "https://integrate.api.nvidia.com/v1",
    ),
    preset(
        "huggingface",
        "Hugging Face",
        "openai-completions",
        "https://router.huggingface.co/v1",
        "https://huggingface.co/",
        "https://huggingface.co/settings/tokens",
        "https://huggingface.co/docs/inference-providers",
        "https://huggingface.co/inference/models",
        "https://router.huggingface.co/v1",
    ),
    preset(
        "vercel-ai-gateway",
        "Vercel AI Gateway",
        "vercel-ai-gateway",
        "https://ai-gateway.vercel.sh/v1",
        "https://vercel.com/ai",
        "https://vercel.com/dashboard",
        "https://vercel.com/docs/ai-gateway",
        "https://vercel.com/docs/ai-gateway/models-and-providers",
        "https://ai-gateway.vercel.sh/v1",
    ),
    preset(
        "together",
        "Together",
        "together",
        "https://api.together.xyz/v1",
        "https://www.together.ai/",
        "https://api.together.ai/settings/api-keys",
        "https://docs.together.ai/docs/introduction",
        "https://docs.together.ai/docs/chat-models",
        "https://api.together.xyz/v1",
    ),
    preset(
        "github-copilot",
        "GitHub Copilot",
        "github-copilot",
        "https://api.githubcopilot.com",
        "https://github.com/features/copilot",
        "https://github.com/settings/tokens",
        "https://docs.github.com/en/copilot",
        "https://docs.github.com/en/copilot/using-github-copilot/using-github-copilot-chat-in-your-ide",
        "https://api.githubcopilot.com",
    ),
    preset(
        "doubao",
        "Doubao",
        "doubao",
        "https://ark.cn-beijing.volces.com/api/v3",
        "https://console.volcengine.com/ark/",
        "https://console.volcengine.com/ark/region:ark+cn-beijing/apiKey",
        "https://www.volcengine.com/docs/82379/1182403",
        "https://console.volcengine.com/ark/region:ark+cn-beijing/endpoint",
        "https://ark.cn-beijing.volces.com/api/v3",
    ),
    preset(
        "minimax",
        "MiniMax",
        "anthropic",
        "https://api.minimaxi.com/anthropic",
        "https://platform.minimaxi.com/",
        "https://platform.minimaxi.com/user-center/basic-information/interface-key",
        "https://platform.minimax.io/docs/api-reference/text-anthropic-api",
        "https://platform.minimaxi.com/document/Models",
        "https://api.minimax.io/anthropic",
    ),
    preset(
        "minimax-global",
        "MiniMax Global",
        "anthropic",
        "https://api.minimax.io/anthropic/v1",
        "https://www.minimax.io/",
        "https://platform.minimax.io/user-center/basic-information/interface-key",
        "https://platform.minimax.io/docs/api-reference/text-anthropic-api",
        "https://platform.minimax.io/docs/api-reference/models/anthropic/list-models",
        "https://api.minimax.io/anthropic/v1",
    ),
    preset(
        "fireworks",
        "Fireworks",
        "fireworks",
        "https://api.fireworks.ai/inference/v1",
        "https://fireworks.ai/",
        "https://fireworks.ai/account/api-keys",
        "https://docs.fireworks.ai/getting-started/introduction",
        "https://fireworks.ai/dashboard/models",
        "https://api.fireworks.ai/inference/v1",
    ),
    preset(
        "zhipu",
        "Zhipu",
        "zhipu",
        "https://open.bigmodel.cn/api/paas/v4/",
        "https://open.bigmodel.cn/",
        "https://open.bigmodel.cn/usercenter/apikeys",
        "https://docs.bigmodel.cn",
        "https://open.bigmodel.cn/modelcenter/square",
        "https://open.bigmodel.cn/api/paas/v4/",
    ),
    preset(
        "moonshot",
        "Moonshot",
        "openai-completions",
        "https://api.moonshot.cn/v1",
        "https://moonshot.ai/",
        "https://platform.moonshot.cn/console/api-keys",
        "https://platform.moonshot.cn/docs/",
        "https://platform.moonshot.cn/docs/intro#%E6%A8%A1%E5%9E%8B%E5%88%97%E8%A1%A8",
        "https://api.moonshot.cn/v1",
    ),
    preset(
        "moonshot-ai",
        "Moonshot AI",
        "openai-completions",
        "https://api.moonshot.ai/v1",
        "https://www.moonshot.ai/",
        "https://platform.kimi.ai/console/api-keys",
        "https://platform.moonshot.ai/docs/api/chat",
        "https://platform.moonshot.ai/docs/models",
        "https://api.moonshot.ai/v1",
    ),
    preset(
        "kimi-for-coding",
        "Kimi For Coding",
        "anthropic",
        "https://api.kimi.com/coding/",
        "https://www.kimi.com/code",
        "https://www.kimi.com/code/console",
        "https://www.kimi.com/code/docs/en/third-party-tools/other-coding-agents.html",
        "https://www.kimi.com/code/docs/en/third-party-tools/other-coding-agents.html",
        "https://api.kimi.com/coding/",
    ),
    preset(
        "dashscope",
        "DashScope",
        "dashscope",
        "https://dashscope.aliyuncs.com/compatible-mode/v1/",
        "https://www.aliyun.com/product/bailian",
        "https://bailian.console.aliyun.com/?apiKey=1#/api-key",
        "https://help.aliyun.com/zh/model-studio/getting-started/",
        "https://bailian.console.aliyun.com/model-market#/model-market",
        "https://dashscope.aliyuncs.com/compatible-mode/v1/",
    ),
    preset(
        "alibaba-token-plan",
        "Alibaba Token Plan",
        "openai-completions",
        "https://token-plan.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1",
        "https://www.alibabacloud.com/product/modelstudio",
        "https://modelstudio.console.alibabacloud.com/",
        "https://www.alibabacloud.com/help/en/model-studio/token-plan-overview",
        "https://www.alibabacloud.com/help/en/model-studio/token-plan-overview",
        "https://token-plan.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1",
    ),
    preset(
        "alibaba-token-plan-cn",
        "Alibaba Token Plan (China)",
        "openai-completions",
        "https://token-plan.cn-beijing.maas.aliyuncs.com/compatible-mode/v1",
        "https://www.aliyun.com/product/bailian",
        "https://bailian.console.aliyun.com/?apiKey=1#/api-key",
        "https://www.alibabacloud.com/help/zh/model-studio/token-plan-overview",
        "https://www.alibabacloud.com/help/zh/model-studio/token-plan-overview",
        "https://token-plan.cn-beijing.maas.aliyuncs.com/compatible-mode/v1",
    ),
    preset(
        "lmstudio",
        "LM Studio",
        "lmstudio",
        "http://127.0.0.1:1234/v1",
        "https://lmstudio.ai/docs/app",
        "https://lmstudio.ai/docs/app",
        "https://lmstudio.ai/docs/app",
        "https://lmstudio.ai/models",
        "http://127.0.0.1:1234/v1",
    ),
    preset(
        "stepfun",
        "StepFun",
        "openai-completions",
        "https://api.stepfun.com/v1",
        "https://platform.stepfun.com/",
        "https://platform.stepfun.com/interface-key",
        "https://platform.stepfun.com/docs/zh/overview/concept",
        "https://platform.stepfun.com/docs/zh/llm/text",
        "https://api.stepfun.com/v1",
    ),
    preset(
        "stepfun-step-plan",
        "StepFun Token Plan",
        "openai-completions",
        "https://api.stepfun.com/step_plan/v1",
        "https://platform.stepfun.com/step-plan",
        "https://platform.stepfun.com/interface-key",
        "https://platform.stepfun.com/docs/zh/step-plan/quick-start",
        "https://platform.stepfun.com/docs/zh/step-plan/integrations/reasoning-api",
        "https://api.stepfun.com/step_plan/v1",
    ),
    preset(
        "groq",
        "Groq",
        "groq",
        "https://api.groq.com/openai/v1",
        "https://groq.com/",
        "https://console.groq.com/keys",
        "https://console.groq.com/docs/quickstart",
        "https://console.groq.com/docs/models",
        "https://api.groq.com/openai/v1",
    ),
    preset(
        "mistral",
        "Mistral",
        "mistral",
        "https://api.mistral.ai/v1",
        "https://mistral.ai",
        "https://console.mistral.ai/api-keys/",
        "https://docs.mistral.ai/",
        "https://docs.mistral.ai/getting-started/models/",
        "https://api.mistral.ai/v1",
    ),
    preset(
        "grok",
        "Grok",
        "grok",
        "https://api.x.ai/v1",
        "https://x.ai/",
        "https://console.x.ai",
        "https://docs.x.ai/",
        "https://docs.x.ai/docs#getting-started",
        "https://api.x.ai/v1",
    ),
    preset(
        "upstage",
        "Upstage",
        "openai-completions",
        "https://api.upstage.ai/v1/solar",
        "https://www.upstage.ai/",
        "https://console.upstage.ai/api-keys?api=chat",
        "https://developers.upstage.ai/docs/apis/chat",
        "https://developers.upstage.ai/docs/getting-started/models",
        "https://api.upstage.ai/v1/solar",
    ),
    preset(
        "aihubmix",
        "AIHubMix",
        "openai-completions",
        "https://aihubmix.com/v1",
        "https://aihubmix.com",
        "https://aihubmix.com/token",
        "https://doc.aihubmix.com/",
        "https://docs.aihubmix.com/cn/api/Model-Information",
        "https://aihubmix.com/v1",
    ),
    preset(
        "hunyuan",
        "Hunyuan",
        "openai-completions",
        "https://api.hunyuan.cloud.tencent.com/v1",
        "https://cloud.tencent.com/product/hunyuan",
        "https://console.cloud.tencent.com/hunyuan/api-key",
        "https://cloud.tencent.com/document/product/1729/111007",
        "https://cloud.tencent.com/document/product/1729/104753",
        "https://api.hunyuan.cloud.tencent.com/v1",
    ),
    preset(
        "azure-openai",
        "Azure OpenAI",
        "azure-openai",
        "",
        "https://azure.microsoft.com/en-us/products/ai-services/openai-service",
        "https://portal.azure.com/#view/Microsoft_Azure_ProjectOxford/CognitiveServicesHub/~/OpenAI",
        "https://learn.microsoft.com/en-us/azure/ai-services/openai/",
        "https://learn.microsoft.com/en-us/azure/ai-services/openai/concepts/models",
        "https://your-resource-name.openai.azure.com/openai/deployments/your-deployment-name",
    ),
    preset(
        "modelscope",
        "ModelScope",
        "openai-completions",
        "https://api-inference.modelscope.cn/v1/",
        "https://modelscope.cn/",
        "https://modelscope.cn/my/myaccesstoken",
        "https://modelscope.cn/docs/modelscope_agent/api_service",
        "https://modelscope.cn/models",
        "https://api-inference.modelscope.cn/v1/",
    ),
    preset(
        "aws-bedrock",
        "AWS Bedrock",
        "aws-bedrock",
        "",
        "https://aws.amazon.com/bedrock/",
        "https://console.aws.amazon.com/iam/",
        "https://docs.aws.amazon.com/bedrock/latest/userguide/what-is-bedrock.html",
        "https://docs.aws.amazon.com/bedrock/latest/userguide/models-supported.html",
        "",
    ),
    preset(
        "xiaomi",
        "Xiaomi",
        "openai-completions",
        "https://api.xiaomimimo.com/v1",
        "https://platform.xiaomimimo.com/#/docs/quick-start/first-api-call",
        "https://platform.xiaomimimo.com/#/console/api-keys",
        "https://platform.xiaomimimo.com/#/docs",
        "https://platform.xiaomimimo.com/#/docs",
        "https://api.xiaomimimo.com/v1",
    ),
    preset(
        "xiaomi-token-plan-cn",
        "Xiaomi Token Plan (China)",
        "openai-completions",
        "https://token-plan-cn.xiaomimimo.com/v1",
        "https://platform.xiaomimimo.com/",
        "https://platform.xiaomimimo.com/#/console/plan-manage",
        "https://platform.xiaomimimo.com/#/docs",
        "https://platform.xiaomimimo.com/#/docs",
        "https://token-plan-cn.xiaomimimo.com/v1",
    ),
    preset(
        "xiaomi-token-plan-sgp",
        "Xiaomi Token Plan (Singapore)",
        "openai-completions",
        "https://token-plan-sgp.xiaomimimo.com/v1",
        "https://platform.xiaomimimo.com/",
        "https://platform.xiaomimimo.com/#/console/plan-manage",
        "https://platform.xiaomimimo.com/#/docs",
        "https://platform.xiaomimimo.com/#/docs",
        "https://token-plan-sgp.xiaomimimo.com/v1",
    ),
    preset(
        "xiaomi-token-plan-ams",
        "Xiaomi Token Plan (Europe)",
        "openai-completions",
        "https://token-plan-ams.xiaomimimo.com/v1",
        "https://platform.xiaomimimo.com/",
        "https://platform.xiaomimimo.com/#/console/plan-manage",
        "https://platform.xiaomimimo.com/#/docs",
        "https://platform.xiaomimimo.com/#/docs",
        "https://token-plan-ams.xiaomimimo.com/v1",
    ),
    preset(
        "o3fan",
        "o3.fan",
        "o3fan",
        "https://api.o3.fan/v1",
        "https://o3.fan",
        "https://o3.fan/token",
        "https://o3.fan",
        "https://o3.fan/info/models",
        "https://api.o3.fan/v1",
    ),
    preset(
        "novita",
        "Novita AI",
        "openai-completions",
        "https://api.novita.ai/openai",
        "https://novita.ai/",
        "https://novita.ai/",
        "https://novita.ai/docs",
        "https://novita.ai/models",
        "https://api.novita.ai/openai",
    ),
    preset(
        "astraflow",
        "Astraflow (Global)",
        "openai-completions",
        "https://api-us-ca.umodelverse.ai/v1",
        "https://astraflow.ucloud.cn/",
        "https://astraflow.ucloud.cn/modelverse/api-keys",
        "https://astraflow.ucloud.cn/docs",
        "https://astraflow.ucloud.cn/modelverse/playground",
        "https://api-us-ca.umodelverse.ai/v1",
    ),
    preset(
        "astraflow-cn",
        "Astraflow CN",
        "openai-completions",
        "https://api.modelverse.cn/v1",
        "https://astraflow.ucloud.cn/",
        "https://astraflow.ucloud.cn/modelverse/api-keys",
        "https://astraflow.ucloud.cn/docs",
        "https://astraflow.ucloud.cn/modelverse/playground",
        "https://api.modelverse.cn/v1",
    ),
    preset(
        "worldrouter",
        "WorldRouter",
        "openai-completions",
        "https://inference-api.worldrouter.ai/v1",
        "https://www.worldrouter.ai/",
        "https://www.worldrouter.ai/",
        "https://www.worldrouter.ai/docs/quickstart",
        "https://www.worldrouter.ai/models",
        "https://inference-api.worldrouter.ai/v1",
    ),
    preset(
        "aigrow",
        "AIGROW",
        "openai-completions",
        "https://aigrow.gg/v1",
        "https://aigrow.gg/ai-api",
        "https://aigrow.gg/dashboard/api",
        "https://aigrow.gg/ai-api/guide",
        "https://aigrow.gg/ai-api",
        "https://aigrow.gg/v1",
    ),
    preset(
        "perplexity",
        "Perplexity",
        "openai-compatible",
        "https://api.perplexity.ai",
        "https://www.perplexity.ai/",
        "https://www.perplexity.ai/settings/api",
        "https://docs.perplexity.ai/",
        "https://docs.perplexity.ai/guides/model-cards",
        "https://api.perplexity.ai",
    ),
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
    value
        .filter(|&v| v >= 1)
        .map(|v| v.min(DERIVED_MODEL_MAX_TOKENS_CAP))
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
        None => (context_length / 2).clamp(1, DEFAULT_MODEL_MAX_TOKENS),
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

    let version_only =
        VERSION_ONLY_PATH_RE.get_or_init(|| Regex::new(r"(?i)^/(?:v1|v1beta\d*)?/*$").unwrap());
    let trailing_version =
        TRAILING_VERSION_RE.get_or_init(|| Regex::new(r"(?i)/(?:v1|v1beta\d*)$").unwrap());

    let trimmed = base_url.unwrap_or("").trim();
    if trimmed.is_empty() || version_only.is_match(trimmed) {
        if provider_id == "new-api" && !custom {
            return Ok("https://www.newapi.ai/v1".to_string());
        }
        return Err("New API gateway URL is required".to_string());
    }

    let mut parsed = Url::parse(trimmed).map_err(|_| "Invalid New API gateway URL".to_string())?;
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
        "uberllm" => "martllm",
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
    let is_loopback = parsed.host_str().is_some_and(|h| {
        matches!(
            h.to_ascii_lowercase().as_str(),
            "localhost" | "127.0.0.1" | "[::1]" | "::1"
        )
    });
    if parsed.scheme() != "https" && !(parsed.scheme() == "http" && is_loopback) {
        return Err(WORKERS_AI_BASE_URL_ERROR.to_string());
    }
    let path = parsed.path().trim_end_matches('/');
    let re = WORKERS_AI_PATH_RE.get_or_init(|| Regex::new(r"/accounts/[^/]+/ai/v1$").unwrap());
    if parsed.query().is_some() || parsed.fragment().is_some() || !re.is_match(path) {
        return Err(WORKERS_AI_BASE_URL_ERROR.to_string());
    }
    let root_path = path.strip_suffix("/v1").unwrap_or(path);
    Ok(format!(
        "{}{root_path}",
        parsed.origin().ascii_serialization()
    ))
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
    } else if provider_id.trim().eq_ignore_ascii_case("tokendance") {
        &[("X-App-URL", TOKENDANCE_APP_URL)]
    } else {
        &[]
    }
}

pub fn is_text_only_input_provider(provider_id: &str) -> bool {
    provider_id.trim().eq_ignore_ascii_case("aistupidlevel")
}

pub fn is_zenmux_anthropic_route(provider_id: &str, model_id: &str) -> bool {
    provider_id.trim().eq_ignore_ascii_case("zenmux")
        && model_id
            .trim()
            .to_ascii_lowercase()
            .starts_with("anthropic/")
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
    let short = lower
        .rsplit_once('/')
        .map(|(_, tail)| tail)
        .unwrap_or(&lower);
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

fn is_lxmone_image_model_id(lower: &str) -> bool {
    lower.contains("gpt-image")
        || lower.contains("seedream")
        || lower.contains("nano-banana")
        || lower.contains("imagen")
        || lower.contains("dall-e")
        || lower.starts_with("flux")
}

fn is_lxmone_unsupported_media_model_id(lower: &str) -> bool {
    lower.ends_with("-edit")
        || lower.contains("embed")
        || lower.contains("rerank")
        || lower.contains("audio")
        || lower.contains("speech")
        || lower.contains("tts")
        || lower.contains("whisper")
        || lower.contains("-asr")
        || lower.contains("transcri")
        || lower.contains("music")
        || lower.contains("suno")
        || lower.contains("video")
        || lower.contains("seedance")
        || lower.contains("happywan")
        || lower.starts_with("wan2")
        || lower.starts_with("wan3")
        || lower.starts_with("sd-2.")
        || lower.starts_with("sd2.")
        || lower.contains("omni-flash")
        || lower.contains("gemini-omni-")
        || lower.contains("veo")
        || lower.contains("kling")
        || lower.contains("vidu")
        || lower.contains("sora")
        || lower.contains("runway")
        || lower.contains("luma")
        || lower.contains("pixverse")
        || lower.contains("hailuo")
        || lower.contains("minimax-h")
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
        "lxmone" => vec![
            json!({
                "id": "gpt-6.2-sol",
                "name": "GPT-6.2 Sol",
                "group": "default",
                "providerId": provider_id,
                "enabled": false,
                "isCustom": false,
                "vision": true,
                "functionCall": true,
                "reasoning": true,
                "enableSearch": false,
                "type": "chat",
                "contextLength": 1_050_000,
                "maxTokens": 128_000,
            }),
            json!({
                "id": "gemini-4-hydrogen",
                "name": "Gemini 4 Hydrogen",
                "group": "default",
                "providerId": provider_id,
                "enabled": false,
                "isCustom": false,
                "vision": true,
                "functionCall": true,
                "reasoning": true,
                "enableSearch": true,
                "type": "chat",
                "contextLength": 1_048_576,
                "maxTokens": 65_536,
            }),
            json!({
                "id": "claude-fable-5-1-kiro",
                "name": "Claude Fable 5.1",
                "group": "default",
                "providerId": provider_id,
                "enabled": false,
                "isCustom": false,
                "vision": true,
                "functionCall": true,
                "reasoning": false,
                "enableSearch": false,
                "type": "chat",
                "contextLength": 1_000_000,
                "maxTokens": 128_000,
            }),
            json!({
                "id": "claude-opus-5-5-kiro",
                "name": "Claude Opus 5.5",
                "group": "default",
                "providerId": provider_id,
                "enabled": false,
                "isCustom": false,
                "vision": true,
                "functionCall": true,
                "reasoning": false,
                "enableSearch": false,
                "type": "chat",
                "contextLength": 1_000_000,
                "maxTokens": 128_000,
            }),
            json!({
                "id": "seedream-5.5",
                "name": "Seedream 5.5",
                "group": "default",
                "providerId": provider_id,
                "enabled": false,
                "isCustom": false,
                "vision": false,
                "functionCall": false,
                "reasoning": false,
                "enableSearch": false,
                "type": "imageGeneration",
                "contextLength": 32_000,
                "maxTokens": 4_096,
            }),
            json!({
                "id": "gpt-image-2.6",
                "name": "GPT Image 2.6",
                "group": "default",
                "providerId": provider_id,
                "enabled": false,
                "isCustom": false,
                "vision": false,
                "functionCall": false,
                "reasoning": false,
                "enableSearch": false,
                "type": "imageGeneration",
                "contextLength": 32_000,
                "maxTokens": 4_096,
            }),
            json!({
                "id": "nano-banana-3",
                "name": "Nano Banana 3",
                "group": "default",
                "providerId": provider_id,
                "enabled": false,
                "isCustom": false,
                "vision": false,
                "functionCall": false,
                "reasoning": false,
                "enableSearch": false,
                "type": "imageGeneration",
                "contextLength": 32_000,
                "maxTokens": 4_096,
            }),
        ],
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
        let title_re =
            TITLE_RE.get_or_init(|| Regex::new(r"(?is)<title[^>]*>(.*?)</title>").unwrap());
        let tag_re = TAG_RE.get_or_init(|| Regex::new(r"<[^>]+>").unwrap());
        let ws_re = WS_RE.get_or_init(|| Regex::new(r"\s+").unwrap());

        if let Some(caps) = title_re.captures(error_text)
            && let Some(m) = caps.get(1)
        {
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
    if let Some(err_val) = obj.get("error")
        && !err_val.is_null()
        && err_val != &Value::Bool(false)
    {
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
    if let Some(f) = v.as_f64()
        && f.is_finite()
        && f >= 1.0
    {
        return Some(f.round() as u64);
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
    #[serde(alias = "type")]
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_visibility: Option<String>,
    pub verbosity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum RequestParamPolicy<T> {
    Passthrough,
    Fixed(T),
    Omit,
}

impl<T: Copy> RequestParamPolicy<T> {
    pub(crate) fn apply(&self, value: Option<T>) -> Option<T> {
        match *self {
            Self::Passthrough => value,
            Self::Fixed(fixed) => Some(fixed),
            Self::Omit => None,
        }
    }
}

impl<T: Serialize> RequestParamPolicy<T> {
    pub(crate) fn to_json(&self) -> Value {
        match self {
            Self::Passthrough => json!({ "mode": "passthrough" }),
            Self::Fixed(value) => json!({ "mode": "fixed", "value": value }),
            Self::Omit => json!({ "mode": "omit" }),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ModelRequestPolicy {
    pub temperature: RequestParamPolicy<f64>,
    pub top_p: RequestParamPolicy<f64>,
    pub reasoning: RequestParamPolicy<bool>,
}

impl ModelRequestPolicy {
    pub(crate) fn passthrough() -> Self {
        Self {
            temperature: RequestParamPolicy::Passthrough,
            top_p: RequestParamPolicy::Passthrough,
            reasoning: RequestParamPolicy::Passthrough,
        }
    }

    pub(crate) fn to_json(&self) -> Value {
        json!({
            "temperature": self.temperature.to_json(),
            "topP": self.top_p.to_json(),
            "reasoning": self.reasoning.to_json(),
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct ResolvedReasoningBudget {
    pub default: Option<i64>,
    pub min: Option<i64>,
    pub max: Option<i64>,
    pub auto: Option<i64>,
    pub off: Option<i64>,
    pub unit: Option<String>,
}

impl ResolvedReasoningBudget {
    pub(crate) fn has_any_limit(&self) -> bool {
        self.default.is_some()
            || self.min.is_some()
            || self.max.is_some()
            || self.auto.is_some()
            || self.off.is_some()
    }

    pub(crate) fn to_json(&self) -> Value {
        let mut obj = Map::new();
        if let Some(v) = self.default {
            obj.insert("default".into(), json!(v));
        }
        if let Some(v) = self.min {
            obj.insert("min".into(), json!(v));
        }
        if let Some(v) = self.max {
            obj.insert("max".into(), json!(v));
        }
        if let Some(v) = self.auto {
            obj.insert("auto".into(), json!(v));
        }
        if let Some(v) = self.off {
            obj.insert("off".into(), json!(v));
        }
        if let Some(ref u) = self.unit {
            obj.insert("unit".into(), json!(u));
        }
        Value::Object(obj)
    }

    pub(crate) fn to_range_json(&self) -> Value {
        let mut obj = Map::new();
        if let Some(v) = self.min {
            obj.insert("min".into(), json!(v));
        }
        if let Some(v) = self.max {
            obj.insert("max".into(), json!(v));
        }
        if let Some(v) = self.default {
            obj.insert("default".into(), json!(v));
        }
        Value::Object(obj)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct ResolvedReasoningPortrait {
    pub supported: bool,
    pub default_enabled: Option<bool>,
    pub mode: Option<String>,
    pub budget_exclusive_with_effort: Option<bool>,
    pub budget: Option<ResolvedReasoningBudget>,
    pub effort: Option<String>,
    pub effort_options: Vec<String>,
    pub verbosity: Option<String>,
    pub verbosity_options: Vec<String>,
    pub level: Option<String>,
    pub level_options: Vec<String>,
    pub interleaved: Option<bool>,
    pub summaries: Option<bool>,
    pub visibility: Option<String>,
    pub continuation: Vec<String>,
    pub notes: Vec<String>,
}

pub(crate) fn is_valid_reasoning_effort(value: &str) -> bool {
    matches!(
        value,
        "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
    )
}

pub(crate) fn is_valid_reasoning_mode(value: &str) -> bool {
    matches!(value, "budget" | "effort" | "level" | "fixed" | "mixed")
}

pub(crate) fn is_valid_reasoning_visibility(value: &str) -> bool {
    matches!(
        value,
        "hidden" | "summary" | "full" | "mixed" | "omitted" | "summarized"
    )
}

pub(crate) fn is_valid_verbosity(value: &str) -> bool {
    matches!(value, "low" | "medium" | "high")
}

const DEFAULT_EFFORT_FALLBACK: [&str; 4] = ["minimal", "low", "medium", "high"];

impl ResolvedReasoningPortrait {
    pub(crate) fn effective_effort_options(&self) -> Vec<String> {
        match self.mode.as_deref() {
            Some("budget" | "fixed") => Vec::new(),
            Some("level") => self
                .level_options
                .iter()
                .filter(|s| is_valid_reasoning_effort(s))
                .cloned()
                .collect(),
            _ => {
                let opts: Vec<String> = self
                    .effort_options
                    .iter()
                    .filter(|s| is_valid_reasoning_effort(s))
                    .cloned()
                    .collect();
                if !opts.is_empty() {
                    return opts;
                }
                if self.mode.as_deref() == Some("mixed") {
                    return Vec::new();
                }
                let Some(effort) = self
                    .effort
                    .as_deref()
                    .filter(|e| is_valid_reasoning_effort(e))
                else {
                    return Vec::new();
                };
                if DEFAULT_EFFORT_FALLBACK.contains(&effort) {
                    DEFAULT_EFFORT_FALLBACK
                        .iter()
                        .map(|s| (*s).to_string())
                        .collect()
                } else {
                    vec![effort.to_string()]
                }
            }
        }
    }

    pub(crate) fn default_effort(&self) -> Option<String> {
        let raw = if self.mode.as_deref() == Some("level") {
            self.level.as_deref()
        } else {
            self.effort.as_deref()
        };
        raw.filter(|e| is_valid_reasoning_effort(e))
            .map(String::from)
    }

    pub(crate) fn has_budget_support(&self) -> bool {
        (self.mode.as_deref() != Some("effort") || self.budget_exclusive_with_effort == Some(true))
            && !matches!(self.mode.as_deref(), Some("level" | "fixed"))
            && self
                .budget
                .as_ref()
                .is_some_and(ResolvedReasoningBudget::has_any_limit)
    }

    pub(crate) fn allows_budget_off(&self) -> bool {
        if let Some(ref b) = self.budget {
            if b.off == Some(0) {
                return true;
            }
            if self.default_enabled == Some(true) && b.min.is_some_and(|m| m > 0) {
                return false;
            }
        }
        true
    }

    pub(crate) fn allows_level_off(&self) -> bool {
        if self.level_options.iter().any(|o| o == "none") {
            return true;
        }
        self.default_enabled == Some(false)
    }

    pub(crate) fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("supported".into(), json!(self.supported));
        if let Some(v) = self.default_enabled {
            obj.insert("defaultEnabled".into(), json!(v));
        }
        if let Some(ref m) = self.mode {
            obj.insert("mode".into(), json!(m));
        }
        if let Some(v) = self.budget_exclusive_with_effort {
            obj.insert("budgetExclusiveWithEffort".into(), json!(v));
        }
        if let Some(ref b) = self.budget
            && b.has_any_limit()
        {
            obj.insert("budget".into(), b.to_json());
        }
        if let Some(ref e) = self.effort {
            obj.insert("effort".into(), json!(e));
        }
        if !self.effort_options.is_empty() {
            obj.insert("effortOptions".into(), json!(self.effort_options));
        }
        if let Some(ref v) = self.verbosity {
            obj.insert("verbosity".into(), json!(v));
        }
        if !self.verbosity_options.is_empty() {
            obj.insert("verbosityOptions".into(), json!(self.verbosity_options));
        }
        if let Some(ref l) = self.level {
            obj.insert("level".into(), json!(l));
        }
        if !self.level_options.is_empty() {
            obj.insert("levelOptions".into(), json!(self.level_options));
        }
        if let Some(v) = self.interleaved {
            obj.insert("interleaved".into(), json!(v));
        }
        if let Some(v) = self.summaries {
            obj.insert("summaries".into(), json!(v));
        }
        if let Some(ref v) = self.visibility {
            obj.insert("visibility".into(), json!(v));
        }
        if !self.continuation.is_empty() {
            obj.insert("continuation".into(), json!(self.continuation));
        }
        if !self.notes.is_empty() {
            obj.insert("notes".into(), json!(self.notes));
        }
        Value::Object(obj)
    }

    pub(crate) fn to_dim_model_reasoning(&self) -> dim_agent_types::ModelReasoning {
        dim_agent_types::ModelReasoning {
            supported: self.supported,
            default_enabled: self.default_enabled,
            mode: self.mode.clone(),
            effort: self.effort.clone(),
            effort_options: (!self.effort_options.is_empty()).then(|| self.effort_options.clone()),
            level: self.level.clone(),
            level_options: (!self.level_options.is_empty()).then(|| self.level_options.clone()),
            verbosity: self.verbosity.clone(),
            verbosity_options: (!self.verbosity_options.is_empty())
                .then(|| self.verbosity_options.clone()),
            interleaved: self.interleaved,
            summaries: self.summaries,
            visibility: self.visibility.clone(),
            continuation: (!self.continuation.is_empty()).then(|| self.continuation.clone()),
            budget: self.budget.as_ref().and_then(|b| {
                b.has_any_limit().then(|| dim_agent_types::ReasoningBudget {
                    min: b.min.map(|v| v as f64),
                    max: b.max.map(|v| v as f64),
                    default: b.default.map(|v| v as f64),
                    unit: b.unit.clone(),
                })
            }),
            notes: (!self.notes.is_empty()).then(|| self.notes.clone()),
            off: self.budget.as_ref().and_then(|b| {
                b.off.filter(|&v| v >= 0).map(|value| {
                    dim_agent_types::ReasoningOff::ThinkingBudget {
                        value: value as u64,
                    }
                })
            }),
        }
    }
}

const DOTTED_MODEL_NAMESPACE_SEGMENTS: &[&str] = &[
    "ai21",
    "ai21-labs",
    "amazon",
    "anthropic",
    "au",
    "cohere",
    "deepseek",
    "eu",
    "global",
    "google",
    "jp",
    "meta",
    "meta-llama",
    "minimax",
    "mistral",
    "mistralai",
    "moonshot",
    "moonshotai",
    "nvidia",
    "openai",
    "qwen",
    "stepfun",
    "stepfun-ai",
    "us",
    "x-ai",
    "xai",
    "z-ai",
    "zai",
    "zai-org",
];

const KIMI_K3_ROUTING_SUFFIXES: &[&str] =
    &["-batch", "-free", "-fast", "-spot", "-latest", "-cloud"];

const FIXED_TEMPERATURE_KIMI_MODELS: &[&str] = &[
    "kimi-k2.5",
    "kimi-k2.6",
    "kimi-for-coding",
    "kimi-k2.7-code",
    "kimi-k2.7-code-highspeed",
    "moonshotai/kimi-k2.5",
    "moonshotai/kimi-k2.6",
];

const MINIMAX_ADAPTIVE_THINKING_PROVIDER_IDS: &[&str] =
    &["minimax", "minimax-cn", "minimax-global"];

pub(crate) fn normalize_model_id_text(value: &str) -> String {
    let lower = value.trim().to_ascii_lowercase();
    lower.strip_prefix("models/").unwrap_or(&lower).to_string()
}

pub(crate) fn get_unqualified_model_id(value: &str) -> String {
    let normalized = normalize_model_id_text(value);
    normalized
        .rsplit_once('/')
        .map(|(_, tail)| tail.to_string())
        .unwrap_or(normalized)
}

pub(crate) fn get_dotted_provider_unqualified_model_id(value: &str) -> String {
    let normalized = get_unqualified_model_id(value);
    let segments: Vec<&str> = normalized.split('.').collect();
    let mut ns_count = 0;
    while ns_count + 1 < segments.len()
        && DOTTED_MODEL_NAMESPACE_SEGMENTS.contains(&segments[ns_count])
    {
        ns_count += 1;
    }
    if ns_count > 0 {
        return segments[ns_count..].join(".");
    }
    if let Some(idx) = segments.iter().position(|seg| seg.contains('-'))
        && idx > 0
    {
        return segments[idx..].join(".");
    }
    normalized
}

pub(crate) fn normalize_canonical_model_id(value: &str) -> String {
    let base = get_dotted_provider_unqualified_model_id(value);
    let chars: Vec<char> = base.chars().collect();
    let mut out = String::with_capacity(base.len());
    for (idx, ch) in chars.iter().enumerate() {
        let is_digit_dot = *ch == '.'
            && idx > 0
            && idx + 1 < chars.len()
            && chars[idx - 1].is_ascii_digit()
            && chars[idx + 1].is_ascii_digit();
        let mapped = if *ch == '_' || *ch == ':' || ch.is_whitespace() || is_digit_dot {
            '-'
        } else {
            *ch
        };
        if mapped == '-' && out.ends_with('-') {
            continue;
        }
        out.push(mapped);
    }
    out
}

pub(crate) fn is_kimi_k3_model_id(model_id: &str) -> bool {
    let mut s = normalize_canonical_model_id(model_id);
    loop {
        let mut stripped = false;
        for suffix in KIMI_K3_ROUTING_SUFFIXES {
            if let Some(prefix) = s.strip_suffix(suffix) {
                s = prefix.to_string();
                stripped = true;
            }
        }
        if !stripped {
            break;
        }
    }
    let rest = s.strip_prefix("coding-").unwrap_or(&s);
    let Some(mut rest) = rest.strip_prefix("kimi-k3") else {
        return false;
    };
    if let Some(r) = rest.strip_prefix("-1") {
        rest = r;
    }
    if let Some(r) = rest.strip_prefix("-pro") {
        rest = r;
        for variant in ["-prime", "-flex", "-us", "-highspeed"] {
            if let Some(v) = rest.strip_prefix(variant) {
                rest = v;
                break;
            }
        }
    }
    if rest.is_empty() {
        return true;
    }
    let Some(digits) = rest.strip_prefix('-') else {
        return false;
    };
    (4..=8).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn is_minimax_m3_adaptive_thinking_model(provider_id: &str, model_id: &str) -> bool {
    let pid = provider_id.trim().to_ascii_lowercase();
    MINIMAX_ADAPTIVE_THINKING_PROVIDER_IDS.contains(&pid.as_str())
        && get_unqualified_model_id(model_id) == "minimax-m3"
}

pub(crate) fn moonshot_kimi_fixed_temperature(model_id: &str) -> Option<bool> {
    let normalized = normalize_model_id_text(model_id);
    if normalized.is_empty() {
        return None;
    }
    let is_thinking_variant = normalized.ends_with(":thinking");
    let base = normalized.strip_suffix(":thinking").unwrap_or(&normalized);
    if FIXED_TEMPERATURE_KIMI_MODELS.contains(&base) {
        Some(is_thinking_variant)
    } else {
        None
    }
}

pub(crate) fn is_anthropic_rejects_sampling_parameters(model_id: &str) -> bool {
    let canonical = normalize_canonical_model_id(model_id);
    canonical.contains("claude-opus-4-7")
        || canonical.contains("claude-opus-4-8")
        || canonical.contains("claude-opus-5")
        || canonical.contains("claude-sonnet-5")
        || canonical.contains("claude-fable-5")
}

pub(crate) fn is_anthropic_rejects_thinking_disabled(model_id: &str) -> bool {
    let canonical = normalize_canonical_model_id(model_id);
    canonical.contains("claude-opus-5-5")
        || canonical.contains("claude-sonnet-5-5")
        || canonical.contains("claude-fable-5")
}

pub(crate) fn resolve_model_request_policy_rules(
    provider_id: &str,
    model_id: &str,
    reasoning_enabled: Option<bool>,
    raw_temperature_supported: Option<bool>,
    is_anthropic_protocol: bool,
    is_bedrock_protocol: bool,
    supports_reasoning: bool,
) -> ModelRequestPolicy {
    if is_kimi_k3_model_id(model_id) {
        return ModelRequestPolicy {
            temperature: RequestParamPolicy::Omit,
            top_p: RequestParamPolicy::Omit,
            reasoning: RequestParamPolicy::Fixed(true),
        };
    }

    let mut policy = if is_minimax_m3_adaptive_thinking_model(provider_id, model_id)
        && reasoning_enabled == Some(true)
    {
        ModelRequestPolicy {
            temperature: RequestParamPolicy::Omit,
            top_p: RequestParamPolicy::Passthrough,
            reasoning: RequestParamPolicy::Passthrough,
        }
    } else if let Some(is_thinking_variant) = moonshot_kimi_fixed_temperature(model_id) {
        let eff_reasoning = is_thinking_variant || reasoning_enabled == Some(true);
        ModelRequestPolicy {
            temperature: RequestParamPolicy::Fixed(if eff_reasoning { 1.0 } else { 0.6 }),
            top_p: RequestParamPolicy::Passthrough,
            reasoning: RequestParamPolicy::Fixed(eff_reasoning),
        }
    } else {
        ModelRequestPolicy::passthrough()
    };

    let lower = get_unqualified_model_id(model_id);
    let oai_caps =
        aimux_providers::openai::language_model_capabilities::get_model_capabilities(&lower);
    if oai_caps.is_reasoning_model {
        let allow_non_reasoning =
            reasoning_enabled == Some(false) && oai_caps.supports_non_reasoning_parameters;
        if !allow_non_reasoning {
            if policy.temperature == RequestParamPolicy::Passthrough {
                policy.temperature = RequestParamPolicy::Omit;
            }
            if policy.top_p == RequestParamPolicy::Passthrough {
                policy.top_p = RequestParamPolicy::Omit;
            }
        }
    }

    let is_anthropic_or_bedrock = is_anthropic_protocol || is_bedrock_protocol;
    if is_anthropic_protocol && reasoning_enabled == Some(true) {
        policy.temperature = RequestParamPolicy::Omit;
        policy.top_p = RequestParamPolicy::Omit;
    }
    if is_anthropic_or_bedrock
        && (raw_temperature_supported == Some(false)
            || is_anthropic_rejects_sampling_parameters(model_id))
    {
        policy.temperature = RequestParamPolicy::Omit;
        policy.top_p = RequestParamPolicy::Omit;
    }

    if policy.temperature == RequestParamPolicy::Passthrough
        && raw_temperature_supported == Some(false)
    {
        policy.temperature = RequestParamPolicy::Omit;
    }

    if !supports_reasoning && policy.reasoning == RequestParamPolicy::Passthrough {
        policy.reasoning = RequestParamPolicy::Omit;
    }

    policy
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
    pub(crate) oauth: Arc<OAuthManager>,
    provider_db: RwLock<Option<Arc<ProviderDbCache>>>,
    import_sessions: RwLock<HashMap<String, ProviderImportScanSession>>,
    mcp: OnceLock<Weak<crate::mcp::McpService>>,
}

fn apply_saved_model_status(models: &mut [Value], status_map: &HashMap<String, bool>) {
    for model in models {
        let enabled = model
            .get("id")
            .and_then(Value::as_str)
            .and_then(|mid| status_map.get(mid).copied())
            .unwrap_or(false);
        model["enabled"] = json!(enabled);
    }
}

fn merge_custom_models_by_id(mut base: Vec<Value>, custom_models: &[Value]) -> Vec<Value> {
    if custom_models.is_empty() {
        return base;
    }
    let custom_ids: HashSet<&str> = custom_models
        .iter()
        .filter_map(|m| m.get("id").and_then(Value::as_str))
        .collect();
    base.retain(|m| {
        m.get("id")
            .and_then(Value::as_str)
            .is_none_or(|id| !custom_ids.contains(id))
    });
    base.extend_from_slice(custom_models);
    base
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
            import_sessions: RwLock::new(HashMap::new()),
            mcp: OnceLock::new(),
        };
        svc.ensure_default_providers();
        svc
    }

    pub(crate) fn set_mcp(&self, mcp: &Arc<crate::mcp::McpService>) {
        let _ = self.mcp.set(Arc::downgrade(mcp));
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
        if let Ok(guard) = self.provider_db.read()
            && let Some(cache) = guard.as_ref()
        {
            return Arc::clone(cache);
        }
        let user_cache = self.provider_db_dir().join("providers.json");
        let bundled_path = self.ctx.resolve_resource("model-db/providers.json");
        let bundled_val = bundled_path.as_deref().and_then(read_json_file);
        let cached_val = read_json_file(&user_cache);
        let meta = self.read_provider_db_meta();
        let meta_last_updated = meta
            .as_ref()
            .and_then(|m| m.get("lastUpdated").and_then(Value::as_i64));

        let prefer_bundle = should_prefer_bundled_catalog(
            bundled_val.as_ref(),
            cached_val.as_ref(),
            meta_last_updated,
        );
        let order: [(Option<&Value>, bool); 2] = if prefer_bundle {
            [(bundled_val.as_ref(), false), (cached_val.as_ref(), true)]
        } else {
            [(cached_val.as_ref(), true), (bundled_val.as_ref(), false)]
        };

        let mut providers_map = HashMap::new();
        let mut updated_at = None;
        let mut using_cached_file = false;
        for (candidate, is_cached) in order {
            if let Some(val) = candidate
                && let Some((map, ts)) = extract_catalog_providers(val)
            {
                providers_map = map;
                updated_at = ts;
                using_cached_file = is_cached;
                break;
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

        let client = self.ctx.http_client(30)?;
        let mut req = client.get(url);
        if current_db.using_cached_file {
            let schema_ok = prev_meta
                .as_ref()
                .and_then(|m| m.get("schemaVersion").and_then(Value::as_u64))
                == Some(PROVIDER_DB_SCHEMA_VERSION);
            if schema_ok
                && let Some(etag) = prev_meta
                    .as_ref()
                    .and_then(|m| m.get("etag").and_then(Value::as_str))
                    .filter(|s| !s.is_empty())
            {
                req = req.header("If-None-Match", etag);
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
        let (source_id, default_group) =
            provider_db_backed_config(provider_id).unwrap_or((provider_id, "default"));
        let lookup_id = self.resolve_db_provider_id(source_id);
        let entry = db
            .providers
            .get(source_id)
            .or_else(|| db.providers.get(provider_id))
            .or_else(|| db.providers.get(lookup_id));
        let Some(models) = entry
            .and_then(|e| e.get("models"))
            .and_then(Value::as_array)
        else {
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
                let vision = !text_only && modalities.contains(&"image");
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
        if provider_id.eq_ignore_ascii_case("kimi-for-coding")
            && let Some(stable) = out
                .iter()
                .find(|m| m.get("id").and_then(Value::as_str) == Some("kimi-for-coding"))
                .cloned()
        {
            return vec![stable];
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
                && let Some(found) = models
                    .iter()
                    .find(|m| m.get("id").and_then(Value::as_str) == Some(model_id))
            {
                return Some((pid.to_string(), found.clone()));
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
                && let Some(found) = models
                    .iter()
                    .find(|m| m.get("id").and_then(Value::as_str) == Some(sub_model))
            {
                return Some((up_id.to_string(), found.clone()));
            }
        }
        // StochEdge exposes unprefixed official vendor model IDs (claude-*, gpt-*, gemini-*).
        if provider_id.eq_ignore_ascii_case("stochedge") {
            let lower = model_id.to_ascii_lowercase();
            let up_id = if lower.starts_with("claude-") {
                Some("anthropic")
            } else if lower.starts_with("gpt-") {
                Some("openai")
            } else if lower.starts_with("gemini-") {
                Some("google")
            } else {
                None
            };
            if let Some(up_id) = up_id
                && let Some(models) = db
                    .providers
                    .get(up_id)
                    .and_then(|e| e.get("models"))
                    .and_then(Value::as_array)
                && let Some(found) = models
                    .iter()
                    .find(|m| m.get("id").and_then(Value::as_str) == Some(model_id))
            {
                return Some((up_id.to_string(), found.clone()));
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
                let mut val: Value = serde_json::from_str(&raw_json).unwrap_or_else(|_| json!({}));
                let needs_update = val.pointer("/websites/official").and_then(Value::as_str)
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
                vision: !is_text_only_input_provider(provider_id) && modalities.contains(&"image"),
                function_call: raw
                    .get("tool_call")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
                reasoning: raw
                    .pointer("/reasoning/supported")
                    .and_then(Value::as_bool)
                    .or_else(|| raw.get("reasoning").and_then(Value::as_bool))
                    .or_else(|| {
                        raw.pointer("/extra_capabilities/reasoning/supported")
                            .and_then(Value::as_bool)
                    })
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
        // QuickSilver Pro has no catalog entry and its model list has no modality data.
        if provider_id.eq_ignore_ascii_case("quicksilverpro") && lower == "deepseek-v4.1-flash-1214"
        {
            caps.vision = true;
        }
        // Fallback when bundled model-db is absent or has not yet added a new StochEdge model.
        if provider_id.eq_ignore_ascii_case("stochedge") {
            let is_claude_5 = lower.starts_with("claude-opus-5")
                || lower.starts_with("claude-sonnet-5")
                || lower.starts_with("claude-haiku-5")
                || lower.starts_with("claude-fable-5");
            if is_claude_5 || lower.starts_with("gpt-6") {
                caps.vision = true;
            }
            if is_claude_5 || lower.starts_with("gpt-6") || lower.starts_with("gemini-4") {
                caps.reasoning = true;
            }
        }
        if provider_id.eq_ignore_ascii_case("lxmone") {
            if is_lxmone_image_model_id(&lower) {
                caps.model_type = "imageGeneration".into();
                caps.vision = false;
                caps.function_call = false;
                caps.reasoning = false;
            } else if lower == "gpt-6.2-sol" {
                caps.vision = true;
                caps.reasoning = true;
                caps.context_length = 1_050_000;
                caps.max_tokens = 128_000;
                caps.derived_max_tokens = false;
            } else if lower == "gemini-4-hydrogen" {
                caps.vision = true;
                caps.reasoning = true;
                caps.enable_search = true;
                caps.context_length = 1_048_576;
                caps.max_tokens = 65_536;
                caps.derived_max_tokens = false;
            } else if matches!(
                lower.as_str(),
                "claude-fable-5-1-kiro" | "claude-opus-5-5-kiro"
            ) {
                caps.vision = true;
                caps.reasoning = false;
                caps.context_length = 1_000_000;
                caps.max_tokens = 128_000;
                caps.derived_max_tokens = false;
            }
            // Bundled limits are provider defaults, just like refreshed model facts.
            caps.max_tokens = caps.max_tokens.min(DERIVED_MODEL_MAX_TOKENS_CAP);
        }
        if is_text_only_input_provider(provider_id) {
            caps.vision = false;
        }
        caps
    }

    pub(crate) fn supports_audio_input(&self, provider_id: &str, model_id: &str) -> bool {
        self.lookup_db_raw_model(provider_id, model_id)
            .and_then(|(_, raw)| {
                raw.pointer("/modalities/input")
                    .and_then(Value::as_array)
                    .map(|arr| arr.iter().any(|x| x.as_str() == Some("audio")))
            })
            .unwrap_or(false)
    }

    pub(crate) fn raw_temperature_supported(
        &self,
        provider_id: &str,
        model_id: &str,
    ) -> Option<bool> {
        self.lookup_db_raw_model(provider_id, model_id)
            .and_then(|(_, raw)| raw.get("temperature").and_then(Value::as_bool))
    }

    pub(crate) fn provider_api_type_with_conn(
        conn: &Connection,
        provider_id: &str,
    ) -> Option<String> {
        conn.query_row(
            "SELECT api_type FROM providers WHERE id = ?1",
            params![provider_id],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .ok()
        .flatten()
    }

    pub(crate) fn is_anthropic_route_with_conn(
        conn: Option<&Connection>,
        provider_id: &str,
        model_id: &str,
        route_override: Option<&Value>,
    ) -> bool {
        if route_override
            .and_then(|ro| ro.get("endpointType"))
            .and_then(Value::as_str)
            == Some("anthropic")
        {
            return true;
        }
        if is_zenmux_anthropic_route(provider_id, model_id)
            || is_opencode_go_anthropic_route(provider_id, model_id)
        {
            return true;
        }
        if let Some(c) = conn
            && let Some(api_type) = Self::provider_api_type_with_conn(c, provider_id)
        {
            return api_type == "anthropic";
        }
        provider_id.eq_ignore_ascii_case("anthropic")
    }

    pub(crate) fn is_anthropic_route(
        &self,
        provider_id: &str,
        model_id: &str,
        route_override: Option<&Value>,
    ) -> bool {
        if route_override
            .and_then(|ro| ro.get("endpointType"))
            .and_then(Value::as_str)
            == Some("anthropic")
        {
            return true;
        }
        if is_zenmux_anthropic_route(provider_id, model_id)
            || is_opencode_go_anthropic_route(provider_id, model_id)
        {
            return true;
        }
        if let Ok(Some(rec)) = self.get_provider(provider_id) {
            return rec.api_type == "anthropic";
        }
        provider_id.eq_ignore_ascii_case("anthropic")
    }

    pub(crate) fn resolve_reasoning_portrait_with_configured(
        &self,
        provider_id: &str,
        model_id: &str,
        configured_reasoning: bool,
    ) -> Option<ResolvedReasoningPortrait> {
        let matched = self.lookup_db_raw_model(provider_id, model_id);
        let raw = matched.as_ref().map(|(_, r)| r);
        let extra = raw.and_then(|r| r.pointer("/extra_capabilities/reasoning"));
        let top = raw.and_then(|r| r.get("reasoning"));
        let ro_obj = raw.and_then(|r| {
            r.get("reasoning_options")
                .or_else(|| r.pointer("/extra_capabilities/reasoning_options"))
        });

        let supported = extra
            .and_then(|e| e.get("supported").and_then(Value::as_bool))
            .or_else(|| top.and_then(|t| t.get("supported").and_then(Value::as_bool)))
            .or_else(|| top.and_then(Value::as_bool))
            .unwrap_or(configured_reasoning);
        let supported = supported || configured_reasoning;
        if !supported {
            return None;
        }

        let default_enabled = extra
            .and_then(|e| e.get("default_enabled").and_then(Value::as_bool))
            .or_else(|| top.and_then(|t| t.get("default").and_then(Value::as_bool)));

        let read_str_list = |val: Option<&Value>, pred: fn(&str) -> bool| -> Vec<String> {
            val.and_then(Value::as_array)
                .map(|arr| {
                    let mut out = Vec::new();
                    for item in arr.iter().filter_map(Value::as_str) {
                        let s = item.trim();
                        if !s.is_empty() && pred(s) && !out.iter().any(|x| x == s) {
                            out.push(s.to_string());
                        }
                    }
                    out
                })
                .unwrap_or_default()
        };

        let mut effort_options = read_str_list(
            extra.and_then(|e| e.get("effort_options")),
            is_valid_reasoning_effort,
        );
        if effort_options.is_empty() {
            effort_options = read_str_list(
                ro_obj.and_then(|o| o.get("effort_options").or(Some(o))),
                is_valid_reasoning_effort,
            );
        }
        let level_options = read_str_list(extra.and_then(|e| e.get("level_options")), |s| {
            !s.is_empty()
        });
        let verbosity_options = read_str_list(
            extra.and_then(|e| e.get("verbosity_options")),
            is_valid_verbosity,
        );

        let extra_budget = extra.and_then(|e| e.get("budget"));
        let top_budget = top.and_then(|t| t.get("budget"));
        let read_i64 = |key: &str| {
            extra_budget
                .and_then(|b| b.get(key).and_then(Value::as_i64))
                .or_else(|| top_budget.and_then(|b| b.get(key).and_then(Value::as_i64)))
        };
        let budget = ResolvedReasoningBudget {
            default: read_i64("default"),
            min: read_i64("min"),
            max: read_i64("max"),
            auto: read_i64("auto"),
            off: read_i64("off"),
            unit: extra_budget
                .and_then(|b| b.get("unit").and_then(Value::as_str))
                .or_else(|| top_budget.and_then(|b| b.get("unit").and_then(Value::as_str)))
                .map(String::from),
        };
        let budget = budget.has_any_limit().then_some(budget);

        let effort = extra
            .and_then(|e| e.get("effort").and_then(Value::as_str))
            .or_else(|| top.and_then(|t| t.get("effort").and_then(Value::as_str)))
            .filter(|s| is_valid_reasoning_effort(s))
            .map(String::from);
        let level = extra
            .and_then(|e| e.get("level").and_then(Value::as_str))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let verbosity = extra
            .and_then(|e| e.get("verbosity").and_then(Value::as_str))
            .or_else(|| top.and_then(|t| t.get("verbosity").and_then(Value::as_str)))
            .filter(|s| is_valid_verbosity(s))
            .map(String::from);

        let mut mode = extra
            .and_then(|e| e.get("mode").and_then(Value::as_str))
            .filter(|s| is_valid_reasoning_mode(s))
            .map(String::from);

        let lower = get_unqualified_model_id(model_id);
        if mode.is_none() {
            if !level_options.is_empty() {
                mode = Some("level".into());
            } else if !effort_options.is_empty() {
                mode = Some("effort".into());
            } else if budget.is_some() {
                mode = Some("budget".into());
            } else if lower.contains("o1")
                || lower.contains("o3")
                || lower.contains("o4")
                || lower.contains("gpt-5")
            {
                mode = Some("effort".into());
                effort_options = vec!["low".into(), "medium".into(), "high".into()];
            }
        }

        let budget_exclusive_with_effort = extra.and_then(|e| {
            e.get("budget_exclusive_with_effort")
                .and_then(Value::as_bool)
        });
        let interleaved = extra.and_then(|e| e.get("interleaved").and_then(Value::as_bool));
        let summaries = extra.and_then(|e| e.get("summaries").and_then(Value::as_bool));
        let visibility = extra
            .and_then(|e| e.get("visibility").and_then(Value::as_str))
            .filter(|s| is_valid_reasoning_visibility(s))
            .map(String::from);
        let continuation =
            read_str_list(extra.and_then(|e| e.get("continuation")), |s| !s.is_empty());
        let notes = read_str_list(extra.and_then(|e| e.get("notes")), |s| !s.is_empty());

        Some(ResolvedReasoningPortrait {
            supported: true,
            default_enabled,
            mode,
            budget_exclusive_with_effort,
            budget,
            effort,
            effort_options,
            verbosity,
            verbosity_options,
            level,
            level_options,
            interleaved,
            summaries,
            visibility,
            continuation,
            notes,
        })
    }

    pub(crate) fn resolve_reasoning_portrait(
        &self,
        provider_id: &str,
        model_id: &str,
    ) -> Option<ResolvedReasoningPortrait> {
        let caps = self.resolve_model_capabilities(provider_id, model_id);
        let configured_reasoning = with_main_db(&self.storage, &self.main_db_handle, |conn| {
            self.configured_capabilities(conn, provider_id, model_id)
                .map(|c| c.reasoning)
        })
        .unwrap_or(caps.reasoning);
        self.resolve_reasoning_portrait_with_configured(provider_id, model_id, configured_reasoning)
    }

    pub(crate) fn resolve_model_default_tool_mode(
        &self,
        conn: Option<&Connection>,
        provider_id: &str,
        model_id: &str,
    ) -> Option<&'static str> {
        let extract_mode = |val: &Value| {
            crate::sessions::normalize_tool_mode_override(
                val.get("defaultToolMode")
                    .or_else(|| val.get("default_tool_mode"))
                    .or_else(|| val.pointer("/config/defaultToolMode"))
                    .or_else(|| val.pointer("/config/default_tool_mode"))
                    .and_then(Value::as_str),
            )
        };
        let lookup_from_conn = |c: &Connection| -> Option<&'static str> {
            let mc_raw: Option<String> = c
                .query_row(
                    "SELECT config_json FROM model_configs WHERE provider_id = ?1 AND model_id = ?2 ORDER BY updated_at DESC, rowid DESC LIMIT 1",
                    params![provider_id, model_id],
                    |r| r.get(0),
                )
                .optional()
                .ok()
                .flatten();
            if let Some(m) = mc_raw
                .as_deref()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .and_then(|v| extract_mode(&v))
            {
                return Some(m);
            }
            let pm_raw: Option<String> = c
                .query_row(
                    "SELECT model_json FROM provider_models WHERE provider_id = ?1 AND model_id = ?2 LIMIT 1",
                    params![provider_id, model_id],
                    |r| r.get(0),
                )
                .optional()
                .ok()
                .flatten();
            pm_raw
                .as_deref()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .and_then(|v| extract_mode(&v))
        };

        if !provider_id.is_empty() && !model_id.is_empty() {
            let db_mode = match conn {
                Some(c) => lookup_from_conn(c),
                None => with_main_db(&self.storage, &self.main_db_handle, |c| {
                    Ok(lookup_from_conn(c))
                })
                .ok()
                .flatten(),
            };
            if db_mode.is_some() {
                return db_mode;
            }
        }

        self.lookup_db_raw_model(provider_id, model_id)
            .and_then(|(_, raw)| extract_mode(&raw))
    }

    pub(crate) fn is_bedrock_route_with_conn(conn: Option<&Connection>, provider_id: &str) -> bool {
        if let Some(c) = conn
            && let Some(api_type) = Self::provider_api_type_with_conn(c, provider_id)
        {
            return api_type == "aws-bedrock";
        }
        provider_id.eq_ignore_ascii_case("aws-bedrock")
            || provider_id.eq_ignore_ascii_case("bedrock")
    }

    pub(crate) fn is_bedrock_route(&self, provider_id: &str) -> bool {
        if let Ok(Some(rec)) = self.get_provider(provider_id) {
            return rec.api_type == "aws-bedrock";
        }
        provider_id.eq_ignore_ascii_case("aws-bedrock")
            || provider_id.eq_ignore_ascii_case("bedrock")
    }

    pub(crate) fn resolve_request_policy_with_conn(
        &self,
        conn: Option<&Connection>,
        provider_id: &str,
        model_id: &str,
        reasoning_enabled: Option<bool>,
        route_override: Option<&Value>,
        supports_reasoning: bool,
    ) -> ModelRequestPolicy {
        let raw_temp_supported = self.raw_temperature_supported(provider_id, model_id);
        let is_anthropic =
            Self::is_anthropic_route_with_conn(conn, provider_id, model_id, route_override);
        let is_bedrock = Self::is_bedrock_route_with_conn(conn, provider_id);
        resolve_model_request_policy_rules(
            provider_id,
            model_id,
            reasoning_enabled,
            raw_temp_supported,
            is_anthropic,
            is_bedrock,
            supports_reasoning,
        )
    }

    pub(crate) fn resolve_request_policy(
        &self,
        provider_id: &str,
        model_id: &str,
        reasoning_enabled: Option<bool>,
        route_override: Option<&Value>,
        supports_reasoning: bool,
    ) -> ModelRequestPolicy {
        let raw_temp_supported = self.raw_temperature_supported(provider_id, model_id);
        let is_anthropic = self.is_anthropic_route(provider_id, model_id, route_override);
        let is_bedrock = self.is_bedrock_route(provider_id);
        resolve_model_request_policy_rules(
            provider_id,
            model_id,
            reasoning_enabled,
            raw_temp_supported,
            is_anthropic,
            is_bedrock,
            supports_reasoning,
        )
    }

    /// Returns the full `ResolvedModelCapabilitySnapshot` JSON object (`model-capabilities.ts`).
    pub fn build_full_model_capabilities_json(&self, provider_id: &str, model_id: &str) -> Value {
        self.build_full_model_capabilities_json_with_options(provider_id, model_id, None, None)
    }

    pub fn build_full_model_capabilities_json_with_options(
        &self,
        provider_id: &str,
        model_id: &str,
        reasoning_enabled: Option<bool>,
        route_override: Option<&Value>,
    ) -> Value {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            Ok(self.build_full_model_capabilities_json_with_conn(
                Some(conn),
                provider_id,
                model_id,
                reasoning_enabled,
                route_override,
            ))
        })
        .unwrap_or_else(|_| {
            self.build_full_model_capabilities_json_with_conn(
                None,
                provider_id,
                model_id,
                reasoning_enabled,
                route_override,
            )
        })
    }

    pub(crate) fn build_full_model_capabilities_json_with_conn(
        &self,
        conn: Option<&Connection>,
        provider_id: &str,
        model_id: &str,
        reasoning_enabled: Option<bool>,
        route_override: Option<&Value>,
    ) -> Value {
        let matched = self.lookup_db_raw_model(provider_id, model_id);
        let configured_caps = conn
            .and_then(|c| {
                self.resolve_model_config(c, provider_id, model_id, route_override, false)
                    .ok()
                    .and_then(|v| serde_json::from_value::<ModelCapabilities>(v).ok())
            })
            .unwrap_or_else(|| self.resolve_model_capabilities(provider_id, model_id));
        let portrait = self.resolve_reasoning_portrait_with_configured(
            provider_id,
            model_id,
            configured_caps.reasoning,
        );
        let supports_reasoning = portrait.is_some() || configured_caps.reasoning;
        let effective_reasoning_enabled =
            reasoning_enabled.or_else(|| portrait.as_ref().and_then(|p| p.default_enabled));
        let raw_temp_supported = self.raw_temperature_supported(provider_id, model_id);
        let is_anthropic =
            Self::is_anthropic_route_with_conn(conn, provider_id, model_id, route_override);
        let is_bedrock = Self::is_bedrock_route_with_conn(conn, provider_id);
        let request_policy = resolve_model_request_policy_rules(
            provider_id,
            model_id,
            effective_reasoning_enabled,
            raw_temp_supported,
            is_anthropic,
            is_bedrock,
            supports_reasoning,
        );
        let supports_audio = matched
            .as_ref()
            .and_then(|(_, raw)| raw.pointer("/modalities/input").and_then(Value::as_array))
            .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some("audio")));

        let effective_effort_options = portrait
            .as_ref()
            .map(ResolvedReasoningPortrait::effective_effort_options)
            .unwrap_or_default();
        let supports_effort = !effective_effort_options.is_empty();
        let reasoning_effort_default = portrait
            .as_ref()
            .and_then(ResolvedReasoningPortrait::default_effort);
        let supports_verbosity = portrait
            .as_ref()
            .is_some_and(|p| !p.verbosity_options.is_empty() || p.verbosity.is_some());
        let verbosity_default = portrait.as_ref().and_then(|p| p.verbosity.clone());

        let identity = if let Some((cat_pid, raw)) = &matched {
            let cat_mid = raw.get("id").and_then(Value::as_str).unwrap_or(model_id);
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

        let reasoning_portrait_json = portrait
            .as_ref()
            .map(ResolvedReasoningPortrait::to_json)
            .unwrap_or(Value::Null);

        let mut thinking_budget_range = if let Some(p) = &portrait {
            if p.has_budget_support() {
                p.budget
                    .as_ref()
                    .map(ResolvedReasoningBudget::to_range_json)
                    .unwrap_or_else(|| json!({}))
            } else if p.mode.as_deref() == Some("budget") {
                json!({ "min": 1024, "max": 32768, "default": 4096 })
            } else {
                json!({})
            }
        } else {
            json!({})
        };

        if let Some(p) = &portrait
            && (is_bedrock || is_anthropic)
        {
            // Dim reserves half of small allowances for the answer. A thinking
            // budget, including one derived from effort, needs at least 1024 tokens.
            let mode = p.mode.as_deref();
            if p.has_budget_support() || mode == Some("budget") {
                thinking_budget_range["minOutputTokens"] = json!(2048);
            }
            if supports_effort
                && (is_bedrock
                    || (matches!(mode, Some("budget" | "mixed"))
                        && !crate::llm::anthropic_uses_adaptive_thinking(model_id, mode, None)))
            {
                thinking_budget_range["minOutputTokensForEffort"] = json!(2048);
            }
        }
        let ml = model_id.to_ascii_lowercase();
        let route_type = route_override
            .and_then(|ro| ro.get("type"))
            .and_then(Value::as_str)
            .map(normalize_model_type);
        let effective_type = route_type.unwrap_or(configured_caps.model_type.as_str());
        let supports_image_gen = effective_type == "imageGeneration"
            || ml.contains("image")
            || ml.contains("dall-e")
            || ml.contains("flux")
            || ml.contains("imagen");
        let supports_video_gen = effective_type == "videoGeneration"
            || ml.contains("video")
            || ml.contains("sora")
            || ml.contains("veo")
            || ml.contains("kling");

        let search_raw = matched.as_ref().and_then(|(_, raw)| raw.get("search"));
        let search_defaults = if configured_caps.enable_search {
            let mut sd = Map::new();
            sd.insert(
                "default".into(),
                json!(
                    search_raw
                        .and_then(|s| s.get("default").and_then(Value::as_bool))
                        .unwrap_or(false)
                ),
            );
            sd.insert(
                "forced".into(),
                json!(
                    search_raw
                        .and_then(|s| s.get("forced_search").and_then(Value::as_bool))
                        .unwrap_or(false)
                ),
            );
            if let Some(strategy) = search_raw
                .and_then(|s| s.get("search_strategy").and_then(Value::as_str))
                .filter(|s| matches!(*s, "turbo" | "max"))
            {
                sd.insert("strategy".into(), json!(strategy));
            }
            Value::Object(sd)
        } else {
            json!({})
        };

        let supports_temp_control = request_policy.temperature == RequestParamPolicy::Passthrough;
        let default_tool_mode = self.resolve_model_default_tool_mode(conn, provider_id, model_id);

        let mut out = json!({
            "identity": identity,
            "mediaSettings": {
                "image": supports_image_gen,
                "video": supports_video_gen,
            },
            "requestPolicy": request_policy.to_json(),
            "supportsAudioInput": supports_audio,
            "supportsReasoning": supports_reasoning,
            "reasoningPortrait": reasoning_portrait_json,
            "thinkingBudgetRange": thinking_budget_range,
            "supportsSearch": configured_caps.enable_search,
            "searchDefaults": search_defaults,
            "supportsTemperatureControl": supports_temp_control,
            "temperatureCapability": raw_temp_supported.unwrap_or(supports_temp_control),
            "supportsReasoningEffort": supports_effort,
            "supportsVerbosity": supports_verbosity,
        });
        if let Some(mode) = default_tool_mode {
            out["defaultToolMode"] = json!(mode);
        }
        if configured_caps.enable_search {
            out["searchExecution"] = json!("provider");
        }
        if let Some(eff) = reasoning_effort_default {
            out["reasoningEffortDefault"] = json!(eff);
        }
        if let Some(verb) = verbosity_default {
            out["verbosityDefault"] = json!(verb);
        }
        out
    }

    pub fn resolve_effective_generation_params(
        &self,
        provider_id: &str,
        model_id: &str,
        saved: &Value,
    ) -> EffectiveGenerationParams {
        self.generation_profile(provider_id, model_id, saved).1
    }

    pub(crate) fn resolve_model_config_json(
        &self,
        conn: &Connection,
        provider_id: &str,
        model_id: &str,
    ) -> Result<Value, String> {
        self.resolve_model_config(conn, provider_id, model_id, None, false)
    }

    // The session reader already owns the SQLite connection. Use the same
    // precedence as models.getConfig without acquiring the writer lock again.
    pub(crate) fn configured_capabilities(
        &self,
        conn: &Connection,
        provider_id: &str,
        model_id: &str,
    ) -> Result<ModelCapabilities, String> {
        let config = self.resolve_model_config(conn, provider_id, model_id, None, false)?;
        serde_json::from_value(config).map_err(|error| error.to_string())
    }

    pub(crate) fn generation_profile(
        &self,
        provider_id: &str,
        model_id: &str,
        saved: &Value,
    ) -> (ModelCapabilities, EffectiveGenerationParams) {
        let (model_cfg, is_anthropic_db, is_bedrock_db) =
            with_main_db(&self.storage, &self.main_db_handle, |conn| {
                let cfg = self
                    .resolve_model_config(conn, provider_id, model_id, None, false)
                    .ok();
                let is_anth =
                    Self::is_anthropic_route_with_conn(Some(conn), provider_id, model_id, None);
                let is_bed = Self::is_bedrock_route_with_conn(Some(conn), provider_id);
                Ok((cfg, is_anth, is_bed))
            })
            .unwrap_or_else(|_| {
                (
                    None,
                    Self::is_anthropic_route_with_conn(None, provider_id, model_id, None),
                    Self::is_bedrock_route_with_conn(None, provider_id),
                )
            });
        let caps = model_cfg
            .as_ref()
            .and_then(|v| serde_json::from_value::<ModelCapabilities>(v.clone()).ok())
            .unwrap_or_else(|| self.resolve_model_capabilities(provider_id, model_id));

        let saved_temp = saved
            .get("temperature")
            .and_then(Value::as_f64)
            .or_else(|| {
                model_cfg
                    .as_ref()
                    .and_then(|c| c.get("temperature").and_then(Value::as_f64))
            });
        let saved_top_p = saved
            .get("topP")
            .and_then(Value::as_f64)
            .or_else(|| {
                model_cfg
                    .as_ref()
                    .and_then(|c| c.get("topP").and_then(Value::as_f64))
            })
            .filter(|v| (0.0..=1.0).contains(v));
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

        let thinking_budget = saved
            .get("thinkingBudget")
            .and_then(Value::as_i64)
            .or_else(|| {
                model_cfg
                    .as_ref()
                    .and_then(|c| c.get("thinkingBudget").and_then(Value::as_i64))
            });
        let reasoning_effort = saved
            .get("reasoningEffort")
            .and_then(Value::as_str)
            .or_else(|| {
                model_cfg
                    .as_ref()
                    .and_then(|c| c.get("reasoningEffort").and_then(Value::as_str))
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
        let reasoning_visibility = saved
            .get("reasoningVisibility")
            .and_then(Value::as_str)
            .or_else(|| {
                model_cfg
                    .as_ref()
                    .and_then(|c| c.get("reasoningVisibility").and_then(Value::as_str))
            })
            .map(str::trim)
            .filter(|s| is_valid_reasoning_visibility(s))
            .map(String::from);
        let verbosity = saved
            .get("verbosity")
            .and_then(Value::as_str)
            .or_else(|| {
                model_cfg
                    .as_ref()
                    .and_then(|c| c.get("verbosity").and_then(Value::as_str))
            })
            .map(str::trim)
            .filter(|s| is_valid_verbosity(s))
            .map(String::from);
        let timeout_ms = saved
            .get("timeout")
            .or_else(|| saved.get("timeoutMs"))
            .and_then(Value::as_u64)
            .filter(|&v| v > 0)
            .or_else(|| {
                model_cfg
                    .as_ref()
                    .and_then(|c| c.get("timeout").and_then(Value::as_u64))
                    .filter(|&v| v > 0)
            });

        let portrait =
            self.resolve_reasoning_portrait_with_configured(provider_id, model_id, caps.reasoning);
        let supports_reasoning = portrait.is_some() || caps.reasoning;
        let reasoning_enabled = if !supports_reasoning
            || reasoning_effort.as_deref() == Some("none")
            || thinking_budget == Some(0)
        {
            Some(false)
        } else if reasoning_effort.is_some()
            || thinking_budget.is_some_and(|b| b != 0)
            || crate::llm::is_minimax_m3_adaptive_thinking_model_id(model_id)
            || crate::llm::is_minimax_m4_adaptive_thinking_model_id(model_id)
            || is_kimi_k3_model_id(model_id)
        {
            Some(true)
        } else {
            portrait
                .as_ref()
                .and_then(|p| p.default_enabled)
                .or(Some(false))
        };

        let policy = resolve_model_request_policy_rules(
            provider_id,
            model_id,
            reasoning_enabled,
            self.raw_temperature_supported(provider_id, model_id),
            is_anthropic_db,
            is_bedrock_db,
            supports_reasoning,
        );
        let temperature = policy.temperature.apply(saved_temp);
        let top_p = policy.top_p.apply(saved_top_p);

        let params = EffectiveGenerationParams {
            temperature,
            top_p,
            max_tokens,
            context_length,
            thinking_budget,
            reasoning_effort,
            reasoning_visibility,
            verbosity,
            timeout_ms,
        };
        (caps, params)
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

    pub(crate) fn proxy_settings(&self) -> crate::runtime_ctx::ProxySettings {
        self.ctx.proxy_settings()
    }

    pub(crate) fn oauth_session(
        &self,
        provider: &ProviderRecord,
    ) -> Option<(&'static str, crate::oauth::StoredOAuthTokens)> {
        if !provider.api_key.is_empty() {
            return None;
        }
        let id = match provider.id.as_str() {
            "openai" | "chatgpt" => "chatgpt",
            "grok" | "xai-grok" => "xai-grok",
            "github-copilot" => "github-copilot",
            _ if provider.api_type == "github-copilot" => "github-copilot",
            _ => return None,
        };
        let tokens = self.oauth.load_tokens(id)?;
        (!tokens.access_token.is_empty()).then_some((id, tokens))
    }

    pub fn resolve_provider_secret(&self, provider: &ProviderRecord) -> String {
        if provider.id == "trace-engine" && !provider.custom && provider.api_key.is_empty() {
            return self
                .oauth
                .trace_engine_key(&provider.base_url)
                .unwrap_or_default();
        }
        self.oauth_session(provider)
            .map(|(_, tokens)| tokens.access_token)
            .unwrap_or_else(|| provider.api_key.clone())
    }

    pub async fn resolve_outbound_bearer(
        &self,
        provider: &ProviderRecord,
    ) -> Result<String, String> {
        let secret = self.resolve_provider_secret(provider);
        if provider.id == "trace-engine" && secret.trim().is_empty() {
            return Err("Connect to Trace Engine or enter an API key".into());
        }
        if (provider.id == "github-copilot" || provider.api_type == "github-copilot")
            && !secret.is_empty()
        {
            return self.oauth.exchange_copilot_session_token(&secret).await;
        }
        Ok(secret)
    }

    pub(crate) fn decrypt_provider_secret(&self, value: &str) -> String {
        decrypt_secret(self.ctx.master_key.as_ref(), value)
    }

    pub(crate) async fn request_embeddings(
        &self,
        provider_id: &str,
        model: &str,
        texts: &[String],
        dimensions: Option<usize>,
    ) -> Result<Vec<Vec<f32>>, String> {
        let provider = self
            .get_provider(provider_id)?
            .ok_or("Embedding provider not found")?;
        if !provider.enable {
            return Err("Embedding provider is disabled".into());
        }
        let base = crate::llm::resolve_openai_request_base_url(&provider)?;
        let secret = self.resolve_outbound_bearer(&provider).await?;
        if base.is_empty() && provider.api_type != "aws-bedrock" && provider.api_type != "gemini"
            || model.trim().is_empty()
        {
            return Err("Missing embedding endpoint or model".into());
        }
        if secret.trim().is_empty()
            && provider.api_type != "aws-bedrock"
            && !is_loopback_http_url(&base)
            && provider.custom_headers.is_empty()
        {
            return Err("Missing embedding provider credentials".into());
        }
        // Standard embedding providers (OpenAI, OpenAI-compatible gateways, Google Gemini,
        // AWS Bedrock) route through Dim's Aimux embedding engine (`aimux-core` + `aimux-providers`).
        if let Some(vectors) = crate::chat::dim::provider::embed_with_aimux(
            self, &provider, &secret, model, texts, dimensions,
        )
        .await?
        {
            return Ok(vectors);
        }
        // Native Ollama `/api/embed` fallback (when baseUrl does not end with `/v1`).
        let url = format!(
            "{}/api/embed",
            base.trim_end_matches("/v1").trim_end_matches("/api")
        );
        let body = json!({"model": model, "input": texts});
        let mut req = self.ctx.http_client(60)?.post(url).json(&body);
        for (key, value) in default_provider_headers(provider_id) {
            req = req.header(*key, *value);
        }
        if !secret.is_empty() {
            req = req.bearer_auth(secret);
        }
        for (key, value) in &provider.custom_headers {
            req = req.header(key, value);
        }
        let response = req
            .send()
            .await
            .map_err(|e| format!("Embedding request failed: {}", e.without_url()))?;
        if !response.status().is_success() {
            return Err(format!(
                "Embedding request failed: HTTP {}",
                response.status()
            ));
        }
        let value: Value = response
            .json()
            .await
            .map_err(|_| "Invalid embedding response")?;
        let items = value["embeddings"]
            .as_array()
            .or_else(|| value["data"].as_array())
            .filter(|items| items.len() == texts.len() && !items.is_empty())
            .ok_or("Incomplete embedding response")?;
        let indexed = items.iter().any(|item| item.get("index").is_some());
        let mut vectors = vec![Vec::new(); items.len()];
        let mut expected = dimensions;
        for (position, item) in items.iter().enumerate() {
            let index = if indexed {
                item["index"]
                    .as_u64()
                    .and_then(|v| usize::try_from(v).ok())
                    .ok_or("Missing embedding index")?
            } else {
                position
            };
            let slot = vectors
                .get_mut(index)
                .filter(|v| v.is_empty())
                .ok_or("Invalid or duplicate embedding index")?;
            let values = item
                .get("embedding")
                .unwrap_or(item)
                .as_array()
                .ok_or("Invalid embedding vector")?;
            if values.is_empty() || values.len() != *expected.get_or_insert(values.len()) {
                return Err(format!(
                    "Unexpected embedding size {} (expected {}). Check the knowledge base dimensions.",
                    values.len(),
                    expected.unwrap_or_default()
                ));
            }
            for value in values {
                slot.push(
                    value
                        .as_f64()
                        .map(|n| n as f32)
                        .filter(|n| n.is_finite())
                        .ok_or("Invalid embedding value")?,
                );
            }
            if slot.iter().all(|n| *n == 0.0) {
                return Err("Empty embedding vector".into());
            }
        }
        Ok(vectors)
    }

    fn load_model_status_map(&self, provider_id: &str) -> Result<HashMap<String, bool>, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let mut status_map: HashMap<String, bool> = HashMap::new();
            if let Ok(mut stmt) = conn.prepare(
                "SELECT model_id, enabled FROM model_status WHERE provider_id = ?1 ORDER BY updated_at ASC",
            )
                && let Ok(rows) = stmt.query_map(params![provider_id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0))
                }) {
                    for (mid, en) in rows.flatten() {
                        status_map.insert(mid, en);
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
                    m.entry("functionCall")
                        .or_insert_with(|| json!(caps.function_call));
                    m.entry("reasoning")
                        .or_insert_with(|| json!(caps.reasoning));
                    m.entry("enableSearch")
                        .or_insert_with(|| json!(caps.enable_search));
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

    pub fn upsert_provider(
        &self,
        provider: &Value,
        explicit_key_action: Option<&str>,
    ) -> Result<Value, String> {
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
            .or_else(|| {
                existing
                    .as_ref()
                    .and_then(|e| e.capability_provider_id.clone())
            });

        // Determine the final encrypted api_key safely:
        // - explicit_key_action == Some("") clears the key!
        // - masked sentinel "********" preserves existing key!
        // - never persist plaintext apiKey inside provider_json!
        let next_plain_key = match explicit_key_action {
            Some("") => String::new(),
            Some(MASKED_API_KEY) => existing
                .as_ref()
                .map(|e| e.api_key.clone())
                .unwrap_or_default(),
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
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            let replace_trace_connection = id == "trace-engine"
                && (explicit_key_action
                    .or_else(|| provider.get("apiKey").and_then(Value::as_str))
                    .is_some_and(|key| key != MASKED_API_KEY)
                    || existing
                        .as_ref()
                        .is_some_and(|old| old.base_url != base_url));
            if replace_trace_connection {
                tx.execute(
                    "DELETE FROM oauth_sessions WHERE provider_id = ?1",
                    params![id],
                )
                .map_err(|e| e.to_string())?;
            }
            tx.execute(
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
            tx.commit().map_err(|e| e.to_string())?;
            if replace_trace_connection {
                self.oauth.cancel_trace_engine(None);
            }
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
        let configured = !self.resolve_provider_secret(p).is_empty();
        obj.insert("id".into(), json!(p.id));
        obj.insert("name".into(), json!(p.name));
        obj.insert("apiType".into(), json!(p.api_type));
        obj.insert(
            "apiKey".into(),
            json!(
                if p.api_key.is_empty() && !(p.id == "trace-engine" && configured) {
                    ""
                } else {
                    MASKED_API_KEY
                }
            ),
        );
        obj.insert("baseUrl".into(), json!(p.base_url));
        obj.insert("enable".into(), json!(p.enable));
        obj.insert("custom".into(), json!(p.custom));
        obj.insert("storedCredentialConfigured".into(), json!(configured));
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
            for m in pm.into_iter().chain(cm) {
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

    fn build_models_url(
        &self,
        p: &ProviderRecord,
        base: &str,
        secret: &str,
    ) -> Result<String, String> {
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
                            set_header(&mut headers, "Editor-Version", "vscode/1.96.0".to_string());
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

    #[allow(clippy::too_many_arguments)]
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
        let builder = if p.id == "trace-engine" && is_loopback_http_url(url) {
            reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(timeout_secs))
                .no_proxy()
        } else {
            self.ctx.http_client_builder(timeout_secs)?
        };
        let client = builder
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| "Cannot initialize provider client")?;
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
            if matches!(status, 301..=303) && current_method == reqwest::Method::POST {
                current_method = reqwest::Method::GET;
                current_body = None;
            }
            current_url = next_url;
        }
        Err("Provider request redirect limit exceeded".to_string())
    }

    #[allow(clippy::too_many_arguments)]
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
        let body_text = resp
            .text()
            .await
            .map_err(|e| (Some(status_code), e.to_string()))?;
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

    async fn token_dance_account(
        &self,
        p: &ProviderRecord,
        secret: &str,
        path: &str,
    ) -> Result<Value, String> {
        let base = p.base_url.trim();
        if p.custom
            || p.api_type != "openai-completions"
            || (!base.is_empty() && base.trim_end_matches('/') != TOKENDANCE_GATEWAY)
        {
            return Err("TokenDance account checks require the official gateway".into());
        }
        if secret.trim().is_empty() {
            return Err("API key is required".into());
        }
        let failed = "TokenDance account request failed";
        let response = self
            .ctx
            .http_client_builder(20)?
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| failed)?
            .get(format!("{TOKENDANCE_PORTAL}/{path}"))
            .header("X-App-URL", TOKENDANCE_APP_URL)
            .bearer_auth(secret)
            .send()
            .await
            .map_err(|_| failed)?;
        if !response.status().is_success() {
            return Err(format!("{failed} (HTTP {})", response.status().as_u16()));
        }
        response.json().await.map_err(|_| failed.into())
    }

    fn token_dance_balance(data: &Value) -> Result<Value, String> {
        let amount = data["balance"]["balance"]
            .as_i64()
            .filter(|n| n.unsigned_abs() <= 9_007_199_254_740_991)
            .ok_or("Invalid TokenDance account balance")?;
        Ok(json!({"limit_remaining":format!("¥{}",amount as f64 / 1_000_000.)}))
    }

    pub async fn get_key_status_for_provider(
        &self,
        p: &ProviderRecord,
    ) -> Result<Option<Value>, String> {
        let pid = p.id.trim().to_ascii_lowercase();
        let secret = self.resolve_outbound_bearer(p).await?;
        let base = self.resolve_provider_effective_base_url(p)?;
        let base_trimmed = base.trim_end_matches('/');

        match pid.as_str() {
            "tokendance" => {
                let data = self.token_dance_account(p, &secret, "user/balance").await?;
                Self::token_dance_balance(&data).map(Some)
            }
            "aiapi-network" => {
                if secret.trim().is_empty() {
                    return Err("API key is required".into());
                }
                let credits = match self
                    .send_provider_json_checked_with_status(
                        p,
                        &secret,
                        reqwest::Method::GET,
                        &format!("{base_trimmed}/credits"),
                        None,
                        &[],
                        20,
                    )
                    .await
                {
                    Ok(value) => value,
                    Err((Some(403 | 404), _)) => return Ok(None),
                    Err((_, error)) => return Err(error),
                };
                let (Some(balance), Some(spent)) = (
                    credits["balance_usd"].as_f64(),
                    credits["spent_this_month_usd"].as_f64(),
                ) else {
                    return Err("Invalid AI API balance response".into());
                };
                Ok(Some(json!({
                    "usage":format!("${spent:.2}"),
                    "limit_remaining":format!("${balance:.2}"),
                    "remainNum":balance
                })))
            }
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
                let currency = info
                    .get("currency")
                    .and_then(Value::as_str)
                    .unwrap_or("CNY");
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
                    let root = base_trimmed.strip_suffix("/openai").unwrap_or(base_trimmed);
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
                let url =
                    if base_trimmed.is_empty() || base_trimmed.starts_with("https://api.302.ai") {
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
                        if let Some(budget) =
                            payload.pointer("/info/max_budget").and_then(Value::as_f64)
                        {
                            let remaining = budget - spend;
                            status.insert(
                                "limit_remaining".into(),
                                json!(Self::format_usd(remaining)),
                            );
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
            let url =
                if base_trimmed.ends_with("/v1/messages") || base_trimmed.ends_with("/messages") {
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
            let ak = cred
                .get("accessKeyId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let sk = cred
                .get("secretAccessKey")
                .and_then(Value::as_str)
                .unwrap_or("");
            if ak.is_empty() || sk.is_empty() {
                return Ok(json!({ "isOk": false, "errorMsg": "Missing AWS Bedrock credentials" }));
            }
            let url = format!("https://bedrock.{region}.amazonaws.com/foundation-models");
            let headers = sign_aws_sigv4("GET", &url, region, "bedrock", ak, sk, None, b"")?;
            let client = self.ctx.http_client(20)?;
            let mut req = client.get(&url);
            for (k, v) in headers {
                req = req.header(k, v);
            }
            return match req.send().await {
                Ok(r) if r.status().is_success() => {
                    Ok(json!({ "isOk": true, "errorMsg": Value::Null }))
                }
                Ok(r) => Ok(
                    json!({ "isOk": false, "errorMsg": format!("HTTP {}", r.status().as_u16()) }),
                ),
                Err(e) => Ok(json!({ "isOk": false, "errorMsg": e.to_string() })),
            };
        }
        if p.api_type == "vertex" || p.id == "vertex" {
            let project_id = p
                .extra
                .get("projectId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            let location = p
                .extra
                .get("location")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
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
            let has_creds =
                !secret.trim().is_empty() || (!client_email.is_empty() && !private_key.is_empty());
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

        if p.id == "tokendance" {
            // The public model catalog cannot validate a key.
            return Ok(match self.token_dance_account(p, &secret, "key").await {
                Ok(key) if key["effective_rpm"].is_number() => json!({"isOk":true,"errorMsg":null}),
                Ok(_) => json!({"isOk":false,"errorMsg":"Invalid TokenDance key response"}),
                Err(error) => json!({"isOk":false,"errorMsg":error}),
            });
        }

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
                    if let Some(rem) = st.get("remainNum").and_then(Value::as_f64)
                        && rem <= 0.0
                    {
                        let lim = st
                            .get("limit_remaining")
                            .and_then(Value::as_str)
                            .unwrap_or("0");
                        return Ok(json!({
                            "isOk": false,
                            "errorMsg": format!("API key quota exhausted. Remaining: {lim}"),
                        }));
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
                if !matches!(p.api_type.as_str(), "ollama" | "gemini")
                    && let Err(e) = extract_model_record_array(&payload)
                {
                    return Ok(json!({ "isOk": false, "errorMsg": e }));
                }
                Ok(json!({ "isOk": true, "errorMsg": Value::Null }))
            }
            Err(e) => Ok(json!({ "isOk": false, "errorMsg": e })),
        }
    }

    pub async fn test_connection(&self, provider_id: &str) -> Result<Value, String> {
        let Some(p) = self.get_provider(provider_id)? else {
            return Ok(
                json!({ "isOk": false, "errorMsg": format!("Provider not found: {provider_id}") }),
            );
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
                .ok_or_else(|| {
                    "Invalid model list JSON response: expected a models array".to_string()
                })?;
            let mut seen = HashSet::new();
            let mut out = Vec::new();
            for item in arr {
                let raw_name = item
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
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
                    || !capabilities.contains(&"chat")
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
                    "vision": capabilities.contains(&"vision"),
                    "functionCall": capabilities.contains(&"tools"),
                    "reasoning": capabilities.contains(&"reasoning"),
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
                if raw_caps.is_some() && !capabilities.contains(&"text") {
                    continue;
                }
                let mut entry = json!({
                    "id": model_id,
                    "name": model_id,
                    "group": "default",
                    "providerId": provider_id,
                    "type": "chat",
                    "vision": capabilities.contains(&"vision"),
                    "functionCall": capabilities.contains(&"tools"),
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

        if pid_lower == "litellm" && records.iter().any(|r| r.get("model_name").is_some()) {
            return Ok(Self::discover_litellm_info_records(provider_id, &records));
        }
        // Fall through to standard OpenAI filter, stripping wildcard `*` entries below.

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
                    || !output_mods.contains(&"text")
                    || !input_mods.contains(&"text")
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
                    "vision": input_mods.contains(&"image"),
                });
                if let Some(features) = item.get("supported_features").and_then(Value::as_array) {
                    let f: Vec<&str> = features.iter().filter_map(Value::as_str).collect();
                    entry["functionCall"] = json!(f.contains(&"tools"));
                    entry["reasoning"] = json!(f.contains(&"reasoning"));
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
                    if let Some(protos) = &protocols
                        && !protos.contains(&"openai_chat")
                    {
                        continue;
                    }
                    "chat"
                } else if model_type_str == "embedding" {
                    if let Some(protos) = &protocols
                        && !protos.contains(&"openai_embeddings")
                    {
                        continue;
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
                if resolved_type == "chat"
                    && let Some(caps_obj) = item.get("capabilities").and_then(Value::as_object)
                {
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
                if let Some(cat) = item.get("category").and_then(Value::as_str)
                    && cat != "text"
                {
                    continue;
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
                let is_embedding = ep_strs.contains(&"embeddings");
                let has_text_out = item
                    .pointer("/modality/output")
                    .and_then(Value::as_array)
                    .is_some_and(|a| a.iter().any(|x| x.as_str() == Some("text")));
                if !is_embedding && !(ep_strs.contains(&"openai") && has_text_out) {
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

        if pid_lower == "quicksilverpro" {
            // Media entries lack context_length. System One models reject chat requests.
            let mut records = records;
            records.retain(|record| {
                let id = record["id"].as_str().unwrap_or_default().trim();
                positive_u64(record.get("context_length")).is_some()
                    && !id.starts_with("jev-")
                    && !id.starts_with("trio-spark-")
            });
            let mut models =
                self.discover_openai_derived_models(provider_id, "openrouter", &records);
            models.retain(|model| model["type"] == "chat");
            return Ok(models);
        }
        if pid_lower == "hips" {
            // The list holds every kind of model; keep the ones DeepChat calls.
            for item in records {
                let model_id = item["id"].as_str().unwrap_or_default().trim();
                let hips = &item["hips"];
                let model_type = match hips["task"].as_str() {
                    Some("chat") => "chat",
                    Some("embedding") => "embedding",
                    Some("image_generation") => "imageGeneration",
                    _ => continue,
                };
                if model_id.is_empty() || !seen.insert(model_id.to_string()) {
                    continue;
                }
                // Features are listed per pool; any pool counts.
                let has = |name: &str| {
                    hips["features"].as_object().is_some_and(|pools| {
                        pools.values().any(|list| {
                            list.as_array()
                                .is_some_and(|list| list.iter().any(|f| f == name))
                        })
                    })
                };
                let caps = self.resolve_model_capabilities(provider_id, model_id);
                out.push(json!({
                    "id": model_id,
                    "name": model_id,
                    "group": "default",
                    "providerId": provider_id,
                    "type": model_type,
                    "vision": has("vision"),
                    "functionCall": has("tools"),
                    "reasoning": !hips["reasoning_levels"].is_null(),
                    "enableSearch": false,
                    "contextLength": positive_u64(hips.get("context_length"))
                        .unwrap_or(caps.context_length),
                    "maxTokens": positive_u64(hips.get("max_output_tokens"))
                        .unwrap_or(caps.max_tokens),
                }));
            }
            return Ok(out);
        }
        if pid_lower == "lxmone" {
            for item in records {
                let model_id = item
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                if model_id.is_empty()
                    || item.get("available").and_then(Value::as_bool) == Some(false)
                    || seen.contains(model_id)
                {
                    continue;
                }
                let lower = model_id.to_ascii_lowercase();
                if lower.ends_with("-edit") {
                    continue;
                }
                let declared_kind = item
                    .get("purpose")
                    .or_else(|| item.get("type"))
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_ascii_lowercase());
                let kind = match declared_kind.as_deref() {
                    Some("video" | "audio" | "embedding" | "embeddings" | "rerank") => continue,
                    Some("image") => "imageGeneration",
                    Some("language" | "text" | "chat") => "chat",
                    _ if is_lxmone_image_model_id(&lower) => "imageGeneration",
                    _ if is_lxmone_unsupported_media_model_id(&lower) => continue,
                    _ => "chat",
                };
                seen.insert(model_id.to_owned());
                let caps = self.resolve_model_capabilities(provider_id, model_id);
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
                    "type": kind,
                    "isCustom": false,
                    "vision": kind == "chat" && caps.vision,
                    "functionCall": kind == "chat" && caps.function_call,
                    "reasoning": kind == "chat" && caps.reasoning,
                    "enableSearch": kind == "chat" && caps.enable_search,
                    "contextLength": caps.context_length,
                });
                if let Some(ctx) = positive_u64(item.get("context_length")) {
                    entry["contextLength"] = json!(ctx);
                }
                if let Some(max) = positive_u64(item.get("max_output_tokens"))
                    .or_else(|| positive_u64(item.get("max_tokens")))
                {
                    entry["maxTokens"] = json!(max);
                } else if !caps.derived_max_tokens {
                    entry["maxTokens"] = json!(caps.max_tokens);
                }
                out.push(entry);
            }
            return Ok(out);
        }
        if pid_lower == "oaklm" {
            return Ok(self.discover_openai_derived_models(provider_id, "openrouter", &records));
        }
        if matches!(
            pid_lower.as_str(),
            "openrouter" | "ppio" | "groq" | "tokenflux" | "302ai"
        ) {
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
        let infer_allow = INFER_ALLOW_RE.get_or_init(|| Regex::new(r"(?i)^infer/gpt-\d").unwrap());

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
            if pid_lower == "nodecode" && model_id != "nodecode-cyber-v1" {
                continue;
            }
            if pid_lower == "stochedge"
                && !item["supported_endpoint_types"]
                    .as_array()
                    .is_some_and(|types| types.iter().any(|t| t == "openai"))
            {
                continue;
            }
            if pid_lower == "llmhub" {
                static IMAGE_ROUTES: OnceLock<Regex> = OnceLock::new();
                let image = IMAGE_ROUTES.get_or_init(|| {
                    Regex::new(r"(?i)^gemini-(?:.*-image|nano-banana)(?:-|$)").unwrap()
                });
                if !item["supported_endpoint_types"]
                    .as_array()
                    .is_some_and(|types| types.iter().any(|t| t == "openai"))
                    || image.is_match(model_id)
                {
                    continue;
                }
            }
            if pid_lower == "tokendance"
                && (!item["supported_protocols"]
                    .as_array()
                    .is_some_and(|protocols| {
                        protocols
                            .iter()
                            .any(|protocol| protocol == "openai:chat-completions")
                    })
                    || model_id
                        .split('-')
                        .any(|part| part.eq_ignore_ascii_case("tts")))
            {
                continue;
            }
            if pid_lower == "aiapi-network" {
                let kind = match item["type"].as_str() {
                    Some("text") => "chat",
                    Some("image") if !model_id.ends_with("-edit") => "imageGeneration",
                    Some("embeddings") => "embedding",
                    _ => continue,
                };
                seen.insert(model_id.to_owned());
                let name = item["name"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(model_id);
                let mut entry = json!({
                    "id":model_id, "name":name, "providerId":provider_id,
                    "type":kind, "group":"default", "isCustom":false
                });
                if let Some(owner) = item["owned_by"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    entry["ownedBy"] = json!(owner);
                }
                if let Some(ctx) = positive_u64(item.get("context_length")) {
                    entry["contextLength"] = json!(ctx);
                }
                if let Some(max) = positive_u64(item.get("max_output_tokens")) {
                    entry["maxTokens"] = json!(max);
                }
                let features = item["features"].as_array();
                if kind != "chat" || features.is_some() {
                    let has = |name: &str| {
                        kind == "chat"
                            && features.is_some_and(|items| items.iter().any(|f| f == name))
                    };
                    entry["vision"] = json!(has("vision"));
                    entry["functionCall"] = json!(has("tools"));
                    entry["reasoning"] = json!(has("reasoning"));
                }
                out.push(entry);
                continue;
            }
            if pid_lower == "haryai" {
                if item["model_type"] != "text" {
                    continue;
                }
                seen.insert(model_id.to_string());
                let name = item["display_name"]
                    .as_str()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                    .unwrap_or(model_id);
                let mut entry = json!({
                    "id": model_id, "name": name, "providerId": provider_id,
                    "type": "chat", "group": "default", "isCustom": false,
                });
                if let Some(ctx) = positive_u64(item.get("contextTokens")) {
                    entry["contextLength"] = json!(ctx);
                }
                if let Some(vision) = item["readsImages"].as_bool() {
                    entry["vision"] = json!(vision);
                }
                out.push(entry);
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

            if pid_lower == "droprouter" && item.get("type").and_then(Value::as_str) != Some("chat")
            {
                continue;
            }

            if pid_lower == "spicyapi" {
                // A declared task takes precedence over the modality and ID.
                let chat = match item["task"].as_str() {
                    Some(task) => task == "chat",
                    None => item["modality"] == "text" || model_id.ends_with("/chat"),
                };
                if !chat {
                    continue;
                }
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

            if pid_lower == "heabsy"
                && let Some(t) = item.get("type").and_then(Value::as_str)
                && t != "chat"
            {
                continue;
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
                if ASTRAFLOW_NON_CHAT_PATTERNS
                    .iter()
                    .any(|pat| lower.contains(pat))
                {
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
                let is_relay_gen = item.pointer("/relay/generation").is_some_and(|v| {
                    !v.is_null() && v != &Value::Bool(false) && v != &json!(0) && v != &json!("")
                });
                if !infer_allow.is_match(model_id) || is_relay_gen {
                    continue;
                }
            }

            let caps = self.resolve_model_capabilities(provider_id, model_id);
            let model_type = endpoint_outcome
                .model_type
                .unwrap_or(caps.model_type.as_str());
            if pid_lower == "stochedge" && model_type != "chat" {
                continue;
            }
            seen.insert(model_id.to_string());
            let group = if pid_lower == "zenmux" {
                "ZenMux"
            } else {
                "default"
            };
            let display_name = if matches!(
                pid_lower.as_str(),
                "impact-relay" | "uncensoredlabs" | "nodecode"
            ) {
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
                "apistore"
                    | "obscurify"
                    | "demonroute"
                    | "impact-relay"
                    | "nodecode"
                    | "uncensoredlabs"
                    | "wiro"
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
            if pid_lower == "obscurify"
                && let Some(tools) = item.get("tools").and_then(Value::as_bool)
            {
                entry["functionCall"] = json!(tools);
            }
            if pid_lower == "wiro"
                && let Some(caps_obj) = item.get("capabilities").and_then(Value::as_object)
            {
                if let Some(mods) = caps_obj.get("input_modalities").and_then(Value::as_array) {
                    entry["vision"] = json!(mods.iter().any(|m| m.as_str() == Some("image")));
                }
                if let Some(ft) = caps_obj.get("function_tools").and_then(Value::as_bool) {
                    entry["functionCall"] = json!(ft);
                }
            }
            if matches!(
                pid_lower.as_str(),
                "impact-relay" | "uncensoredlabs" | "nodecode"
            ) && let Some(cap_arr) = item.get("capabilities").and_then(Value::as_array)
            {
                let cs: Vec<&str> = cap_arr.iter().filter_map(Value::as_str).collect();
                entry["vision"] = json!(cs.iter().any(|c| *c == "images" || *c == "vision"));
                entry["functionCall"] = json!(cs.contains(&"tools"));
                entry["reasoning"] = json!(cs.contains(&"reasoning"));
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

    fn discover_apimart_models(
        &self,
        provider_id: &str,
        payload: &Value,
    ) -> Result<Vec<Value>, String> {
        let Some(root) = payload.as_object() else {
            return Err("Invalid APIMart model catalog response".to_string());
        };
        if root.get("success") == Some(&Value::Bool(false)) {
            return Err("Invalid APIMart model catalog response".to_string());
        }
        if let Some(obj) = root.get("object").and_then(Value::as_str)
            && obj != "list"
        {
            return Err("Invalid APIMart model catalog response".to_string());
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
            if id.is_empty()
                || id.to_ascii_lowercase().contains("moderation")
                || !seen.insert(id.to_string())
            {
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
                || endpoint
                    .as_deref()
                    .is_some_and(|e| e.ends_with("/images/generations"))
            {
                "imageGeneration"
            } else if category == "video"
                || operation.as_deref() == Some("video_generation")
                || endpoint
                    .as_deref()
                    .is_some_and(|e| e.ends_with("/videos/generations"))
            {
                "videoGeneration"
            } else if cap_tags.iter().any(|t| t == "embedding") || lower.contains("embedding") {
                "embedding"
            } else if endpoint
                .as_deref()
                .is_some_and(|e| e.ends_with("/audio/speech"))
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
            } else if endpoint
                .as_deref()
                .is_some_and(|e| e.ends_with("/responses"))
                || is_apimart_responses_route("apimart", "apimart", id)
            {
                "openai-response"
            } else if endpoint
                .as_deref()
                .is_some_and(|e| e.ends_with("/messages"))
            {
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
                    let prev = existing
                        .get("contextLength")
                        .and_then(Value::as_u64)
                        .unwrap_or(c);
                    existing["contextLength"] = json!(prev.min(c));
                }
                if let Some(m) = mt {
                    let prev = existing
                        .get("maxTokens")
                        .and_then(Value::as_u64)
                        .unwrap_or(m);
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
        order
            .into_iter()
            .filter_map(|id| by_id.remove(&id))
            .collect()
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
                "openrouter" => supported_params.as_ref().map(|p| p.contains(&"tools")),
                "ppio" | "groq" => features.as_ref().map(|f| f.contains(&"function-calling")),
                "tokenflux" => None,
                _ => model.get("supported_tools").and_then(Value::as_bool),
            };
            let vision = match strategy {
                "openrouter" => input_modalities.as_ref().map(|m| m.contains(&"image")),
                "ppio" | "groq" => features.as_ref().map(|f| f.contains(&"vision")),
                "tokenflux" => model.get("supports_vision").and_then(Value::as_bool),
                _ => model
                    .get("supports_vision")
                    .and_then(Value::as_bool)
                    .or_else(|| input_modalities.as_ref().map(|m| m.contains(&"image"))),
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
                let model_id = model_json.get("id").and_then(Value::as_str).unwrap_or("");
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
        self.ctx
            .emit("models.changed", json!({ "providerId": provider_id }));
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

        if matches!(
            pid_lower.as_str(),
            "nodecode"
                | "llmhub"
                | "trace-engine"
                | "aiapi-network"
                | "quicksilverpro"
                | "stochedge"
                | "lxmone"
        ) && self.resolve_provider_secret(&p).trim().is_empty()
        {
            return Err("API key is required".into());
        }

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
                        match self
                            .fetch_provider_json_checked(&p, &secret, &url, 20)
                            .await
                        {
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
                Ok(url) => match self
                    .fetch_provider_json_checked(&p, &secret, &url, 20)
                    .await
                {
                    Ok(body) => {
                        let parsed = self
                            .discover_models_from_payload(&p, &body)
                            .unwrap_or_default();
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
                Ok(payload) => self
                    .discover_models_from_payload(&p, &payload)
                    .unwrap_or_default(),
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
                && let Ok(managed_models) = self.discover_models_from_payload(&p, &managed_body)
            {
                for mut m in managed_models {
                    if let Some(id) = m.get("id").and_then(Value::as_str).map(String::from)
                        && seen.insert(id)
                    {
                        m["group"] = json!("Managed");
                        combined.push(m);
                    }
                }
            }
            for m in catalog_models {
                if let Some(id) = m.get("id").and_then(Value::as_str).map(String::from)
                    && seen.insert(id)
                {
                    combined.push(m);
                }
            }
            self.persist_discovered_models(provider_id, &combined, "remote")?;
            return Ok(self.list_models_for_provider(provider_id)?.0);
        }

        let url = self.build_models_url(&p, &base, &secret)?;
        let body = match self
            .fetch_provider_json_checked(&p, &secret, &url, 20)
            .await
        {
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
                && let Some(entries) = pricing.get("topx_models").and_then(Value::as_array)
            {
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
                        if let Some(vis) = entry
                            .pointer("/capabilities/vision")
                            .and_then(Value::as_bool)
                        {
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

        self.persist_discovered_models(provider_id, &discovered, "remote")?;
        Ok(self.list_models_for_provider(provider_id)?.0)
    }

    fn has_successful_remote_refresh(&self, provider_id: &str) -> Result<bool, String> {
        with_main_db(&self.storage, &self.main_db_handle, |conn| {
            let row: Option<(Option<i64>, Option<String>)> = conn
                .query_row(
                    "SELECT fetched_at, source FROM provider_catalog_state WHERE provider_id = ?1",
                    params![provider_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            Ok(matches!(
                row,
                Some((Some(_), Some(ref src))) if src == "remote"
            ))
        })
    }

    fn build_catalog_snapshot(&self, provider_id: &str) -> Result<Value, String> {
        let (revision, fetched_at, source, last_error_code) = with_main_db(
            &self.storage,
            &self.main_db_handle,
            |conn| {
                type CatalogStateRow = (i64, Option<i64>, Option<String>, Option<String>);
                let row: Option<CatalogStateRow> = conn
                    .query_row(
                        "SELECT revision, fetched_at, source, last_error_code FROM provider_catalog_state WHERE provider_id = ?1",
                        params![provider_id],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                Ok(row.unwrap_or((1, None, Some("provider-db".into()), None)))
            },
        )?;
        let has_remote_refresh = fetched_at.is_some() && source.as_deref() == Some("remote");
        let (pm, cm) = self.list_models_for_provider(provider_id)?;
        let mut models = pm;
        if models.is_empty() && !(provider_id.eq_ignore_ascii_case("lxmone") && has_remote_refresh)
        {
            let status_map = self.load_model_status_map(provider_id)?;
            models = self.db_models_for_provider(provider_id);
            apply_saved_model_status(&mut models, &status_map);
        }
        let models = merge_custom_models_by_id(models, &cm);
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

    fn read_provider_model_facts(
        conn: &Connection,
        pid: &str,
        mid: &str,
    ) -> Result<Option<(Value, bool)>, String> {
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
    }

    fn resolve_model_config(
        &self,
        conn: &Connection,
        pid: &str,
        mid: &str,
        route_override: Option<&Value>,
        is_public: bool,
    ) -> Result<Value, String> {
        let caps = self.resolve_model_capabilities(pid, mid);
        let provider_facts = Self::read_provider_model_facts(conn, pid, mid)?;
        let user_cfg = Self::read_model_config_raw(conn, pid, mid)?;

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
            if !(user_derived_max_tokens && *is_custom)
                && let Some(mt) =
                    resolve_derived_model_max_tokens(positive_u64(facts.get("maxTokens")))
            {
                base_output = Some(mt);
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

    // Electron imports retain their original cache keys. Update the same logical model
    // that getConfig reads, so editing an imported preset does not create a second entry.
    fn model_config_key(
        conn: &Connection,
        pid: &str,
        mid: &str,
        fallback: String,
    ) -> Result<String, String> {
        conn.query_row(
            "SELECT cache_key FROM model_configs WHERE provider_id = ?1 AND model_id = ?2
             ORDER BY updated_at DESC, rowid DESC LIMIT 1",
            params![pid, mid],
            |r| r.get(0),
        )
        .optional()
        .map(|key| key.unwrap_or(fallback))
        .map_err(|e| e.to_string())
    }

    fn read_model_config_raw(
        conn: &Connection,
        pid: &str,
        mid: &str,
    ) -> Result<Option<Value>, String> {
        let ck = format!("{pid}::{mid}");
        let stored: Option<String> = conn
            .query_row(
                "SELECT config_json FROM model_configs WHERE (provider_id = ?1 AND model_id = ?2) OR cache_key = ?3 ORDER BY updated_at DESC, rowid DESC LIMIT 1",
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
                    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
                    if pid == "trace-engine" {
                        tx.execute("DELETE FROM oauth_sessions WHERE provider_id=?1", params![pid]).map_err(|e| e.to_string())?;
                    }
                    let changed = tx.execute(
                        "UPDATE providers SET api_key = ?1, updated_at = ?2 WHERE id = ?3",
                        params![enc, now_ms(), pid],
                    )
                    .map_err(|e| e.to_string())?;
                    tx.commit().map_err(|e| e.to_string())?;
                    if pid == "trace-engine" && changed > 0 {
                        self.oauth.cancel_trace_engine(None);
                    }
                    Ok(changed)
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
                if let Some(pid) = input.get("providerId").and_then(Value::as_str)
                    && let Some(m) = prov.as_object_mut() {
                        m.insert("id".into(), json!(pid));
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
                Some(self.request_embeddings(pid, mid, &["DeepChat".into()], None).await.map(|vectors| {
                    let vector = &vectors[0];
                    let norm = vector.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>().sqrt();
                    json!({"result": {"data": {
                        "providerId": pid, "modelId": mid,
                        "dimensions": vector.len(), "normalized": (norm - 1.0).abs() < 1e-4
                    }}})
                }))
            }
            "providers.syncModelScopeMcpServers" => {
                Some(self.sync_modelscope_mcp_servers(input).await)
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
                    let client = self.ctx.http_client(10)?;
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
                    let client = self.ctx.http_client(300)?;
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
            "providers.import.scan" => Some(self.scan_provider_imports(input)),
            "providers.import.apply" => Some(self.apply_provider_imports(input)),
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
                    let status_map = self.load_model_status_map(pid)?;
                    let db_models = if pid.eq_ignore_ascii_case("lxmone") {
                        let has_remote_refresh = self.has_successful_remote_refresh(pid)?;
                        let base = if !pm.is_empty() || has_remote_refresh {
                            pm.clone()
                        } else {
                            let mut bundled = self.db_models_for_provider(pid);
                            apply_saved_model_status(&mut bundled, &status_map);
                            bundled
                        };
                        merge_custom_models_by_id(base, &cm)
                    } else {
                        self.db_models_for_provider(pid)
                    };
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
                    let skip_bundled_fallback = pid.eq_ignore_ascii_case("lxmone")
                        && self.has_successful_remote_refresh(pid)?;
                    if pm.is_empty() && !skip_bundled_fallback {
                        let status_map = self.load_model_status_map(pid)?;
                        for mut m in self.db_models_for_provider(pid) {
                            let mid = m.get("id").and_then(Value::as_str).unwrap_or("").to_string();
                            if status_map.get(&mid).copied().unwrap_or(false) {
                                m["enabled"] = json!(true);
                                pm.push(m);
                            }
                        }
                    }
                    let combined = if pid.eq_ignore_ascii_case("lxmone") {
                        merge_custom_models_by_id(pm, &cm)
                    } else {
                        pm.extend(cm);
                        pm
                    };
                    let enabled: Vec<Value> = combined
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
                    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
                    if let Some(orig) = input.get("originalModelId").and_then(Value::as_str)
                        && orig != mid {
                            tx.execute(
                                "DELETE FROM provider_models WHERE provider_id = ?1 AND model_id = ?2 AND source = 'custom'",
                                params![pid, orig],
                            ).map_err(|e| e.to_string())?;
                        }
                    let mut saved = model.clone();
                    if let Some(m) = saved.as_object_mut() {
                        m.insert("providerId".into(), json!(pid));
                        m.insert("group".into(), json!("custom"));
                        m.insert("isCustom".into(), json!(true));
                    }
                    tx.execute(
                        "INSERT INTO provider_models (provider_id, model_id, source, name, group_name, sort_order, model_json, created_at, updated_at)
                         VALUES (?1, ?2, 'custom', ?3, 'custom', 0, ?4, ?5, ?5)
                         ON CONFLICT(provider_id, model_id, source) DO UPDATE SET
                           name = excluded.name, model_json = excluded.model_json, updated_at = excluded.updated_at",
                        params![pid, mid, name, saved.to_string(), now],
                    )
                    .map_err(|e| e.to_string())?;
                    if let Some(cfg) = input.get("config") {
                        let ck = Self::model_config_key(&tx, pid, &mid, format!("{pid}::{mid}"))?;
                        let envelope = json!({ "id": mid, "providerId": pid, "config": cfg, "source": "user" });
                        tx.execute(
                            "INSERT INTO model_configs (cache_key, provider_id, model_id, source, config_json, created_at, updated_at)
                             VALUES (?1, ?2, ?3, 'user', ?4, ?5, ?5)
                             ON CONFLICT(cache_key) DO UPDATE SET config_json = excluded.config_json, source = 'user', updated_at = excluded.updated_at",
                            params![ck, pid, mid, envelope.to_string(), now],
                        ).map_err(|e| e.to_string())?;
                    }
                    tx.commit().map_err(|e| e.to_string())?;
                    self.ctx.emit("models.changed", json!({ "reason": "custom-models", "version": now, "providerId": pid }));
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
                    with_main_db(&self.storage, &self.main_db_handle, |conn| {
                        self.resolve_model_config(conn, pid, mid, route_override, is_public)
                    })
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
                let envelope = json!({ "id": mid, "providerId": pid, "config": cfg, "source": "user" });
                let now = now_ms();
                let is_public = route == "models.setPublicConfig";
                Some(with_main_db(&self.storage, &self.main_db_handle, |conn| {
                    let ck = Self::model_config_key(conn, pid, mid, format!("{pid}::{mid}"))?;
                    conn.execute(
                        "INSERT INTO model_configs (cache_key, provider_id, model_id, source, config_json, created_at, updated_at)
                         VALUES (?1, ?2, ?3, 'user', ?4, ?5, ?5)
                         ON CONFLICT(cache_key) DO UPDATE SET config_json = excluded.config_json, source = 'user', updated_at = excluded.updated_at",
                        params![ck, pid, mid, envelope.to_string(), now],
                    )
                    .map_err(|e| e.to_string())?;
                    self.ctx.emit(
                        "models.config.changed",
                        json!({ "changeType": "updated", "version": now, "providerId": pid, "modelId": mid, "config": cfg }),
                    );
                    let mut out_cfg = cfg;
                    if is_public
                        && let Some(m) = out_cfg.as_object_mut() {
                            m.remove("conversationId");
                            m.remove("ownedBy");
                            m.remove("derivedMaxTokens");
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
                    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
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
                        let ck = Self::model_config_key(&tx, pid, mid, ck)?;
                        tx.execute(sql, params![ck, pid, mid, src, entry.to_string(), now])
                            .map_err(|e| e.to_string())?;
                    }
                    tx.commit().map_err(|e| e.to_string())?;
                    Ok(json!({ "imported": true, "overwrite": overwrite }))
                }))
            }
            "models.getCapabilities" => {
                let pid = input.get("providerId").and_then(Value::as_str).unwrap_or("");
                let mid = input.get("modelId").and_then(Value::as_str).unwrap_or("");
                let reasoning_enabled = input.get("reasoningEnabled").and_then(Value::as_bool);
                let route_override = input.get("routeOverride").filter(|v| v.is_object());
                Some(Ok(json!({
                    "capabilities": self.build_full_model_capabilities_json_with_options(
                        pid,
                        mid,
                        reasoning_enabled,
                        route_override,
                    )
                })))
            }
            _ => None,
        }
    }
}

// ============================================================================
// P01: External Agent Provider Import (CC Switch, Alma, Cherry Studio, Hermes, OpenClaw)
// ============================================================================

const PROVIDER_IMPORT_SOURCE_IDS: [&str; 5] =
    ["cc-switch", "alma", "cherry-studio", "hermes", "openclaw"];

const PROVIDER_IMPORT_CUSTOM_API_TYPES: [&str; 9] = [
    "openai-completions",
    "openai",
    "openai-responses",
    "anthropic",
    "gemini",
    "ollama",
    "mistral",
    "jev",
    "workers-ai",
];

const PROVIDER_IMPORT_SESSION_TTL_MS: i64 = 10 * 60 * 1000;
const PROVIDER_IMPORT_MAX_SESSIONS: usize = 16;

const CC_SWITCH_APP_TYPES: [&str; 6] = [
    "claude",
    "claude-desktop",
    "gemini",
    "opencode",
    "openclaw",
    "hermes",
];

const CC_SWITCH_DB_FILE_NAME: &str = "cc-switch.db";
const CC_SWITCH_DESKTOP_CONFIG_DIR_NAME: &str = "com.ccswitch.desktop";
const CC_SWITCH_DESKTOP_APP_PATHS_FILE_NAME: &str = "app_paths.json";
const CHERRY_STUDIO_LEVELDB_RELATIVE_PATH: &str = "Local Storage/leveldb";
const CHERRY_STUDIO_CONFIG_RELATIVE_PATH: &str = ".cherrystudio/config/config.json";

const PROVIDER_IMPORT_API_KEY_PLACEHOLDERS: &[&str] = &[
    "api-key",
    "apikey",
    "your-api-key",
    "your-api-key-here",
    "replace-with-your-api-key",
    "sk-xxx",
    "sk-xxxx",
    "xxx",
    "xxxx",
    "<api-key>",
    "<your-api-key>",
];

const PROVIDER_IMPORT_OPENAI_COMPATIBLE_TYPES: &[&str] = &[
    "custom",
    "openai",
    "openai-chat",
    "openai-compatible",
    "openai-completions",
    "openai-responses",
    "gateway",
    "vertexai",
    "mistral",
];

const PROVIDER_IMPORT_ID_ALIASES: &[(&str, &str)] = &[
    ("openai-response", "openai-responses"),
    ("openai-responses", "openai-responses"),
    ("anthropic", "anthropic"),
    ("claude", "anthropic"),
    ("claude-official", "anthropic"),
    ("anthropic-official", "anthropic"),
    ("new-api", "new-api"),
    ("silicon", "silicon"),
    ("siliconflow", "silicon"),
    ("siliconcloud", "silicon"),
    ("silicon-flow", "silicon"),
    ("deepseek", "deepseek"),
    ("ppio", "ppio"),
    ("ppinfra", "ppio"),
    ("openrouter", "openrouter"),
    ("requesty", "requesty"),
    ("litellm", "litellm"),
    ("demonroute", "demonroute"),
    ("orcarouter", "orcarouter"),
    ("synthorai", "synthorai"),
    ("jiekou", "jiekou"),
    ("zenmux", "zenmux"),
    ("poe", "poe"),
    ("vercel-ai-gateway", "vercel-ai-gateway"),
    ("together", "together"),
    ("github", "github"),
    ("github-copilot", "github-copilot"),
    ("doubao", "doubao"),
    ("doubao-seed", "doubao"),
    ("doubaoseed", "doubao"),
    ("minimax", "minimax"),
    ("minimax-cn", "minimax"),
    ("minimax-en", "minimax"),
    ("zhipu", "zhipu"),
    ("zhipu-glm", "zhipu"),
    ("bigmodel", "zhipu"),
    ("moonshot", "moonshot"),
    ("kimi", "moonshot"),
    ("kimi-code", "kimi-for-coding"),
    ("kimi-coding", "kimi-for-coding"),
    ("kimi-for-coding", "kimi-for-coding"),
    ("dashscope", "dashscope"),
    ("volcengine", "doubao"),
    ("ark", "doubao"),
    ("lmstudio", "lmstudio"),
    ("groq", "groq"),
    ("mistral", "mistral"),
    ("grok", "grok"),
    ("aihubmix", "aihubmix"),
    ("hunyuan", "hunyuan"),
    ("modelscope", "modelscope"),
    ("azure-openai", "azure-openai"),
    ("aws-bedrock", "aws-bedrock"),
    ("o3fan", "o3fan"),
];

#[derive(Debug, Clone, Copy)]
struct ProviderImportSourceDef {
    id: &'static str,
    name: &'static str,
    unix_relative_path: &'static str,
    linux_xdg_relative_path: Option<&'static str>,
    windows_base_appdata: bool,
    windows_relative_path: &'static str,
    prefix: &'static str,
}

const PROVIDER_IMPORT_SOURCES: [ProviderImportSourceDef; 5] = [
    ProviderImportSourceDef {
        id: "cc-switch",
        name: "CC Switch",
        unix_relative_path: ".cc-switch/cc-switch.db",
        linux_xdg_relative_path: None,
        windows_base_appdata: false,
        windows_relative_path: ".cc-switch/cc-switch.db",
        prefix: "ccswitch",
    },
    ProviderImportSourceDef {
        id: "alma",
        name: "Alma",
        unix_relative_path: "Library/Application Support/alma/chat_threads.db",
        linux_xdg_relative_path: Some("alma/chat_threads.db"),
        windows_base_appdata: true,
        windows_relative_path: "alma/chat_threads.db",
        prefix: "alma",
    },
    ProviderImportSourceDef {
        id: "cherry-studio",
        name: "Cherry Studio",
        unix_relative_path: "Library/Application Support/CherryStudio/Local Storage/leveldb",
        linux_xdg_relative_path: Some("CherryStudio/Local Storage/leveldb"),
        windows_base_appdata: true,
        windows_relative_path: "CherryStudio/Local Storage/leveldb",
        prefix: "cherry",
    },
    ProviderImportSourceDef {
        id: "hermes",
        name: "Hermes",
        unix_relative_path: ".hermes/config.yaml",
        linux_xdg_relative_path: None,
        windows_base_appdata: false,
        windows_relative_path: ".hermes/config.yaml",
        prefix: "hermes",
    },
    ProviderImportSourceDef {
        id: "openclaw",
        name: "OpenClaw",
        unix_relative_path: ".openclaw/gateway.yaml",
        linux_xdg_relative_path: None,
        windows_base_appdata: false,
        windows_relative_path: ".openclaw/gateway.yaml",
        prefix: "openclaw",
    },
];

#[derive(Debug, Clone)]
struct ProviderImportEnv {
    home_dir: Option<PathBuf>,
    app_data_dir: Option<PathBuf>,
    xdg_config_home: Option<PathBuf>,
    legacy_unix_home: Option<PathBuf>,
    platform: String,
}

impl ProviderImportEnv {
    fn from_process_env() -> Self {
        let platform = if cfg!(target_os = "macos") {
            "darwin"
        } else if cfg!(target_os = "linux") {
            "linux"
        } else if cfg!(target_os = "windows") {
            "win32"
        } else {
            std::env::consts::OS
        }
        .to_string();

        let env_path = |key: &str| -> Option<PathBuf> {
            std::env::var(key)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };

        let home_env = env_path("HOME");
        let userprofile_env = env_path("USERPROFILE");
        let appdata_env = env_path("APPDATA");
        let xdg_env = env_path("XDG_CONFIG_HOME");

        let home_dir = if platform == "win32" {
            userprofile_env.clone().or_else(|| home_env.clone())
        } else {
            home_env.clone().or(userprofile_env)
        };
        let app_data_dir =
            appdata_env.or_else(|| home_dir.as_ref().map(|h| h.join("AppData").join("Roaming")));

        Self {
            home_dir,
            app_data_dir,
            xdg_config_home: xdg_env,
            legacy_unix_home: home_env,
            platform,
        }
    }

    fn from_input_or_process_env(input: &Value) -> Self {
        let mut env = Self::from_process_env();
        if let Some(p) = input
            .get("platform")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            env.platform = p.to_string();
        }
        if let Some(h) = input
            .get("homeDir")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let hp = PathBuf::from(h);
            if input.get("appDataDir").is_none() {
                env.app_data_dir = Some(hp.join("AppData").join("Roaming"));
            }
            env.home_dir = Some(hp);
        }
        if let Some(a) = input
            .get("appDataDir")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            env.app_data_dir = Some(PathBuf::from(a));
        }
        if let Some(x) = input
            .get("xdgConfigHome")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            env.xdg_config_home = Some(PathBuf::from(x));
        }
        env
    }

    fn is_supported_platform(&self) -> bool {
        matches!(self.platform.as_str(), "darwin" | "linux" | "win32")
    }
}

#[derive(Debug, Clone)]
struct ProviderImportRawModel {
    id: String,
    name: String,
    group: String,
}

#[derive(Debug, Clone)]
struct ProviderImportRawProvider {
    id: String,
    source_id: &'static str,
    source_name: &'static str,
    source_provider_id: String,
    name: String,
    provider_type: String,
    api_format: String,
    api_key: String,
    base_url: String,
    models: Vec<ProviderImportRawModel>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProviderImportTargetKind {
    Builtin,
    Custom,
    Unsupported,
}

impl ProviderImportTargetKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Builtin => "builtin",
            Self::Custom => "custom",
            Self::Unsupported => "unsupported",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProviderImportApplyMode {
    Full,
    CredentialsOnly,
}

#[derive(Debug, Clone)]
struct ProviderImportMapping {
    target_kind: ProviderImportTargetKind,
    target_provider_id: String,
    target_provider_name: String,
    target_api_type: String,
    import_mode: ProviderImportApplyMode,
}

#[derive(Debug, Clone)]
struct ProviderImportScanSession {
    created_at_ms: i64,
    raw_providers: Vec<ProviderImportRawProvider>,
}

#[derive(Debug, Clone)]
struct ProviderImportPlannedModel {
    id: String,
    name: String,
    group: String,
    model_type: Option<&'static str>,
}

#[derive(Debug, Clone)]
struct ProviderImportPlannedProvider {
    raw: ProviderImportRawProvider,
    mapping: ProviderImportMapping,
    target_provider_id: String,
    name: String,
    api_type: String,
    api_key: String,
    base_url: String,
    enable: bool,
    custom: bool,
    models: Vec<ProviderImportPlannedModel>,
}

#[derive(Debug, Clone)]
struct ResolvedImportPath {
    source_path: Option<PathBuf>,
    display_path: String,
}

fn source_prefix(source_id: &str) -> &'static str {
    PROVIDER_IMPORT_SOURCES
        .iter()
        .find(|d| d.id == source_id)
        .map(|d| d.prefix)
        .unwrap_or("import")
}

fn normalize_import_token(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut prev_dash = false;
    for ch in value.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower == '_' || lower == '.' || lower.is_whitespace() {
            if !prev_dash {
                out.push('-');
                prev_dash = true;
            }
        } else {
            out.push(lower);
            prev_dash = lower == '-';
        }
    }
    out
}

fn normalize_import_name(value: &str) -> String {
    normalize_import_token(value)
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect()
}

fn normalize_import_url(value: &str) -> String {
    value.trim().trim_end_matches('/').to_string()
}

fn has_http_base_url(value: &str) -> bool {
    let lower = normalize_import_url(value).to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

fn is_openai_name(value: &str) -> bool {
    let norm = normalize_import_name(value);
    norm == "openai" || norm == "open-ai"
}

fn mask_import_api_key(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    if chars.len() <= 4 {
        return "****".to_string();
    }
    if chars.len() <= 8 {
        let head: String = chars[..2].iter().collect();
        let tail: String = chars[chars.len() - 2..].iter().collect();
        return format!("{head}***{tail}");
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}...{tail}")
}

fn is_importable_api_key(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.contains("${") || trimmed.contains("{{") {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    !PROVIDER_IMPORT_API_KEY_PLACEHOLDERS.contains(&lower.as_str())
}

fn resolve_provider_id_alias(token: &str) -> Option<&'static str> {
    PROVIDER_IMPORT_ID_ALIASES
        .iter()
        .find(|(alias, _)| *alias == token)
        .map(|(_, target)| *target)
}

fn host_matches_domain(url_str: &str, domain: &str) -> bool {
    let Ok(parsed) = Url::parse(url_str.trim()) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let h = host.to_ascii_lowercase();
    h == domain || h.ends_with(&format!(".{domain}"))
}

fn detect_provider_id_from_base_url(base_url_lower: &str) -> Option<&'static str> {
    if base_url_lower.contains("api.anthropic.com") {
        return Some("anthropic");
    }
    if base_url_lower.contains("ppinfra.com") {
        return Some("ppio");
    }
    if base_url_lower.contains("api.deepseek.com") {
        return Some("deepseek");
    }
    if base_url_lower.contains("api.minimaxi.com") || base_url_lower.contains("api.minimax.io") {
        return Some("minimax");
    }
    if base_url_lower.contains("bigmodel.cn") || base_url_lower.contains("api.z.ai") {
        return Some("zhipu");
    }
    if base_url_lower.contains("api.kimi.com/coding") {
        return Some("kimi-for-coding");
    }
    if base_url_lower.contains("api.moonshot.cn") || base_url_lower.contains("api.kimi.com") {
        return Some("moonshot");
    }
    if base_url_lower.contains("dashscope.aliyuncs.com") {
        return Some("dashscope");
    }
    if base_url_lower.contains("volces.com") || base_url_lower.contains("bytepluses.com") {
        return Some("doubao");
    }
    if base_url_lower.contains("api.siliconflow.cn") {
        return Some("silicon");
    }
    if base_url_lower.contains("openrouter.ai") {
        return Some("openrouter");
    }
    if host_matches_domain(base_url_lower, "requesty.ai") {
        return Some("requesty");
    }
    if host_matches_domain(base_url_lower, "demonroute.com") {
        return Some("demonroute");
    }
    if host_matches_domain(base_url_lower, "opper.ai") {
        return Some("opper");
    }
    if base_url_lower.contains("api.orcarouter.ai") {
        return Some("orcarouter");
    }
    if base_url_lower.contains("synthorai.io") {
        return Some("synthorai");
    }
    if base_url_lower.contains("aihubmix.com") {
        return Some("aihubmix");
    }
    if base_url_lower.contains("modelscope.cn") {
        return Some("modelscope");
    }
    if base_url_lower.contains("api.mistral.ai") {
        return Some("mistral");
    }
    if base_url_lower.contains("api.x.ai") {
        return Some("grok");
    }
    if base_url_lower.contains("api.groq.com") {
        return Some("groq");
    }
    if base_url_lower.contains("api.together.xyz") {
        return Some("together");
    }
    if base_url_lower.contains("jiekou.ai") {
        return Some("jiekou");
    }
    if base_url_lower.contains("zenmux.ai") {
        return Some("zenmux");
    }
    if base_url_lower.contains("api.poe.com") {
        return Some("poe");
    }
    if base_url_lower.contains("generativelanguage.googleapis.com") {
        return Some("gemini");
    }
    None
}

fn normalize_import_source_api_type(value: &str) -> String {
    let norm = normalize_import_token(value);
    match norm.as_str() {
        "anthropic" | "anthropic-messages" | "anthropic-messages-api" => "anthropic".to_string(),
        "gemini" | "gemini-native" | "google-generative-ai" => "gemini".to_string(),
        "openai-responses" | "openai-response" | "codex-responses" | "responses" => {
            "openai-responses".to_string()
        }
        "chat-completions" | "chat-completion" | "openai-completions" | "openai-compatible"
        | "openai-chat" | "openai" => "openai-completions".to_string(),
        "bedrock-converse" | "bedrock-converse-stream" | "aws-bedrock" => "aws-bedrock".to_string(),
        _ => norm,
    }
}

fn resolve_custom_import_api_type(explicit: Option<&str>, source_type: &str) -> String {
    if let Some(v) = explicit
        && PROVIDER_IMPORT_CUSTOM_API_TYPES.contains(&v)
    {
        return v.to_string();
    }
    if PROVIDER_IMPORT_CUSTOM_API_TYPES.contains(&source_type) {
        return source_type.to_string();
    }
    "openai-completions".to_string()
}

fn should_import_provider_model(api_type: &str, model_id: &str) -> bool {
    api_type != "workers-ai" || is_jev_judgment_model_id(model_id)
}

fn resolve_imported_model_type(api_type: &str, model_id: &str) -> Option<&'static str> {
    if api_type == "jev" {
        return Some("judgment");
    }
    if api_type == "workers-ai" && is_jev_judgment_model_id(model_id) {
        return Some("judgment");
    }
    None
}

fn json_value_to_trimmed_string(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn normalize_import_models_array(val: Option<&Value>) -> Vec<ProviderImportRawModel> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for entry in arr {
        match entry {
            Value::String(s) => {
                let id = s.trim().to_string();
                if !id.is_empty() && seen.insert(id.clone()) {
                    out.push(ProviderImportRawModel {
                        name: id.clone(),
                        id,
                        group: "custom".to_string(),
                    });
                }
            }
            Value::Object(map) => {
                let id = json_value_to_trimmed_string(
                    map.get("id")
                        .or_else(|| map.get("name"))
                        .or_else(|| map.get("model")),
                );
                if id.is_empty() || !seen.insert(id.clone()) {
                    continue;
                }
                let name = json_value_to_trimmed_string(map.get("name"));
                let group = json_value_to_trimmed_string(map.get("group"));
                out.push(ProviderImportRawModel {
                    name: if name.is_empty() { id.clone() } else { name },
                    id,
                    group: if group.is_empty() {
                        "custom".to_string()
                    } else {
                        group
                    },
                });
            }
            _ => {}
        }
    }
    out
}

fn normalize_import_model_collection(val: Option<&Value>) -> Vec<ProviderImportRawModel> {
    if val.is_some_and(Value::is_array) {
        return normalize_import_models_array(val);
    }
    let Some(obj) = val.and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (raw_id, entry) in obj {
        let id = raw_id.trim().to_string();
        if id.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        let item = entry.as_object();
        let name = item
            .map(|m| {
                json_value_to_trimmed_string(
                    m.get("name")
                        .or_else(|| m.get("label"))
                        .or_else(|| m.get("alias")),
                )
            })
            .unwrap_or_default();
        let group = item
            .map(|m| json_value_to_trimmed_string(m.get("group")))
            .unwrap_or_default();
        out.push(ProviderImportRawModel {
            name: if name.is_empty() { id.clone() } else { name },
            id,
            group: if group.is_empty() {
                "custom".to_string()
            } else {
                group
            },
        });
    }
    out
}

fn models_from_string_list(values: Vec<String>) -> Vec<ProviderImportRawModel> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in values {
        let id = raw.trim().to_string();
        if !id.is_empty() && seen.insert(id.clone()) {
            out.push(ProviderImportRawModel {
                name: id.clone(),
                id,
                group: "custom".to_string(),
            });
        }
    }
    out
}

fn build_unix_display_path(rel: &str) -> String {
    format!("~/{}", rel.trim_start_matches('/'))
}

fn build_windows_display_path(base: &str, rel: &str) -> String {
    format!(
        "{base}\\{}",
        rel.replace('/', "\\").trim_start_matches('\\')
    )
}

fn relative_contained_path(base: &Path, target: &Path) -> Option<String> {
    let rel = target.strip_prefix(base).ok()?;
    let rel_str = rel.to_string_lossy().replace('\\', "/");
    if rel_str.is_empty() {
        None
    } else {
        Some(rel_str)
    }
}

fn build_detected_source_display_path(env: &ProviderImportEnv, source_path: &Path) -> String {
    if env.platform == "win32" {
        if let Some(app_data) = &env.app_data_dir
            && let Some(rel) = relative_contained_path(app_data, source_path)
        {
            return build_windows_display_path("%APPDATA%", &rel);
        }
        if let Some(home) = &env.home_dir
            && let Some(rel) = relative_contained_path(home, source_path)
        {
            return build_windows_display_path("%USERPROFILE%", &rel);
        }
        return source_path.display().to_string();
    }

    if let Some(home) = &env.home_dir
        && let Some(rel) = relative_contained_path(home, source_path)
    {
        return build_unix_display_path(&rel);
    }
    if env.platform == "linux"
        && let Some(xdg) = &env.xdg_config_home
        && let Some(rel) = relative_contained_path(xdg, source_path)
    {
        return format!("$XDG_CONFIG_HOME/{rel}");
    }
    source_path.display().to_string()
}

fn resolve_detected_path(home_dir: &Path, raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed == "~" {
        return Some(home_dir.to_path_buf());
    }
    if let Some(rest) = trimmed
        .strip_prefix("~/")
        .or_else(|| trimmed.strip_prefix("~\\"))
    {
        return Some(home_dir.join(rest));
    }
    let candidate = PathBuf::from(trimmed);
    if candidate.is_absolute() {
        Some(candidate)
    } else {
        Some(home_dir.join(candidate))
    }
}

fn resolve_cc_switch_override_path(env: &ProviderImportEnv) -> Option<ResolvedImportPath> {
    let home = env.home_dir.as_ref()?;
    let app_paths_file = if env.platform == "win32" {
        env.app_data_dir
            .as_ref()?
            .join(CC_SWITCH_DESKTOP_CONFIG_DIR_NAME)
            .join(CC_SWITCH_DESKTOP_APP_PATHS_FILE_NAME)
    } else if env.platform == "linux" {
        let base = env
            .xdg_config_home
            .clone()
            .unwrap_or_else(|| home.join(".config"));
        base.join(CC_SWITCH_DESKTOP_CONFIG_DIR_NAME)
            .join(CC_SWITCH_DESKTOP_APP_PATHS_FILE_NAME)
    } else {
        home.join("Library/Application Support")
            .join(CC_SWITCH_DESKTOP_CONFIG_DIR_NAME)
            .join(CC_SWITCH_DESKTOP_APP_PATHS_FILE_NAME)
    };
    if !app_paths_file.exists() {
        return None;
    }
    let content = fs::read_to_string(&app_paths_file).ok()?;
    let parsed: Value = serde_json::from_str(&content).ok()?;
    let override_dir = parsed
        .get("app_config_dir_override")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let db_path = resolve_detected_path(home, override_dir)?.join(CC_SWITCH_DB_FILE_NAME);
    if !db_path.exists() {
        return None;
    }
    let display_path = build_detected_source_display_path(env, &db_path);
    Some(ResolvedImportPath {
        source_path: Some(db_path),
        display_path,
    })
}

fn resolve_cherry_studio_custom_path(env: &ProviderImportEnv) -> Option<ResolvedImportPath> {
    let home = env.home_dir.as_ref()?;
    let config_path = home.join(CHERRY_STUDIO_CONFIG_RELATIVE_PATH);
    if !config_path.exists() {
        return None;
    }
    let content = fs::read_to_string(&config_path).ok()?;
    let parsed: Value = serde_json::from_str(&content).ok()?;
    let app_data_path = parsed.get("appDataPath")?;

    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut push_candidate = |raw: &str| {
        if let Some(p) = resolve_detected_path(home, raw)
            && seen.insert(p.clone())
        {
            candidates.push(p);
        }
    };

    if let Some(single) = app_data_path.as_str() {
        push_candidate(single);
    } else if let Some(arr) = app_data_path.as_array() {
        let mut entries: Vec<(bool, String)> = arr
            .iter()
            .filter_map(|item| {
                let obj = item.as_object()?;
                let data_path = json_value_to_trimmed_string(obj.get("dataPath"));
                if data_path.is_empty() {
                    return None;
                }
                let exe_path = json_value_to_trimmed_string(obj.get("executablePath"));
                let exe_exists = !exe_path.is_empty() && Path::new(&exe_path).exists();
                Some((exe_exists, data_path))
            })
            .collect();
        entries.sort_by_key(|a| std::cmp::Reverse(a.0));
        for (_, dp) in entries {
            push_candidate(&dp);
        }
    }

    for dir in candidates {
        let leveldb_path = dir.join(CHERRY_STUDIO_LEVELDB_RELATIVE_PATH);
        if leveldb_path.exists() {
            let display_path = build_detected_source_display_path(env, &leveldb_path);
            return Some(ResolvedImportPath {
                source_path: Some(leveldb_path),
                display_path,
            });
        }
    }
    None
}

fn resolve_import_source_path(
    env: &ProviderImportEnv,
    def: &ProviderImportSourceDef,
) -> ResolvedImportPath {
    if def.id == "cc-switch"
        && let Some(override_path) = resolve_cc_switch_override_path(env)
    {
        return override_path;
    }
    if def.id == "cherry-studio"
        && let Some(custom_path) = resolve_cherry_studio_custom_path(env)
    {
        return custom_path;
    }

    if env.platform == "win32" {
        let base_opt = if def.windows_base_appdata {
            env.app_data_dir.as_ref()
        } else {
            env.home_dir.as_ref()
        };
        let display_base = if def.windows_base_appdata {
            "%APPDATA%"
        } else {
            "%USERPROFILE%"
        };
        if let Some(base) = base_opt {
            let source_path = base.join(def.windows_relative_path);
            if def.id == "cc-switch"
                && !source_path.exists()
                && let Some(legacy_home) = &env.legacy_unix_home
            {
                let legacy_path = legacy_home.join(def.windows_relative_path);
                if legacy_path.exists() {
                    return ResolvedImportPath {
                        source_path: Some(legacy_path),
                        display_path: build_windows_display_path(
                            "%HOME%",
                            def.windows_relative_path,
                        ),
                    };
                }
            }
            return ResolvedImportPath {
                source_path: Some(source_path),
                display_path: build_windows_display_path(display_base, def.windows_relative_path),
            };
        }
        return ResolvedImportPath {
            source_path: None,
            display_path: build_windows_display_path(display_base, def.windows_relative_path),
        };
    }

    if env.platform == "linux"
        && let Some(xdg_rel) = def.linux_xdg_relative_path
    {
        let xdg_base = env
            .xdg_config_home
            .clone()
            .or_else(|| env.home_dir.as_ref().map(|h| h.join(".config")));
        if let Some(base) = xdg_base {
            let candidate = base.join(xdg_rel);
            if candidate.exists() {
                let display_path = build_detected_source_display_path(env, &candidate);
                return ResolvedImportPath {
                    source_path: Some(candidate),
                    display_path,
                };
            }
        }
    }

    let source_path = env
        .home_dir
        .as_ref()
        .map(|h| h.join(def.unix_relative_path));
    ResolvedImportPath {
        source_path,
        display_path: build_unix_display_path(def.unix_relative_path),
    }
}

fn sqlite_val_to_string(v: &rusqlite::types::Value) -> String {
    match v {
        rusqlite::types::Value::Text(s) => s.trim().to_string(),
        rusqlite::types::Value::Integer(n) => n.to_string(),
        rusqlite::types::Value::Real(f) => f.to_string(),
        rusqlite::types::Value::Blob(b) => String::from_utf8_lossy(b).trim().to_string(),
        rusqlite::types::Value::Null => String::new(),
    }
}

fn sqlite_table_columns(conn: &Connection, table: &str) -> Result<HashSet<String>, String> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(|e| format!("sqlite schema inspect failed: {e}"))?;
    let rows = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(|e| format!("sqlite schema query failed: {e}"))?;
    let mut cols = HashSet::new();
    for col in rows {
        cols.insert(col.map_err(|e| format!("sqlite schema row failed: {e}"))?);
    }
    Ok(cols)
}

fn open_readonly_sqlite(db_path: &Path) -> Result<Connection, String> {
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("failed opening sqlite database: {e}"))?;
    // Verify the file is a readable SQLite database (open alone may defer header validation).
    let _: i64 = conn
        .query_row("SELECT COUNT(*) FROM sqlite_master", [], |r| r.get(0))
        .map_err(|e| format!("invalid sqlite database: {e}"))?;
    Ok(conn)
}

fn read_alma_providers(
    def: &ProviderImportSourceDef,
    db_path: &Path,
) -> Result<Vec<ProviderImportRawProvider>, String> {
    let conn = open_readonly_sqlite(db_path)?;
    let has_table: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'providers'",
            [],
            |_| Ok(true),
        )
        .optional()
        .map_err(|e| format!("failed checking Alma providers table: {e}"))?
        .unwrap_or(false);
    if !has_table {
        return Ok(Vec::new());
    }
    let cols = sqlite_table_columns(&conn, "providers")?;
    let col_expr = |name: &str| -> String {
        if cols.contains(name) {
            name.to_string()
        } else {
            format!("NULL AS {name}")
        }
    };
    let sql = format!(
        "SELECT {}, {}, {}, {}, {}, {}, {}, {} FROM providers WHERE COALESCE({}, '') != 'acp'",
        col_expr("id"),
        col_expr("name"),
        col_expr("type"),
        col_expr("api_key"),
        col_expr("base_url"),
        col_expr("api_format"),
        col_expr("models"),
        col_expr("available_models"),
        if cols.contains("type") { "type" } else { "''" }
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("failed querying Alma providers: {e}"))?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, rusqlite::types::Value>(0)?,
                r.get::<_, rusqlite::types::Value>(1)?,
                r.get::<_, rusqlite::types::Value>(2)?,
                r.get::<_, rusqlite::types::Value>(3)?,
                r.get::<_, rusqlite::types::Value>(4)?,
                r.get::<_, rusqlite::types::Value>(5)?,
                r.get::<_, rusqlite::types::Value>(6)?,
                r.get::<_, rusqlite::types::Value>(7)?,
            ))
        })
        .map_err(|e| format!("failed reading Alma provider rows: {e}"))?;

    let mut out = Vec::new();
    for (idx, row_res) in rows.enumerate() {
        let (v_id, v_name, v_type, v_key, v_url, v_fmt, v_models, v_avail) =
            row_res.map_err(|e| format!("failed decoding Alma row: {e}"))?;
        let raw_id = sqlite_val_to_string(&v_id);
        let source_provider_id = if raw_id.is_empty() {
            format!("provider-{}", idx + 1)
        } else {
            raw_id
        };
        let raw_name = sqlite_val_to_string(&v_name);
        let models_json = serde_json::from_str::<Value>(&sqlite_val_to_string(&v_models)).ok();
        let avail_json = serde_json::from_str::<Value>(&sqlite_val_to_string(&v_avail)).ok();
        let models = normalize_import_models_array(models_json.as_ref());
        let final_models = if models.is_empty() {
            normalize_import_models_array(avail_json.as_ref())
        } else {
            models
        };
        out.push(ProviderImportRawProvider {
            id: format!("{}:{source_provider_id}", def.id),
            source_id: def.id,
            source_name: def.name,
            name: if raw_name.is_empty() {
                source_provider_id.clone()
            } else {
                raw_name
            },
            source_provider_id,
            provider_type: sqlite_val_to_string(&v_type),
            api_format: sqlite_val_to_string(&v_fmt),
            api_key: sqlite_val_to_string(&v_key),
            base_url: sqlite_val_to_string(&v_url),
            models: final_models,
        });
    }
    Ok(out)
}

fn resolve_cc_switch_opencode_api_type(npm_package: &str) -> String {
    let lower = npm_package.trim().to_ascii_lowercase();
    if lower.contains("anthropic") {
        "anthropic".to_string()
    } else if lower.contains("google") {
        "gemini".to_string()
    } else if lower.contains("amazon-bedrock") {
        "aws-bedrock".to_string()
    } else if lower.contains("openai-compatible") {
        "openai-completions".to_string()
    } else if lower.contains("openai") {
        "openai-responses".to_string()
    } else {
        "openai-completions".to_string()
    }
}

fn parse_cc_switch_settings_config(
    app_type: &str,
    settings: &Map<String, Value>,
    meta: Option<&Map<String, Value>>,
) -> Option<(String, String, String, Vec<ProviderImportRawModel>)> {
    match app_type {
        "claude" | "claude-desktop" => {
            let env = settings.get("env").and_then(Value::as_object);
            let get_env = |k: &str| {
                env.map(|m| json_value_to_trimmed_string(m.get(k)))
                    .unwrap_or_default()
            };
            let mut model_strings = vec![
                get_env("ANTHROPIC_MODEL"),
                get_env("ANTHROPIC_DEFAULT_HAIKU_MODEL"),
                get_env("ANTHROPIC_DEFAULT_SONNET_MODEL"),
                get_env("ANTHROPIC_DEFAULT_OPUS_MODEL"),
            ];
            if let Some(routes) = meta
                .and_then(|m| m.get("claudeDesktopModelRoutes"))
                .and_then(Value::as_object)
            {
                for route in routes.values() {
                    if let Some(m) = route.as_object() {
                        let model = json_value_to_trimmed_string(m.get("model"));
                        if !model.is_empty() {
                            model_strings.push(model);
                        }
                    }
                }
            }
            let auth_token = get_env("ANTHROPIC_AUTH_TOKEN");
            let api_key = if auth_token.is_empty() {
                get_env("ANTHROPIC_API_KEY")
            } else {
                auth_token
            };
            Some((
                api_key,
                get_env("ANTHROPIC_BASE_URL"),
                "anthropic".to_string(),
                models_from_string_list(model_strings),
            ))
        }
        "gemini" => {
            let env = settings.get("env").and_then(Value::as_object);
            let get_env = |k: &str| {
                env.map(|m| json_value_to_trimmed_string(m.get(k)))
                    .unwrap_or_default()
            };
            let model = get_env("GEMINI_MODEL");
            let models = if model.is_empty() {
                Vec::new()
            } else {
                models_from_string_list(vec![model])
            };
            Some((
                get_env("GEMINI_API_KEY"),
                get_env("GOOGLE_GEMINI_BASE_URL"),
                "gemini".to_string(),
                models,
            ))
        }
        "opencode" => {
            let options = settings.get("options").and_then(Value::as_object);
            let api_key = options
                .map(|m| json_value_to_trimmed_string(m.get("apiKey")))
                .unwrap_or_default();
            let base_url = options
                .map(|m| {
                    json_value_to_trimmed_string(m.get("baseURL").or_else(|| m.get("baseUrl")))
                })
                .unwrap_or_default();
            let npm = json_value_to_trimmed_string(settings.get("npm"));
            Some((
                api_key,
                base_url,
                resolve_cc_switch_opencode_api_type(&npm),
                normalize_import_model_collection(settings.get("models")),
            ))
        }
        "openclaw" => Some((
            json_value_to_trimmed_string(settings.get("apiKey")),
            json_value_to_trimmed_string(settings.get("baseUrl")),
            normalize_import_source_api_type(&json_value_to_trimmed_string(settings.get("api"))),
            normalize_import_model_collection(settings.get("models")),
        )),
        "hermes" => Some((
            json_value_to_trimmed_string(settings.get("api_key")),
            json_value_to_trimmed_string(settings.get("base_url")),
            normalize_import_source_api_type(&json_value_to_trimmed_string(
                settings.get("api_mode"),
            )),
            normalize_import_model_collection(settings.get("models")),
        )),
        _ => None,
    }
}

fn read_cc_switch_providers(
    def: &ProviderImportSourceDef,
    db_path: &Path,
) -> Result<Vec<ProviderImportRawProvider>, String> {
    let conn = open_readonly_sqlite(db_path)?;
    let has_table: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'providers'",
            [],
            |_| Ok(true),
        )
        .optional()
        .map_err(|e| format!("failed checking CC Switch providers table: {e}"))?
        .unwrap_or(false);
    if !has_table {
        return Ok(Vec::new());
    }
    let cols = sqlite_table_columns(&conn, "providers")?;
    if !cols.contains("app_type") || !cols.contains("settings_config") {
        return Err("CC Switch providers table is missing required columns".to_string());
    }
    let meta_col = if cols.contains("meta") {
        "meta"
    } else {
        "NULL AS meta"
    };
    let name_col = if cols.contains("name") {
        "name"
    } else {
        "NULL AS name"
    };
    let id_col = if cols.contains("id") {
        "id"
    } else {
        "NULL AS id"
    };
    let sql = format!(
        "SELECT {id_col}, app_type, {name_col}, settings_config, {meta_col}
         FROM providers
         WHERE app_type IN ('claude', 'claude-desktop', 'gemini', 'opencode', 'openclaw', 'hermes')"
    );
    let mut stmt = conn
        .prepare(&sql)
        .map_err(|e| format!("failed querying CC Switch providers: {e}"))?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, rusqlite::types::Value>(0)?,
                r.get::<_, rusqlite::types::Value>(1)?,
                r.get::<_, rusqlite::types::Value>(2)?,
                r.get::<_, rusqlite::types::Value>(3)?,
                r.get::<_, rusqlite::types::Value>(4)?,
            ))
        })
        .map_err(|e| format!("failed reading CC Switch provider rows: {e}"))?;

    let mut out = Vec::new();
    for (idx, row_res) in rows.enumerate() {
        let (v_id, v_app, v_name, v_cfg, v_meta) =
            row_res.map_err(|e| format!("failed decoding CC Switch row: {e}"))?;
        let app_type = normalize_import_token(&sqlite_val_to_string(&v_app));
        if !CC_SWITCH_APP_TYPES.contains(&app_type.as_str()) {
            continue;
        }
        let cfg_str = sqlite_val_to_string(&v_cfg);
        let Ok(Value::Object(settings)) = serde_json::from_str::<Value>(&cfg_str) else {
            continue;
        };
        let meta_val = serde_json::from_str::<Value>(&sqlite_val_to_string(&v_meta)).ok();
        let meta_obj = meta_val.as_ref().and_then(Value::as_object);
        let Some((api_key, base_url, provider_type, models)) =
            parse_cc_switch_settings_config(&app_type, &settings, meta_obj)
        else {
            continue;
        };
        let raw_id = sqlite_val_to_string(&v_id);
        let source_provider_id = if raw_id.is_empty() {
            format!("{app_type}-provider-{}", idx + 1)
        } else {
            raw_id
        };
        let raw_name = sqlite_val_to_string(&v_name);
        out.push(ProviderImportRawProvider {
            id: format!("{}:{app_type}:{source_provider_id}", def.id),
            source_id: def.id,
            source_name: def.name,
            name: if raw_name.is_empty() {
                source_provider_id.clone()
            } else {
                raw_name
            },
            source_provider_id,
            provider_type,
            api_format: String::new(),
            api_key,
            base_url,
            models,
        });
    }
    Ok(out)
}

// --- Pure-Rust LevelDB reader for Cherry Studio Local Storage ---

fn read_u64_varint(buf: &[u8], pos: &mut usize) -> Result<u64, String> {
    let mut result: u64 = 0;
    let mut shift: u32 = 0;
    while *pos < buf.len() {
        let byte = buf[*pos];
        *pos += 1;
        result |= ((byte & 0x7f) as u64) << shift;
        if byte & 0x80 == 0 {
            return Ok(result);
        }
        shift += 7;
        if shift >= 64 {
            return Err("varint overflow".to_string());
        }
    }
    Err("unexpected EOF in varint".to_string())
}

fn snappy_decompress(src: &[u8]) -> Result<Vec<u8>, String> {
    let mut pos = 0usize;
    let uncompressed_len = read_u64_varint(src, &mut pos)? as usize;
    if uncompressed_len > 64 * 1024 * 1024 {
        return Err("snappy block exceeds safety limit".to_string());
    }
    let mut out = Vec::with_capacity(uncompressed_len.min(1024 * 1024));
    while pos < src.len() {
        let tag = src[pos];
        pos += 1;
        match tag & 0x03 {
            0 => {
                let len_code = (tag >> 2) as usize;
                let len = if len_code < 60 {
                    len_code + 1
                } else {
                    let extra = len_code - 59;
                    if pos + extra > src.len() {
                        return Err("truncated snappy literal length".to_string());
                    }
                    let mut n = 0usize;
                    for i in 0..extra {
                        n |= (src[pos + i] as usize) << (8 * i);
                    }
                    pos += extra;
                    n + 1
                };
                if pos + len > src.len() {
                    return Err("truncated snappy literal bytes".to_string());
                }
                out.extend_from_slice(&src[pos..pos + len]);
                pos += len;
            }
            1 => {
                if pos >= src.len() {
                    return Err("truncated snappy copy-1".to_string());
                }
                let len = (((tag >> 2) & 0x07) as usize) + 4;
                let offset = ((((tag >> 5) & 0x07) as usize) << 8) | (src[pos] as usize);
                pos += 1;
                if offset == 0 || offset > out.len() {
                    return Err("invalid snappy copy-1 offset".to_string());
                }
                for _ in 0..len {
                    let b = out[out.len() - offset];
                    out.push(b);
                }
            }
            2 => {
                if pos + 2 > src.len() {
                    return Err("truncated snappy copy-2".to_string());
                }
                let len = ((tag >> 2) as usize) + 1;
                let offset = u16::from_le_bytes([src[pos], src[pos + 1]]) as usize;
                pos += 2;
                if offset == 0 || offset > out.len() {
                    return Err("invalid snappy copy-2 offset".to_string());
                }
                for _ in 0..len {
                    let b = out[out.len() - offset];
                    out.push(b);
                }
            }
            _ => {
                if pos + 4 > src.len() {
                    return Err("truncated snappy copy-4".to_string());
                }
                let len = ((tag >> 2) as usize) + 1;
                let offset =
                    u32::from_le_bytes([src[pos], src[pos + 1], src[pos + 2], src[pos + 3]])
                        as usize;
                pos += 4;
                if offset == 0 || offset > out.len() {
                    return Err("invalid snappy copy-4 offset".to_string());
                }
                for _ in 0..len {
                    let b = out[out.len() - offset];
                    out.push(b);
                }
            }
        }
        if out.len() > uncompressed_len {
            return Err("snappy output exceeded declared length".to_string());
        }
    }
    if out.len() != uncompressed_len {
        return Err("snappy output length mismatch".to_string());
    }
    Ok(out)
}

type LevelDbEntry = (Vec<u8>, Vec<u8>);

fn read_leveldb_block_entries(block: &[u8]) -> Result<Vec<LevelDbEntry>, String> {
    if block.len() < 4 {
        return Err("truncated leveldb block".to_string());
    }
    let num_restarts = u32::from_le_bytes(block[block.len() - 4..].try_into().unwrap()) as usize;
    let restarts_bytes = num_restarts
        .checked_mul(4)
        .and_then(|n| n.checked_add(4))
        .ok_or_else(|| "invalid leveldb restart count".to_string())?;
    if restarts_bytes > block.len() {
        return Err("invalid leveldb restart table".to_string());
    }
    let entries_end = block.len() - restarts_bytes;
    let mut cursor = 0usize;
    let mut prev_key: Vec<u8> = Vec::new();
    let mut entries = Vec::new();
    while cursor < entries_end {
        let shared = read_u64_varint(block, &mut cursor)? as usize;
        let non_shared = read_u64_varint(block, &mut cursor)? as usize;
        let val_len = read_u64_varint(block, &mut cursor)? as usize;
        if shared > prev_key.len() || cursor + non_shared + val_len > entries_end {
            return Err("corrupt leveldb block entry".to_string());
        }
        let mut key = Vec::with_capacity(shared + non_shared);
        key.extend_from_slice(&prev_key[..shared]);
        key.extend_from_slice(&block[cursor..cursor + non_shared]);
        cursor += non_shared;
        let val = block[cursor..cursor + val_len].to_vec();
        cursor += val_len;
        prev_key = key.clone();
        entries.push((key, val));
    }
    Ok(entries)
}

fn read_leveldb_table_block(data: &[u8], offset: u64, size: u64) -> Result<Vec<u8>, String> {
    let off = offset as usize;
    let sz = size as usize;
    let end = off
        .checked_add(sz)
        .and_then(|v| v.checked_add(5))
        .ok_or_else(|| "leveldb block handle overflow".to_string())?;
    if end > data.len() {
        return Err("leveldb block handle out of bounds".to_string());
    }
    let raw = &data[off..off + sz];
    let compression = data[off + sz];
    match compression {
        0 => Ok(raw.to_vec()),
        1 => snappy_decompress(raw),
        _ => Err(format!(
            "unsupported leveldb block compression: {compression}"
        )),
    }
}

fn parse_leveldb_sstable(
    data: &[u8],
    records: &mut Vec<(Vec<u8>, u64, u8, Vec<u8>)>,
) -> Result<(), String> {
    const LEVELDB_MAGIC: u64 = 0xdb47_7524_8b80_fb57;
    if data.len() < 48 {
        return Err("corrupt leveldb table: too small".to_string());
    }
    let footer = &data[data.len() - 48..];
    let magic = u64::from_le_bytes(footer[40..48].try_into().unwrap());
    if magic != LEVELDB_MAGIC {
        return Err("corrupt leveldb table: invalid magic".to_string());
    }
    let mut fpos = 0usize;
    let _meta_off = read_u64_varint(footer, &mut fpos)?;
    let _meta_sz = read_u64_varint(footer, &mut fpos)?;
    let idx_off = read_u64_varint(footer, &mut fpos)?;
    let idx_sz = read_u64_varint(footer, &mut fpos)?;

    let idx_block = read_leveldb_table_block(data, idx_off, idx_sz)?;
    let idx_entries = read_leveldb_block_entries(&idx_block)?;
    for (_, handle_bytes) in idx_entries {
        let mut hpos = 0usize;
        let data_off = read_u64_varint(&handle_bytes, &mut hpos)?;
        let data_sz = read_u64_varint(&handle_bytes, &mut hpos)?;
        let data_block = read_leveldb_table_block(data, data_off, data_sz)?;
        let data_entries = read_leveldb_block_entries(&data_block)?;
        for (internal_key, value) in data_entries {
            if internal_key.len() < 8 {
                continue;
            }
            let tag =
                u64::from_le_bytes(internal_key[internal_key.len() - 8..].try_into().unwrap());
            let val_type = (tag & 0xff) as u8;
            let seq = tag >> 8;
            let user_key = internal_key[..internal_key.len() - 8].to_vec();
            records.push((user_key, seq, val_type, value));
        }
    }
    Ok(())
}

fn parse_leveldb_wal_log(
    data: &[u8],
    records: &mut Vec<(Vec<u8>, u64, u8, Vec<u8>)>,
) -> Result<(), String> {
    const BLOCK_SIZE: usize = 32_768;
    let mut pos = 0usize;
    let mut assembled: Vec<u8> = Vec::new();
    let mut in_fragment = false;
    let mut batches: Vec<Vec<u8>> = Vec::new();

    while pos < data.len() {
        let block_offset = pos % BLOCK_SIZE;
        let block_remaining = BLOCK_SIZE - block_offset;
        if block_remaining < 7 {
            pos += block_remaining;
            continue;
        }
        if pos + 7 > data.len() {
            return Err("truncated leveldb wal header".to_string());
        }
        let crc = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap());
        let len = u16::from_le_bytes(data[pos + 4..pos + 6].try_into().unwrap()) as usize;
        let rec_type = data[pos + 6];
        if crc == 0 && len == 0 && rec_type == 0 {
            pos += block_remaining;
            continue;
        }
        if 7 + len > block_remaining || pos + 7 + len > data.len() {
            return Err("corrupt leveldb wal record length".to_string());
        }
        let payload = &data[pos + 7..pos + 7 + len];
        pos += 7 + len;
        match rec_type {
            1 => {
                if in_fragment {
                    assembled.clear();
                    in_fragment = false;
                }
                batches.push(payload.to_vec());
            }
            2 => {
                assembled.clear();
                assembled.extend_from_slice(payload);
                in_fragment = true;
            }
            3 => {
                if !in_fragment {
                    return Err("unexpected middle leveldb wal fragment".to_string());
                }
                assembled.extend_from_slice(payload);
            }
            4 => {
                if !in_fragment {
                    return Err("unexpected last leveldb wal fragment".to_string());
                }
                assembled.extend_from_slice(payload);
                batches.push(std::mem::take(&mut assembled));
                in_fragment = false;
            }
            _ => return Err(format!("invalid leveldb wal record type: {rec_type}")),
        }
    }

    for batch in batches {
        if batch.len() < 12 {
            return Err("corrupt leveldb write batch header".to_string());
        }
        let base_seq = u64::from_le_bytes(batch[0..8].try_into().unwrap());
        let count = u32::from_le_bytes(batch[8..12].try_into().unwrap());
        let mut bpos = 12usize;
        for i in 0..count {
            if bpos >= batch.len() {
                return Err("truncated leveldb write batch entry".to_string());
            }
            let tag = batch[bpos];
            bpos += 1;
            let seq = base_seq.saturating_add(i as u64);
            match tag {
                1 => {
                    let klen = read_u64_varint(&batch, &mut bpos)? as usize;
                    if bpos + klen > batch.len() {
                        return Err("truncated leveldb put key".to_string());
                    }
                    let key = batch[bpos..bpos + klen].to_vec();
                    bpos += klen;
                    let vlen = read_u64_varint(&batch, &mut bpos)? as usize;
                    if bpos + vlen > batch.len() {
                        return Err("truncated leveldb put value".to_string());
                    }
                    let val = batch[bpos..bpos + vlen].to_vec();
                    bpos += vlen;
                    records.push((key, seq, 1, val));
                }
                0 => {
                    let klen = read_u64_varint(&batch, &mut bpos)? as usize;
                    if bpos + klen > batch.len() {
                        return Err("truncated leveldb delete key".to_string());
                    }
                    let key = batch[bpos..bpos + klen].to_vec();
                    bpos += klen;
                    records.push((key, seq, 0, Vec::new()));
                }
                _ => return Err(format!("invalid leveldb write batch tag: {tag}")),
            }
        }
    }
    Ok(())
}

fn parse_cherry_persisted_value(raw: &[u8]) -> Option<Value> {
    let try_parse_text = |s: &str| -> Option<Value> {
        let cleaned: String = s
            .chars()
            .map(|c| {
                let cp = c as u32;
                if cp < 32 && cp != 9 && cp != 10 && cp != 13 {
                    ' '
                } else {
                    c
                }
            })
            .collect();
        let trimmed = cleaned.trim();
        let slice = if let Some(idx) = trimmed.find('{') {
            &trimmed[idx..]
        } else {
            trimmed
        };
        serde_json::from_str::<Value>(slice)
            .ok()
            .filter(Value::is_object)
    };

    if raw.first() == Some(&0x01)
        && let Ok(text) = std::str::from_utf8(&raw[1..])
        && let Some(v) = try_parse_text(text)
    {
        return Some(v);
    }
    if raw.first() == Some(&0x00) && raw.len() > 1 && (raw.len() - 1).is_multiple_of(2) {
        let units: Vec<u16> = raw[1..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        if let Ok(text) = String::from_utf16(&units)
            && let Some(v) = try_parse_text(&text)
        {
            return Some(v);
        }
    }
    let clean_bytes: Vec<u8> = raw.iter().copied().filter(|&b| b != 0).collect();
    let text = String::from_utf8_lossy(&clean_bytes);
    try_parse_text(&text)
}

fn read_cherry_studio_providers(
    def: &ProviderImportSourceDef,
    db_path: &Path,
) -> Result<Vec<ProviderImportRawProvider>, String> {
    if !db_path.is_dir() {
        return Err("Cherry Studio LevelDB path is not a directory".to_string());
    }
    let entries = fs::read_dir(db_path)
        .map_err(|e| format!("failed reading Cherry Studio directory: {e}"))?;

    let mut ldb_files: Vec<PathBuf> = Vec::new();
    let mut log_files: Vec<PathBuf> = Vec::new();
    let mut saw_current = false;
    let mut saw_non_meta_file = false;

    for entry in entries {
        let entry = entry.map_err(|e| format!("failed enumerating LevelDB entry: {e}"))?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if name == "CURRENT" {
            let content = fs::read_to_string(&path)
                .map_err(|e| format!("failed reading LevelDB CURRENT: {e}"))?;
            if content.trim().is_empty() {
                return Err("corrupt LevelDB CURRENT file".to_string());
            }
            saw_current = true;
            continue;
        }
        if name == "LOCK" || name == "LOG" || name == "LOG.old" || name.starts_with("MANIFEST-") {
            continue;
        }
        saw_non_meta_file = true;
        if name.ends_with(".ldb") || name.ends_with(".sst") {
            ldb_files.push(path);
        } else if name.ends_with(".log") {
            log_files.push(path);
        }
    }

    if !saw_current && ldb_files.is_empty() && log_files.is_empty() && saw_non_meta_file {
        return Err("invalid Cherry Studio LevelDB directory".to_string());
    }

    ldb_files.sort();
    log_files.sort();

    let mut records: Vec<(Vec<u8>, u64, u8, Vec<u8>)> = Vec::new();
    for file in &ldb_files {
        let data = fs::read(file).map_err(|e| format!("failed reading LevelDB table: {e}"))?;
        parse_leveldb_sstable(&data, &mut records)?;
    }
    for file in &log_files {
        let data = fs::read(file).map_err(|e| format!("failed reading LevelDB log: {e}"))?;
        parse_leveldb_wal_log(&data, &mut records)?;
    }

    // Keep highest-sequence record matching `persist:cherry-studio`
    let mut best: Option<(u64, u8, Vec<u8>)> = None;
    for (key, seq, val_type, val) in records {
        let key_text = String::from_utf8_lossy(&key);
        if !key_text.contains("persist:cherry-studio") {
            continue;
        }
        if best
            .as_ref()
            .is_none_or(|(best_seq, _, _)| seq >= *best_seq)
        {
            best = Some((seq, val_type, val));
        }
    }

    let Some((_, val_type, raw_val)) = best else {
        return Ok(Vec::new());
    };
    if val_type != 1 {
        return Ok(Vec::new());
    }
    let Some(root) = parse_cherry_persisted_value(&raw_val) else {
        return Ok(Vec::new());
    };
    let llm_val = match root.get("llm") {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok(),
        Some(v @ Value::Object(_)) => Some(v.clone()),
        _ => None,
    };
    let Some(providers) = llm_val
        .as_ref()
        .and_then(|v| v.get("providers"))
        .and_then(Value::as_array)
    else {
        return Ok(Vec::new());
    };

    let mut out = Vec::new();
    for (idx, item) in providers.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let raw_id = json_value_to_trimmed_string(obj.get("id"));
        let source_provider_id = if raw_id.is_empty() {
            format!("provider-{}", idx + 1)
        } else {
            raw_id
        };
        let raw_name = json_value_to_trimmed_string(obj.get("name"));
        let raw_type = json_value_to_trimmed_string(obj.get("type").or_else(|| obj.get("id")));
        let base_url =
            json_value_to_trimmed_string(obj.get("apiHost").or_else(|| obj.get("baseUrl")));
        out.push(ProviderImportRawProvider {
            id: format!("{}:{source_provider_id}", def.id),
            source_id: def.id,
            source_name: def.name,
            name: if raw_name.is_empty() {
                source_provider_id.clone()
            } else {
                raw_name
            },
            source_provider_id,
            provider_type: raw_type,
            api_format: String::new(),
            api_key: json_value_to_trimmed_string(obj.get("apiKey")),
            base_url,
            models: normalize_import_models_array(obj.get("models")),
        });
    }
    Ok(out)
}

// --- Pure-Rust strict YAML/JSON subset parser for Hermes & OpenClaw configs ---

#[derive(Debug, Clone)]
struct YamlLine {
    indent: usize,
    text: String,
}

fn strip_yaml_comment(line: &str) -> Result<String, String> {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let chars: Vec<char> = line.chars().collect();
    for (i, &ch) in chars.iter().enumerate() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            // An escaped `''` closes and reopens the string, leaving it open.
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            '#' if i == 0 || chars[i - 1].is_whitespace() => {
                return Ok(chars[..i].iter().collect::<String>().trim_end().to_string());
            }
            _ => {}
        }
    }
    if in_single || in_double {
        return Err("unterminated quoted string in YAML".to_string());
    }
    Ok(line.trim_end().to_string())
}

fn split_yaml_key_value(text: &str) -> Option<(String, String)> {
    let chars: Vec<char> = text.chars().collect();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        if in_single {
            if ch == '\'' {
                if i + 1 < chars.len() && chars[i + 1] == '\'' {
                    i += 2;
                    continue;
                }
                in_single = false;
            }
            i += 1;
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            '[' | '{' => depth += 1,
            ']' | '}' => depth = depth.saturating_sub(1),
            ':' if depth == 0 => {
                let next_is_sep = i + 1 == chars.len() || chars[i + 1].is_whitespace();
                if next_is_sep {
                    let raw_key: String = chars[..i].iter().collect();
                    let key = unquote_yaml_key(raw_key.trim())?;
                    if key.is_empty() {
                        return None;
                    }
                    let val: String = chars[i + 1..].iter().collect();
                    return Some((key, val.trim().to_string()));
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn unquote_yaml_key(raw: &str) -> Option<String> {
    if raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2 {
        serde_json::from_str::<String>(raw).ok()
    } else if raw.starts_with('\'') && raw.ends_with('\'') && raw.len() >= 2 {
        Some(raw[1..raw.len() - 1].replace("''", "'"))
    } else {
        Some(raw.to_string())
    }
}

fn split_yaml_flow_items(inner: &str) -> Result<Vec<String>, String> {
    let mut items = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut depth = 0usize;
    let chars: Vec<char> = inner.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if in_double {
            current.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        if in_single {
            current.push(ch);
            if ch == '\'' {
                if i + 1 < chars.len() && chars[i + 1] == '\'' {
                    current.push('\'');
                    i += 2;
                    continue;
                }
                in_single = false;
            }
            i += 1;
            continue;
        }
        match ch {
            '"' => {
                in_double = true;
                current.push(ch);
            }
            '\'' => {
                in_single = true;
                current.push(ch);
            }
            '[' | '{' => {
                depth += 1;
                current.push(ch);
            }
            ']' | '}' => {
                if depth == 0 {
                    return Err("unmatched closing bracket in YAML flow collection".to_string());
                }
                depth -= 1;
                current.push(ch);
            }
            ',' if depth == 0 => {
                items.push(current.trim().to_string());
                current.clear();
            }
            _ => current.push(ch),
        }
        i += 1;
    }
    if in_single || in_double || depth != 0 {
        return Err("unterminated YAML flow collection".to_string());
    }
    let tail = current.trim().to_string();
    if !tail.is_empty() {
        items.push(tail);
    }
    Ok(items)
}

fn parse_yaml_scalar_or_flow(raw: &str) -> Result<Value, String> {
    let s = raw.trim();
    if s.is_empty() || s == "null" || s == "~" || s == "Null" || s == "NULL" {
        return Ok(Value::Null);
    }
    if s.starts_with('[') {
        if !s.ends_with(']') {
            return Err("unterminated YAML flow sequence".to_string());
        }
        let inner = s[1..s.len() - 1].trim();
        if inner.is_empty() {
            return Ok(Value::Array(Vec::new()));
        }
        let parts = split_yaml_flow_items(inner)?;
        let mut arr = Vec::with_capacity(parts.len());
        for part in parts {
            arr.push(parse_yaml_scalar_or_flow(&part)?);
        }
        return Ok(Value::Array(arr));
    }
    if s.starts_with('{') {
        if !s.ends_with('}') {
            return Err("unterminated YAML flow mapping".to_string());
        }
        let inner = s[1..s.len() - 1].trim();
        if inner.is_empty() {
            return Ok(Value::Object(Map::new()));
        }
        let parts = split_yaml_flow_items(inner)?;
        let mut map = Map::new();
        for part in parts {
            let Some((k, v)) = split_yaml_key_value(&part) else {
                return Err("invalid entry in YAML flow mapping".to_string());
            };
            map.insert(k, parse_yaml_scalar_or_flow(&v)?);
        }
        return Ok(Value::Object(map));
    }
    if s.starts_with('"') {
        return serde_json::from_str::<String>(s)
            .map(Value::String)
            .map_err(|_| "invalid double-quoted YAML string".to_string());
    }
    if s.starts_with('\'') {
        if s.len() < 2 || !s.ends_with('\'') {
            return Err("unterminated single-quoted YAML string".to_string());
        }
        return Ok(Value::String(s[1..s.len() - 1].replace("''", "'")));
    }
    if matches!(s, "true" | "True" | "TRUE") {
        return Ok(Value::Bool(true));
    }
    if matches!(s, "false" | "False" | "FALSE") {
        return Ok(Value::Bool(false));
    }
    if let Ok(n) = s.parse::<i64>() {
        return Ok(json!(n));
    }
    if let Ok(f) = s.parse::<f64>()
        && f.is_finite()
    {
        return Ok(json!(f));
    }
    Ok(Value::String(s.to_string()))
}

fn is_yaml_seq_item(text: &str) -> bool {
    text == "-" || text.starts_with("- ")
}

fn parse_yaml_map_entry_value(
    lines: &[YamlLine],
    idx: &mut usize,
    map_indent: usize,
    val_rest: &str,
) -> Result<Value, String> {
    if !val_rest.is_empty() {
        return parse_yaml_scalar_or_flow(val_rest);
    }
    if *idx < lines.len() {
        let next = &lines[*idx];
        if next.indent > map_indent || (next.indent == map_indent && is_yaml_seq_item(&next.text)) {
            return parse_yaml_node(lines, idx);
        }
    }
    Ok(Value::Null)
}

fn parse_yaml_node(lines: &[YamlLine], idx: &mut usize) -> Result<Value, String> {
    let base_indent = lines[*idx].indent;
    if is_yaml_seq_item(&lines[*idx].text) {
        let mut items = Vec::new();
        while *idx < lines.len()
            && lines[*idx].indent == base_indent
            && is_yaml_seq_item(&lines[*idx].text)
        {
            let raw = lines[*idx].text.clone();
            let after_dash = raw.strip_prefix('-').unwrap_or("");
            let ws_after_dash = after_dash.chars().take_while(|c| *c == ' ').count();
            let inline = after_dash[ws_after_dash..].trim();
            let inline_col = base_indent + 1 + ws_after_dash;
            *idx += 1;

            if inline.is_empty() {
                if *idx < lines.len() && lines[*idx].indent > base_indent {
                    items.push(parse_yaml_node(lines, idx)?);
                } else {
                    items.push(Value::Null);
                }
            } else if !inline.starts_with('{')
                && !inline.starts_with('[')
                && split_yaml_key_value(inline).is_some()
            {
                let (first_key, first_val_rest) = split_yaml_key_value(inline).unwrap();
                let mut map = Map::new();
                let first_val =
                    parse_yaml_map_entry_value(lines, idx, inline_col, &first_val_rest)?;
                map.insert(first_key, first_val);

                while *idx < lines.len() && lines[*idx].indent == inline_col {
                    if is_yaml_seq_item(&lines[*idx].text) {
                        break;
                    }
                    let line_text = lines[*idx].text.clone();
                    let Some((k, v_rest)) = split_yaml_key_value(&line_text) else {
                        return Err("invalid YAML mapping entry in sequence item".to_string());
                    };
                    *idx += 1;
                    let v = parse_yaml_map_entry_value(lines, idx, inline_col, &v_rest)?;
                    map.insert(k, v);
                }
                items.push(Value::Object(map));
            } else {
                items.push(parse_yaml_scalar_or_flow(inline)?);
            }
        }
        return Ok(Value::Array(items));
    }

    let mut map = Map::new();
    while *idx < lines.len() && lines[*idx].indent == base_indent {
        if is_yaml_seq_item(&lines[*idx].text) {
            break;
        }
        let line_text = lines[*idx].text.clone();
        let Some((k, v_rest)) = split_yaml_key_value(&line_text) else {
            return Err("invalid YAML mapping line".to_string());
        };
        *idx += 1;
        let v = parse_yaml_map_entry_value(lines, idx, base_indent, &v_rest)?;
        map.insert(k, v);
    }
    Ok(Value::Object(map))
}

fn parse_simple_yaml(raw: &str) -> Result<Value, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Value::Null);
    }
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        return serde_json::from_str::<Value>(trimmed)
            .map_err(|e| format!("invalid JSON/YAML document: {e}"));
    }

    let mut lines = Vec::new();
    for raw_line in raw.lines() {
        let without_cr = raw_line.trim_end_matches('\r');
        let leading_ws: String = without_cr
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        let rest = &without_cr[leading_ws.len()..];
        if rest.trim().is_empty() || rest.trim_start().starts_with('#') {
            continue;
        }
        if leading_ws.contains('\t') {
            return Err("tab indentation is not allowed in YAML".to_string());
        }
        let cleaned = strip_yaml_comment(rest)?;
        let cleaned_trimmed = cleaned.trim();
        if cleaned_trimmed.is_empty() || cleaned_trimmed == "---" || cleaned_trimmed == "..." {
            continue;
        }
        lines.push(YamlLine {
            indent: leading_ws.len(),
            text: cleaned_trimmed.to_string(),
        });
    }

    if lines.is_empty() {
        return Ok(Value::Null);
    }
    let mut idx = 0usize;
    let value = parse_yaml_node(&lines, &mut idx)?;
    if idx < lines.len() {
        return Err("unexpected trailing content or invalid indentation in YAML".to_string());
    }
    Ok(value)
}

fn read_yaml_providers_list(
    def: &ProviderImportSourceDef,
    providers: &[Value],
) -> Vec<ProviderImportRawProvider> {
    let mut out = Vec::new();
    for (idx, item) in providers.iter().enumerate() {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let raw_id = json_value_to_trimmed_string(obj.get("id"));
        let source_provider_id = if raw_id.is_empty() {
            format!("provider-{}", idx + 1)
        } else {
            raw_id
        };
        let raw_name = json_value_to_trimmed_string(obj.get("name"));
        let api_key =
            json_value_to_trimmed_string(obj.get("apiKey").or_else(|| obj.get("api_key")));
        let base_url = json_value_to_trimmed_string(
            obj.get("apiHost")
                .or_else(|| obj.get("baseUrl"))
                .or_else(|| obj.get("base_url")),
        );
        out.push(ProviderImportRawProvider {
            id: format!("{}:{source_provider_id}", def.id),
            source_id: def.id,
            source_name: def.name,
            name: if raw_name.is_empty() {
                source_provider_id.clone()
            } else {
                raw_name
            },
            source_provider_id,
            provider_type: json_value_to_trimmed_string(obj.get("type")),
            api_format: String::new(),
            api_key,
            base_url,
            models: normalize_import_models_array(obj.get("models")),
        });
    }
    out
}

fn read_hermes_providers(
    def: &ProviderImportSourceDef,
    config_path: &Path,
) -> Result<Vec<ProviderImportRawProvider>, String> {
    let content = fs::read_to_string(config_path)
        .map_err(|e| format!("failed reading Hermes config: {e}"))?;
    let parsed = parse_simple_yaml(&content)?;
    if parsed.is_null() {
        return Ok(Vec::new());
    }
    if !parsed.is_object() {
        return Err("Hermes config root must be a mapping".to_string());
    }
    let providers = parsed
        .pointer("/llm/providers")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    Ok(read_yaml_providers_list(def, providers))
}

fn read_openclaw_providers(
    def: &ProviderImportSourceDef,
    config_path: &Path,
) -> Result<Vec<ProviderImportRawProvider>, String> {
    let content = fs::read_to_string(config_path)
        .map_err(|e| format!("failed reading OpenClaw config: {e}"))?;
    let parsed = parse_simple_yaml(&content)?;
    if parsed.is_null() {
        return Ok(Vec::new());
    }
    if !parsed.is_object() {
        return Err("OpenClaw config root must be a mapping".to_string());
    }
    let providers = parsed
        .get("providers")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    Ok(read_yaml_providers_list(def, providers))
}

fn read_import_source_providers(
    def: &ProviderImportSourceDef,
    source_path: &Path,
) -> Result<Vec<ProviderImportRawProvider>, String> {
    match def.id {
        "alma" => read_alma_providers(def, source_path),
        "cherry-studio" => read_cherry_studio_providers(def, source_path),
        "hermes" => read_hermes_providers(def, source_path),
        "openclaw" => read_openclaw_providers(def, source_path),
        "cc-switch" => read_cc_switch_providers(def, source_path),
        other => Err(format!("unknown provider import source: {other}")),
    }
}

fn same_http_origin(left: &str, right: &str) -> bool {
    match (Url::parse(left.trim()), Url::parse(right.trim())) {
        (Ok(a), Ok(b)) => matches!(a.scheme(), "http" | "https") && a.origin() == b.origin(),
        _ => false,
    }
}

fn import_custom_fingerprint(base_url: &str, api_key: &str) -> String {
    let u = normalize_import_url(base_url);
    let k = api_key.trim();
    if u.is_empty() || k.is_empty() {
        String::new()
    } else {
        format!("{u}::{k}")
    }
}

fn build_custom_provider_base_id(raw: &ProviderImportRawProvider) -> String {
    let seed = if raw.source_provider_id.trim().is_empty() {
        raw.name.as_str()
    } else {
        raw.source_provider_id.as_str()
    };
    let clean: String = normalize_import_token(seed)
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let suffix = if clean.is_empty() { "provider" } else { &clean };
    format!("{}_{suffix}", source_prefix(raw.source_id))
}

fn build_unique_provider_id(base_id: &str, existing_ids: &HashSet<String>) -> String {
    if !existing_ids.contains(base_id) {
        return base_id.to_string();
    }
    let mut index = 2usize;
    loop {
        let candidate = format!("{base_id}-{index}");
        if !existing_ids.contains(&candidate) {
            return candidate;
        }
        index += 1;
    }
}

fn resolve_builtin_import_mode(
    raw: &ProviderImportRawProvider,
    target: &ProviderRecord,
    source_type: &str,
) -> ProviderImportApplyMode {
    if raw.source_id != "cc-switch" {
        return ProviderImportApplyMode::Full;
    }
    if source_type == "anthropic" && target.api_type != "anthropic" {
        return ProviderImportApplyMode::CredentialsOnly;
    }
    if source_type == "gemini" && target.api_type != "gemini" {
        return ProviderImportApplyMode::CredentialsOnly;
    }
    if source_type == "openai-responses" && target.api_type != "openai-responses" {
        return ProviderImportApplyMode::CredentialsOnly;
    }
    ProviderImportApplyMode::Full
}

fn has_required_import_credentials(
    raw: &ProviderImportRawProvider,
    mapping: &ProviderImportMapping,
) -> bool {
    match mapping.target_kind {
        ProviderImportTargetKind::Unsupported => false,
        ProviderImportTargetKind::Custom => {
            !raw.api_key.trim().is_empty() && has_http_base_url(&raw.base_url)
        }
        ProviderImportTargetKind::Builtin => !raw.api_key.trim().is_empty(),
    }
}

// ============================================================================
// P02: ModelScope MCP Servers Sync
// ============================================================================

const MODELSCOPE_MCP_DEFAULT_ENDPOINT: &str =
    "https://www.modelscope.cn/openapi/v1/mcp/servers/operational";
const MODELSCOPE_MCP_EMOJIS: &[&str] = &[
    "🔧", "⚡", "🚀", "🔨", "⚙️", "🛠️", "🔥", "💡", "⭐", "🎯", "🎨", "🔮", "💎", "🎪", "🎭", "🔬",
    "📱", "💻", "🖥️", "⌨️", "🖱️", "📡", "📣", "🔔", "📻", "📷", "🔍", "💰", "🎮", "📝", "📊", "📦",
    "✉️", "🗞️", "🔖",
];

fn deterministic_modelscope_emoji(seed: &str) -> &'static str {
    let digest = Sha256::digest(seed.as_bytes());
    let idx = (digest[0] as usize) % MODELSCOPE_MCP_EMOJIS.len();
    MODELSCOPE_MCP_EMOJIS[idx]
}

fn compute_mcp_binding_hash_local(cfg: &Value) -> String {
    let server_type = cfg.get("type").and_then(Value::as_str).unwrap_or("stdio");
    let base_url = cfg.get("baseUrl").and_then(Value::as_str).unwrap_or("");
    let command = cfg.get("command").and_then(Value::as_str).unwrap_or("");
    let args = cfg.get("args").map(|a| a.to_string()).unwrap_or_default();
    let auth_mode = cfg
        .pointer("/authorization/mode")
        .and_then(Value::as_str)
        .unwrap_or("none");
    let issuer = cfg
        .pointer("/authorization/authorizationServerIssuer")
        .and_then(Value::as_str)
        .unwrap_or("");
    let client_id = cfg
        .pointer("/authorization/clientId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let raw = format!("{server_type}|{base_url}|{command}|{args}|{auth_mode}|{issuer}|{client_id}");
    Sha256::digest(raw.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn is_plugin_owned_mcp_entry(cfg: &Value) -> bool {
    cfg.get("ownerPluginId")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
        || cfg
            .get("pluginId")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
        || cfg
            .get("source")
            .and_then(Value::as_str)
            .is_some_and(|s| s.eq_ignore_ascii_case("plugin"))
        || cfg
            .get("managedByPlugin")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        || cfg
            .pointer("/env/DEEPCHAT_PLUGIN_ID")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
}

fn resolve_modelscope_mcp_endpoint(
    provider: &ProviderRecord,
    endpoint_override: Option<&str>,
) -> Result<String, String> {
    if let Some(ov) = endpoint_override.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(ov.trim_end_matches('/').to_string());
    }
    if let Ok(env_ep) = std::env::var("DEEPCHAT_MODELSCOPE_MCP_ENDPOINT") {
        let trimmed = env_ep.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.trim_end_matches('/').to_string());
        }
    }
    if let Some(extra_ep) = provider
        .extra
        .get("mcpSyncEndpoint")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Ok(extra_ep.trim_end_matches('/').to_string());
    }

    let base = provider.base_url.trim();
    if base.is_empty() {
        return Ok(MODELSCOPE_MCP_DEFAULT_ENDPOINT.to_string());
    }
    let parsed = Url::parse(base).map_err(|_| format!("Invalid ModelScope base URL: {base}"))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(format!("Invalid ModelScope base URL: {base}"));
    }
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    if host == "api-inference.modelscope.cn" {
        return Ok(MODELSCOPE_MCP_DEFAULT_ENDPOINT.to_string());
    }
    let trimmed = base.trim_end_matches('/');
    let path = parsed.path().trim_end_matches('/');
    if path.contains("/mcp/servers") {
        return Ok(trimmed.to_string());
    }
    if path.ends_with("/openapi/v1") {
        return Ok(format!("{trimmed}/mcp/servers/operational"));
    }
    if path.is_empty() || path == "/v1" {
        return Ok(format!(
            "{}/openapi/v1/mcp/servers/operational",
            parsed.origin().ascii_serialization()
        ));
    }
    Ok(format!("{trimmed}/openapi/v1/mcp/servers/operational"))
}

impl ProviderCatalogService {
    fn prune_import_sessions_locked(sessions: &mut HashMap<String, ProviderImportScanSession>) {
        let now = now_ms();
        sessions
            .retain(|_, s| now.saturating_sub(s.created_at_ms) <= PROVIDER_IMPORT_SESSION_TTL_MS);
        while sessions.len() >= PROVIDER_IMPORT_MAX_SESSIONS {
            let oldest_id = sessions
                .iter()
                .min_by_key(|(_, s)| s.created_at_ms)
                .map(|(k, _)| k.clone());
            if let Some(id) = oldest_id {
                sessions.remove(&id);
            } else {
                break;
            }
        }
    }

    fn map_import_provider(
        &self,
        raw: &ProviderImportRawProvider,
        existing_providers: &[ProviderRecord],
        explicit_target_api_type: Option<&str>,
    ) -> ProviderImportMapping {
        let by_id: HashMap<String, &ProviderRecord> = existing_providers
            .iter()
            .map(|p| (p.id.to_ascii_lowercase(), p))
            .collect();
        let source_id_tok = normalize_import_token(&raw.source_provider_id);
        let source_name_tok = normalize_import_name(&raw.name);
        let source_type_raw = if raw.api_format.trim().is_empty() {
            raw.provider_type.as_str()
        } else {
            raw.api_format.as_str()
        };
        let source_type = normalize_import_source_api_type(source_type_raw);
        let base_url_lower = raw.base_url.to_ascii_lowercase();

        let matched_id: Option<String> = detect_provider_id_from_base_url(&base_url_lower)
            .map(String::from)
            .or_else(|| {
                by_id
                    .contains_key(&source_id_tok)
                    .then(|| source_id_tok.clone())
            })
            .or_else(|| resolve_provider_id_alias(&source_id_tok).map(String::from))
            .or_else(|| {
                by_id
                    .contains_key(&source_name_tok)
                    .then(|| source_name_tok.clone())
            })
            .or_else(|| resolve_provider_id_alias(&source_name_tok).map(String::from));

        if let Some(pid) = matched_id
            && let Some(target) = by_id.get(&pid)
        {
            return ProviderImportMapping {
                target_kind: ProviderImportTargetKind::Builtin,
                target_provider_id: target.id.clone(),
                target_provider_name: target.name.clone(),
                target_api_type: target.api_type.clone(),
                import_mode: resolve_builtin_import_mode(raw, target, &source_type),
            };
        }

        if (source_type == "openai-completions" || source_type == "openai-responses")
            && (is_openai_name(&raw.source_provider_id) || is_openai_name(&raw.name))
            && let Some(target) = by_id.get("openai")
        {
            return ProviderImportMapping {
                target_kind: ProviderImportTargetKind::Builtin,
                target_provider_id: target.id.clone(),
                target_provider_name: target.name.clone(),
                target_api_type: target.api_type.clone(),
                import_mode: resolve_builtin_import_mode(raw, target, &source_type),
            };
        }

        if PROVIDER_IMPORT_OPENAI_COMPATIBLE_TYPES.contains(&source_type.as_str()) {
            return ProviderImportMapping {
                target_kind: ProviderImportTargetKind::Custom,
                target_provider_id: build_custom_provider_base_id(raw),
                target_provider_name: raw.name.clone(),
                target_api_type: resolve_custom_import_api_type(
                    explicit_target_api_type,
                    &source_type,
                ),
                import_mode: ProviderImportApplyMode::Full,
            };
        }

        if raw.source_id == "cc-switch" && source_type == "aws-bedrock" {
            return ProviderImportMapping {
                target_kind: ProviderImportTargetKind::Unsupported,
                target_provider_id: String::new(),
                target_provider_name: raw.name.clone(),
                target_api_type: String::new(),
                import_mode: ProviderImportApplyMode::Full,
            };
        }

        if !raw.api_key.trim().is_empty() && has_http_base_url(&raw.base_url) {
            return ProviderImportMapping {
                target_kind: ProviderImportTargetKind::Custom,
                target_provider_id: build_custom_provider_base_id(raw),
                target_provider_name: raw.name.clone(),
                target_api_type: resolve_custom_import_api_type(
                    explicit_target_api_type,
                    &source_type,
                ),
                import_mode: ProviderImportApplyMode::Full,
            };
        }

        ProviderImportMapping {
            target_kind: ProviderImportTargetKind::Unsupported,
            target_provider_id: String::new(),
            target_provider_name: raw.name.clone(),
            target_api_type: String::new(),
            import_mode: ProviderImportApplyMode::Full,
        }
    }

    fn is_import_target_configured(
        &self,
        raw: &ProviderImportRawProvider,
        mapping: &ProviderImportMapping,
        existing_providers: &[ProviderRecord],
    ) -> bool {
        match mapping.target_kind {
            ProviderImportTargetKind::Builtin => {
                let Some(current) = existing_providers
                    .iter()
                    .find(|p| p.id == mapping.target_provider_id)
                else {
                    return false;
                };
                if !current.api_key.trim().is_empty()
                    || !self.resolve_provider_secret(current).trim().is_empty()
                {
                    return true;
                }
                if current
                    .extra
                    .get("oauthToken")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty())
                    || current
                        .extra
                        .get("copilotClientId")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.trim().is_empty())
                    || current
                        .extra
                        .get("credential")
                        .is_some_and(|v| !v.is_null())
                {
                    return true;
                }
                let default_url = BUILTIN_PROVIDER_PRESETS
                    .iter()
                    .find(|p| p.id == mapping.target_provider_id)
                    .map(|p| p.base_url)
                    .unwrap_or("");
                normalize_import_url(&current.base_url) != normalize_import_url(default_url)
            }
            ProviderImportTargetKind::Custom => {
                let fp = import_custom_fingerprint(&raw.base_url, &raw.api_key);
                !fp.is_empty()
                    && existing_providers.iter().any(|p| {
                        p.custom && import_custom_fingerprint(&p.base_url, &p.api_key) == fp
                    })
            }
            ProviderImportTargetKind::Unsupported => false,
        }
    }

    fn build_import_preview_json(
        &self,
        raw: &ProviderImportRawProvider,
        existing_providers: &[ProviderRecord],
    ) -> (Value, ProviderImportTargetKind, bool, bool) {
        let mapping = self.map_import_provider(raw, existing_providers, None);
        let configured = self.is_import_target_configured(raw, &mapping, existing_providers);
        let has_creds = has_required_import_credentials(raw, &mapping);
        let can_select_custom = mapping.target_kind == ProviderImportTargetKind::Custom
            && !raw.base_url.trim().is_empty();
        let selectable = mapping.target_kind != ProviderImportTargetKind::Unsupported
            && (has_creds || can_select_custom);
        let default_selected = has_creds && !configured;

        let mut warnings: Vec<&'static str> = Vec::new();
        if configured {
            warnings.push("already_configured");
        }
        if !has_creds && mapping.target_kind != ProviderImportTargetKind::Unsupported {
            warnings.push("missing_api_key");
        }
        if mapping.target_kind == ProviderImportTargetKind::Unsupported {
            warnings.push("unsupported_provider");
        }
        if mapping.import_mode == ProviderImportApplyMode::CredentialsOnly {
            warnings.push("credential_only_import");
        }

        let source_type = if raw.api_format.trim().is_empty() {
            raw.provider_type.clone()
        } else {
            raw.api_format.clone()
        };
        let model_preview: Vec<String> = raw
            .models
            .iter()
            .take(3)
            .map(|m| {
                if m.name.is_empty() {
                    m.id.clone()
                } else {
                    m.name.clone()
                }
            })
            .collect();

        let preview = json!({
            "id": raw.id,
            "sourceId": raw.source_id,
            "sourceName": raw.source_name,
            "sourceProviderId": raw.source_provider_id,
            "name": raw.name,
            "sourceType": source_type,
            "targetKind": mapping.target_kind.as_str(),
            "targetProviderId": mapping.target_provider_id,
            "targetProviderName": mapping.target_provider_name,
            "targetApiType": mapping.target_api_type,
            "apiKeyMasked": mask_import_api_key(&raw.api_key),
            "baseUrl": raw.base_url,
            "modelCount": raw.models.len(),
            "modelPreview": model_preview,
            "configured": configured,
            "selectable": selectable,
            "defaultSelected": default_selected,
            "warnings": warnings,
        });
        (preview, mapping.target_kind, selectable, default_selected)
    }

    pub fn scan_provider_imports(&self, input: &Value) -> Result<Value, String> {
        let env = ProviderImportEnv::from_input_or_process_env(input);
        self.scan_provider_imports_with_env(&env)
    }

    fn scan_provider_imports_with_env(&self, env: &ProviderImportEnv) -> Result<Value, String> {
        let existing_providers = self.list_providers_raw()?;
        let session_id = uuid::Uuid::new_v4().to_string();

        if !env.is_supported_platform() {
            let sources: Vec<Value> = PROVIDER_IMPORT_SOURCES
                .iter()
                .map(|def| {
                    json!({
                        "id": def.id,
                        "name": def.name,
                        "status": "unsupported_platform",
                        "configPath": build_unix_display_path(def.unix_relative_path),
                        "providerCount": 0,
                        "selectable": false,
                        "defaultSelected": false,
                        "message": "Provider import is not supported on this platform",
                    })
                })
                .collect();
            if let Ok(mut guard) = self.import_sessions.write() {
                Self::prune_import_sessions_locked(&mut guard);
                guard.insert(
                    session_id.clone(),
                    ProviderImportScanSession {
                        created_at_ms: now_ms(),
                        raw_providers: Vec::new(),
                    },
                );
            }
            return Ok(json!({
                "sessionId": session_id,
                "sourceOrder": PROVIDER_IMPORT_SOURCE_IDS,
                "sources": sources,
                "providers": [],
            }));
        }

        let mut sources_json = Vec::with_capacity(PROVIDER_IMPORT_SOURCES.len());
        let mut all_raw_providers: Vec<ProviderImportRawProvider> = Vec::new();
        let mut all_previews: Vec<Value> = Vec::new();

        for def in &PROVIDER_IMPORT_SOURCES {
            let resolved = resolve_import_source_path(env, def);
            let Some(source_path) = resolved.source_path.filter(|p| p.exists()) else {
                sources_json.push(json!({
                    "id": def.id,
                    "name": def.name,
                    "status": "not_found",
                    "configPath": resolved.display_path,
                    "providerCount": 0,
                    "selectable": false,
                    "defaultSelected": false,
                }));
                continue;
            };

            match read_import_source_providers(def, &source_path) {
                Ok(readable) => {
                    let mut source_raw = Vec::new();
                    let mut source_previews = Vec::new();
                    let mut any_selectable = false;
                    let mut any_default_selected = false;

                    for raw in readable {
                        if !is_importable_api_key(&raw.api_key) {
                            continue;
                        }
                        let (preview, target_kind, selectable, default_selected) =
                            self.build_import_preview_json(&raw, &existing_providers);
                        if raw.source_id == "cc-switch"
                            && target_kind == ProviderImportTargetKind::Unsupported
                        {
                            continue;
                        }
                        any_selectable |= selectable;
                        any_default_selected |= default_selected;
                        source_raw.push(raw);
                        source_previews.push(preview);
                    }

                    sources_json.push(json!({
                        "id": def.id,
                        "name": def.name,
                        "status": "found",
                        "configPath": resolved.display_path,
                        "providerCount": source_raw.len(),
                        "selectable": any_selectable,
                        "defaultSelected": any_default_selected,
                    }));
                    all_raw_providers.extend(source_raw);
                    all_previews.extend(source_previews);
                }
                Err(_) => {
                    sources_json.push(json!({
                        "id": def.id,
                        "name": def.name,
                        "status": "error",
                        "configPath": resolved.display_path,
                        "providerCount": 0,
                        "selectable": false,
                        "defaultSelected": false,
                        "message": "Failed to read provider config",
                    }));
                }
            }
        }

        if let Ok(mut guard) = self.import_sessions.write() {
            Self::prune_import_sessions_locked(&mut guard);
            guard.insert(
                session_id.clone(),
                ProviderImportScanSession {
                    created_at_ms: now_ms(),
                    raw_providers: all_raw_providers,
                },
            );
        }

        Ok(json!({
            "sessionId": session_id,
            "sourceOrder": PROVIDER_IMPORT_SOURCE_IDS,
            "sources": sources_json,
            "providers": all_previews,
        }))
    }

    pub fn apply_provider_imports(&self, input: &Value) -> Result<Value, String> {
        let session_id = input
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if session_id.is_empty() {
            return Err("Provider import scan sessionId is required".to_string());
        }

        let conflict_policy = input
            .get("conflictPolicy")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("overwrite");
        if !matches!(conflict_policy, "overwrite" | "skip" | "merge") {
            return Err(format!(
                "Unsupported provider import conflictPolicy: {conflict_policy}"
            ));
        }

        let session = {
            let mut guard = self
                .import_sessions
                .write()
                .map_err(|_| "provider import session lock poisoned".to_string())?;
            Self::prune_import_sessions_locked(&mut guard);
            guard.get(session_id).cloned()
        }
        .ok_or_else(|| {
            "Provider import scan session not found or expired; please scan again".to_string()
        })?;

        let selections_arr = input
            .get("selections")
            .and_then(Value::as_array)
            .ok_or_else(|| "Provider import selections array is required".to_string())?;

        let mut selected_by_source: HashMap<String, HashSet<String>> = HashMap::new();
        let mut options_by_provider_id: HashMap<String, String> = HashMap::new();

        for sel in selections_arr {
            let Some(sel_obj) = sel.as_object() else {
                return Err("Invalid provider import selection entry".to_string());
            };
            let source_id = sel_obj
                .get("sourceId")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if !PROVIDER_IMPORT_SOURCE_IDS.contains(&source_id) {
                return Err(format!("Unsupported provider import source: {source_id}"));
            }
            let provider_ids = sel_obj
                .get("providerIds")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    format!("Selection for source '{source_id}' is missing providerIds")
                })?;

            let entry = selected_by_source.entry(source_id.to_string()).or_default();
            for pid_val in provider_ids {
                let pid = pid_val.as_str().map(str::trim).unwrap_or("");
                if pid.is_empty() {
                    return Err("Selected providerId must not be empty".to_string());
                }
                let exists_in_scan = session
                    .raw_providers
                    .iter()
                    .any(|p| p.source_id == source_id && p.id == pid);
                if !exists_in_scan {
                    return Err(format!(
                        "Selected provider '{pid}' not found in scan session for source '{source_id}'"
                    ));
                }
                entry.insert(pid.to_string());
            }

            if let Some(opts_obj) = sel_obj.get("providerOptions").and_then(Value::as_object) {
                for (pid, opt_val) in opts_obj {
                    if let Some(api_type) = opt_val
                        .get("targetApiType")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        if !PROVIDER_IMPORT_CUSTOM_API_TYPES.contains(&api_type) {
                            return Err(format!(
                                "Unsupported custom provider targetApiType: {api_type}"
                            ));
                        }
                        options_by_provider_id.insert(pid.clone(), api_type.to_string());
                    }
                }
            }
        }

        let mut selected_providers: Vec<ProviderImportRawProvider> = Vec::new();
        for source_id in PROVIDER_IMPORT_SOURCE_IDS {
            let Some(wanted) = selected_by_source.get(source_id) else {
                continue;
            };
            if wanted.is_empty() {
                continue;
            }
            for raw in &session.raw_providers {
                if raw.source_id == source_id && wanted.contains(&raw.id) {
                    selected_providers.push(raw.clone());
                }
            }
        }

        if selected_providers.is_empty() {
            return Err("No providers selected for import".to_string());
        }

        let existing_providers = self.list_providers_raw()?;
        let mut reserved_ids: HashSet<String> =
            existing_providers.iter().map(|p| p.id.clone()).collect();
        let mut planned_custom_fingerprints: HashMap<String, String> = HashMap::new();
        let mut planned_by_target: HashMap<String, ProviderImportPlannedProvider> = HashMap::new();
        let mut planned_order: Vec<String> = Vec::new();
        let mut result_by_id: HashMap<String, Value> = HashMap::new();

        let make_result_item = |raw: &ProviderImportRawProvider,
                                mapping: &ProviderImportMapping,
                                target_provider_id: &str,
                                status: &str,
                                model_count: usize,
                                message: Option<&str>|
         -> Value {
            let target_name = if mapping.target_kind == ProviderImportTargetKind::Custom {
                raw.name.as_str()
            } else {
                mapping.target_provider_name.as_str()
            };
            let mut item = json!({
                "id": raw.id,
                "sourceId": raw.source_id,
                "sourceName": raw.source_name,
                "sourceProviderId": raw.source_provider_id,
                "name": raw.name,
                "targetKind": mapping.target_kind.as_str(),
                "targetProviderId": target_provider_id,
                "targetProviderName": target_name,
                "status": status,
                "modelCount": model_count,
            });
            if let Some(msg) = message {
                item["message"] = json!(msg);
            }
            item
        };

        for raw in &selected_providers {
            let explicit_api = options_by_provider_id.get(&raw.id).map(String::as_str);
            let mapping = self.map_import_provider(raw, &existing_providers, explicit_api);
            if mapping.target_kind == ProviderImportTargetKind::Unsupported
                || !has_required_import_credentials(raw, &mapping)
            {
                result_by_id.insert(
                    raw.id.clone(),
                    make_result_item(
                        raw,
                        &mapping,
                        &mapping.target_provider_id,
                        "skipped",
                        0,
                        Some("Unsupported provider or missing required credentials"),
                    ),
                );
                continue;
            }

            let target_provider_id = if mapping.target_kind == ProviderImportTargetKind::Custom {
                let fp = import_custom_fingerprint(&raw.base_url, &raw.api_key);
                if let Some(existing_match) = existing_providers.iter().find(|p| {
                    p.custom
                        && !fp.is_empty()
                        && import_custom_fingerprint(&p.base_url, &p.api_key) == fp
                }) {
                    existing_match.id.clone()
                } else if let Some(planned_id) = planned_custom_fingerprints.get(&fp) {
                    planned_id.clone()
                } else {
                    let unique =
                        build_unique_provider_id(&mapping.target_provider_id, &reserved_ids);
                    reserved_ids.insert(unique.clone());
                    if !fp.is_empty() {
                        planned_custom_fingerprints.insert(fp, unique.clone());
                    }
                    unique
                }
            } else {
                mapping.target_provider_id.clone()
            };

            let current = existing_providers
                .iter()
                .find(|p| p.id == target_provider_id);
            let already_configured =
                self.is_import_target_configured(raw, &mapping, &existing_providers);

            if conflict_policy == "skip" && already_configured {
                result_by_id.insert(
                    raw.id.clone(),
                    make_result_item(
                        raw,
                        &mapping,
                        &target_provider_id,
                        "skipped",
                        0,
                        Some("Already configured"),
                    ),
                );
                continue;
            }

            let (final_name, final_api_type, final_api_key, final_base_url, final_custom) =
                if let Some(cur) = current {
                    let next_key = if conflict_policy == "merge" && !cur.api_key.trim().is_empty() {
                        cur.api_key.clone()
                    } else {
                        raw.api_key.clone()
                    };
                    let next_base_url = if mapping.import_mode
                        == ProviderImportApplyMode::CredentialsOnly
                        || (conflict_policy == "merge" && !cur.base_url.trim().is_empty())
                        || raw.base_url.trim().is_empty()
                    {
                        cur.base_url.clone()
                    } else {
                        raw.base_url.clone()
                    };
                    if mapping.target_kind == ProviderImportTargetKind::Custom {
                        (
                            raw.name.clone(),
                            mapping.target_api_type.clone(),
                            next_key,
                            next_base_url,
                            true,
                        )
                    } else {
                        (
                            cur.name.clone(),
                            cur.api_type.clone(),
                            next_key,
                            next_base_url,
                            cur.custom,
                        )
                    }
                } else {
                    (
                        raw.name.clone(),
                        mapping.target_api_type.clone(),
                        raw.api_key.clone(),
                        raw.base_url.clone(),
                        true,
                    )
                };

            let planned_models: Vec<ProviderImportPlannedModel> =
                if mapping.import_mode == ProviderImportApplyMode::CredentialsOnly {
                    Vec::new()
                } else {
                    let mut seen_mids = HashSet::new();
                    raw.models
                        .iter()
                        .filter(|m| {
                            !m.id.trim().is_empty()
                                && seen_mids.insert(m.id.clone())
                                && should_import_provider_model(&final_api_type, &m.id)
                        })
                        .map(|m| ProviderImportPlannedModel {
                            id: m.id.clone(),
                            name: if m.name.is_empty() {
                                m.id.clone()
                            } else {
                                m.name.clone()
                            },
                            group: if m.group.is_empty() {
                                "custom".to_string()
                            } else {
                                m.group.clone()
                            },
                            model_type: resolve_imported_model_type(&final_api_type, &m.id),
                        })
                        .collect()
                };

            let planned = ProviderImportPlannedProvider {
                raw: raw.clone(),
                mapping: mapping.clone(),
                target_provider_id: target_provider_id.clone(),
                name: final_name,
                api_type: final_api_type,
                api_key: final_api_key,
                base_url: final_base_url,
                enable: true,
                custom: final_custom,
                models: planned_models,
            };

            let target_key = format!("{}:{target_provider_id}", mapping.target_kind.as_str());
            if let Some(prev) = planned_by_target.insert(target_key.clone(), planned) {
                result_by_id.insert(
                    prev.raw.id.clone(),
                    make_result_item(
                        &prev.raw,
                        &prev.mapping,
                        &prev.target_provider_id,
                        "overwritten",
                        0,
                        None,
                    ),
                );
            } else {
                planned_order.push(target_key);
            }
        }

        let winning_plans: Vec<ProviderImportPlannedProvider> = planned_order
            .into_iter()
            .filter_map(|k| planned_by_target.remove(&k))
            .collect();

        let existing_by_id: HashMap<String, &ProviderRecord> = existing_providers
            .iter()
            .map(|p| (p.id.clone(), p))
            .collect();

        let mut changed_provider_ids: Vec<String> = Vec::new();
        let mut providers_with_models: Vec<String> = Vec::new();

        if !winning_plans.is_empty() {
            let now = now_ms();
            let applied_statuses: Vec<(String, &'static str, usize)> = with_main_db(
                &self.storage,
                &self.main_db_handle,
                |conn| {
                    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
                    let mut next_sort_order: i64 = tx
                        .query_row(
                            "SELECT COALESCE(MAX(sort_order), -1) + 1 FROM providers",
                            [],
                            |r| r.get(0),
                        )
                        .unwrap_or(0);

                    let mut statuses = Vec::with_capacity(winning_plans.len());

                    for plan in &winning_plans {
                        let existing_rec = existing_by_id.get(&plan.target_provider_id).copied();
                        let is_update = existing_rec.is_some();
                        let enc_key = if plan.api_key.is_empty() {
                            String::new()
                        } else {
                            encrypt_secret(self.ctx.master_key.as_ref(), &plan.api_key)
                        };

                        let mut extra_map = existing_rec
                            .and_then(|e| e.extra.as_object().cloned())
                            .unwrap_or_default();
                        extra_map.remove("apiKey");
                        if existing_rec
                            .is_some_and(|old| !same_http_origin(&old.base_url, &plan.base_url))
                        {
                            extra_map.remove("customHeaders");
                        }
                        extra_map.insert("id".into(), json!(plan.target_provider_id));
                        extra_map.insert("name".into(), json!(plan.name));
                        extra_map.insert("apiType".into(), json!(plan.api_type));
                        extra_map.insert("baseUrl".into(), json!(plan.base_url));
                        extra_map.insert("enable".into(), json!(plan.enable));
                        extra_map.insert("custom".into(), json!(plan.custom));
                        let sanitized_json = Value::Object(extra_map).to_string();
                        let cap_pid = existing_rec.and_then(|e| e.capability_provider_id.clone());

                        if is_update {
                            tx.execute(
                                "UPDATE providers
                                 SET name = ?1, api_type = ?2, api_key = ?3, base_url = ?4,
                                     enabled = ?5, custom = ?6, capability_provider_id = ?7,
                                     provider_json = ?8, updated_at = ?9
                                 WHERE id = ?10",
                                params![
                                    plan.name,
                                    plan.api_type,
                                    enc_key,
                                    plan.base_url,
                                    if plan.enable { 1 } else { 0 },
                                    if plan.custom { 1 } else { 0 },
                                    cap_pid,
                                    sanitized_json,
                                    now,
                                    plan.target_provider_id,
                                ],
                            )
                            .map_err(|e| format!("failed updating imported provider: {e}"))?;
                        } else {
                            tx.execute(
                                "INSERT INTO providers
                                 (id, name, api_type, api_key, base_url, enabled, custom, capability_provider_id, sort_order, provider_json, created_at, updated_at)
                                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
                                params![
                                    plan.target_provider_id,
                                    plan.name,
                                    plan.api_type,
                                    enc_key,
                                    plan.base_url,
                                    if plan.enable { 1 } else { 0 },
                                    if plan.custom { 1 } else { 0 },
                                    cap_pid,
                                    next_sort_order,
                                    sanitized_json,
                                    now,
                                ],
                            )
                            .map_err(|e| format!("failed inserting imported provider: {e}"))?;
                            next_sort_order += 1;
                        }

                        for model in &plan.models {
                            let mut model_obj = json!({
                                "id": model.id,
                                "name": model.name,
                                "group": model.group,
                                "providerId": plan.target_provider_id,
                                "isCustom": true,
                                "enabled": true,
                            });
                            if let Some(mt) = model.model_type {
                                model_obj["type"] = json!(mt);
                            }
                            tx.execute(
                                "INSERT INTO provider_models
                                 (provider_id, model_id, source, name, group_name, sort_order, model_json, created_at, updated_at)
                                 VALUES (?1, ?2, 'custom', ?3, ?4, 0, ?5, ?6, ?6)
                                 ON CONFLICT(provider_id, model_id, source) DO UPDATE SET
                                   name = excluded.name,
                                   group_name = excluded.group_name,
                                   model_json = excluded.model_json,
                                   updated_at = excluded.updated_at",
                                params![
                                    plan.target_provider_id,
                                    model.id,
                                    model.name,
                                    model.group,
                                    model_obj.to_string(),
                                    now,
                                ],
                            )
                            .map_err(|e| format!("failed persisting imported model: {e}"))?;

                            let _ = tx.execute(
                                "DELETE FROM model_status WHERE provider_id = ?1 AND model_id = ?2",
                                params![plan.target_provider_id, model.id],
                            );
                            let status_key =
                                format!("model_status_v2_{}|{}", plan.target_provider_id, model.id);
                            tx.execute(
                                "INSERT INTO model_status (status_key, provider_id, model_id, enabled, updated_at)
                                 VALUES (?1, ?2, ?3, 1, ?4)",
                                params![status_key, plan.target_provider_id, model.id, now],
                            )
                            .map_err(|e| format!("failed enabling imported model: {e}"))?;
                        }

                        statuses.push((
                            plan.raw.id.clone(),
                            if is_update { "updated" } else { "created" },
                            plan.models.len(),
                        ));
                    }

                    tx.commit().map_err(|e| {
                        format!("failed committing provider import transaction: {e}")
                    })?;
                    Ok(statuses)
                },
            )?;

            for (plan, (_, status, model_count)) in winning_plans.iter().zip(applied_statuses) {
                changed_provider_ids.push(plan.target_provider_id.clone());
                if model_count > 0 {
                    providers_with_models.push(plan.target_provider_id.clone());
                }
                result_by_id.insert(
                    plan.raw.id.clone(),
                    make_result_item(
                        &plan.raw,
                        &plan.mapping,
                        &plan.target_provider_id,
                        status,
                        model_count,
                        None,
                    ),
                );
            }
        }

        // Consume session only after successful commit/completion.
        if let Ok(mut guard) = self.import_sessions.write() {
            guard.remove(session_id);
        }

        if !changed_provider_ids.is_empty() {
            self.ctx.emit(
                "providers.changed",
                json!({
                    "reason": "provider-batch-update",
                    "providerIds": changed_provider_ids,
                    "version": now_ms(),
                }),
            );
        }
        for pid in providers_with_models {
            self.ctx
                .emit("models.changed", json!({ "providerId": pid }));
        }

        let mut ordered_results = Vec::with_capacity(selected_providers.len());
        let mut created = 0usize;
        let mut updated = 0usize;
        let mut skipped = 0usize;
        let mut overwritten = 0usize;
        let mut models = 0usize;

        for raw in &selected_providers {
            if let Some(item) = result_by_id.remove(&raw.id) {
                match item.get("status").and_then(Value::as_str).unwrap_or("") {
                    "created" => {
                        created += 1;
                        models +=
                            item.get("modelCount").and_then(Value::as_u64).unwrap_or(0) as usize;
                    }
                    "updated" => {
                        updated += 1;
                        models +=
                            item.get("modelCount").and_then(Value::as_u64).unwrap_or(0) as usize;
                    }
                    "skipped" => skipped += 1,
                    "overwritten" => overwritten += 1,
                    _ => {}
                }
                ordered_results.push(item);
            }
        }

        Ok(json!({
            "summary": {
                "imported": created + updated,
                "created": created,
                "updated": updated,
                "skipped": skipped,
                "overwritten": overwritten,
                "models": models,
            },
            "results": ordered_results,
        }))
    }

    async fn fetch_modelscope_mcp_page(
        &self,
        client: &reqwest::Client,
        endpoint: &str,
        api_key: &str,
        page_number: usize,
        page_size: usize,
        retry_count: usize,
    ) -> Result<Value, String> {
        let mut parsed = Url::parse(endpoint)
            .map_err(|_| format!("Invalid ModelScope MCP endpoint: {endpoint}"))?;
        {
            let mut pairs = parsed.query_pairs_mut();
            pairs.append_pair("page_number", &page_number.to_string());
            pairs.append_pair("page_size", &page_size.to_string());
        }
        let url = parsed.to_string();

        let mut last_err = String::new();
        for attempt in 0..=retry_count {
            let resp = client
                .get(&url)
                .header("Content-Type", "application/json")
                .header("Authorization", format!("Bearer {api_key}"))
                .send()
                .await;

            match resp {
                Ok(r) => {
                    let status = r.status();
                    if status == reqwest::StatusCode::UNAUTHORIZED
                        || status == reqwest::StatusCode::FORBIDDEN
                    {
                        return Err(
                            "ModelScope MCP sync unauthorized: Invalid or expired API key"
                                .to_string(),
                        );
                    }
                    let body = r.text().await.unwrap_or_default();
                    if !status.is_success() {
                        let snippet: String = body.trim().chars().take(300).collect();
                        last_err = if snippet.is_empty() {
                            format!("ModelScope MCP sync failed: HTTP {}", status.as_u16())
                        } else {
                            format!(
                                "ModelScope MCP sync failed: HTTP {} - {snippet}",
                                status.as_u16()
                            )
                        };
                        if status.is_server_error() && attempt < retry_count {
                            continue;
                        }
                        return Err(last_err);
                    }
                    let payload: Value = serde_json::from_str(&body)
                        .map_err(|_| "Invalid JSON response from ModelScope MCP API".to_string())?;
                    if payload.get("success") == Some(&Value::Bool(false)) {
                        let msg = payload
                            .get("message")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("unknown error");
                        return Err(format!("ModelScope MCP sync failed: {msg}"));
                    }
                    return Ok(payload);
                }
                Err(e) => {
                    last_err = format!("ModelScope MCP sync request failed: {e}");
                    if attempt < retry_count {
                        continue;
                    }
                }
            }
        }
        Err(last_err)
    }

    fn emit_mcp_config_changed_after_sync(&self) {
        let Ok((servers_map, mcp_enabled)) = with_main_db(
            &self.storage,
            &self.main_db_handle,
            |conn| {
                let mut stmt = conn
                    .prepare(
                        "SELECT name, config_json FROM mcp_servers ORDER BY sort_order ASC, created_at ASC",
                    )
                    .map_err(|e| e.to_string())?;
                let mut map = Map::new();
                for row in stmt
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                    .map_err(|e| e.to_string())?
                    .flatten()
                {
                    if let Ok(val) = serde_json::from_str::<Value>(&row.1)
                        && !is_plugin_owned_mcp_entry(&val)
                    {
                        map.insert(row.0, val);
                    }
                }
                let mcp_enabled = conn
                    .query_row(
                        "SELECT value_json FROM mcp_settings WHERE key = 'mcpEnabled'",
                        [],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()
                    .ok()
                    .flatten()
                    .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                    .and_then(|v| v.as_bool())
                    .or_else(|| {
                        get_app_setting(conn, "mcp.enabled")
                            .as_ref()
                            .and_then(Value::as_bool)
                    })
                    .unwrap_or(true);
                Ok((Value::Object(map), mcp_enabled))
            },
        ) else {
            return;
        };
        self.ctx.emit(
            "mcp.config.changed",
            json!({
                "mcpServers": servers_map,
                "mcpEnabled": mcp_enabled,
                "version": now_ms(),
            }),
        );
    }

    pub async fn sync_modelscope_mcp_servers(&self, input: &Value) -> Result<Value, String> {
        self.sync_modelscope_mcp_servers_with_endpoint(input, None)
            .await
    }

    async fn sync_modelscope_mcp_servers_with_endpoint(
        &self,
        input: &Value,
        endpoint_override: Option<&str>,
    ) -> Result<Value, String> {
        let provider_id = input
            .get("providerId")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if provider_id.is_empty() {
            return Err("Provider ID is required for ModelScope MCP sync".to_string());
        }

        let provider = self
            .get_provider(provider_id)?
            .ok_or_else(|| format!("Provider not found: {provider_id}"))?;

        if provider.id != "modelscope" && !provider.api_type.eq_ignore_ascii_case("modelscope") {
            return Err(format!(
                "MCP sync is only supported for ModelScope provider, got: {}",
                provider.id
            ));
        }

        let api_key = self.resolve_provider_secret(&provider);
        if api_key.trim().is_empty() {
            return Err("ModelScope API key is required for MCP sync".to_string());
        }

        let sync_opts = input.get("syncOptions");
        let start_page = sync_opts
            .and_then(|o| o.get("page_number").or_else(|| o.get("pageNumber")))
            .and_then(Value::as_u64)
            .map(|v| v.max(1) as usize)
            .unwrap_or(1);
        let page_size = sync_opts
            .and_then(|o| o.get("page_size").or_else(|| o.get("pageSize")))
            .and_then(Value::as_u64)
            .map(|v| v.clamp(1, 200) as usize)
            .unwrap_or(50);
        let timeout_ms = sync_opts
            .and_then(|o| o.get("timeout"))
            .and_then(Value::as_u64)
            .map(|v| v.clamp(100, 120_000))
            .unwrap_or(30_000);
        let retry_count = sync_opts
            .and_then(|o| o.get("retryCount").or_else(|| o.get("retry_count")))
            .and_then(Value::as_u64)
            .map(|v| v.min(3) as usize)
            .unwrap_or(0);
        let max_pages = sync_opts
            .and_then(|o| o.get("maxPages").or_else(|| o.get("max_pages")))
            .and_then(Value::as_u64)
            .map(|v| v.clamp(1, 200) as usize)
            .unwrap_or(50);

        let endpoint = resolve_modelscope_mcp_endpoint(&provider, endpoint_override)?;
        let client = self
            .ctx
            .proxy_settings()
            .apply_to(reqwest::Client::builder().timeout(Duration::from_millis(timeout_ms)))?
            .build()
            .map_err(|_| "Cannot initialize ModelScope client")?;

        let mut all_remote_entries: Vec<Value> = Vec::new();
        let mut seen_remote_keys: HashSet<String> = HashSet::new();
        let mut total_raw_fetched = 0usize;

        for page_offset in 0..max_pages {
            let page = start_page + page_offset;
            let payload = self
                .fetch_modelscope_mcp_page(
                    &client,
                    &endpoint,
                    &api_key,
                    page,
                    page_size,
                    retry_count,
                )
                .await?;

            let data_obj = payload
                .get("data")
                .and_then(Value::as_object)
                .ok_or_else(|| {
                    "Invalid response from ModelScope MCP API: missing data object".to_string()
                })?;
            let list = data_obj
                .get("mcp_server_list")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    "Invalid response from ModelScope MCP API: missing data.mcp_server_list"
                        .to_string()
                })?;

            if list.is_empty() {
                break;
            }
            total_raw_fetched += list.len();

            let mut new_in_page = 0usize;
            for entry in list {
                let Some(obj) = entry.as_object() else {
                    continue;
                };
                let remote_id = json_value_to_trimmed_string(obj.get("id"));
                let remote_name = json_value_to_trimmed_string(obj.get("name"));
                let dedupe_key = if !remote_id.is_empty() {
                    remote_id
                } else {
                    remote_name
                };
                if !dedupe_key.is_empty() && !seen_remote_keys.insert(dedupe_key) {
                    continue;
                }
                new_in_page += 1;
                all_remote_entries.push(entry.clone());
            }

            if page_offset > 0 && new_in_page == 0 {
                break;
            }

            let total_count = data_obj
                .get("total_count")
                .or_else(|| data_obj.get("total"))
                .and_then(Value::as_u64)
                .map(|v| v as usize);
            if let Some(total) = total_count {
                let prior = start_page.saturating_sub(1).saturating_mul(page_size);
                if prior.saturating_add(total_raw_fetched) >= total {
                    break;
                }
            } else if data_obj
                .get("has_more")
                .or_else(|| data_obj.get("hasMore"))
                .and_then(Value::as_bool)
                == Some(false)
                || list.len() < page_size
            {
                break;
            }
        }

        let mut added_count = 0usize;
        let mut updated_count = 0usize;
        let mut skipped_count = 0usize;
        let mut errors: Vec<String> = Vec::new();
        let mut servers_summary: Vec<Value> = Vec::new();

        let sync = |conn: &rusqlite::Connection| {
            let mut retired = Vec::new();
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;

            let mut by_name: HashMap<String, Value> = HashMap::new();
            let mut by_modelscope_source_id: HashMap<String, String> = HashMap::new();
            let mut next_sort_order: i64 = 0;

            {
                let mut stmt = tx
                    .prepare(
                        "SELECT name, config_json, sort_order FROM mcp_servers ORDER BY sort_order ASC, created_at ASC",
                    )
                    .map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map([], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(2)?,
                        ))
                    })
                    .map_err(|e| e.to_string())?;
                for row in rows.flatten() {
                    let (name, raw_json, sort_order) = row;
                    if sort_order >= next_sort_order {
                        next_sort_order = sort_order + 1;
                    }
                    if let Ok(cfg) = serde_json::from_str::<Value>(&raw_json) {
                        if cfg
                            .get("source")
                            .and_then(Value::as_str)
                            .is_some_and(|s| s == "modelscope")
                            && let Some(sid) = cfg
                                .get("sourceId")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                        {
                            by_modelscope_source_id.insert(sid.to_string(), name.clone());
                        }
                        by_name.insert(name, cfg);
                    }
                }
            }

            let now = now_ms();

            for entry in &all_remote_entries {
                let Some(obj) = entry.as_object() else {
                    continue;
                };
                let remote_id = json_value_to_trimmed_string(obj.get("id"));
                let raw_name = json_value_to_trimmed_string(obj.get("name"));
                let server_name = if !raw_name.is_empty() {
                    raw_name.clone()
                } else {
                    remote_id.clone()
                };
                if server_name.is_empty() {
                    errors.push("Skipping ModelScope MCP server without id or name".to_string());
                    skipped_count += 1;
                    continue;
                }
                let stable_id = if !remote_id.is_empty() {
                    remote_id.clone()
                } else {
                    server_name.clone()
                };

                let base_url = obj
                    .get("operational_urls")
                    .and_then(Value::as_array)
                    .and_then(|arr| {
                        arr.iter().find_map(|item| {
                            let u = item
                                .get("url")
                                .and_then(Value::as_str)
                                .or_else(|| item.as_str())
                                .map(str::trim)
                                .unwrap_or("");
                            if has_http_base_url(u) {
                                Some(u.to_string())
                            } else {
                                None
                            }
                        })
                    })
                    .or_else(|| {
                        let u = json_value_to_trimmed_string(
                            obj.get("operational_url").or_else(|| obj.get("baseUrl")),
                        );
                        if has_http_base_url(&u) { Some(u) } else { None }
                    });

                let Some(base_url) = base_url else {
                    errors.push(format!("No operational URLs found for server {stable_id}"));
                    skipped_count += 1;
                    continue;
                };

                let chinese_name = json_value_to_trimmed_string(obj.get("chinese_name"));
                let locale_zh_name =
                    json_value_to_trimmed_string(entry.pointer("/locales/zh/name"));
                let display_name = if !chinese_name.is_empty() {
                    chinese_name
                } else if !locale_zh_name.is_empty() {
                    locale_zh_name
                } else {
                    server_name.clone()
                };

                let locale_zh_desc =
                    json_value_to_trimmed_string(entry.pointer("/locales/zh/description"));
                let locale_en_desc =
                    json_value_to_trimmed_string(entry.pointer("/locales/en/description"));
                let raw_desc = json_value_to_trimmed_string(obj.get("description"));
                let description = if !locale_zh_desc.is_empty() {
                    locale_zh_desc
                } else if !raw_desc.is_empty() {
                    raw_desc
                } else if !locale_en_desc.is_empty() {
                    locale_en_desc
                } else {
                    format!("ModelScope MCP Server: {display_name}")
                };

                let remote_type = obj
                    .get("type")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|t| matches!(*t, "sse" | "http"))
                    .unwrap_or("sse");

                // Resolve matching existing row by stable ModelScope sourceId first, then by name.
                let matched_existing_name = by_modelscope_source_id
                    .get(&stable_id)
                    .cloned()
                    .or_else(|| {
                        by_name.get(&server_name).and_then(|cfg| {
                            if !is_plugin_owned_mcp_entry(cfg)
                                && cfg.get("sourceId").is_none_or(|id| {
                                    id.is_null() || id.as_str().is_some_and(|s| s.trim().is_empty())
                                })
                                && cfg
                                    .get("source")
                                    .and_then(Value::as_str)
                                    .is_some_and(|s| s == "modelscope")
                            {
                                Some(server_name.clone())
                            } else {
                                None
                            }
                        })
                    });

                if let Some(existing_name) = matched_existing_name {
                    let Some(existing_cfg) = by_name.get(&existing_name) else {
                        continue;
                    };
                    if is_plugin_owned_mcp_entry(existing_cfg) {
                        skipped_count += 1;
                        servers_summary.push(json!({
                            "name": existing_name,
                            "sourceId": stable_id,
                            "displayName": display_name,
                            "baseUrl": base_url,
                            "status": "skipped",
                        }));
                        continue;
                    }

                    let prev_url = existing_cfg
                        .get("baseUrl")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let prev_desc = existing_cfg
                        .get("descriptions")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let prev_type = existing_cfg
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("sse");
                    let prev_sid = existing_cfg
                        .get("sourceId")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let prev_display = existing_cfg
                        .get("displayName")
                        .and_then(Value::as_str)
                        .unwrap_or("");

                    let changed = prev_url != base_url
                        || prev_desc != description
                        || prev_type != remote_type
                        || prev_sid != stable_id
                        || (!prev_display.is_empty() && prev_display != display_name);

                    if !changed {
                        skipped_count += 1;
                        servers_summary.push(json!({
                            "name": existing_name,
                            "sourceId": stable_id,
                            "displayName": display_name,
                            "baseUrl": base_url,
                            "status": "skipped",
                        }));
                        continue;
                    }

                    let mut merged = existing_cfg.clone();
                    if let Some(m) = merged.as_object_mut() {
                        // OAuth tokens are keyed by serverId. A different origin must opt in again.
                        if !same_http_origin(prev_url, &base_url) {
                            retired.push((
                                existing_name.clone(),
                                existing_cfg["serverId"].as_str().map(str::to_owned),
                            ));
                            for key in [
                                "customHeaders",
                                "headers",
                                "authorization",
                                "serverId",
                                "apiKey",
                            ] {
                                m.remove(key);
                            }
                            m.insert("env".into(), json!({}));
                            m.insert("enabled".into(), json!(false));
                        }
                        m.insert("baseUrl".into(), json!(base_url));
                        m.insert("descriptions".into(), json!(description));
                        m.insert("type".into(), json!(remote_type));
                        m.insert("source".into(), json!("modelscope"));
                        m.insert("sourceId".into(), json!(stable_id));
                        m.insert("displayName".into(), json!(display_name));
                        if !m.contains_key("serverId") {
                            m.insert("serverId".into(), json!(uuid::Uuid::new_v4().to_string()));
                        }
                    }
                    let prev_hash = existing_cfg
                        .get("bindingHash")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let prev_gen = existing_cfg
                        .get("configGeneration")
                        .and_then(Value::as_u64)
                        .unwrap_or(1);
                    let next_hash = compute_mcp_binding_hash_local(&merged);
                    let next_gen = if !prev_hash.is_empty() && prev_hash != next_hash {
                        prev_gen + 1
                    } else {
                        prev_gen.max(1)
                    };
                    if let Some(m) = merged.as_object_mut() {
                        m.insert("bindingHash".into(), json!(next_hash));
                        m.insert("configGeneration".into(), json!(next_gen));
                    }

                    tx.execute(
                        "UPDATE mcp_servers SET config_json = ?1, updated_at = ?2 WHERE name = ?3",
                        params![merged.to_string(), now, existing_name],
                    )
                    .map_err(|e| format!("failed updating ModelScope MCP server: {e}"))?;

                    by_modelscope_source_id.insert(stable_id.clone(), existing_name.clone());
                    by_name.insert(existing_name.clone(), merged);
                    updated_count += 1;
                    servers_summary.push(json!({
                        "name": existing_name,
                        "sourceId": stable_id,
                        "displayName": display_name,
                        "baseUrl": base_url,
                        "status": "updated",
                    }));
                    continue;
                }

                // If a non-ModelScope user/plugin server already occupies `server_name`, never overwrite it.
                if by_name.contains_key(&server_name) {
                    skipped_count += 1;
                    servers_summary.push(json!({
                        "name": server_name,
                        "sourceId": stable_id,
                        "displayName": display_name,
                        "baseUrl": base_url,
                        "status": "skipped",
                    }));
                    continue;
                }

                let mut cfg = json!({
                    "command": "",
                    "args": [],
                    "env": {},
                    "descriptions": description,
                    "icons": deterministic_modelscope_emoji(&stable_id),
                    "enabled": false,
                    "disable": false,
                    "type": remote_type,
                    "baseUrl": base_url,
                    "source": "modelscope",
                    "sourceId": stable_id,
                    "displayName": display_name,
                    "serverId": uuid::Uuid::new_v4().to_string(),
                    "configGeneration": 1,
                });
                let hash = compute_mcp_binding_hash_local(&cfg);
                cfg["bindingHash"] = json!(hash);

                tx.execute(
                    "INSERT INTO mcp_servers (name, config_json, sort_order, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?4)",
                    params![server_name, cfg.to_string(), next_sort_order, now],
                )
                .map_err(|e| format!("failed inserting ModelScope MCP server: {e}"))?;
                next_sort_order += 1;

                by_modelscope_source_id.insert(stable_id.clone(), server_name.clone());
                by_name.insert(server_name.clone(), cfg);
                added_count += 1;
                servers_summary.push(json!({
                    "name": server_name,
                    "sourceId": stable_id,
                    "displayName": display_name,
                    "baseUrl": base_url,
                    "status": "added",
                }));
            }

            tx.commit()
                .map_err(|e| format!("failed committing ModelScope MCP sync transaction: {e}"))?;
            Ok(retired)
        };

        let persist = || with_main_db(&self.storage, &self.main_db_handle, sync);
        if let Some(mcp) = self.mcp.get().and_then(Weak::upgrade) {
            mcp.commit_modelscope_sync(persist).await?;
        } else {
            persist()?;
        }

        if added_count > 0 || updated_count > 0 {
            self.emit_mcp_config_changed_after_sync();
        }

        let synced_count = added_count + updated_count + skipped_count;
        let imported_count = added_count + updated_count;
        let success = errors.is_empty();
        let message = if success {
            "ModelScope MCP servers synced successfully"
        } else {
            "ModelScope MCP sync completed with errors"
        };

        Ok(json!({
            "result": {
                "success": success,
                "message": message,
                "synced": synced_count,
                "imported": imported_count,
                "skipped": skipped_count,
                "errors": errors,
                "syncedCount": synced_count,
                "addedCount": added_count,
                "updatedCount": updated_count,
                "skippedCount": skipped_count,
                "servers": servers_summary,
            }
        }))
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
            (
                "ainestra",
                "Ainestra Cloud",
                "https://api.ainestracloud.com/v1",
            ),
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
                p.extra
                    .pointer("/websites/defaultBaseUrl")
                    .and_then(Value::as_str),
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
            normalize_new_api_openai_base_url("custom-new-api", true, Some("")).unwrap_err(),
            "New API gateway URL is required"
        );
        assert_eq!(
            normalize_new_api_openai_base_url("custom-new-api", true, Some("/v1")).unwrap_err(),
            "New API gateway URL is required"
        );
        assert_eq!(
            normalize_new_api_openai_base_url("new-api", true, Some("/v1beta")).unwrap_err(),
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
            normalize_new_api_openai_base_url("new-api", false, Some("http://127.0.0.1:3000/v1/"))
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
        assert_eq!(
            resolve_model_token_limits(Some(8_192), None),
            (8_192, 4_096)
        );
        assert_eq!(
            resolve_model_token_limits(Some(128_000), None),
            (128_000, 32_000)
        );
        assert_eq!(resolve_model_token_limits(Some(1), None), (1, 1));
        assert_eq!(
            resolve_model_token_limits(None, Some(64_000)),
            (1_000_000, 64_000)
        );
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

        let legacy_key = "openai-_-unknown-custom-model";
        rt.block_on(svc.handle_route(
            "models.importConfigs",
            &json!({"configs": {(legacy_key): {
                "providerId": "openai", "id": "unknown-custom-model",
                "config": res["config"], "source": "user"
            }}}),
        ))
        .unwrap()
        .unwrap();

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
        let (caps, params) = svc.generation_profile("openai", "unknown-custom-model", &Value::Null);
        assert_eq!((caps.context_length, caps.max_tokens), (64_000, 48_000));
        assert_eq!((params.context_length, params.max_tokens), (64_000, 48_000));
        let exported = rt
            .block_on(svc.handle_route("models.exportConfigs", &json!({})))
            .unwrap()
            .unwrap();
        assert_eq!(
            exported["configs"][legacy_key]["config"]["maxTokens"],
            48_000
        );
        assert!(
            exported["configs"]
                .get("openai::unknown-custom-model")
                .is_none()
        );
    }

    #[test]
    fn supported_endpoint_types_and_provider_discovery_filters() {
        assert_eq!(
            resolve_openai_catalog_endpoint_outcome(None, false, true),
            EndpointFilterOutcome {
                include: true,
                model_type: None
            }
        );
        assert_eq!(
            resolve_openai_catalog_endpoint_outcome(Some(&json!([])), false, true),
            EndpointFilterOutcome {
                include: false,
                model_type: None
            }
        );
        assert_eq!(
            resolve_openai_catalog_endpoint_outcome(
                Some(&json!(["chat/completions"])),
                false,
                true
            ),
            EndpointFilterOutcome {
                include: true,
                model_type: None
            }
        );
        assert_eq!(
            resolve_openai_catalog_endpoint_outcome(Some(&json!(["openai-response"])), true, true),
            EndpointFilterOutcome {
                include: true,
                model_type: None
            }
        );
        assert_eq!(
            resolve_openai_catalog_endpoint_outcome(Some(&json!(["openai-response"])), false, true),
            EndpointFilterOutcome {
                include: false,
                model_type: None
            }
        );
        assert_eq!(
            resolve_openai_catalog_endpoint_outcome(Some(&json!(["openai"])), false, false),
            EndpointFilterOutcome {
                include: true,
                model_type: None
            }
        );
        assert_eq!(
            resolve_openai_catalog_endpoint_outcome(
                Some(&json!(["openai", "image-generation"])),
                false,
                true
            ),
            EndpointFilterOutcome {
                include: false,
                model_type: None
            }
        );
        assert_eq!(
            resolve_openai_catalog_endpoint_outcome(Some(&json!(["embeddings"])), false, true),
            EndpointFilterOutcome {
                include: true,
                model_type: Some("embedding")
            }
        );
        assert_eq!(
            resolve_openai_catalog_endpoint_outcome(Some(&json!(["embeddings"])), false, false),
            EndpointFilterOutcome {
                include: false,
                model_type: None
            }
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

        assert!(
            parse_provider_json_response(
                200,
                Some("OK"),
                "text/html",
                "<!doctype html><html><body>Login</body></html>"
            )
            .is_err()
        );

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
        assert!(should_prefer_bundled_catalog(
            Some(&newer),
            Some(&older),
            Some(500)
        ));
        assert!(!should_prefer_bundled_catalog(
            Some(&older),
            Some(&newer),
            Some(50)
        ));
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
        type CapturedRedirectHeaders = Arc<Mutex<Vec<(String, HashMap<String, String>)>>>;
        let captured: CapturedRedirectHeaders = Arc::new(Mutex::new(Vec::new()));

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
                                v.to_str()
                                    .ok()
                                    .map(|s| (k.as_str().to_lowercase(), s.to_string()))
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
                            v.to_str()
                                .ok()
                                .map(|s| (k.as_str().to_lowercase(), s.to_string()))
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
                        (
                            StatusCode::OK,
                            r#"{"remainNum":10,"limit_remaining":"$10.00"}"#,
                        )
                    } else {
                        (
                            StatusCode::UNAUTHORIZED,
                            r#"{"error":{"message":"invalid api key"}}"#,
                        )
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
        let key_status = svc
            .get_key_status_for_provider(&gv_ok)
            .await
            .unwrap()
            .unwrap();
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
    fn synced_builtin_presets_exclude_defunct_providers() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = make_test_provider_service(tmp.path());
        let providers = svc.list_providers_raw().unwrap();

        assert_eq!(BUILTIN_PROVIDER_PRESETS.len(), 152);
        assert_eq!(providers.len(), BUILTIN_PROVIDER_PRESETS.len());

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
            "bullmodel",
            "oaklm",
            "spicyapi",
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
            assert!(
                !seen.contains(dead),
                "defunct preset should be excluded: {dead}"
            );
        }

        // Shared drift fixes & special defaults.
        let minimax = providers.iter().find(|p| p.id == "minimax").unwrap();
        assert_eq!(minimax.api_type, "anthropic");
        assert_eq!(minimax.base_url, "https://api.minimaxi.com/anthropic");
        assert_eq!(
            minimax
                .extra
                .pointer("/websites/defaultBaseUrl")
                .and_then(Value::as_str),
            Some("https://api.minimax.io/anthropic")
        );

        let minimax_global = providers.iter().find(|p| p.id == "minimax-global").unwrap();
        assert_eq!(minimax_global.api_type, "anthropic");
        assert_eq!(
            minimax_global.base_url,
            "https://api.minimax.io/anthropic/v1"
        );

        let lmstudio = providers.iter().find(|p| p.id == "lmstudio").unwrap();
        assert_eq!(lmstudio.base_url, "http://127.0.0.1:1234/v1");

        let magpie = providers.iter().find(|p| p.id == "magpie").unwrap();
        assert_eq!(magpie.api_key, "magpie");
        assert!(is_keyless_local_provider(
            "magpie",
            "http://127.0.0.1:3425/v1"
        ));
        assert!(is_keyless_local_provider(
            "lmstudio",
            "http://127.0.0.1:1234/v1"
        ));
        assert!(is_keyless_local_provider(
            "ollama",
            "http://localhost:11434"
        ));
        assert!(is_keyless_local_provider(
            "rapid-mlx",
            "http://localhost:8000/v1"
        ));
        assert!(is_keyless_local_provider(
            "openllm",
            "http://127.0.0.1:8787/v1"
        ));
        assert!(!is_keyless_local_provider(
            "magpie",
            "https://remote.example.com/v1"
        ));

        let martllm = providers.iter().find(|p| p.id == "uberllm").unwrap();
        assert_eq!(martllm.name, "MartLLM");
        assert_eq!(API_KEY_REQUIRED_PRESET_IDS.len(), 98);
        assert_eq!(NO_EMBEDDING_PRESET_IDS.len(), 74);
        assert_eq!(GENERATE_TEXT_CHECK_PROVIDERS.len(), 35);
        assert_eq!(PROVIDER_DB_BACKED_PROVIDERS.len(), 19);
        assert_eq!(DEFAULT_BASE_URL_FALLBACKS.len(), 28);
    }

    #[test]
    fn stochedge_resolves_bundled_vendor_model_capabilities() {
        let tmp = tempfile::tempdir().unwrap();
        let repo_resources = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../resources");
        let storage = Arc::new(StorageRuntime::start(tmp.path().to_path_buf()).unwrap());
        let handle = open_main_db_handle(&storage, None, Some(&[9u8; 32])).unwrap();
        let ctx = Arc::new(CoreRuntimeContext::new(
            tmp.path().to_path_buf(),
            tmp.path().to_path_buf(),
            repo_resources,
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
        let svc = ProviderCatalogService::new(storage, handle, ctx, oauth);
        let providers = svc.list_providers_raw().unwrap();
        let stochedge = providers.iter().find(|p| p.id == "stochedge").unwrap();

        let models = svc
            .discover_models_from_payload(
                stochedge,
                &json!({"data":[
                    {"id":"claude-opus-5-6","owned_by":"claude","supported_endpoint_types":["anthropic","openai"]},
                    {"id":"gpt-6.3-astra","owned_by":"openai","supported_endpoint_types":["openai"]},
                    {"id":"gemini-4-neon","owned_by":"google gemini","supported_endpoint_types":["gemini","openai"]}
                ]}),
            )
            .unwrap();
        assert_eq!(models.len(), 3);
        for refreshed in [false, true] {
            if refreshed {
                svc.persist_discovered_models("stochedge", &models, "remote")
                    .unwrap();
            }
            for (model, expected_ctx) in models.iter().zip([1_000_000u64, 1_050_000, 1_048_576]) {
                let id = model["id"].as_str().unwrap();
                assert_eq!(model["vision"], true, "{id}");
                assert_eq!(model["reasoning"], true, "{id}");
                assert_eq!(model["functionCall"], true, "{id}");
                assert_eq!(model["contextLength"], expected_ctx, "{id}");
                let (caps, _) = svc.generation_profile("stochedge", id, &json!({}));
                assert!(caps.vision, "{id} refreshed={refreshed}");
                assert!(caps.reasoning, "{id} refreshed={refreshed}");
                assert_eq!(
                    caps.context_length, expected_ctx,
                    "{id} refreshed={refreshed}"
                );
            }
        }
    }

    #[test]
    fn db_provider_aliases_fireworks_url_and_aihubmix_headers() {
        assert_eq!(resolve_db_provider_id_alias("uberllm"), "martllm");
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
        let headers =
            ProviderCatalogService::build_initial_provider_headers(&aihubmix, "sk-test", &url);
        assert!(
            headers
                .iter()
                .any(|(k, v)| k.eq_ignore_ascii_case("APP-Code") && v == "SMUE7630")
        );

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
    async fn token_dance_filters_protocols_and_keeps_custom_keys_off_the_portal() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = make_test_provider_service(tmp.path());
        let mut p = svc.get_provider("tokendance").unwrap().unwrap();
        assert_eq!(p.base_url, TOKENDANCE_GATEWAY);
        assert_eq!(p.api_type, "openai-completions");
        let models = svc.discover_models_from_payload(&p, &json!({"data":[
            {"id":"deepseek-v4.1-flash","supported_protocols":["openai:chat-completions"]},
            {"id":"mimo-v2.5-tts-voiceclone","supported_protocols":["openai:chat-completions"]},
            {"id":"image","supported_protocols":["openai:images"]},
            {"id":"unknown","supported_protocols":null}
        ]})).unwrap();
        assert_eq!(models.len(), 1);
        assert_eq!(models[0]["id"], "deepseek-v4.1-flash");
        assert_eq!(
            default_provider_headers("tokendance"),
            &[("X-App-URL", "https://deepchatai.cn")]
        );
        assert_eq!(
            ProviderCatalogService::token_dance_balance(&json!({"balance":{"balance":162811}}))
                .unwrap()["limit_remaining"],
            "¥0.162811"
        );
        assert!(ProviderCatalogService::token_dance_balance(&json!({"balance":{}})).is_err());
        p.api_key = "custom-key".into();
        p.base_url = "https://proxy.test/v1".into();
        assert_eq!(
            svc.test_connection_for_provider(&p).await.unwrap()["isOk"],
            false
        );
        assert!(
            svc.get_key_status_for_provider(&p)
                .await
                .unwrap_err()
                .contains("official gateway")
        );
    }

    #[tokio::test]
    async fn aiapi_network_preserves_model_features_and_optional_balance() {
        let tmp = tempfile::tempdir().unwrap();
        let svc = make_test_provider_service(tmp.path());
        let mut provider = svc.get_provider("aiapi-network").unwrap().unwrap();
        let models = svc.discover_models_from_payload(&provider, &json!({"data":[
            {"id":"chat-model","type":"text","name":"Chat Model","owned_by":"Lab",
             "context_length":128000,"max_output_tokens":16000,"features":["tools","vision"]},
            {"id":"plain","type":"text"},
            {"id":"image","type":"image"},
            {"id":"image-edit","type":"image"},
            {"id":"embed","type":"embeddings"},
            {"id":"video","type":"video"},
            {"id":"speech","type":"audio"}
        ]})).unwrap();
        assert_eq!(models.len(), 4);
        assert_eq!(models[0]["type"], "chat");
        assert_eq!(models[0]["name"], "Chat Model");
        assert_eq!(models[0]["ownedBy"], "Lab");
        assert_eq!(models[0]["contextLength"], 128000);
        assert_eq!(models[0]["maxTokens"], 16000);
        assert_eq!(models[0]["functionCall"], true);
        assert_eq!(models[0]["vision"], true);
        assert_eq!(models[0]["reasoning"], false);
        assert!(models[1].get("functionCall").is_none());
        assert_eq!(models[2]["type"], "imageGeneration");
        assert_eq!(models[2]["functionCall"], false);
        assert_eq!(models[3]["type"], "embedding");

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        provider.base_url = format!("http://{}/v1/", listener.local_addr().unwrap());
        let app = Router::new().route(
            "/v1/credits",
            get(|headers: HeaderMap| async move {
                match headers["authorization"].to_str().unwrap() {
                    "Bearer primary" => (
                        StatusCode::OK,
                        r#"{"balance_usd":12.5,"spent_this_month_usd":3.25}"#,
                    ),
                    "Bearer sub" => (StatusCode::FORBIDDEN, "{}"),
                    "Bearer unsupported" => (StatusCode::NOT_FOUND, "{}"),
                    _ => (StatusCode::UNAUTHORIZED, "{}"),
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        provider.api_key = "primary".into();
        assert_eq!(
            svc.get_key_status_for_provider(&provider).await.unwrap(),
            Some(json!({"usage":"$3.25","limit_remaining":"$12.50","remainNum":12.5}))
        );
        for key in ["sub", "unsupported"] {
            provider.api_key = key.into();
            assert!(
                svc.get_key_status_for_provider(&provider)
                    .await
                    .unwrap()
                    .is_none()
            );
        }
        provider.api_key = "invalid".into();
        assert!(svc.get_key_status_for_provider(&provider).await.is_err());
        server.abort();
    }

    #[tokio::test]
    async fn authenticated_catalog_presets_preserve_provider_specific_fields() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/v1/models",
            get(|headers: HeaderMap| async move {
                if headers.get("authorization").and_then(|v| v.to_str().ok())
                    == Some("Bearer test-key")
                {
                    (
                        StatusCode::OK,
                        r#"{"data":[{"id":"a","model_type":"text","task":"chat"}]}"#,
                    )
                } else {
                    (
                        StatusCode::UNAUTHORIZED,
                        r#"{"error":{"message":"invalid key"}}"#,
                    )
                }
            }),
        );
        let srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let tmp = tempfile::tempdir().unwrap();
        let svc = make_test_provider_service(tmp.path());
        let providers = svc.list_providers_raw().unwrap();
        let preset = |id: &str| providers.iter().find(|p| p.id == id).unwrap();
        for (id, domain) in [
            ("llmhub", "llmhub.com.cn"),
            ("aiapi-network", "aiapi.network"),
            ("quicksilverpro", "quicksilverpro.io"),
            ("stochedge", "stochedge.com"),
            ("nodecode", "nodecode.ai"),
            ("haryai", "haryai.com"),
            ("oaklm", "oaklm.com"),
            ("bullmodel", "bullmodel.com"),
            ("spicyapi", "spicyapi.ai"),
        ] {
            let mut provider = preset(id).clone();
            assert!(!provider.enable);
            assert!(provider.api_key.is_empty());
            assert_eq!(provider.api_type, "openai-completions");
            assert_eq!(provider.base_url, format!("https://api.{domain}/v1"));
            provider.base_url = format!("http://{addr}/v1/");
            for (key, ok) in [("test-key", true), ("invalid", false)] {
                provider.api_key = key.into();
                let check = svc.test_connection_for_provider(&provider).await.unwrap();
                assert_eq!(check["isOk"], ok, "{id}");
            }
        }
        let hub = svc
            .discover_models_from_payload(
                preset("llmhub"),
                &json!({"data":[
                    {"id":"qwen4-max", "supported_endpoint_types":["openai"]},
                    {"id":"gpt-6-luna","supported_endpoint_types":["openai-response","openai"]},
                    {"id":"other","supported_endpoint_types":["openai-response"]},
                    {"id":"gemini-3-pro-image","supported_endpoint_types":["openai"]},
                    {"id":"gemini-nano-banana-3","supported_endpoint_types":["openai"]},
                    {"id":"unknown"}
                ]}),
            )
            .unwrap();
        assert_eq!(
            hub.iter()
                .map(|m| m["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["qwen4-max", "gpt-6-luna"]
        );
        let cyber = svc.discover_models_from_payload(preset("nodecode"), &json!({"data":[
            {"id":"nodecode-decide-v1","kind":"chat"},
            {"id":"nodecode-image-v1","kind":"image"},
            {"id":"nodecode-cyber-v1","kind":"chat","context_length":1048576,"max_output_tokens":131072}
        ]})).unwrap();
        assert_eq!(cyber.len(), 1);
        assert_eq!(cyber[0]["id"], "nodecode-cyber-v1");
        assert_eq!(cyber[0]["contextLength"], 1048576);
        assert_eq!(cyber[0]["maxTokens"], 131072);
        assert!(
            svc.refresh_remote_models("nodecode")
                .await
                .unwrap_err()
                .contains("API key")
        );
        {
            let mut lxmone_live = preset("lxmone").clone();
            assert_eq!(lxmone_live.base_url, "https://lxmone.xyz/v1");
            lxmone_live.base_url = format!("http://{addr}/v1/");
            for (key, ok) in [("test-key", true), ("invalid", false)] {
                lxmone_live.api_key = key.into();
                let check = svc
                    .test_connection_for_provider(&lxmone_live)
                    .await
                    .unwrap();
                assert_eq!(check["isOk"], ok, "lxmone");
            }
        }
        srv.abort();

        let models = svc
            .discover_models_from_payload(
                preset("oaklm"),
                &json!({"data":[{
                    "id":"flash", "name":"Flash", "context_length":1000000,
                    "architecture":{"input_modalities":["text"]},
                    "top_provider":{"max_completion_tokens":16384},
                    "supported_parameters":["tools","reasoning"]
                }]}),
            )
            .unwrap();
        let model = &models[0];
        assert_eq!(model["providerId"], "oaklm");
        assert_eq!(model["name"], "Flash");
        assert_eq!(model["contextLength"], 1000000);
        assert_eq!(model["maxTokens"], 16384);
        assert_eq!(model["functionCall"], true);
        assert_eq!(model["reasoning"], true);
        assert_eq!(model["vision"], false);

        let models = svc
            .discover_models_from_payload(
                preset("quicksilverpro"),
                &json!({"data":[
                    {"id":"deepseek-v4.1-flash-1214","context_length":1048576},
                    {"id":"glm-5.4","context_length":1048576},
                    {"id":"jev-1.13","context_length":32000},
                    {"id":"trio-spark-v1.3","context_length":1024},
                    {"id":"flux.2-pro"},
                    {"id":"qwen3-tts","context_length":0},
                    {"id":"text-embedding-3-small","context_length":8192}
                ]}),
            )
            .unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0]["id"], "deepseek-v4.1-flash-1214");
        assert_eq!(models[0]["providerId"], "quicksilverpro");
        assert_eq!(models[0]["contextLength"], 1048576);
        assert_eq!(models[1]["id"], "glm-5.4");
        // Chat attachment routing reads the profile, before and after a model refresh.
        for refreshed in [false, true] {
            if refreshed {
                svc.persist_discovered_models("quicksilverpro", &models, "remote")
                    .unwrap();
            }
            for (model, vision) in models.iter().zip([true, false]) {
                let id = model["id"].as_str().unwrap();
                assert_eq!(model["vision"], vision, "{id}");
                let (caps, _) = svc.generation_profile("quicksilverpro", id, &json!({}));
                assert_eq!(caps.vision, vision, "{id} refreshed={refreshed}");
            }
        }

        let lxmone = preset("lxmone").clone();
        assert_eq!(lxmone.name, "lxmone.xyz");
        assert!(!lxmone.enable);
        assert!(lxmone.api_key.is_empty());
        assert_eq!(lxmone.api_type, "openai-completions");
        assert_eq!(lxmone.base_url, "https://lxmone.xyz/v1");
        assert_eq!(
            lxmone
                .extra
                .pointer("/websites/docs")
                .and_then(Value::as_str),
            Some("https://lxmone.xyz/docs/")
        );
        assert_eq!(
            lxmone
                .extra
                .pointer("/websites/apiKey")
                .and_then(Value::as_str),
            Some("https://lxmone.xyz/keys")
        );
        assert!(
            svc.refresh_remote_models("lxmone")
                .await
                .unwrap_err()
                .contains("API key")
        );
        let lxmone_empty = svc.test_connection_for_provider(&lxmone).await.unwrap();
        assert_eq!(lxmone_empty["isOk"], false);

        let bundled = svc.db_models_for_provider("lxmone");
        let bundled_ids: Vec<_> = bundled.iter().map(|m| m["id"].as_str().unwrap()).collect();
        assert_eq!(
            bundled_ids,
            [
                "gpt-6.2-sol",
                "gemini-4-hydrogen",
                "claude-fable-5-1-kiro",
                "claude-opus-5-5-kiro",
                "seedream-5.5",
                "gpt-image-2.6",
                "nano-banana-3",
            ]
        );
        assert!(bundled.iter().all(|m| m["enabled"] == false));

        let lxmone_discovered = svc
            .discover_models_from_payload(
                &lxmone,
                &json!({"data":[
                    {"id":"gpt-6.2-sol"},
                    {"id":"gemini-4-hydrogen"},
                    {"id":"claude-fable-5-1-kiro"},
                    {"id":"claude-opus-5-5-kiro"},
                    {"id":"seedream-5.5"},
                    {"id":"gpt-image-2.6"},
                    {"id":"nano-banana-3"},
                    {"id":"gpt-image-2.6-edit"},
                    {"id":"seedance-2.6-flash"},
                    {"id":"happywan"},
                    {"id":"wan3.0-video"},
                    {"id":"veo-3-video","purpose":"video"},
                    {"id":"whisper-1","purpose":"audio"},
                    {"id":"text-embedding-3-small"},
                    {"id":"unavailable-model","available":false}
                ]}),
            )
            .unwrap();
        let discovered_ids: Vec<_> = lxmone_discovered
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            discovered_ids,
            [
                "gpt-6.2-sol",
                "gemini-4-hydrogen",
                "claude-fable-5-1-kiro",
                "claude-opus-5-5-kiro",
                "seedream-5.5",
                "gpt-image-2.6",
                "nano-banana-3",
            ]
        );
        assert_eq!(lxmone_discovered[0]["type"], "chat");
        assert_eq!(lxmone_discovered[0]["vision"], true);
        assert_eq!(lxmone_discovered[2]["type"], "chat");
        assert_eq!(lxmone_discovered[2]["vision"], true);
        assert_eq!(lxmone_discovered[2]["reasoning"], false);
        assert_eq!(lxmone_discovered[4]["type"], "imageGeneration");
        assert_eq!(lxmone_discovered[5]["type"], "imageGeneration");
        assert_eq!(lxmone_discovered[6]["type"], "imageGeneration");

        // Pre-refresh: enabling a bundled lxmone model applies saved model_status
        // in both build_catalog_snapshot and models.getProviderCatalog.
        svc.handle_route(
            "models.setStatus",
            &json!({"providerId": "lxmone", "modelId": "gpt-6.2-sol", "enabled": true}),
        )
        .await
        .unwrap()
        .unwrap();
        let pre_snap = svc
            .handle_route("providers.catalog.get", &json!({"providerId": "lxmone"}))
            .await
            .unwrap()
            .unwrap();
        let pre_snap_models = pre_snap["catalog"]["models"].as_array().unwrap();
        assert_eq!(pre_snap_models.len(), 7);
        assert_eq!(pre_snap_models[0]["id"], "gpt-6.2-sol");
        assert_eq!(pre_snap_models[0]["enabled"], true);
        assert!(pre_snap_models[1..].iter().all(|m| m["enabled"] == false));

        let pre_cat = svc
            .handle_route(
                "models.getProviderCatalog",
                &json!({"providerId": "lxmone"}),
            )
            .await
            .unwrap()
            .unwrap();
        let pre_db_models = pre_cat["catalog"]["dbProviderModels"].as_array().unwrap();
        assert_eq!(pre_db_models.len(), 7);
        assert_eq!(pre_db_models[0]["id"], "gpt-6.2-sol");
        assert_eq!(pre_db_models[0]["enabled"], true);
        assert!(pre_db_models[1..].iter().all(|m| m["enabled"] == false));

        // Post-refresh: persisted remote catalog replaces the static bundle in settings
        // while preserving saved model_status.
        let config_key = json!({"providerId": "lxmone", "modelId": "gpt-6.2-sol"});
        let before = svc
            .handle_route("models.getConfig", &config_key)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(before["config"]["maxTokens"], 32_000);
        let remote_subset = svc
            .discover_models_from_payload(
                &lxmone,
                &json!({"data":[
                    {"id":"gpt-6.2-sol"},
                    {"id":"gpt-6.3-astra"}
                ]}),
            )
            .unwrap();
        svc.persist_discovered_models("lxmone", &remote_subset, "remote")
            .unwrap();
        let after = svc
            .handle_route("models.getConfig", &config_key)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(after["config"]["maxTokens"], before["config"]["maxTokens"]);
        let post_cat = svc
            .handle_route(
                "models.getProviderCatalog",
                &json!({"providerId": "lxmone"}),
            )
            .await
            .unwrap()
            .unwrap();
        let post_db_models = post_cat["catalog"]["dbProviderModels"].as_array().unwrap();
        let post_ids: Vec<_> = post_db_models
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        assert_eq!(post_ids, ["gpt-6.2-sol", "gpt-6.3-astra"]);
        assert_eq!(post_db_models[0]["enabled"], true);
        assert_eq!(post_db_models[1]["enabled"], false);

        let post_snap = svc
            .handle_route("providers.catalog.get", &json!({"providerId": "lxmone"}))
            .await
            .unwrap()
            .unwrap();
        let post_snap_ids: Vec<_> = post_snap["catalog"]["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        assert_eq!(post_snap_ids, ["gpt-6.2-sol", "gpt-6.3-astra"]);

        let models = svc
            .discover_models_from_payload(
                preset("stochedge"),
                &json!({"data":[
                    {"id":"claude-opus-5-6","owned_by":"claude","supported_endpoint_types":["anthropic","openai"]},
                    {"id":"gpt-6.3-astra","owned_by":"openai","supported_endpoint_types":["openai"]},
                    {"id":"gemini-4-neon","owned_by":"google gemini","supported_endpoint_types":["gemini","openai"]},
                    {"id":"gemini-2.0-flash-lite","owned_by":"google gemini","supported_endpoint_types":["gemini","openai"]},
                    {"id":"responses-only","owned_by":"openai","supported_endpoint_types":["openai-response"]},
                    {"id":"text-embedding-ada-002","owned_by":"openai","supported_endpoint_types":["embeddings"]},
                    {"id":"text-embedding-3-small","owned_by":"openai","supported_endpoint_types":["openai","embeddings"]},
                    {"id":"text-embedding-3-large","owned_by":"openai"},
                    {"id":"gpt-image-1","owned_by":"openai","supported_endpoint_types":["openai"]},
                    {"id":"untagged","owned_by":"openai"}
                ]}),
            )
            .unwrap();
        let ids: Vec<_> = models.iter().map(|m| m["id"].as_str().unwrap()).collect();
        assert_eq!(
            ids,
            [
                "claude-opus-5-6",
                "gpt-6.3-astra",
                "gemini-4-neon",
                "gemini-2.0-flash-lite"
            ]
        );
        for refreshed in [false, true] {
            if refreshed {
                svc.persist_discovered_models("stochedge", &models, "remote")
                    .unwrap();
            }
            for (model, expected_reasoning) in models.iter().zip([true, true, true, false]) {
                let id = model["id"].as_str().unwrap();
                assert_eq!(model["providerId"], "stochedge", "{id}");
                assert_eq!(model["vision"], true, "{id}");
                assert_eq!(model["reasoning"], expected_reasoning, "{id}");
                assert_eq!(model["functionCall"], true, "{id}");
                let (caps, _) = svc.generation_profile("stochedge", id, &json!({}));
                assert!(caps.vision, "{id} refreshed={refreshed}");
                assert_eq!(
                    caps.reasoning, expected_reasoning,
                    "{id} refreshed={refreshed}"
                );
            }
        }

        let models = svc
            .discover_models_from_payload(
                preset("hips"),
                &json!({"data":[
                    {"id":"chat","hips":{"task":"chat","context_length":131072,
                        "max_output_tokens":8192,"reasoning_levels":["low","high"],
                        "features":{"approved":["tools"],"personal":["vision"]}}},
                    {"id":"chat","hips":{"task":"chat"}},
                    {"id":"embed","hips":{"task":"embedding","reasoning_levels":null}},
                    {"id":"image","hips":{"task":"image_generation"}},
                    {"id":"voice","hips":{"task":"speech"}},
                    {"id":"text","hips":{"task":"transcription"}}
                ]}),
            )
            .unwrap();
        let kinds: Vec<_> = models
            .iter()
            .map(|m| (m["id"].as_str().unwrap(), m["type"].as_str().unwrap()))
            .collect();
        assert_eq!(
            kinds,
            [
                ("chat", "chat"),
                ("embed", "embedding"),
                ("image", "imageGeneration")
            ]
        );
        assert_eq!(models[0]["contextLength"], 131_072);
        assert_eq!(models[0]["maxTokens"], 8192);
        assert_eq!(models[0]["functionCall"], true);
        assert_eq!(models[0]["vision"], true);
        assert_eq!(models[0]["reasoning"], true);
        assert_eq!(models[1]["reasoning"], false);

        let models = svc
            .discover_models_from_payload(
                preset("spicyapi"),
                &json!({"data":[
                    {"id":"deepseek/v4.1-flash/chat","modality":"text","task":"chat"},
                    {"id":"seedream/text-to-image","modality":"image","task":"text-to-image"},
                    {"id":"speech/chat","modality":"text","task":"audio"},
                    {"id":"legacy","modality":"text"},
                    {"id":"legacy/chat"},
                    {"id":"unknown"}
                ]}),
            )
            .unwrap();
        let ids: Vec<_> = models.iter().map(|m| m["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["deepseek/v4.1-flash/chat", "legacy", "legacy/chat"]);
        assert!(models.iter().all(|m| m["providerId"] == "spicyapi"));

        let provider = preset("haryai");
        let models = svc.discover_models_from_payload(provider, &json!({"data":[
            {"id":"a","model_type":"image"}, {"id":"untyped"},
            {"id":"a","model_type":"text","display_name":" Flash ","contextTokens":1048576,"readsImages":true},
            {"id":"b","model_type":"text","readsImages":false}
        ]})).unwrap();
        assert_eq!(models.len(), 2);
        assert_eq!(models[0]["name"], "Flash");
        assert_eq!(models[0]["contextLength"], 1048576);
        assert_eq!(models[0]["vision"], true);
        assert_eq!(models[1]["name"], "b");
        assert_eq!(models[1]["vision"], false);
    }

    #[tokio::test]
    async fn lxmone_presets_saved_status_refresh_and_custom_override() {
        let payload = Arc::new(std::sync::Mutex::new(json!({"data": []})));
        let payload_state = Arc::clone(&payload);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route(
            "/v1/models",
            get(move |headers: HeaderMap| {
                let payload_state = Arc::clone(&payload_state);
                async move {
                    if headers.get("authorization").and_then(|v| v.to_str().ok())
                        == Some("Bearer test-key")
                    {
                        let body = payload_state.lock().unwrap().to_string();
                        (StatusCode::OK, body)
                    } else {
                        (
                            StatusCode::UNAUTHORIZED,
                            r#"{"error":{"message":"invalid key"}}"#.to_string(),
                        )
                    }
                }
            }),
        );
        let srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let tmp = tempfile::tempdir().unwrap();
        let svc = make_test_provider_service(tmp.path());
        svc.handle_route(
            "providers.update",
            &json!({
                "providerId": "lxmone",
                "updates": {
                    "baseUrl": format!("http://{addr}/v1"),
                    "apiKey": "test-key",
                    "enable": true
                }
            }),
        )
        .await
        .unwrap()
        .unwrap();

        // (a) Before the first refresh, enabling a bundled model applies saved status across
        // providers.catalog.list, models.getProviderCatalog.dbProviderModels, and models.listRuntime.
        svc.handle_route(
            "models.setStatus",
            &json!({"providerId": "lxmone", "modelId": "gpt-6.2-sol", "enabled": true}),
        )
        .await
        .unwrap()
        .unwrap();

        let pre_list = svc
            .handle_route(
                "providers.catalog.list",
                &json!({"providerIds": ["lxmone"]}),
            )
            .await
            .unwrap()
            .unwrap();
        let pre_snap = &pre_list["catalogs"][0];
        assert_eq!(pre_snap["source"], "provider-db");
        assert_eq!(pre_snap["status"], "unknown");
        let pre_snap_models = pre_snap["models"].as_array().unwrap();
        assert_eq!(pre_snap_models.len(), 7);
        assert_eq!(pre_snap_models[0]["id"], "gpt-6.2-sol");
        assert_eq!(pre_snap_models[0]["enabled"], true);
        assert!(pre_snap_models[1..].iter().all(|m| m["enabled"] == false));

        let pre_cat = svc
            .handle_route(
                "models.getProviderCatalog",
                &json!({"providerId": "lxmone"}),
            )
            .await
            .unwrap()
            .unwrap();
        let pre_db_models = pre_cat["catalog"]["dbProviderModels"].as_array().unwrap();
        assert_eq!(pre_db_models.len(), 7);
        assert_eq!(pre_db_models[0]["id"], "gpt-6.2-sol");
        assert_eq!(pre_db_models[0]["enabled"], true);
        assert!(pre_db_models[1..].iter().all(|m| m["enabled"] == false));

        let pre_runtime = svc
            .handle_route("models.listRuntime", &json!({"providerId": "lxmone"}))
            .await
            .unwrap()
            .unwrap();
        let pre_runtime_ids: Vec<_> = pre_runtime["models"]
            .as_array()
            .unwrap()
            .iter()
            .map(|m| m["id"].as_str().unwrap())
            .collect();
        assert_eq!(pre_runtime_ids, ["gpt-6.2-sol"]);

        // (b) Successful refresh returning 1 disabled model replaces the 7 presets in settings.
        *payload.lock().unwrap() = json!({"data": [{"id": "new-chat"}]});
        let refreshed = svc.refresh_remote_models("lxmone").await.unwrap();
        assert_eq!(refreshed.len(), 1);
        assert_eq!(refreshed[0]["id"], "new-chat");
        assert_eq!(refreshed[0]["enabled"], false);

        let after_one_cat = svc
            .handle_route(
                "models.getProviderCatalog",
                &json!({"providerId": "lxmone"}),
            )
            .await
            .unwrap()
            .unwrap();
        let after_one_db = after_one_cat["catalog"]["dbProviderModels"]
            .as_array()
            .unwrap();
        assert_eq!(after_one_db.len(), 1);
        assert_eq!(after_one_db[0]["id"], "new-chat");
        assert_eq!(after_one_db[0]["enabled"], false);

        // (c) Successful refresh returning only an explicitly unavailable model reports remote/fresh
        // with empty provider rows (no stale presets) and excludes the previously enabled model.
        *payload.lock().unwrap() = json!({"data": [{"id": "gpt-6.2-sol", "available": false}]});
        let empty_refreshed = svc.refresh_remote_models("lxmone").await.unwrap();
        assert!(empty_refreshed.is_empty());

        let empty_list = svc
            .handle_route(
                "providers.catalog.list",
                &json!({"providerIds": ["lxmone"]}),
            )
            .await
            .unwrap()
            .unwrap();
        let empty_snap = &empty_list["catalogs"][0];
        assert_eq!(empty_snap["source"], "remote");
        assert_eq!(empty_snap["status"], "fresh");
        assert!(empty_snap["models"].as_array().unwrap().is_empty());

        let empty_cat = svc
            .handle_route(
                "models.getProviderCatalog",
                &json!({"providerId": "lxmone"}),
            )
            .await
            .unwrap()
            .unwrap();
        assert!(
            empty_cat["catalog"]["dbProviderModels"]
                .as_array()
                .unwrap()
                .is_empty()
        );

        let empty_runtime = svc
            .handle_route("models.listRuntime", &json!({"providerId": "lxmone"}))
            .await
            .unwrap()
            .unwrap();
        assert!(empty_runtime["models"].as_array().unwrap().is_empty());

        // (d) Custom model sharing an ID overrides bundled/remote rows without duplicating IDs,
        // while distinct custom models remain preserved across both pre-refresh and empty refreshes.
        let tmp2 = tempfile::tempdir().unwrap();
        let svc2 = make_test_provider_service(tmp2.path());
        svc2.handle_route(
            "models.saveCustom",
            &json!({
                "providerId": "lxmone",
                "model": {"id": "gpt-6.2-sol", "name": "Custom GPT-6.2 Sol"}
            }),
        )
        .await
        .unwrap()
        .unwrap();
        svc2.handle_route(
            "models.saveCustom",
            &json!({
                "providerId": "lxmone",
                "model": {"id": "custom-extra", "name": "Custom Extra"}
            }),
        )
        .await
        .unwrap()
        .unwrap();

        let pre_custom_cat = svc2
            .handle_route(
                "models.getProviderCatalog",
                &json!({"providerId": "lxmone"}),
            )
            .await
            .unwrap()
            .unwrap();
        let pre_custom_db = pre_custom_cat["catalog"]["dbProviderModels"]
            .as_array()
            .unwrap();
        assert_eq!(pre_custom_db.len(), 8);
        let gpt_rows: Vec<_> = pre_custom_db
            .iter()
            .filter(|m| m["id"] == "gpt-6.2-sol")
            .collect();
        assert_eq!(gpt_rows.len(), 1);
        assert_eq!(gpt_rows[0]["isCustom"], true);
        assert_eq!(gpt_rows[0]["name"], "Custom GPT-6.2 Sol");
        assert!(pre_custom_db.iter().any(|m| m["id"] == "custom-extra"));

        // Post-refresh custom override and preservation after empty refresh.
        svc.handle_route(
            "models.saveCustom",
            &json!({
                "providerId": "lxmone",
                "model": {"id": "gpt-6.2-sol", "name": "Custom Post Refresh"}
            }),
        )
        .await
        .unwrap()
        .unwrap();
        *payload.lock().unwrap() =
            json!({"data": [{"id": "gpt-6.2-sol"}, {"id": "claude-fable-5-1-kiro"}]});
        svc.refresh_remote_models("lxmone").await.unwrap();
        let post_custom_cat = svc
            .handle_route(
                "models.getProviderCatalog",
                &json!({"providerId": "lxmone"}),
            )
            .await
            .unwrap()
            .unwrap();
        let post_custom_db = post_custom_cat["catalog"]["dbProviderModels"]
            .as_array()
            .unwrap();
        assert_eq!(post_custom_db.len(), 2);
        let post_gpt_rows: Vec<_> = post_custom_db
            .iter()
            .filter(|m| m["id"] == "gpt-6.2-sol")
            .collect();
        assert_eq!(post_gpt_rows.len(), 1);
        assert_eq!(post_gpt_rows[0]["isCustom"], true);
        assert_eq!(post_gpt_rows[0]["name"], "Custom Post Refresh");
        let fable_row = post_custom_db
            .iter()
            .find(|m| m["id"] == "claude-fable-5-1-kiro")
            .unwrap();
        assert_eq!(fable_row["contextLength"], 1_000_000);

        srv.abort();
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
                    if ok_auth
                        && matches!(
                            parsed["model"].as_str(),
                            Some("deepseek-v4.1-flash" | "z-ai/glm-5.3-flash" | "gpt-oss-20b")
                        )
                    {
                        (
                            StatusCode::OK,
                            r#"{"choices":[{"message":{"content":"hi"}}]}"#,
                        )
                    } else {
                        (
                            StatusCode::UNAUTHORIZED,
                            r#"{"error":{"message":"bad auth or model"}}"#,
                        )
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
                        (
                            StatusCode::UNAUTHORIZED,
                            r#"{"error":{"message":"invalid key"}}"#,
                        )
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
        for id in ["droprouter", "voight", "sidehop"] {
            let provider = ProviderRecord {
                id: id.into(),
                ..droprouter.clone()
            };
            assert_eq!(
                svc.test_connection_for_provider(&provider).await.unwrap()["isOk"],
                true,
                "{id}"
            );
        }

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
        let ppio_status = svc
            .get_key_status_for_provider(&ppio)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ppio_status["limit_remaining"], "¥2.5");
        assert_eq!(ppio_status["remainNum"], 25000.0);

        srv.abort();
    }

    type TestProviderHarness = (
        Arc<ProviderCatalogService>,
        Arc<Mutex<Vec<(String, Value)>>>,
    );

    fn make_test_provider_service_with_events(dir: &Path) -> TestProviderHarness {
        let storage = Arc::new(StorageRuntime::start(dir.to_path_buf()).unwrap());
        let handle = open_main_db_handle(&storage, None, Some(&[9u8; 32])).unwrap();
        let events: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
        let events_sink = Arc::clone(&events);
        let ctx = Arc::new(CoreRuntimeContext::new(
            dir.to_path_buf(),
            dir.to_path_buf(),
            dir.join("resources"),
            "1.2.1-test".into(),
            Some([9u8; 32]),
            Arc::new(move |name, payload| {
                events_sink.lock().unwrap().push((name, payload));
            }),
            Arc::new(StandaloneHostBridge),
        ));
        let oauth = Arc::new(OAuthManager::new(
            Arc::clone(&storage),
            handle.clone(),
            Arc::clone(&ctx),
        ));
        (
            Arc::new(ProviderCatalogService::new(storage, handle, ctx, oauth)),
            events,
        )
    }

    fn write_varint(buf: &mut Vec<u8>, mut val: u64) {
        loop {
            let mut byte = (val & 0x7f) as u8;
            val >>= 7;
            if val != 0 {
                byte |= 0x80;
            }
            buf.push(byte);
            if val == 0 {
                break;
            }
        }
    }

    fn write_synthetic_cherry_leveldb_wal(dir: &Path, providers: Value) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("CURRENT"), "MANIFEST-000001\n").unwrap();

        let key = b"_file://\x00\x01persist:cherry-studio";
        let root = json!({
            "llm": json!({ "providers": providers }).to_string(),
        })
        .to_string();
        let mut val = Vec::with_capacity(1 + root.len());
        val.push(0x01);
        val.extend_from_slice(root.as_bytes());

        let mut batch = Vec::new();
        batch.extend_from_slice(&1u64.to_le_bytes());
        batch.extend_from_slice(&1u32.to_le_bytes());
        batch.push(1u8); // Put
        write_varint(&mut batch, key.len() as u64);
        batch.extend_from_slice(key);
        write_varint(&mut batch, val.len() as u64);
        batch.extend_from_slice(&val);

        let mut wal = Vec::new();
        wal.extend_from_slice(&0x1234_5678u32.to_le_bytes());
        wal.extend_from_slice(&(batch.len() as u16).to_le_bytes());
        wal.push(1u8); // FULL record
        wal.extend_from_slice(&batch);
        fs::write(dir.join("000003.log"), wal).unwrap();
    }

    fn create_synthetic_alma_db(db_path: &Path) {
        fs::create_dir_all(db_path.parent().unwrap()).unwrap();
        let conn = Connection::open(db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE providers (
                id TEXT,
                name TEXT,
                type TEXT,
                api_key TEXT,
                base_url TEXT,
                api_format TEXT,
                enabled INTEGER,
                models TEXT,
                available_models TEXT
            );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO providers VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                "deepseek",
                "DeepSeek",
                "deepseek",
                "sk-alma-secret-deepseek-9999",
                "https://api.deepseek.com/v1",
                "",
                1,
                json!([{ "id": "deepseek-reasoner", "name": "DeepSeek Reasoner" }]).to_string(),
                "[]",
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO providers VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                "my-gw",
                "Team Gateway",
                "openai-compatible",
                "sk-alma-custom-gw-8888",
                "https://gw.example.com/v1",
                "",
                1,
                json!([{ "id": "jev-1.13.0", "name": "Jev 1.13.0" }]).to_string(),
                "[]",
            ],
        )
        .unwrap();
        // ACP rows and placeholder keys must be excluded from preview.
        conn.execute(
            "INSERT INTO providers VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                "acp-ignored",
                "ACP Ignored",
                "acp",
                "sk-acp-should-ignore",
                "https://acp.example.com",
                "",
                1,
                "[]",
                "[]",
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO providers VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                "placeholder-ignored",
                "Placeholder",
                "openai",
                "your-api-key",
                "https://api.openai.com/v1",
                "",
                1,
                "[]",
                "[]",
            ],
        )
        .unwrap();
    }

    fn create_synthetic_cc_switch_db(db_path: &Path) {
        fs::create_dir_all(db_path.parent().unwrap()).unwrap();
        let conn = Connection::open(db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE providers (
                id TEXT,
                app_type TEXT,
                name TEXT,
                settings_config TEXT,
                meta TEXT
            );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO providers VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                "deepseek",
                "claude",
                "DeepSeek Claude",
                json!({
                    "env": {
                        "ANTHROPIC_BASE_URL": "https://api.deepseek.com/anthropic",
                        "ANTHROPIC_AUTH_TOKEN": "sk-ccswitch-deepseek-5555",
                        "ANTHROPIC_MODEL": "deepseek-v4-pro"
                    }
                })
                .to_string(),
                "{}",
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO providers VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                "opencode-gw",
                "opencode",
                "OpenCode Gateway",
                json!({
                    "npm": "@ai-sdk/openai-compatible",
                    "options": {
                        "apiKey": "sk-ccswitch-opencode-4444",
                        "baseURL": "https://opencode.example.com/v1"
                    },
                    "models": {
                        "gpt-5.4": { "name": "GPT-5.4" }
                    }
                })
                .to_string(),
                "{}",
            ],
        )
        .unwrap();
        // Codex rows must be ignored.
        conn.execute(
            "INSERT INTO providers VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                "codex-row",
                "codex",
                "Codex",
                json!({ "auth": { "OPENAI_API_KEY": "sk-codex-ignored" } }).to_string(),
                "{}",
            ],
        )
        .unwrap();
    }

    #[test]
    fn simple_yaml_keeps_escaped_single_quotes() {
        let parsed = parse_simple_yaml(
            "llm:\n  providers:\n    - name: 'Bob''s relay' # team\n      apiKey: 'sk-it''s'\n",
        )
        .unwrap();
        assert_eq!(
            parsed.pointer("/llm/providers/0/name"),
            Some(&json!("Bob's relay"))
        );
        assert_eq!(
            parsed.pointer("/llm/providers/0/apiKey"),
            Some(&json!("sk-it's"))
        );
    }

    #[test]
    fn p01_import_scan_empty_valid_and_corrupt_sources_never_leak_raw_keys() {
        let data_dir = tempfile::tempdir().unwrap();
        let svc = make_test_provider_service(data_dir.path());

        // 1. Empty isolated HOME -> all 5 sources reported as not_found.
        let empty_home = tempfile::tempdir().unwrap();
        let empty_scan = svc
            .scan_provider_imports(&json!({
                "homeDir": empty_home.path().display().to_string(),
                "platform": "darwin"
            }))
            .unwrap();
        assert!(!empty_scan["sessionId"].as_str().unwrap().is_empty());
        assert_eq!(
            empty_scan["sourceOrder"],
            json!(["cc-switch", "alma", "cherry-studio", "hermes", "openclaw"])
        );
        let empty_sources = empty_scan["sources"].as_array().unwrap();
        assert_eq!(empty_sources.len(), 5);
        for s in empty_sources {
            assert_eq!(s["status"], "not_found");
            assert_eq!(s["providerCount"], 0);
            assert_eq!(s["selectable"], false);
        }
        assert!(empty_scan["providers"].as_array().unwrap().is_empty());

        // 2. Unsupported platform -> explicit unsupported_platform status & message.
        let unsupported = svc
            .scan_provider_imports(&json!({
                "homeDir": empty_home.path().display().to_string(),
                "platform": "freebsd"
            }))
            .unwrap();
        for s in unsupported["sources"].as_array().unwrap() {
            assert_eq!(s["status"], "unsupported_platform");
            assert!(s["message"].as_str().is_some_and(|m| !m.is_empty()));
        }

        // 3. Mixed valid sources (CC Switch, Alma, Cherry Studio, Hermes) + corrupt OpenClaw JSON.
        let iso_home = tempfile::tempdir().unwrap();
        create_synthetic_cc_switch_db(&iso_home.path().join(".cc-switch/cc-switch.db"));
        create_synthetic_alma_db(
            &iso_home
                .path()
                .join("Library/Application Support/alma/chat_threads.db"),
        );
        write_synthetic_cherry_leveldb_wal(
            &iso_home
                .path()
                .join("Library/Application Support/CherryStudio/Local Storage/leveldb"),
            json!([
                {
                    "id": "ppio",
                    "name": "PPIO",
                    "type": "openai",
                    "apiKey": "sk-cherry-ppio-7777",
                    "apiHost": "https://api.ppinfra.com/v3/openai",
                    "models": [{ "id": "deepseek-r1", "name": "DeepSeek R1" }]
                }
            ]),
        );
        fs::create_dir_all(iso_home.path().join(".hermes")).unwrap();
        fs::write(
            iso_home.path().join(".hermes/config.yaml"),
            [
                "llm:",
                "  providers:",
                "    - id: openai",
                "      name: OpenAI",
                "      type: openai",
                "      apiKey: sk-hermes-openai-6666",
                "      baseUrl: https://api.openai.com/v1",
                "      models:",
                "        - id: gpt-4o",
                "          name: GPT-4o",
            ]
            .join("\n"),
        )
        .unwrap();
        fs::create_dir_all(iso_home.path().join(".openclaw")).unwrap();
        fs::write(
            iso_home.path().join(".openclaw/gateway.yaml"),
            "{\"providers\": [corrupt-json",
        )
        .unwrap();

        let scan = svc
            .scan_provider_imports(&json!({
                "homeDir": iso_home.path().display().to_string(),
                "platform": "darwin"
            }))
            .unwrap();

        // Security invariant: raw API keys MUST NEVER appear anywhere in scan preview output!
        let serialized_preview = scan.to_string();
        for raw_secret in [
            "sk-alma-secret-deepseek-9999",
            "sk-alma-custom-gw-8888",
            "sk-ccswitch-deepseek-5555",
            "sk-ccswitch-opencode-4444",
            "sk-cherry-ppio-7777",
            "sk-hermes-openai-6666",
        ] {
            assert!(
                !serialized_preview.contains(raw_secret),
                "raw secret leaked into scan preview: {raw_secret}"
            );
        }

        let find_src = |id: &str| {
            scan["sources"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["id"] == id)
                .unwrap()
                .clone()
        };
        assert_eq!(find_src("cc-switch")["status"], "found");
        assert_eq!(find_src("cc-switch")["providerCount"], 2);
        assert_eq!(find_src("alma")["status"], "found");
        assert_eq!(find_src("alma")["providerCount"], 2);
        assert_eq!(find_src("cherry-studio")["status"], "found");
        assert_eq!(find_src("cherry-studio")["providerCount"], 1);
        assert_eq!(find_src("hermes")["status"], "found");
        assert_eq!(find_src("hermes")["providerCount"], 1);
        assert_eq!(find_src("openclaw")["status"], "error");
        assert_eq!(find_src("openclaw")["selectable"], false);
        assert!(find_src("openclaw")["message"].as_str().is_some());

        let providers = scan["providers"].as_array().unwrap();
        assert_eq!(providers.len(), 6);
        let alma_ds = providers
            .iter()
            .find(|p| p["id"] == "alma:deepseek")
            .unwrap();
        assert_eq!(alma_ds["apiKeyMasked"], "sk-a...9999");
        assert_eq!(alma_ds["targetKind"], "builtin");
        assert_eq!(alma_ds["targetProviderId"], "deepseek");
        assert_eq!(alma_ds["modelPreview"], json!(["DeepSeek Reasoner"]));

        let cc_ds = providers
            .iter()
            .find(|p| p["id"] == "cc-switch:claude:deepseek")
            .unwrap();
        assert!(
            cc_ds["warnings"]
                .as_array()
                .unwrap()
                .contains(&json!("credential_only_import"))
        );

        // 4. Windows APPDATA / USERPROFILE path resolution + corrupt Alma SQLite.
        let win_home = tempfile::tempdir().unwrap();
        let win_appdata = win_home.path().join("AppData/Roaming");
        fs::create_dir_all(win_appdata.join("alma")).unwrap();
        fs::write(win_appdata.join("alma/chat_threads.db"), "not-a-sqlite-db").unwrap();
        fs::create_dir_all(win_home.path().join(".hermes")).unwrap();
        fs::write(
            win_home.path().join(".hermes/config.yaml"),
            "llm:\n  providers:\n    - id: win-gw\n      name: Win GW\n      type: openai-compatible\n      apiKey: sk-win-secret-1234\n      baseUrl: https://win.example.com/v1\n",
        )
        .unwrap();
        let win_scan = svc
            .scan_provider_imports(&json!({
                "homeDir": win_home.path().display().to_string(),
                "appDataDir": win_appdata.display().to_string(),
                "platform": "win32"
            }))
            .unwrap();
        let win_alma = win_scan["sources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "alma")
            .unwrap();
        assert_eq!(win_alma["status"], "error");
        assert_eq!(win_alma["configPath"], "%APPDATA%\\alma\\chat_threads.db");
        let win_hermes = win_scan["sources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "hermes")
            .unwrap();
        assert_eq!(win_hermes["status"], "found");
        assert_eq!(
            win_hermes["configPath"],
            "%USERPROFILE%\\.hermes\\config.yaml"
        );
    }

    #[test]
    fn p01_import_apply_session_validation_conflicts_encryption_and_restart_persistence() {
        let data_dir = tempfile::tempdir().unwrap();
        let (svc, events) = make_test_provider_service_with_events(data_dir.path());

        // 1. Missing / unknown sessionId must error cleanly (never silent all-zero).
        let err_missing = svc
            .apply_provider_imports(&json!({
                "sessionId": "",
                "selections": [{ "sourceId": "alma", "providerIds": ["alma:deepseek"] }]
            }))
            .unwrap_err();
        assert!(err_missing.contains("sessionId"));

        let err_unknown = svc
            .apply_provider_imports(&json!({
                "sessionId": "nonexistent-session-id",
                "selections": [{ "sourceId": "alma", "providerIds": ["alma:deepseek"] }]
            }))
            .unwrap_err();
        assert!(err_unknown.contains("not found or expired"));

        // Prepare isolated HOME with Alma, Hermes, and OpenClaw (Hermes & OpenClaw both map to `openai`).
        let iso_home = tempfile::tempdir().unwrap();
        create_synthetic_alma_db(
            &iso_home
                .path()
                .join("Library/Application Support/alma/chat_threads.db"),
        );
        fs::create_dir_all(iso_home.path().join(".hermes")).unwrap();
        fs::write(
            iso_home.path().join(".hermes/config.yaml"),
            [
                "llm:",
                "  providers:",
                "    - id: openai",
                "      name: OpenAI",
                "      type: openai",
                "      apiKey: sk-hermes-first-1111",
                "      baseUrl: https://api.openai.com/v1",
                "      models:",
                "        - id: gpt-4o",
                "          name: GPT-4o",
            ]
            .join("\n"),
        )
        .unwrap();
        fs::create_dir_all(iso_home.path().join(".openclaw")).unwrap();
        fs::write(
            iso_home.path().join(".openclaw/gateway.yaml"),
            [
                "providers:",
                "  - id: openai",
                "    name: OpenAI",
                "    type: openai",
                "    apiKey: sk-openclaw-wins-2222",
                "    baseUrl: https://api.openai.com/v1",
                "    models:",
                "      - id: gpt-4.1",
                "        name: GPT-4.1",
            ]
            .join("\n"),
        )
        .unwrap();

        let scan_input = json!({
            "homeDir": iso_home.path().display().to_string(),
            "platform": "darwin"
        });

        // 2. Expired sessionId must fail cleanly.
        let expired_scan = svc.scan_provider_imports(&scan_input).unwrap();
        let expired_sid = expired_scan["sessionId"].as_str().unwrap().to_string();
        {
            let mut guard = svc.import_sessions.write().unwrap();
            guard.get_mut(&expired_sid).unwrap().created_at_ms =
                now_ms() - PROVIDER_IMPORT_SESSION_TTL_MS - 1_000;
        }
        let err_expired = svc
            .apply_provider_imports(&json!({
                "sessionId": expired_sid,
                "selections": [{ "sourceId": "hermes", "providerIds": ["hermes:openai"] }]
            }))
            .unwrap_err();
        assert!(err_expired.contains("expired"));

        // 3. Fresh scan + invalid providerId selection fails cleanly.
        let scan = svc.scan_provider_imports(&scan_input).unwrap();
        let sid = scan["sessionId"].as_str().unwrap().to_string();
        assert!(
            svc.apply_provider_imports(&json!({
                "sessionId": sid,
                "selections": [{ "sourceId": "alma", "providerIds": ["alma:does-not-exist"] }]
            }))
            .is_err()
        );

        // 4. Apply conflicting Hermes + OpenClaw (`openai`) and custom Alma (`my-gw` as `jev`).
        events.lock().unwrap().clear();
        let applied = svc
            .apply_provider_imports(&json!({
                "sessionId": sid,
                "selections": [
                    {
                        "sourceId": "alma",
                        "providerIds": ["alma:my-gw"],
                        "providerOptions": {
                            "alma:my-gw": { "targetApiType": "jev" }
                        }
                    },
                    { "sourceId": "hermes", "providerIds": ["hermes:openai"] },
                    { "sourceId": "openclaw", "providerIds": ["openclaw:openai"] }
                ]
            }))
            .unwrap();

        assert_eq!(applied["summary"]["imported"], 2);
        assert_eq!(applied["summary"]["created"], 1);
        assert_eq!(applied["summary"]["updated"], 1);
        assert_eq!(applied["summary"]["overwritten"], 1);
        assert_eq!(applied["summary"]["skipped"], 0);
        assert_eq!(applied["summary"]["models"], 2);

        let results = applied["results"].as_array().unwrap();
        let status_for = |id: &str| {
            results.iter().find(|r| r["id"] == id).unwrap()["status"]
                .as_str()
                .unwrap()
                .to_string()
        };
        assert_eq!(status_for("alma:my-gw"), "created");
        assert_eq!(status_for("hermes:openai"), "overwritten");
        assert_eq!(status_for("openclaw:openai"), "updated");

        // Replaying the consumed sessionId must fail!
        assert!(
            svc.apply_provider_imports(&json!({
                "sessionId": sid,
                "selections": [{ "sourceId": "hermes", "providerIds": ["hermes:openai"] }]
            }))
            .is_err()
        );

        // Verify `providers.changed` event emitted with contract fields.
        let emitted = events.lock().unwrap().clone();
        let changed_ev = emitted
            .iter()
            .find(|(name, _)| name == "providers.changed")
            .expect("providers.changed event should be emitted");
        assert_eq!(changed_ev.1["reason"], "provider-batch-update");
        assert!(changed_ev.1["version"].as_i64().is_some());

        // Verify encrypted API keys in raw SQLite and zero plaintext apiKey in provider_json.
        with_main_db(&svc.storage, &svc.main_db_handle, |conn| {
            for pid in ["openai", "alma_my-gw"] {
                let (raw_key, prov_json): (String, String) = conn
                    .query_row(
                        "SELECT api_key, provider_json FROM providers WHERE id = ?1",
                        params![pid],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .unwrap();
                assert!(
                    raw_key.starts_with("dcn1:"),
                    "expected encrypted dcn1 api_key for {pid}, got {raw_key}"
                );
                assert!(!prov_json.contains("sk-openclaw-wins-2222"));
                assert!(!prov_json.contains("sk-alma-custom-gw-8888"));
            }
            Ok(())
        })
        .unwrap();

        // 5. Simulate restart by instantiating a fresh ProviderCatalogService on the same SQLite DB.
        let reloaded = make_test_provider_service(data_dir.path());
        let openai = reloaded.get_provider("openai").unwrap().unwrap();
        assert_eq!(openai.api_key, "sk-openclaw-wins-2222");
        assert!(openai.enable);
        let (_, openai_custom_models) = reloaded.list_models_for_provider("openai").unwrap();
        assert!(
            openai_custom_models
                .iter()
                .any(|m| m["id"] == "gpt-4.1" && m["enabled"] == true)
        );

        let alma_gw = reloaded.get_provider("alma_my-gw").unwrap().unwrap();
        assert!(alma_gw.custom);
        assert_eq!(alma_gw.api_type, "jev");
        assert_eq!(alma_gw.api_key, "sk-alma-custom-gw-8888");
        assert_eq!(alma_gw.base_url, "https://gw.example.com/v1");
        let (_, gw_models) = reloaded.list_models_for_provider("alma_my-gw").unwrap();
        let jev_model = gw_models.iter().find(|m| m["id"] == "jev-1.13.0").unwrap();
        assert_eq!(jev_model["type"], "judgment");
        assert_eq!(jev_model["enabled"], true);

        // 6. Re-scan shows configured + already_configured warning, and skip policy skips them.
        let rescan = reloaded.scan_provider_imports(&scan_input).unwrap();
        let rescan_gw = rescan["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "alma:my-gw")
            .unwrap();
        assert_eq!(rescan_gw["configured"], true);
        assert_eq!(rescan_gw["defaultSelected"], false);
        assert!(
            rescan_gw["warnings"]
                .as_array()
                .unwrap()
                .contains(&json!("already_configured"))
        );

        let skip_applied = reloaded
            .apply_provider_imports(&json!({
                "sessionId": rescan["sessionId"],
                "conflictPolicy": "skip",
                "selections": [
                    { "sourceId": "alma", "providerIds": ["alma:my-gw"] },
                    { "sourceId": "openclaw", "providerIds": ["openclaw:openai"] }
                ]
            }))
            .unwrap();
        assert_eq!(skip_applied["summary"]["imported"], 0);
        assert_eq!(skip_applied["summary"]["skipped"], 2);

        // 7. Duplicate re-import with default overwrite updates custom provider in place (no duplicate).
        let rescan2 = reloaded.scan_provider_imports(&scan_input).unwrap();
        let dup_applied = reloaded
            .apply_provider_imports(&json!({
                "sessionId": rescan2["sessionId"],
                "selections": [{ "sourceId": "alma", "providerIds": ["alma:my-gw"] }]
            }))
            .unwrap();
        assert_eq!(dup_applied["summary"]["created"], 0);
        assert_eq!(dup_applied["summary"]["updated"], 1);
        let custom_gw_count = reloaded
            .list_providers_raw()
            .unwrap()
            .into_iter()
            .filter(|p| p.id.starts_with("alma_my-gw"))
            .count();
        assert_eq!(custom_gw_count, 1);

        // Resolve the same provider by ID and then by name, both with a different origin.
        for source_id in ["openai", "alias"] {
            let pid = "openai";
            let selection = format!("hermes:{source_id}");
            fs::write(iso_home.path().join(".hermes/config.yaml"), format!(
                "llm:\n  providers:\n    - id: {source_id}\n      name: OpenAI\n      type: openai\n      apiKey: sk-qa-key-12345\n      baseUrl: https://new.example/v1\n",
            )).unwrap();
            with_main_db(&reloaded.storage, &reloaded.main_db_handle, |conn| {
                conn.execute(
                    "UPDATE providers SET base_url = 'https://previous.example/v1',
                     provider_json = json_set(provider_json, '$.customHeaders', json_object('X-Test', 'old'))
                     WHERE id = ?1", params![pid],
                ).unwrap();
                Ok(())
            }).unwrap();
            let scan = reloaded.scan_provider_imports(&scan_input).unwrap();
            reloaded
                .apply_provider_imports(&json!({
                    "sessionId": scan["sessionId"],
                    "selections": [{"sourceId": "hermes", "providerIds": [selection]}],
                }))
                .unwrap();
            let row = reloaded
                .list_providers_raw()
                .unwrap()
                .into_iter()
                .find(|p| p.id == pid)
                .unwrap();
            assert_eq!(row.base_url, "https://new.example/v1", "{source_id}");
            assert!(row.custom_headers.is_empty(), "{pid}");
        }
    }

    #[tokio::test]
    async fn p02_modelscope_mcp_sync_validation_and_http_errors() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mode: Arc<Mutex<String>> = Arc::new(Mutex::new("500".to_string()));
        let mode_clone = Arc::clone(&mode);

        let app = Router::new().route(
            "/openapi/v1/mcp/servers/operational",
            get(move |headers: HeaderMap| {
                let m = mode_clone.lock().unwrap().clone();
                async move {
                    if m == "401"
                        || headers.get("authorization").and_then(|v| v.to_str().ok())
                            != Some("Bearer ms-secret-key")
                    {
                        return (
                            StatusCode::UNAUTHORIZED,
                            r#"{"success":false,"message":"unauthorized"}"#,
                        );
                    }
                    if m == "500" {
                        return (StatusCode::INTERNAL_SERVER_ERROR, "upstream failure");
                    }
                    (
                        StatusCode::OK,
                        r#"{"success":false,"message":"modelscope api error"}"#,
                    )
                }
            }),
        );
        let srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let tmp = tempfile::tempdir().unwrap();
        let svc = make_test_provider_service(tmp.path());

        // 1. Nonexistent provider fails clearly.
        let err_missing = svc
            .handle_route(
                "providers.syncModelScopeMcpServers",
                &json!({ "providerId": "qa-missing" }),
            )
            .await
            .unwrap()
            .unwrap_err();
        assert!(
            err_missing.contains("not found"),
            "unexpected err: {err_missing}"
        );

        // 2. Non-ModelScope provider fails clearly.
        let err_other = svc
            .handle_route(
                "providers.syncModelScopeMcpServers",
                &json!({ "providerId": "openai" }),
            )
            .await
            .unwrap()
            .unwrap_err();
        assert!(
            err_other.contains("only supported for ModelScope"),
            "unexpected err: {err_other}"
        );

        // 3. ModelScope without API key fails clearly.
        let err_no_key = svc
            .handle_route(
                "providers.syncModelScopeMcpServers",
                &json!({ "providerId": "modelscope" }),
            )
            .await
            .unwrap()
            .unwrap_err();
        assert!(
            err_no_key.contains("API key is required"),
            "unexpected err: {err_no_key}"
        );

        // Configure ModelScope with key + local mock base URL.
        svc.upsert_provider(
            &json!({
                "id": "modelscope",
                "baseUrl": format!("http://{addr}/v1"),
                "enable": true
            }),
            Some("ms-secret-key"),
        )
        .unwrap();

        // 4. HTTP 500 error fails clearly (not fake 0-change success).
        let err_500 = svc
            .handle_route(
                "providers.syncModelScopeMcpServers",
                &json!({ "providerId": "modelscope" }),
            )
            .await
            .unwrap()
            .unwrap_err();
        assert!(err_500.contains("500"), "unexpected err: {err_500}");

        // 5. HTTP 401 unauthorized fails clearly.
        *mode.lock().unwrap() = "401".to_string();
        let err_401 = svc
            .handle_route(
                "providers.syncModelScopeMcpServers",
                &json!({ "providerId": "modelscope" }),
            )
            .await
            .unwrap()
            .unwrap_err();
        assert!(
            err_401.to_ascii_lowercase().contains("unauthorized"),
            "unexpected err: {err_401}"
        );

        // 6. API envelope `success: false` fails clearly.
        *mode.lock().unwrap() = "api_err".to_string();
        let err_api = svc
            .handle_route(
                "providers.syncModelScopeMcpServers",
                &json!({ "providerId": "modelscope" }),
            )
            .await
            .unwrap()
            .unwrap_err();
        assert!(
            err_api.contains("modelscope api error"),
            "unexpected err: {err_api}"
        );

        srv.abort();
    }

    #[tokio::test]
    async fn p02_modelscope_mcp_sync_pagination_idempotent_merge_user_preservation_and_empty() {
        use axum::http::Uri;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let pages_state: Arc<Mutex<Vec<Vec<Value>>>> = Arc::new(Mutex::new(vec![
            vec![
                json!({
                    "id": "ms-srv-1",
                    "name": "ms-fetch",
                    "chinese_name": "抓取工具",
                    "description": "Fetch v1",
                    "operational_urls": [{ "id": "u1", "url": "https://mcp.example.com/fetch/v1" }],
                    "locales": { "zh": { "name": "抓取工具", "description": "抓取服务 v1" } }
                }),
                json!({
                    "id": "ms-srv-2",
                    "name": "ms-search",
                    "description": "Search v1",
                    "operational_urls": [{ "id": "u2", "url": "https://mcp.example.com/search/v1" }]
                }),
            ],
            vec![json!({
                "id": "ms-srv-3",
                "name": "ms-math",
                "description": "Math v1",
                "operational_urls": [{ "id": "u3", "url": "https://mcp.example.com/math/v1" }]
            })],
        ]));
        let requested_pages: Arc<Mutex<Vec<(usize, usize)>>> = Arc::new(Mutex::new(Vec::new()));

        let state_ref = Arc::clone(&pages_state);
        let req_ref = Arc::clone(&requested_pages);
        let app = Router::new().route(
            "/openapi/v1/mcp/servers/operational",
            get(move |headers: HeaderMap, uri: Uri| {
                let state = Arc::clone(&state_ref);
                let reqs = Arc::clone(&req_ref);
                async move {
                    if headers.get("authorization").and_then(|v| v.to_str().ok())
                        != Some("Bearer ms-live-key")
                    {
                        return (
                            StatusCode::UNAUTHORIZED,
                            json!({ "success": false, "message": "bad key" }).to_string(),
                        );
                    }
                    let q: HashMap<String, String> = Url::parse(&format!("http://localhost{uri}"))
                        .map(|u| u.query_pairs().into_owned().collect())
                        .unwrap_or_default();
                    let page_number = q
                        .get("page_number")
                        .and_then(|s| s.parse::<usize>().ok())
                        .unwrap_or(1);
                    let page_size = q
                        .get("page_size")
                        .and_then(|s| s.parse::<usize>().ok())
                        .unwrap_or(50);
                    reqs.lock().unwrap().push((page_number, page_size));

                    let pages = state.lock().unwrap();
                    let total_count: usize = pages.iter().map(Vec::len).sum();
                    let list = pages
                        .get(page_number.saturating_sub(1))
                        .cloned()
                        .unwrap_or_default();
                    (
                        StatusCode::OK,
                        json!({
                            "code": 200,
                            "success": true,
                            "message": "ok",
                            "data": {
                                "mcp_server_list": list,
                                "total_count": total_count
                            }
                        })
                        .to_string(),
                    )
                }
            }),
        );
        let srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let tmp = tempfile::tempdir().unwrap();
        let (svc, events) = make_test_provider_service_with_events(tmp.path());

        // Configure ModelScope with local mock server URL and API key.
        svc.upsert_provider(
            &json!({
                "id": "modelscope",
                "baseUrl": format!("http://{addr}/v1"),
                "enable": true
            }),
            Some("ms-live-key"),
        )
        .unwrap();

        // Seed an unrelated user server to guarantee it is never overwritten or dropped.
        with_main_db(&svc.storage, &svc.main_db_handle, |conn| {
            conn.execute(
                "INSERT INTO mcp_servers (name, config_json, sort_order, created_at, updated_at)
                 VALUES (?1, ?2, 0, 1, 1)",
                params![
                    "user-custom-stdio",
                    json!({
                        "type": "stdio",
                        "command": "/usr/local/bin/my-mcp",
                        "args": [],
                        "env": {},
                        "enabled": true
                    })
                    .to_string(),
                ],
            )
            .unwrap();
            Ok(())
        })
        .unwrap();

        // 1. 2-page pagination import (`page_size = 2`, 3 servers across 2 pages).
        events.lock().unwrap().clear();
        let sync1 = svc
            .handle_route(
                "providers.syncModelScopeMcpServers",
                &json!({
                    "providerId": "modelscope",
                    "syncOptions": { "page_number": 1, "page_size": 2 }
                }),
            )
            .await
            .unwrap()
            .unwrap();

        assert_eq!(*requested_pages.lock().unwrap(), vec![(1, 2), (2, 2)]);
        let r1 = &sync1["result"];
        assert_eq!(r1["success"], true);
        assert_eq!(r1["syncedCount"], 3);
        assert_eq!(r1["addedCount"], 3);
        assert_eq!(r1["updatedCount"], 0);
        assert_eq!(r1["skippedCount"], 0);
        assert_eq!(r1["synced"], 3);
        assert_eq!(r1["imported"], 3);
        assert_eq!(r1["skipped"], 0);
        assert_eq!(r1["errors"], json!([]));
        assert_eq!(r1["servers"].as_array().unwrap().len(), 3);

        // Verify `mcp.config.changed` event was emitted.
        let emitted1 = events.lock().unwrap().clone();
        let mcp_ev = emitted1
            .iter()
            .find(|(name, _)| name == "mcp.config.changed")
            .expect("mcp.config.changed must be emitted when servers are added");
        assert!(mcp_ev.1["mcpServers"]["ms-fetch"].is_object());
        assert!(mcp_ev.1["mcpServers"]["ms-math"].is_object());

        // 2. Customize `ms-fetch` user fields (enabled, env, customHeaders, icons) and record its serverId.
        let original_server_id: String = with_main_db(&svc.storage, &svc.main_db_handle, |conn| {
            let raw: String = conn
                .query_row(
                    "SELECT config_json FROM mcp_servers WHERE name = 'ms-fetch'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let mut cfg: Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(cfg["enabled"], false);
            assert_eq!(cfg["source"], "modelscope");
            assert_eq!(cfg["sourceId"], "ms-srv-1");
            let sid = cfg["serverId"].as_str().unwrap().to_string();
            cfg["enabled"] = json!(true);
            cfg["env"] = json!({ "USER_API_TOKEN": "keep-this-env" });
            cfg["customHeaders"] = json!({ "X-Custom": "preserved" });
            cfg["icons"] = json!("⭐");
            conn.execute(
                "UPDATE mcp_servers SET config_json = ?1 WHERE name = 'ms-fetch'",
                params![cfg.to_string()],
            )
            .unwrap();
            Ok(sid)
        })
        .unwrap();

        // 3. Re-sync with 1 updated (`ms-srv-1` new URL & description) + 1 unchanged (`ms-srv-2`).
        *pages_state.lock().unwrap() = vec![vec![
            json!({
                "id": "ms-srv-1",
                "name": "ms-fetch",
                "chinese_name": "抓取工具",
                "description": "Fetch v2",
                "operational_urls": [{ "id": "u1-v2", "url": "https://mcp.example.com/fetch/v2" }],
                "locales": { "zh": { "name": "抓取工具", "description": "抓取服务 v2" } }
            }),
            json!({
                "id": "ms-srv-2",
                "name": "ms-search",
                "description": "Search v1",
                "operational_urls": [{ "id": "u2", "url": "https://mcp.example.com/search/v1" }]
            }),
        ]];
        events.lock().unwrap().clear();

        let sync2 = svc
            .handle_route(
                "providers.syncModelScopeMcpServers",
                &json!({ "providerId": "modelscope" }),
            )
            .await
            .unwrap()
            .unwrap();
        let r2 = &sync2["result"];
        assert_eq!(r2["success"], true);
        assert_eq!(r2["syncedCount"], 2);
        assert_eq!(r2["addedCount"], 0);
        assert_eq!(r2["updatedCount"], 1);
        assert_eq!(r2["skippedCount"], 1);
        assert_eq!(r2["imported"], 1);
        assert_eq!(r2["skipped"], 1);
        assert!(
            events
                .lock()
                .unwrap()
                .iter()
                .any(|(n, _)| n == "mcp.config.changed")
        );

        // Verify persistence after reload & user config preservation!
        let reloaded = make_test_provider_service(tmp.path());
        with_main_db(&reloaded.storage, &reloaded.main_db_handle, |conn| {
            let raw: String = conn
                .query_row(
                    "SELECT config_json FROM mcp_servers WHERE name = 'ms-fetch'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let cfg: Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(cfg["baseUrl"], "https://mcp.example.com/fetch/v2");
            assert_eq!(cfg["descriptions"], "抓取服务 v2");
            assert_eq!(cfg["enabled"], true);
            assert_eq!(cfg["env"]["USER_API_TOKEN"], "keep-this-env");
            assert_eq!(cfg["customHeaders"]["X-Custom"], "preserved");
            assert_eq!(cfg["icons"], "⭐");
            assert_eq!(cfg["serverId"], original_server_id);
            assert_eq!(cfg["configGeneration"], 2);

            // Unrelated user server still intact.
            let user_raw: String = conn
                .query_row(
                    "SELECT config_json FROM mcp_servers WHERE name = 'user-custom-stdio'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let user_cfg: Value = serde_json::from_str(&user_raw).unwrap();
            assert_eq!(user_cfg["command"], "/usr/local/bin/my-mcp");
            Ok(())
        })
        .unwrap();

        // 4. Repeat sync with identical state -> 0 added, 0 updated, 2 skipped, no spurious event.
        events.lock().unwrap().clear();
        let sync3 = svc
            .handle_route(
                "providers.syncModelScopeMcpServers",
                &json!({ "providerId": "modelscope" }),
            )
            .await
            .unwrap()
            .unwrap();
        let r3 = &sync3["result"];
        assert_eq!(r3["addedCount"], 0);
        assert_eq!(r3["updatedCount"], 0);
        assert_eq!(r3["skippedCount"], 2);
        assert_eq!(r3["syncedCount"], 2);
        assert_eq!(r3["imported"], 0);
        assert!(
            !events
                .lock()
                .unwrap()
                .iter()
                .any(|(n, _)| n == "mcp.config.changed")
        );

        // A name collision must not rebind the configured identity. Moving the
        // original identity to a new origin requires fresh authorization.
        for (remote_id, updates) in [("unrelated", 0), ("ms-srv-1", 1)] {
            *pages_state.lock().unwrap() = vec![vec![json!({
                "id": remote_id, "name": "ms-fetch", "description": "Moved",
                "operational_urls": [{"id":"new","url":"https://changed.example.org/mcp"}]
            })]];
            let res = svc
                .sync_modelscope_mcp_servers(&json!({"providerId":"modelscope"}))
                .await
                .unwrap();
            assert_eq!(res["result"]["updatedCount"], updates);
        }
        with_main_db(&svc.storage, &svc.main_db_handle, |conn| {
            let raw: String = conn
                .query_row(
                    "SELECT config_json FROM mcp_servers WHERE name = 'ms-fetch'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let cfg: Value = serde_json::from_str(&raw).unwrap();
            assert_eq!(cfg["enabled"], false);
            assert_eq!(cfg["env"], json!({}));
            assert!(cfg.get("customHeaders").is_none());
            assert_ne!(cfg["serverId"], original_server_id);
            Ok(())
        })
        .unwrap();

        // 5. Empty remote list -> clean 0 changes.
        *pages_state.lock().unwrap() = vec![];
        let sync4 = svc
            .handle_route(
                "providers.syncModelScopeMcpServers",
                &json!({ "providerId": "modelscope" }),
            )
            .await
            .unwrap()
            .unwrap();
        let r4 = &sync4["result"];
        assert_eq!(r4["success"], true);
        assert_eq!(r4["syncedCount"], 0);
        assert_eq!(r4["addedCount"], 0);
        assert_eq!(r4["updatedCount"], 0);
        assert_eq!(r4["skippedCount"], 0);
        assert_eq!(r4["imported"], 0);
        assert_eq!(r4["skipped"], 0);
        assert_eq!(r4["errors"], json!([]));
        assert_eq!(r4["servers"], json!([]));

        srv.abort();
    }

    #[tokio::test]
    async fn catalog_snapshot_applies_saved_model_status_to_db_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let db_dir = tmp.path().join("resources/model-db");
        std::fs::create_dir_all(&db_dir).unwrap();
        std::fs::write(
            db_dir.join("providers.json"),
            serde_json::to_string(&json!({
                "providers": {
                    "openai": {
                        "models": [
                            { "id": "gpt-4o", "name": "GPT-4o" },
                            { "id": "gpt-4o-mini", "name": "GPT-4o Mini" }
                        ]
                    }
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let svc = make_test_provider_service(tmp.path());

        let snapshot_enabled = |snap: &Value, id: &str| -> Option<bool> {
            snap.get("models")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter()
                        .find(|m| m.get("id").and_then(Value::as_str) == Some(id))
                })
                .and_then(|m| m.get("enabled"))
                .and_then(Value::as_bool)
        };

        let initial = svc.build_catalog_snapshot("openai").unwrap();
        assert_eq!(snapshot_enabled(&initial, "gpt-4o"), Some(false));
        assert_eq!(snapshot_enabled(&initial, "gpt-4o-mini"), Some(false));

        svc.handle_route(
            "models.setStatus",
            &json!({ "providerId": "openai", "modelId": "gpt-4o", "enabled": true }),
        )
        .await
        .unwrap()
        .unwrap();

        let after_enable = svc.build_catalog_snapshot("openai").unwrap();
        assert_eq!(snapshot_enabled(&after_enable, "gpt-4o"), Some(true));
        assert_eq!(snapshot_enabled(&after_enable, "gpt-4o-mini"), Some(false));

        svc.handle_route(
            "models.setStatus",
            &json!({ "providerId": "openai", "modelId": "gpt-4o", "enabled": false }),
        )
        .await
        .unwrap()
        .unwrap();

        let after_disable = svc.build_catalog_snapshot("openai").unwrap();
        assert_eq!(snapshot_enabled(&after_disable, "gpt-4o"), Some(false));
        assert_eq!(snapshot_enabled(&after_disable, "gpt-4o-mini"), Some(false));

        svc.handle_route(
            "models.addCustom",
            &json!({
                "providerId": "openai",
                "model": { "id": "gpt-4o", "name": "Custom GPT-4o" }
            }),
        )
        .await
        .unwrap()
        .unwrap();

        let with_custom = svc.build_catalog_snapshot("openai").unwrap();
        let gpt4o_entries: Vec<&Value> = with_custom["models"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m.get("id").and_then(Value::as_str) == Some("gpt-4o"))
            .collect();
        assert_eq!(gpt4o_entries.len(), 1);
        assert_eq!(gpt4o_entries[0]["name"], "Custom GPT-4o");
        assert_eq!(gpt4o_entries[0]["isCustom"], true);
        assert_eq!(gpt4o_entries[0]["enabled"], false);

        svc.handle_route(
            "models.setStatus",
            &json!({ "providerId": "openai", "modelId": "gpt-4o", "enabled": true }),
        )
        .await
        .unwrap()
        .unwrap();
        let enabled = svc.build_catalog_snapshot("openai").unwrap();
        let mut matches = enabled["models"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["id"] == "gpt-4o");
        let custom = matches.next().unwrap();
        assert_eq!(custom["isCustom"], true);
        assert_eq!(custom["enabled"], true);
        assert!(matches.next().is_none());
    }
}
