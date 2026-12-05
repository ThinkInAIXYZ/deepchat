import { ModelType } from '@shared/model'
import type { LLM_PROVIDER_BASE } from '@shared/types/provider'

const PROVIDER_DEFAULTS: LLM_PROVIDER_BASE[] = [
  {
    id: 'typesafe',
    name: 'TypeSafe',
    apiType: 'jev',
    apiKey: '',
    // The System One endpoint itself, not a host: the protocol takes the URL whole because vendors
    // expose System One at different paths. The catalog is the endpoint's sibling (`/v1/models`).
    baseUrl: 'https://api.typesafe.ai/v1/systemone',
    enable: false,
    // Static fallback so the judgment-model picker is populated before the first catalog refresh.
    // Live discovery from `GET /v1/models` stays authoritative once it succeeds.
    models: [
      {
        id: 'jev-latest',
        name: 'Jev (latest)',
        group: 'default',
        providerId: 'typesafe',
        isCustom: false,
        type: ModelType.Judgment,
        contextLength: 64000,
        description: 'System One decision model. Tracks the newest Jev release.'
      },
      {
        id: 'jev-1.13.0',
        name: 'Jev 1.13.0',
        group: 'default',
        providerId: 'typesafe',
        isCustom: false,
        type: ModelType.Judgment,
        contextLength: 64000,
        description: 'Pinned System One decision model. Use when thresholds must stay reproducible.'
      }
    ],
    websites: {
      official: 'https://typesafe.ai/',
      apiKey: 'https://console.typesafe.ai/keys',
      docs: 'https://docs.typesafe.ai/introduction',
      // `defaultBaseUrl` is derived from `baseUrl` for profiles that do not set it, which is the
      // endpoint URL here.
      models: 'https://docs.typesafe.ai/models'
    }
  },
  {
    id: 'cloudflare',
    name: 'Cloudflare',
    apiType: 'workers-ai',
    apiKey: '',
    // Workers AI has no account-less endpoint: the account id is a path segment, so the base URL
    // carries it. The profile therefore ships the format (rendered as the field hint through
    // `defaultBaseUrl`) rather than a base URL that would silently resolve to the wrong vendor.
    // It is the OpenAI-compatible base, which is what the chat and embedding models use; the run and
    // catalog endpoints hang off the same path with `/v1` removed.
    baseUrl: '',
    enable: false,
    // The account's chat and embedding models come from the live catalog, so they are not seeded:
    // seeding them would pin stale model ids. The judgment model is a fixed Workers AI model id, so
    // it is seeded to keep the judgment-model picker populated before the first catalog refresh.
    models: [
      {
        id: 'typesafe/jev',
        name: 'Jev',
        group: 'default',
        providerId: 'cloudflare',
        isCustom: false,
        type: ModelType.Judgment,
        contextLength: 32000,
        description: "TypeSafe's System One decision model, served through Workers AI."
      }
    ],
    websites: {
      official: 'https://www.cloudflare.com/',
      apiKey: 'https://dash.cloudflare.com/?to=/:account/ai/workers-ai',
      docs: 'https://developers.cloudflare.com/workers-ai/',
      models: 'https://developers.cloudflare.com/workers-ai/models/',
      // Explicit, because the derived hint would be empty: this profile ships no base URL.
      defaultBaseUrl: 'https://api.cloudflare.com/client/v4/accounts/<ACCOUNT_ID>/ai/v1'
    }
  },
  {
    id: 'ollama',
    name: 'Ollama',
    apiType: 'ollama',
    apiKey: '',
    baseUrl: 'http://localhost:11434',
    enable: false,
    websites: {
      official: 'https://ollama.com/',
      apiKey: '',
      docs: 'https://github.com/ollama/ollama/tree/main/docs',
      models: 'https://ollama.com/library'
    }
  },
  {
    id: 'astrlink',
    name: 'AstrLink',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'http://127.0.0.1:18317/v1',
    enable: false,
    websites: {
      official: 'https://github.com/Calcium-Ion/AstrLink',
      apiKey: 'https://github.com/Calcium-Ion/AstrLink#2-create-an-access-token',
      docs: 'https://github.com/Calcium-Ion/AstrLink#3-connect-your-ai-agent',
      models: 'https://github.com/Calcium-Ion/AstrLink#3-connect-your-ai-agent'
    }
  },
  {
    id: 'magpie',
    name: 'Magpie',
    apiType: 'openai-completions',
    apiKey: 'magpie',
    baseUrl: 'http://127.0.0.1:3425/v1',
    enable: false,
    websites: {
      official: 'https://usemagpie.ai/',
      apiKey: 'https://usemagpie.ai/docs/zh/integrate#gateway',
      docs: 'https://usemagpie.ai/docs/zh/integrate#gateway',
      models: 'https://usemagpie.ai/docs/zh/integrate#gateway'
    }
  },
  {
    id: 'deepseek',
    name: 'Deepseek',
    apiType: 'deepseek',
    apiKey: '',
    baseUrl: 'https://api.deepseek.com/v1',
    enable: false,
    websites: {
      official: 'https://deepseek.com/',
      apiKey: 'https://platform.deepseek.com/api_keys',
      docs: 'https://platform.deepseek.com/api-docs/',
      models: 'https://platform.deepseek.com/api-docs/'
    }
  },
  {
    id: 'cheaper-inference',
    name: 'Cheaper Inference',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.cheaperinference.com/v1',
    enable: false,
    websites: {
      official: 'https://www.cheaperinference.com/',
      apiKey: 'https://www.cheaperinference.com/dashboard/keys',
      docs: 'https://www.cheaperinference.com/docs',
      models: 'https://www.cheaperinference.com/markets'
    }
  },
  {
    id: 'futureinfra',
    name: 'FutureInfra',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://futureinfra.ai/v1/ai',
    enable: false,
    websites: {
      official: 'https://futureinfra.ai/ai/',
      apiKey: 'https://futureinfra.ai/console/?screen=ai-router',
      docs: 'https://futureinfra.ai/docs/',
      models: 'https://futureinfra.ai/ai/'
    }
  },
  {
    id: 'atmorouter',
    name: 'AtmoRouter',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://atmorouter.dev/v1',
    enable: false,
    websites: {
      official: 'https://atmorouter.dev',
      apiKey: 'https://atmorouter.dev/dashboard/keys',
      docs: 'https://atmorouter.dev/docs',
      models: 'https://atmorouter.dev/models'
    }
  },
  {
    id: 'yapi',
    name: 'Y-API',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.y-api.bestvirtualgoods.com/v1',
    enable: false,
    websites: {
      official: 'https://y-api.bestvirtualgoods.com/',
      apiKey: 'https://y-api.bestvirtualgoods.com/app/keys',
      docs: 'https://y-api.bestvirtualgoods.com/docs',
      models: 'https://y-api.bestvirtualgoods.com/models'
    }
  },
  {
    id: 'xxapi',
    name: 'xxapi',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://xxapi.ai/v1',
    enable: false,
    websites: {
      official: 'https://xxapi.ai/',
      apiKey: 'https://xxapi.ai/keys',
      docs: 'https://docs.xxapi.ai/getting-started',
      models: 'https://xxapi.ai/pricing'
    }
  },
  {
    id: 'llmbuzz',
    name: 'llm.buzz',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.llm.buzz/api/v1',
    enable: false,
    websites: {
      official: 'https://llm.buzz/',
      apiKey: 'https://app.llm.buzz',
      docs: 'https://llm.buzz',
      models: 'https://api.llm.buzz/api/v1/models'
    }
  },
  {
    id: 'apimodels',
    name: 'apimodels.app',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.apimodels.app/v1',
    enable: false,
    websites: {
      official: 'https://apimodels.app/',
      apiKey: 'https://apimodels.app/console/api-keys',
      docs: 'https://apimodels.app/docs',
      models: 'https://apimodels.app/models'
    }
  },
  {
    id: 'api-route',
    name: 'API Route',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://global.api-route.com/v1',
    enable: false,
    websites: {
      official: 'https://www.api-route.com/',
      apiKey: 'https://www.api-route.com/api-keys',
      docs: 'https://www.api-route.com/docs/quickstart',
      models: 'https://www.api-route.com/pricing'
    }
  },
  {
    id: 'runinfra',
    name: 'RunInfra',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.runinfra.ai/v1',
    enable: false,
    websites: {
      official: 'https://runinfra.ai/',
      apiKey: 'https://runinfra.ai/settings/api-keys',
      docs: 'https://runinfra.ai/docs/api-reference/model-apis-quickstart',
      models: 'https://runinfra.ai/inference-api'
    }
  },
  {
    id: 'greenpt',
    name: 'GreenPT',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.greenpt.ai/v1',
    enable: false,
    websites: {
      official: 'https://greenpt.com/',
      apiKey: 'https://account.greenpt.ai/api/keys',
      docs: 'https://docs.greenpt.ai/get-started',
      models: 'https://api.greenpt.ai/v1/models'
    }
  },
  {
    id: 'amd-developer',
    name: 'AMD GPU Cloud',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://developer.amd.com.cn/radeon/api/v1',
    enable: false,
    websites: {
      official: 'https://developer.amd.com.cn/radeon/',
      apiKey: 'https://developer.amd.com.cn/radeon/tokenfactory?source=deepchat',
      docs: 'https://developer.amd.com.cn/radeon/',
      models: 'https://developer.amd.com.cn/radeon/tokenfactory?source=deepchat'
    }
  },
  {
    id: 'apimart',
    name: 'APIMart',
    apiType: 'apimart',
    apiKey: '',
    baseUrl: 'https://api.apimart.ai/v1',
    enable: false,
    websites: {
      official: 'https://apimart.ai/zh',
      apiKey: 'https://apimart.ai/zh/keys',
      docs: 'https://docs.apimart.ai/cn',
      models: 'https://docs.apimart.ai/cn/api-reference/texts/models/list'
    }
  },
  {
    id: 'qiniu',
    name: 'Qiniu',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.qnaigc.com/v1',
    enable: false,
    websites: {
      official: 'https://www.qiniu.com',
      apiKey: 'https://developer.qiniu.com/aitokenapi/12884/how-to-get-api-key',
      docs: 'https://developer.qiniu.com/aitokenapi',
      models: 'https://developer.qiniu.com/aitokenapi/12883/model-list'
    }
  },
  {
    id: 'silicon',
    name: 'SiliconFlow',
    apiType: 'silicon',
    apiKey: '',
    baseUrl: 'https://api.siliconflow.cn/v1',
    enable: false,
    websites: {
      official: 'https://www.siliconflow.cn/',
      apiKey: 'https://cloud.siliconflow.cn/account/ak',
      docs: 'https://docs.siliconflow.cn/',
      models: 'https://docs.siliconflow.cn/docs/model-names'
    }
  },
  // {
  //   id: 'qwenlm',
  //   name: 'QwenLM',
  //   apiType: 'qwenlm',
  //   apiKey: '',
  //   baseUrl: 'https://chat.qwenlm.ai/api',
  //   enable: false,
  //   websites: {
  //     official: 'https://chat.qwenlm.ai',
  //     apiKey: 'https://chat.qwenlm.ai',
  //     docs: 'https://chat.qwenlm.ai',
  //     models: 'https://chat.qwenlm.ai',
  //     defaultBaseUrl: 'https://chat.qwenlm.ai/api'
  //   }
  // },

  {
    id: 'ppio',
    name: 'PPIO',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.ppinfra.com/v3/openai',
    enable: false,
    websites: {
      official: 'https://ppinfra.com/',
      apiKey: 'https://ppinfra.com/settings/key-management',
      docs: 'https://ppinfra.com/docs/get-started/quickstart.html',
      models: 'https://ppinfra.com/model-api/console'
    }
  },

  {
    id: 'jiekou',
    name: 'JieKou.AI',
    apiType: 'jiekou',
    apiKey: '',
    baseUrl: 'https://api.jiekou.ai/openai',
    enable: false,
    websites: {
      official: 'https://jiekou.ai?utm_source=github_deepchat',
      apiKey: 'https://jiekou.ai/settings/key-management?utm_source=github_deepchat',
      docs: 'https://docs.jiekou.ai/docs/support/quickstart?utm_source=github_deepchat',
      models: 'https://jiekou.ai/?utm_source=github_deepchat'
    }
  },

  {
    id: 'zenmux',
    name: 'ZenMux',
    apiType: 'zenmux',
    apiKey: '',
    baseUrl: 'https://zenmux.ai/api/v1/',
    enable: false,
    websites: {
      official: 'https://zenmux.ai/',
      apiKey: 'https://zenmux.ai/settings/keys',
      docs: 'https://docs.zenmux.ai/api/openai/create-chat-completion.html',
      models: 'https://docs.zenmux.ai/api/openai/create-chat-completion.html'
    }
  },

  {
    id: 'tokenflux',
    name: 'TokenFlux',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://tokenflux.ai/v1',
    enable: false,
    websites: {
      official: 'https://tokenflux.ai/',
      apiKey: 'https://tokenflux.ai/dashboard/api-keys',
      docs: 'https://docs.tokenflux.ai/',
      models: 'https://docs.tokenflux.ai/api-reference'
    }
  },

  {
    id: 'tokenlab',
    name: 'TokenLab',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.tokenlab.sh/v1',
    enable: false,
    websites: {
      official: 'https://tokenlab.sh/',
      apiKey: 'https://tokenlab.sh/dashboard',
      docs: 'https://tokenlab.sh/docs',
      models: 'https://api.tokenlab.sh/v1/models'
    }
  },

  {
    id: 'daoxe',
    name: 'DaoXE',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://daoxe.com/v1',
    enable: false,
    websites: {
      official: 'https://daoxe.com/',
      apiKey: 'https://daoxe.com/token',
      docs: 'https://github.com/seven7763/DaoXE-AI',
      models: 'https://daoxe.com/pricing'
    }
  },

  {
    id: 'burncloud',
    name: 'BurnCloud',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://ai.burncloud.com',
    enable: false,
    websites: {
      official: 'https://www.burncloud.com/',
      apiKey: 'https://ai.burncloud.com/api/usage/token/',
      docs: 'https://docs.burncloud.com',
      models: 'https://ai.burncloud.com/v1/models'
    }
  },

  {
    id: 'openai-responses',
    name: 'OpenAI Responses',
    apiType: 'openai-responses',
    apiKey: '',
    baseUrl: 'https://api.openai.com/v1',
    enable: false,
    websites: {
      official: 'https://openai.com/',
      apiKey: 'https://platform.openai.com/api-keys',
      docs: 'https://platform.openai.com/docs/api-reference/responses',
      models: 'https://platform.openai.com/docs/models'
    }
  },
  {
    id: 'chatgpt',
    name: 'ChatGPT',
    apiType: 'chatgpt',
    apiKey: '',
    baseUrl: 'https://api.openai.com/v1',
    enable: false,
    websites: {
      official: 'https://chatgpt.com/',
      apiKey: 'https://chatgpt.com/settings/usage',
      docs: 'https://developers.openai.com/siwc',
      models: 'https://developers.openai.com/siwc/token-sharing-open-source/models-and-inference'
    }
  },
  {
    id: 'acp',
    name: 'ACP',
    apiType: 'acp',
    apiKey: '',
    baseUrl: '',
    enable: false,
    websites: {
      official: 'https://agentclientprotocol.com',
      apiKey: '',
      docs: 'https://agentclientprotocol.com',
      models: 'https://agentclientprotocol.com'
    }
  },
  {
    id: 'cherryin',
    name: 'CherryIn',
    apiType: 'cherryin',
    apiKey: '',
    baseUrl: 'https://open.cherryin.ai/v1',
    enable: false,
    websites: {
      official: 'https://open.cherryin.ai/console',
      apiKey: 'https://open.cherryin.ai/console',
      docs: 'https://docs.newapi.pro/api/openai-responses/',
      models: 'https://docs.newapi.pro/api/openai-responses/'
    }
  },
  {
    id: 'new-api',
    name: 'New API',
    apiType: 'new-api',
    apiKey: '',
    baseUrl: 'https://www.newapi.ai',
    enable: false,
    websites: {
      official: 'https://www.newapi.ai/',
      apiKey: 'https://www.newapi.ai/token',
      docs: 'https://www.newapi.ai/zh/docs/api',
      models: 'https://www.newapi.ai/zh/docs/api'
    }
  },
  {
    id: 'openai',
    name: 'OpenAI',
    apiType: 'openai',
    apiKey: '',
    baseUrl: 'https://api.openai.com/v1',
    enable: false,
    websites: {
      official: 'https://openai.com/',
      apiKey: 'https://platform.openai.com/api-keys',
      docs: 'https://platform.openai.com/docs',
      models: 'https://platform.openai.com/docs/models'
    }
  },
  {
    id: 'voiceai',
    name: 'Voice.ai',
    apiType: 'voiceai',
    apiKey: '',
    baseUrl: 'https://dev.voice.ai',
    enable: false,
    websites: {
      official: 'https://voice.ai/',
      apiKey: 'https://voice.ai/app/dashboard/developers',
      docs: 'https://voice.ai/docs/introduction',
      models: 'https://voice.ai/docs/api-reference/text-to-speech/list-voices'
    }
  },
  {
    id: 'gemini',
    name: 'Gemini',
    apiType: 'gemini',
    apiKey: '',
    baseUrl: 'https://generativelanguage.googleapis.com',
    enable: false,
    websites: {
      official: 'https://gemini.google.com/',
      apiKey: 'https://aistudio.google.com/app/apikey',
      docs: 'https://ai.google.dev/gemini-api/docs',
      models: 'https://ai.google.dev/gemini-api/docs/models/gemini'
    }
  },
  {
    id: 'vertex',
    name: 'Vertex AI',
    apiType: 'vertex',
    apiKey: '',
    baseUrl: '',
    enable: false,
    websites: {
      official: 'https://cloud.google.com/vertex-ai',
      apiKey: 'https://console.cloud.google.com/apis/credentials',
      docs: 'https://cloud.google.com/vertex-ai/generative-ai/docs',
      models: 'https://cloud.google.com/vertex-ai/generative-ai/docs/model-reference/gemini',
      defaultBaseUrl: 'https://aiplatform.googleapis.com'
    }
  },
  {
    id: 'anthropic',
    name: 'Anthropic',
    apiType: 'anthropic',
    apiKey: '',
    baseUrl: 'https://api.anthropic.com',
    enable: false,
    websites: {
      official: 'https://www.anthropic.com/',
      apiKey: 'https://console.anthropic.com/settings/keys',
      docs: 'https://docs.anthropic.com/',
      models: 'https://docs.anthropic.com/claude/docs/models-overview'
    }
  },
  {
    id: 'anonrouter',
    name: 'AnonRouter',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.anonrouter.ai/v1',
    enable: false,
    websites: {
      official: 'https://anonrouter.ai/',
      apiKey: 'https://anonrouter.ai/home/api-keys',
      docs: 'https://docs.anonrouter.ai/quickstart',
      models: 'https://anonrouter.ai/models'
    }
  },
  {
    id: 'openrouter',
    name: 'OpenRouter',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://openrouter.ai/api/v1/',
    enable: false,
    websites: {
      official: 'https://openrouter.ai/',
      apiKey: 'https://openrouter.ai/settings/keys',
      docs: 'https://openrouter.ai/docs/quick-start',
      models: 'https://openrouter.ai/docs/models'
    }
  },
  {
    id: 'atlascloud',
    name: 'Atlas Cloud',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.atlascloud.ai/v1',
    enable: false,
    websites: {
      official: 'https://atlascloud.ai/',
      apiKey: 'https://console.atlascloud.ai/api-keys',
      docs: 'https://docs.atlascloud.ai/',
      models: 'https://console.atlascloud.ai/models'
    }
  },
  {
    id: 'requesty',
    name: 'Requesty',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://router.requesty.ai/v1',
    enable: false,
    websites: {
      official: 'https://www.requesty.ai/',
      apiKey: 'https://app.requesty.ai/api-keys',
      docs: 'https://docs.requesty.ai',
      models: 'https://www.requesty.ai/models'
    }
  },
  {
    id: 'litellm',
    name: 'LiteLLM',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'http://localhost:4000/v1',
    enable: false,
    websites: {
      official: 'https://www.litellm.ai/',
      apiKey: 'https://docs.litellm.ai/docs/proxy/virtual_keys',
      docs: 'https://docs.litellm.ai/docs/simple_proxy',
      models: 'https://docs.litellm.ai/docs/providers'
    }
  },
  {
    id: 'rapid-mlx',
    name: 'Rapid-MLX',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'http://localhost:8000/v1',
    enable: false,
    websites: {
      official: 'https://rapidmlx.com',
      apiKey: 'https://github.com/raullenchai/Rapid-MLX/blob/main/docs/guides/server.md',
      docs: 'https://github.com/raullenchai/Rapid-MLX#readme',
      models: 'https://github.com/raullenchai/Rapid-MLX#choose-your-model'
    }
  },
  {
    id: 'openllm',
    name: 'OpenLLM',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'http://127.0.0.1:8787/v1',
    enable: false,
    websites: {
      official: 'https://www.openllm.sh',
      apiKey: 'https://www.openllm.sh/sign-in',
      docs: 'https://docs.openllm.sh',
      models: 'https://docs.openllm.sh/routing'
    }
  },
  {
    id: 'opper',
    name: 'Opper',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.opper.ai/v3/compat',
    enable: false,
    websites: {
      official: 'https://opper.ai/',
      apiKey: 'https://platform.opper.ai',
      docs: 'https://docs.opper.ai',
      models: 'https://opper.ai/models'
    }
  },
  {
    id: 'trustedrouter',
    name: 'TrustedRouter',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.trustedrouter.com/v1',
    enable: false,
    websites: {
      official: 'https://trustedrouter.com/',
      apiKey: 'https://trustedrouter.com/keys',
      docs: 'https://trustedrouter.com/docs',
      models: 'https://trustedrouter.com/models'
    }
  },
  {
    id: 'standardcompute',
    name: 'Standard Compute',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.stdcmpt.com/v1',
    enable: false,
    websites: {
      official: 'https://standardcompute.com/',
      apiKey: 'https://standardcompute.com/dashboard/api-keys',
      docs: 'https://docs.standardcompute.com/',
      models: 'https://standardcompute.com/models'
    }
  },
  {
    id: 'runcrate',
    name: 'Runcrate',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.runcrate.ai/v1',
    enable: false,
    websites: {
      official: 'https://www.runcrate.ai/?utm_source=deepchat',
      apiKey: 'https://www.runcrate.ai/dashboard/api-keys?utm_source=deepchat',
      docs: 'https://www.runcrate.ai/docs?utm_source=deepchat',
      models: 'https://www.runcrate.ai/inference?utm_source=deepchat'
    }
  },
  {
    id: 'cloudgpu',
    name: 'CloudGPU',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://cloudgpu.app/v1',
    enable: false,
    websites: {
      official: 'https://cloudgpu.app/?utm_source=deepchat',
      apiKey: 'https://cloudgpu.app/api/console?utm_source=deepchat',
      docs: 'https://cloudgpu.app/api/docs?utm_source=deepchat',
      models: 'https://cloudgpu.app/api?utm_source=deepchat'
    }
  },
  {
    id: 'wally',
    name: 'Wally',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://inference.runanywhere.ai/v1',
    enable: false,
    websites: {
      official: 'https://www.runwally.com/',
      apiKey: 'https://console.runanywhere.ai/',
      docs: 'https://docs.runanywhere.ai/wally-cloud/api',
      models: 'https://www.runwally.com/pricing'
    }
  },
  {
    id: 'uberllm',
    name: 'UberLLM',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.uberllm.dev/v1',
    enable: false,
    websites: {
      official: 'https://uberllm.dev/',
      apiKey: 'https://uberllm.dev/dashboard/keys',
      docs: 'https://uberllm.dev/docs/quickstart',
      models: 'https://uberllm.dev/models'
    }
  },
  {
    id: 'wiro',
    name: 'Wiro AI',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://llm.wiro.ai/v1',
    enable: false,
    websites: {
      official: 'https://wiro.ai/',
      apiKey: 'https://wiro.ai/panel/project/new',
      docs: 'https://wiro.ai/docs/completions-api',
      models: 'https://wiro.ai/models?categories=llm-tool-call'
    }
  },
  {
    id: 'cheapaimodel',
    name: 'cheapaimodel',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.cheapaimodel.ai/v1',
    enable: false,
    websites: {
      official: 'https://cheapaimodel.ai/?utm_source=deepchat',
      apiKey: 'https://console.cheapaimodel.ai/keys?utm_source=deepchat',
      docs: 'https://cheapaimodel.ai/docs?utm_source=deepchat',
      models: 'https://cheapaimodel.ai/models?utm_source=deepchat'
    }
  },
  {
    id: 'onomeo',
    name: 'onomeo',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://onomeo.com/v1',
    enable: false,
    websites: {
      official: 'https://onomeo.com/?utm_source=deepchat',
      apiKey: 'https://onomeo.com/dashboard?utm_source=deepchat',
      docs: 'https://onomeo.com/integrations?utm_source=deepchat',
      models: 'https://onomeo.com/models?utm_source=deepchat'
    }
  },
  {
    id: 'jembatanai',
    name: 'JembatanAI',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://freeai.jembatanai.com/v1',
    enable: false,
    websites: {
      official: 'https://jembatanai.com/en/',
      apiKey: 'https://jembatanai.com/en/checkout.html',
      docs: 'https://jembatanai.com/en/docs.html',
      models: 'https://jembatanai.com/en/models.html'
    }
  },
  {
    id: 'synap',
    name: 'Synap',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://synap402.com/v1',
    enable: false,
    websites: {
      official: 'https://synap402.com/',
      apiKey: 'https://synap402.com/ai/account.html#keys',
      docs: 'https://synap402.com/docs.html',
      models: 'https://synap402.com/models.html'
    }
  },
  {
    id: 'apistore',
    name: 'API Store',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.apistore.cloud/v1',
    enable: false,
    websites: {
      official: 'https://apistore.cloud/',
      apiKey: 'https://apistore.cloud/keys',
      docs: 'https://apistore.cloud/docs',
      models: 'https://apistore.cloud/models'
    }
  },
  {
    id: 'llmtr',
    name: 'LLMTR',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://llmtr.com/v1',
    enable: false,
    websites: {
      official: 'https://llmtr.com/?utm_source=deepchat',
      apiKey: 'https://llmtr.com/dashboard/keys?utm_source=deepchat',
      docs: 'https://llmtr.com/docs/?utm_source=deepchat',
      models: 'https://llmtr.com/models?utm_source=deepchat'
    }
  },
  {
    id: 'teamorouter',
    name: 'TeamoRouter',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.teamorouter.com/v1',
    enable: false,
    websites: {
      official: 'https://teamorouter.com/?utm_source=deepchat',
      apiKey: 'https://teamorouter.com/dashboard?utm_source=deepchat',
      docs: 'https://teamorouter.com/docs?utm_source=deepchat',
      models: 'https://teamorouter.com/models?utm_source=deepchat'
    }
  },
  {
    id: 'straitly',
    name: 'Straitly',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.straitly.ai/v1',
    enable: false,
    websites: {
      official: 'https://straitly.ai/',
      apiKey: 'https://straitly.ai/app/keys',
      docs: 'https://straitly.ai/docs/quickstart',
      models: 'https://straitly.ai/models'
    }
  },
  {
    id: 'morse',
    name: 'Morse',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://inference.trymorse.ai/v1',
    enable: false,
    websites: {
      official: 'https://trymorse.ai/inference',
      apiKey: 'https://console.trymorse.ai',
      docs: 'https://trymorse.ai/inference/docs',
      models: 'https://trymorse.ai/inference/models'
    }
  },
  {
    id: 'brocoding',
    name: 'Brocoding',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://brocod.ing/v1',
    enable: false,
    websites: {
      official: 'https://brocod.ing',
      apiKey: 'https://brocod.ing/keys',
      docs: 'https://brocod.ing/docs',
      models: 'https://brocod.ing/models'
    }
  },
  {
    id: 'cysuo',
    name: 'Cysuo',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.cysuo.com/v1',
    enable: false,
    websites: {
      official: 'https://cysuo.com',
      apiKey: 'https://cysuo.com/docs/userguide/apikey',
      docs: 'https://cysuo.com/docs/api-reference/guide',
      models: 'https://cysuo.com/model-market',
      defaultBaseUrl: 'https://api.cysuo.com/v1'
    }
  },
  {
    id: 'atlara',
    name: 'Atlara',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.atlara.ai/v1',
    enable: false,
    websites: {
      official: 'https://atlara.ai',
      apiKey: 'https://cloud.atlara.ai',
      docs: 'https://cloud.atlara.ai/docs',
      models: 'https://api.atlara.ai/v1/model-catalogue'
    }
  },
  {
    id: 'genmagic',
    name: 'GenMagic',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://www.genmagic.co/api/v1',
    enable: false,
    websites: {
      official: 'https://genmagic.co',
      apiKey: 'https://genmagic.co/get-api-key',
      docs: 'https://genmagic.co/developers',
      models: 'https://genmagic.co/models'
    }
  },
  {
    id: 'lazu',
    name: 'Lazu',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.lazu.ai/v1',
    enable: false,
    websites: {
      official: 'https://lazu.ai',
      apiKey: 'https://lazu.ai/console/token',
      docs: 'https://lazu.ai/docs',
      models: 'https://lazu.ai/models'
    }
  },
  {
    id: 'uncensoredlabs',
    name: 'UncensoredLabs',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://uncensoredlabs.dev/v1',
    enable: false,
    websites: {
      official: 'https://uncensoredlabs.dev',
      apiKey: 'https://uncensoredlabs.dev/dashboard/keys',
      docs: 'https://uncensoredlabs.dev/docs',
      models: 'https://uncensoredlabs.dev/models'
    }
  },
  {
    id: 'infer',
    name: 'Infer',
    apiType: 'openai-responses',
    apiKey: '',
    baseUrl: 'https://infer.flow7.org/v1',
    enable: false,
    websites: {
      official: 'https://infer.flow7.org',
      apiKey: 'https://infer.flow7.org/app#/keys',
      docs: 'https://infer.flow7.org/docs',
      models: 'https://infer.flow7.org/models'
    }
  },
  {
    id: 'obscurify',
    name: 'Obscurify.ai',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://obscurify.ai/v1',
    enable: false,
    websites: {
      official: 'https://obscurify.ai/?utm_source=deepchat',
      apiKey: 'https://obscurify.ai/account',
      docs: 'https://obscurify.ai/api-docs',
      models: 'https://obscurify.ai/model_cards'
    }
  },
  {
    id: 'aistupidlevel',
    name: 'AI Stupid Level',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://aistupidlevel.info/v1',
    enable: false,
    websites: {
      official: 'https://aistupidlevel.info/',
      apiKey: 'https://aistupidlevel.info/router/keys',
      docs: 'https://aistupidlevel.info/router/docs',
      models: 'https://aistupidlevel.info/router/docs#strategies'
    }
  },
  {
    id: 'demonroute',
    name: 'DemonRoute',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.demonroute.com/v1',
    enable: false,
    websites: {
      official: 'https://demonroute.com/',
      apiKey: 'https://demonroute.com/',
      docs: 'https://demonroute.com/integrations',
      models: 'https://demonroute.com/models'
    }
  },
  {
    id: 'orcarouter',
    name: 'OrcaRouter',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.orcarouter.ai/v1',
    enable: false,
    websites: {
      official: 'https://www.orcarouter.ai/',
      apiKey: 'https://www.orcarouter.ai/console/token',
      docs: 'https://docs.orcarouter.ai',
      models: 'https://www.orcarouter.ai/models'
    }
  },
  {
    id: 'synthorai',
    name: 'Synthorai',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://synthorai.io/v1',
    enable: false,
    websites: {
      official: 'https://synthorai.io/',
      apiKey: 'https://synthorai.io/console/api-keys',
      docs: 'https://synthorai.io/docs/',
      models: 'https://synthorai.io/models/'
    }
  },
  {
    id: 'opencode-go',
    name: 'OpenCode Go',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://opencode.ai/zen/go/v1',
    enable: false,
    websites: {
      official: 'https://opencode.ai/auth',
      apiKey: 'https://opencode.ai/auth',
      docs: 'https://opencode.ai/docs/zh-cn/go/',
      models: 'https://opencode.ai/zen/go/v1/models'
    }
  },
  {
    id: 'routerra',
    name: 'Routerra',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://routerra.ai/v1',
    enable: false,
    websites: {
      official: 'https://routerra.ai/',
      apiKey: 'https://routerra.ai/',
      docs: '',
      models: 'https://routerra.ai/v1/models'
    }
  },
  {
    id: 'modelsell',
    name: 'Modelsell',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://modelsell.com/v1',
    enable: false,
    websites: {
      official: 'https://modelsell.com/',
      apiKey: 'https://modelsell.com/console/token',
      docs: 'https://modelsell.com/docs/api-reference',
      models: 'https://modelsell.com/v1/models'
    }
  },
  {
    id: 'straico',
    name: 'Straico',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.straico.com/v2',
    enable: false,
    websites: {
      official: 'https://www.straico.com/',
      apiKey: 'https://platform.straico.com/settings-api',
      docs: 'https://documenter.getpostman.com/view/5900072/2s9YyzddrR',
      models: 'https://api.straico.com/v2/models'
    }
  },
  {
    id: 'poe',
    name: 'Poe',
    apiType: 'poe',
    apiKey: '',
    baseUrl: 'https://api.poe.com/v1',
    enable: false,
    websites: {
      official: 'https://poe.com/',
      apiKey: 'https://poe.com/api_key',
      docs: 'https://creator.poe.com/docs/external-applications/openai-compatible-api',
      models: 'https://api.poe.com/v1/models'
    }
  },
  {
    id: '302ai',
    name: '302.AI',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.302.ai/v1',
    enable: false,
    websites: {
      official: 'https://302ai.cn/',
      apiKey: 'https://dash.302.ai/apis/list',
      docs: 'https://302ai.apifox.cn/doc-3704971',
      models: 'https://302ai.cn/pricing/'
    }
  },
  {
    id: 'nvidia',
    name: 'NVIDIA',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://integrate.api.nvidia.com/v1',
    enable: false,
    websites: {
      official: 'https://build.nvidia.com/',
      apiKey: 'https://build.nvidia.com/settings/api-keys',
      docs: 'https://docs.api.nvidia.com/nim/',
      models: 'https://build.nvidia.com/explore/discover'
    }
  },
  {
    id: 'huggingface',
    name: 'Hugging Face',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://router.huggingface.co/v1',
    enable: false,
    websites: {
      official: 'https://huggingface.co/',
      apiKey: 'https://huggingface.co/settings/tokens',
      docs: 'https://huggingface.co/docs/inference-providers',
      models: 'https://huggingface.co/inference/models'
    }
  },
  {
    id: 'vercel-ai-gateway',
    name: 'Vercel AI Gateway',
    apiType: 'vercel-ai-gateway',
    apiKey: '',
    baseUrl: 'https://ai-gateway.vercel.sh/v1',
    enable: false,
    websites: {
      official: 'https://vercel.com/ai',
      apiKey: 'https://vercel.com/dashboard',
      docs: 'https://vercel.com/docs/ai-gateway',
      models: 'https://vercel.com/docs/ai-gateway/models-and-providers'
    }
  },
  // {
  //   id: 'ocoolai',
  //   name: 'OCoolAI',
  //   apiType: 'ocoolai',
  //   apiKey: '',
  //   baseUrl: 'https://api.ocoolai.com',
  //   enable: false,
  //   websites: {
  //     official: 'https://one.ocoolai.com/',
  //     apiKey: 'https://one.ocoolai.com/token',
  //     docs: 'https://docs.ooo.cool/',
  //     models: 'https://docs.ooo.cool/guides/jiage/',
  //     defaultBaseUrl: 'https://api.ocoolai.com'
  //   }
  // },
  {
    id: 'together',
    name: 'Together',
    apiType: 'together',
    apiKey: '',
    baseUrl: 'https://api.together.xyz/v1',
    enable: false,
    websites: {
      official: 'https://www.together.ai/',
      apiKey: 'https://api.together.ai/settings/api-keys',
      docs: 'https://docs.together.ai/docs/introduction',
      models: 'https://docs.together.ai/docs/chat-models'
    }
  },
  {
    id: 'github',
    name: 'GitHub Models',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://models.inference.ai.azure.com',
    enable: false,
    websites: {
      official: 'https://github.com/marketplace/models',
      apiKey: 'https://github.com/settings/tokens',
      docs: 'https://docs.github.com/en/github-models',
      models: 'https://github.com/marketplace/models'
    }
  },
  {
    id: 'github-copilot',
    name: 'GitHub Copilot',
    apiType: 'github-copilot',
    apiKey: '',
    baseUrl: 'https://api.githubcopilot.com',
    enable: false,
    websites: {
      official: 'https://github.com/features/copilot',
      apiKey: 'https://github.com/settings/tokens',
      docs: 'https://docs.github.com/en/copilot',
      models:
        'https://docs.github.com/en/copilot/using-github-copilot/using-github-copilot-chat-in-your-ide'
    }
  },
  // {
  //   id: 'yi',
  //   name: 'Yi',
  //   apiType: 'yi',
  //   apiKey: '',
  //   baseUrl: 'https://api.lingyiwanwu.com',
  //   enable: false,
  //   websites: {
  //     official: 'https://platform.lingyiwanwu.com/',
  //     apiKey: 'https://platform.lingyiwanwu.com/apikeys',
  //     docs: 'https://platform.lingyiwanwu.com/docs',
  //     models: 'https://platform.lingyiwanwu.com/docs#%E6%A8%A1%E5%9E%8B',
  //     defaultBaseUrl: 'https://api.lingyiwanwu.com'
  //   }
  // },
  {
    id: 'doubao',
    name: 'Doubao',
    apiType: 'doubao',
    apiKey: '',
    baseUrl: 'https://ark.cn-beijing.volces.com/api/v3',
    enable: false,
    websites: {
      official: 'https://console.volcengine.com/ark/',
      apiKey: 'https://console.volcengine.com/ark/region:ark+cn-beijing/apiKey',
      docs: 'https://www.volcengine.com/docs/82379/1182403',
      models: 'https://console.volcengine.com/ark/region:ark+cn-beijing/endpoint'
    }
  },
  {
    id: 'minimax',
    name: 'MiniMax',
    apiType: 'anthropic',
    apiKey: '',
    baseUrl: 'https://api.minimaxi.com/anthropic',
    enable: false,
    websites: {
      official: 'https://platform.minimaxi.com/',
      apiKey: 'https://platform.minimaxi.com/user-center/basic-information/interface-key',
      docs: 'https://platform.minimax.io/docs/api-reference/text-anthropic-api',
      models: 'https://platform.minimaxi.com/document/Models',
      defaultBaseUrl: 'https://api.minimax.io/anthropic'
    }
  },
  {
    id: 'minimax-global',
    name: 'MiniMax Global',
    apiType: 'anthropic',
    apiKey: '',
    baseUrl: 'https://api.minimax.io/anthropic/v1',
    enable: false,
    websites: {
      official: 'https://www.minimax.io/',
      apiKey: 'https://platform.minimax.io/user-center/basic-information/interface-key',
      docs: 'https://platform.minimax.io/docs/api-reference/text-anthropic-api',
      models: 'https://platform.minimax.io/docs/api-reference/models/anthropic/list-models'
    }
  },
  {
    id: 'fireworks',
    name: 'Fireworks',
    apiType: 'fireworks',
    apiKey: '',
    baseUrl: 'https://api.fireworks.ai/inference/v1',
    enable: false,
    websites: {
      official: 'https://fireworks.ai/',
      apiKey: 'https://fireworks.ai/account/api-keys',
      docs: 'https://docs.fireworks.ai/getting-started/introduction',
      models: 'https://fireworks.ai/dashboard/models'
    }
  },
  {
    id: 'zhipu',
    name: 'Zhipu',
    apiType: 'zhipu',
    apiKey: '',
    baseUrl: 'https://open.bigmodel.cn/api/paas/v4/',
    enable: false,
    websites: {
      official: 'https://open.bigmodel.cn/',
      apiKey: 'https://open.bigmodel.cn/usercenter/apikeys',
      docs: 'https://docs.bigmodel.cn',
      models: 'https://open.bigmodel.cn/modelcenter/square'
    }
  },
  {
    id: 'moonshot',
    name: 'Moonshot',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.moonshot.cn/v1',
    enable: false,
    websites: {
      official: 'https://moonshot.ai/',
      apiKey: 'https://platform.moonshot.cn/console/api-keys',
      docs: 'https://platform.moonshot.cn/docs/',
      models: 'https://platform.moonshot.cn/docs/intro#%E6%A8%A1%E5%9E%8B%E5%88%97%E8%A1%A8'
    }
  },
  {
    id: 'moonshot-ai',
    name: 'Moonshot AI',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.moonshot.ai/v1',
    enable: false,
    websites: {
      official: 'https://www.moonshot.ai/',
      apiKey: 'https://platform.kimi.ai/console/api-keys',
      docs: 'https://platform.moonshot.ai/docs/api/chat',
      models: 'https://platform.moonshot.ai/docs/models'
    }
  },
  {
    id: 'kimi-for-coding',
    name: 'Kimi For Coding',
    apiType: 'anthropic',
    apiKey: '',
    baseUrl: 'https://api.kimi.com/coding/',
    enable: false,
    websites: {
      official: 'https://www.kimi.com/code',
      apiKey: 'https://www.kimi.com/code/console',
      docs: 'https://www.kimi.com/code/docs/en/third-party-tools/other-coding-agents.html',
      models: 'https://www.kimi.com/code/docs/en/third-party-tools/other-coding-agents.html'
    }
  },
  // {
  //   id: 'baichuan',
  //   name: 'Baichuan',
  //   apiType: 'baichuan',
  //   apiKey: '',
  //   baseUrl: 'https://api.baichuan-ai.com',
  //   enable: false,
  //   websites: {
  //     official: 'https://www.baichuan-ai.com/',
  //     apiKey: 'https://platform.baichuan-ai.com/console/apikey',
  //     docs: 'https://platform.baichuan-ai.com/docs',
  //     models: 'https://platform.baichuan-ai.com/price',
  //     defaultBaseUrl: 'https://api.baichuan-ai.com'
  //   }
  // },
  {
    id: 'dashscope',
    name: 'DashScope',
    apiType: 'dashscope',
    apiKey: '',
    baseUrl: 'https://dashscope.aliyuncs.com/compatible-mode/v1/',
    enable: false,
    websites: {
      official: 'https://www.aliyun.com/product/bailian',
      apiKey: 'https://bailian.console.aliyun.com/?apiKey=1#/api-key',
      docs: 'https://help.aliyun.com/zh/model-studio/getting-started/',
      models: 'https://bailian.console.aliyun.com/model-market#/model-market'
    }
  },
  {
    id: 'alibaba-token-plan',
    name: 'Alibaba Token Plan',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://token-plan.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1',
    enable: false,
    websites: {
      official: 'https://www.alibabacloud.com/product/modelstudio',
      apiKey: 'https://modelstudio.console.alibabacloud.com/',
      docs: 'https://www.alibabacloud.com/help/en/model-studio/token-plan-overview',
      models: 'https://www.alibabacloud.com/help/en/model-studio/token-plan-overview'
    }
  },
  {
    id: 'alibaba-token-plan-cn',
    name: 'Alibaba Token Plan (China)',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://token-plan.cn-beijing.maas.aliyuncs.com/compatible-mode/v1',
    enable: false,
    websites: {
      official: 'https://www.aliyun.com/product/bailian',
      apiKey: 'https://bailian.console.aliyun.com/?apiKey=1#/api-key',
      docs: 'https://www.alibabacloud.com/help/zh/model-studio/token-plan-overview',
      models: 'https://www.alibabacloud.com/help/zh/model-studio/token-plan-overview'
    }
  },
  {
    id: 'lmstudio',
    name: 'LM Studio',
    apiType: 'lmstudio',
    apiKey: '',
    baseUrl: 'http://127.0.0.1:1234/v1',
    enable: false,
    websites: {
      official: 'https://lmstudio.ai/docs/app',
      apiKey: 'https://lmstudio.ai/docs/app',
      docs: 'https://lmstudio.ai/docs/app',
      models: 'https://lmstudio.ai/models'
    }
  },
  {
    id: 'stepfun',
    name: 'StepFun',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.stepfun.com/v1',
    enable: false,
    websites: {
      official: 'https://platform.stepfun.com/',
      apiKey: 'https://platform.stepfun.com/interface-key',
      docs: 'https://platform.stepfun.com/docs/zh/overview/concept',
      models: 'https://platform.stepfun.com/docs/zh/llm/text'
    }
  },
  {
    id: 'stepfun-step-plan',
    name: 'StepFun Token Plan',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.stepfun.com/step_plan/v1',
    enable: false,
    websites: {
      official: 'https://platform.stepfun.com/step-plan',
      apiKey: 'https://platform.stepfun.com/interface-key',
      docs: 'https://platform.stepfun.com/docs/zh/step-plan/quick-start',
      models: 'https://platform.stepfun.com/docs/zh/step-plan/integrations/reasoning-api'
    }
  },

  {
    id: 'groq',
    name: 'Groq',
    apiType: 'groq',
    apiKey: '',
    baseUrl: 'https://api.groq.com/openai/v1',
    enable: false,
    websites: {
      official: 'https://groq.com/',
      apiKey: 'https://console.groq.com/keys',
      docs: 'https://console.groq.com/docs/quickstart',
      models: 'https://console.groq.com/docs/models'
    }
  },

  {
    id: 'mistral',
    name: 'Mistral',
    apiType: 'mistral',
    apiKey: '',
    baseUrl: 'https://api.mistral.ai/v1',
    enable: false,
    websites: {
      official: 'https://mistral.ai',
      apiKey: 'https://console.mistral.ai/api-keys/',
      docs: 'https://docs.mistral.ai/',
      models: 'https://docs.mistral.ai/getting-started/models/'
    }
  },

  {
    id: 'grok',
    name: 'Grok',
    apiType: 'grok',
    apiKey: '',
    baseUrl: 'https://api.x.ai/v1',
    enable: false,
    websites: {
      official: 'https://x.ai/',
      apiKey: 'https://console.x.ai',
      docs: 'https://docs.x.ai/',
      models: 'https://docs.x.ai/docs#getting-started'
    }
  },
  {
    id: 'upstage',
    name: 'Upstage',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.upstage.ai/v1/solar',
    enable: false,
    websites: {
      official: 'https://www.upstage.ai/',
      apiKey: 'https://console.upstage.ai/api-keys?api=chat',
      docs: 'https://developers.upstage.ai/docs/apis/chat',
      models: 'https://developers.upstage.ai/docs/getting-started/models'
    }
  },
  // {
  //   id: 'hyperbolic',
  //   name: 'Hyperbolic',
  //   apiType: 'hyperbolic',
  //   apiKey: '',
  //   baseUrl: 'https://api.hyperbolic.xyz',
  //   enable: false,
  //   websites: {
  //     official: 'https://app.hyperbolic.xyz',
  //     apiKey: 'https://app.hyperbolic.xyz/settings',
  //     docs: 'https://docs.hyperbolic.xyz',
  //     models: 'https://app.hyperbolic.xyz/models',
  //     defaultBaseUrl: 'https://api.hyperbolic.xyz'
  //   }
  // },
  // {
  //   id: 'jina',
  //   name: 'Jina',
  //   apiType: 'jina',
  //   apiKey: '',
  //   baseUrl: 'https://api.jina.ai',
  //   enable: false,
  //   websites: {
  //     official: 'https://jina.ai',
  //     apiKey: 'https://jina.ai/',
  //     docs: 'https://jina.ai',
  //     models: 'https://jina.ai',
  //     defaultBaseUrl: 'https://api.jina.ai'
  //   }
  // },
  {
    id: 'aihubmix',
    name: 'AIHubMix',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://aihubmix.com/v1',
    enable: false,
    websites: {
      official: 'https://aihubmix.com',
      apiKey: 'https://aihubmix.com/token',
      docs: 'https://doc.aihubmix.com/',
      models: 'https://docs.aihubmix.com/cn/api/Model-Information'
    }
  },
  // {
  //   id: 'fireworks',
  //   name: 'Fireworks',
  //   apiType: 'fireworks',
  //   apiKey: '',
  //   baseUrl: 'https://api.fireworks.ai/inference',
  //   enable: false,
  //   websites: {
  //     official: 'https://fireworks.ai/',
  //     apiKey: 'https://fireworks.ai/account/api-keys',
  //     docs: 'https://docs.fireworks.ai/getting-started/introduction',
  //     models: 'https://fireworks.ai/dashboard/models',
  //     defaultBaseUrl: 'https://api.fireworks.ai/inference'
  //   }
  // },
  // {
  //   id: 'zhinao',
  //   name: 'Zhinao',
  //   apiType: 'zhinao',
  //   apiKey: '',
  //   baseUrl: 'https://api.360.cn',
  //   enable: false,
  //   websites: {
  //     official: 'https://ai.360.com/',
  //     apiKey: 'https://ai.360.com/platform/keys',
  //     docs: 'https://ai.360.com/platform/docs/overview',
  //     models: 'https://ai.360.com/platform/limit',
  //     defaultBaseUrl: 'https://api.360.cn'
  //   }
  // },
  {
    id: 'hunyuan',
    name: 'Hunyuan',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.hunyuan.cloud.tencent.com/v1',
    enable: false,
    websites: {
      official: 'https://cloud.tencent.com/product/hunyuan',
      apiKey: 'https://console.cloud.tencent.com/hunyuan/api-key',
      docs: 'https://cloud.tencent.com/document/product/1729/111007',
      models: 'https://cloud.tencent.com/document/product/1729/104753'
    }
  },
  {
    id: 'azure-openai',
    name: 'Azure OpenAI',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: '',
    enable: false,
    websites: {
      official: 'https://azure.microsoft.com/en-us/products/ai-services/openai-service',
      apiKey:
        'https://portal.azure.com/#view/Microsoft_Azure_ProjectOxford/CognitiveServicesHub/~/OpenAI',
      docs: 'https://learn.microsoft.com/en-us/azure/ai-services/openai/',
      models: 'https://learn.microsoft.com/en-us/azure/ai-services/openai/concepts/models',
      defaultBaseUrl:
        'https://your-resource-name.openai.azure.com/openai/deployments/your-deployment-name'
    }
  },
  {
    id: 'modelscope',
    name: 'ModelScope',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api-inference.modelscope.cn/v1/',
    enable: false,
    websites: {
      official: 'https://modelscope.cn/',
      apiKey: 'https://modelscope.cn/my/myaccesstoken',
      docs: 'https://modelscope.cn/docs/modelscope_agent/api_service',
      models: 'https://modelscope.cn/models'
    }
  },
  {
    id: 'aws-bedrock',
    name: 'AWS Bedrock',
    apiType: 'aws-bedrock',
    apiKey: '',
    baseUrl: '',
    enable: false,
    websites: {
      official: 'https://aws.amazon.com/bedrock/',
      apiKey: 'https://console.aws.amazon.com/iam/',
      docs: 'https://docs.aws.amazon.com/bedrock/latest/userguide/what-is-bedrock.html',
      models: 'https://docs.aws.amazon.com/bedrock/latest/userguide/models-supported.html'
    }
  },
  {
    id: 'xiaomi',
    name: 'Xiaomi',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.xiaomimimo.com/v1',
    enable: false,
    websites: {
      official: 'https://platform.xiaomimimo.com/#/docs/quick-start/first-api-call',
      apiKey: 'https://platform.xiaomimimo.com/#/console/api-keys',
      docs: 'https://platform.xiaomimimo.com/#/docs',
      models: 'https://platform.xiaomimimo.com/#/docs'
    }
  },
  {
    id: 'xiaomi-token-plan-cn',
    name: 'Xiaomi Token Plan (China)',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://token-plan-cn.xiaomimimo.com/v1',
    enable: false,
    websites: {
      official: 'https://platform.xiaomimimo.com/',
      apiKey: 'https://platform.xiaomimimo.com/#/console/plan-manage',
      docs: 'https://platform.xiaomimimo.com/#/docs',
      models: 'https://platform.xiaomimimo.com/#/docs'
    }
  },
  {
    id: 'xiaomi-token-plan-sgp',
    name: 'Xiaomi Token Plan (Singapore)',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://token-plan-sgp.xiaomimimo.com/v1',
    enable: false,
    websites: {
      official: 'https://platform.xiaomimimo.com/',
      apiKey: 'https://platform.xiaomimimo.com/#/console/plan-manage',
      docs: 'https://platform.xiaomimimo.com/#/docs',
      models: 'https://platform.xiaomimimo.com/#/docs'
    }
  },
  {
    id: 'xiaomi-token-plan-ams',
    name: 'Xiaomi Token Plan (Europe)',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://token-plan-ams.xiaomimimo.com/v1',
    enable: false,
    websites: {
      official: 'https://platform.xiaomimimo.com/',
      apiKey: 'https://platform.xiaomimimo.com/#/console/plan-manage',
      docs: 'https://platform.xiaomimimo.com/#/docs',
      models: 'https://platform.xiaomimimo.com/#/docs'
    }
  },
  {
    id: 'o3fan',
    name: 'o3.fan',
    apiType: 'o3fan',
    apiKey: '',
    baseUrl: 'https://api.o3.fan/v1',
    enable: false,
    websites: {
      official: 'https://o3.fan',
      apiKey: 'https://o3.fan/token',
      docs: 'https://o3.fan',
      models: 'https://o3.fan/info/models'
    }
  },
  {
    id: 'novita',
    name: 'Novita AI',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.novita.ai/openai',
    enable: false,
    websites: {
      official: 'https://novita.ai/',
      apiKey: 'https://novita.ai/',
      docs: 'https://novita.ai/docs',
      models: 'https://novita.ai/models'
    }
  },
  {
    id: 'astraflow',
    name: 'Astraflow (Global)',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api-us-ca.umodelverse.ai/v1',
    enable: false,
    websites: {
      official: 'https://astraflow.ucloud.cn/',
      apiKey: 'https://astraflow.ucloud.cn/modelverse/api-keys',
      docs: 'https://astraflow.ucloud.cn/docs',
      models: 'https://astraflow.ucloud.cn/modelverse/playground'
    }
  },
  {
    id: 'astraflow-cn',
    name: 'Astraflow CN',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.modelverse.cn/v1',
    enable: false,
    websites: {
      official: 'https://astraflow.ucloud.cn/',
      apiKey: 'https://astraflow.ucloud.cn/modelverse/api-keys',
      docs: 'https://astraflow.ucloud.cn/docs',
      models: 'https://astraflow.ucloud.cn/modelverse/playground'
    }
  },
  {
    id: 'worldrouter',
    name: 'WorldRouter',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://inference-api.worldrouter.ai/v1',
    enable: false,
    websites: {
      official: 'https://www.worldrouter.ai/',
      apiKey: 'https://www.worldrouter.ai/',
      docs: 'https://www.worldrouter.ai/docs/quickstart',
      models: 'https://www.worldrouter.ai/models'
    }
  },
  {
    id: 'aigrow',
    name: 'AIGROW',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://aigrow.gg/v1',
    enable: false,
    websites: {
      official: 'https://aigrow.gg/ai-api',
      apiKey: 'https://aigrow.gg/dashboard/api',
      docs: 'https://aigrow.gg/ai-api/guide',
      models: 'https://aigrow.gg/ai-api'
    }
  }
]

export const DEFAULT_PROVIDERS: LLM_PROVIDER_BASE[] = PROVIDER_DEFAULTS.map((provider) => ({
  ...provider,
  websites: provider.websites && {
    ...provider.websites,
    defaultBaseUrl: provider.websites.defaultBaseUrl ?? provider.baseUrl
  }
}))
