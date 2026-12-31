import { ModelType } from '@shared/model'
import type { LLM_PROVIDER_BASE } from '@shared/types/provider'
import { DEFAULT_AMUX_BASE_URL, LUNOMI_BASE_URL, TOPXAI_BASE_URL } from './providerEndpoints'

type ProviderPreset = Pick<LLM_PROVIDER_BASE, 'id' | 'name' | 'baseUrl' | 'models' | 'websites'> &
  Partial<Pick<LLM_PROVIDER_BASE, 'apiType' | 'apiKey'>>

export const RUAPI_BASE_URL = 'https://www.ruapi.ai/v1'
export const AIRUB_BASE_URL = 'https://api.airub.ru/v1'
export const AINESTRA_BASE_URL = 'https://api.ainestracloud.com/v1'
export const BEATAPI_BASE_URL = 'https://api.beatapi.io/v1'
export const TOKENDANCE_BASE_URL = 'https://tokendance.space/gateway/v1'
// TokenDance matches the full app URL, including any trailing slash, across keys and requests.
export const TOKENDANCE_APP_URL = 'https://deepchatai.cn'
export const GUTSVERSE_BASE_URL = 'https://api.gutsverse.com/v1'
export const SCENEPOND_BASE_URL = 'https://open.scenepond.ai/v1'
export const DROPROUTER_BASE_URL = 'https://droprouter.com/v1'
export const VOIGHT_BASE_URL = 'https://gateway.voight.xyz/v1'
export const SPICYAPI_BASE_URL = 'https://api.spicyapi.ai/v1'
export const HARYAI_BASE_URL = 'https://api.haryai.com/v1'
export const LLMHUB_BASE_URL = 'https://api.llmhub.com.cn/v1'
export const NODECODE_BASE_URL = 'https://api.nodecode.ai/v1'
export const NODECODE_CYBER_MODEL_ID = 'nodecode-cyber-v1'
export const OAKLM_BASE_URL = 'https://api.oaklm.com/v1'
export const XIUAI_BASE_URL = 'https://router-api.xiu.ai/v1'
export const FLUENCE_BASE_URL = 'https://api.fluence.cloud/v1'
export const ASSETFEED_BASE_URL = 'https://api.assetfeed.com/api/v1/models'
export const HEABSY_BASE_URL = 'https://api.heabsy.com/v1'
export const KUNAVO_BASE_URL = 'https://api.kunavo.com/v1'
export const SIDEHOP_BASE_URL = 'https://api.sidehop.com/v1'
export const HOPBASE_BASE_URL = 'https://api.hop-base.com/v1'
export const SCROKROAD_BASE_URL = 'https://api.scrokroad.com/v1'
export const HOPSCOTCH_BASE_URL = 'https://api.hopscotchlabs.ai/v1'
export const XINDU_BASE_URL = 'https://xindu.xyz/v1'
export const BULLMODEL_BASE_URL = 'https://api.bullmodel.com/v1'
export const AIAPI_NETWORK_BASE_URL = 'https://api.aiapi.network/v1'
export const QUICKSILVERPRO_BASE_URL = 'https://api.quicksilverpro.io/v1'

const xiaomiTokenPlanWebsites = {
  official: 'https://platform.xiaomimimo.com/',
  apiKey: 'https://platform.xiaomimimo.com/#/console/plan-manage',
  docs: 'https://platform.xiaomimimo.com/#/docs',
  models: 'https://platform.xiaomimimo.com/#/docs'
}

const astraflowWebsites = {
  official: 'https://astraflow.ucloud.cn/',
  apiKey: 'https://astraflow.ucloud.cn/modelverse/api-keys',
  docs: 'https://astraflow.ucloud.cn/docs',
  models: 'https://astraflow.ucloud.cn/modelverse/playground'
}

const PROVIDER_DEFAULTS: ProviderPreset[] = [
  {
    id: 'typesafe',
    name: 'TypeSafe',
    apiType: 'jev',
    baseUrl: 'https://api.typesafe.ai/v1/systemone',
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
      models: 'https://docs.typesafe.ai/models'
    }
  },
  {
    id: 'cloudflare',
    name: 'Cloudflare',
    apiType: 'workers-ai',
    baseUrl: '',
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
      defaultBaseUrl: 'https://api.cloudflare.com/client/v4/accounts/<ACCOUNT_ID>/ai/v1'
    }
  },
  {
    id: 'ollama',
    name: 'Ollama',
    apiType: 'ollama',
    baseUrl: 'http://localhost:11434',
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
    baseUrl: 'http://127.0.0.1:18317/v1',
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
    apiKey: 'magpie',
    baseUrl: 'http://127.0.0.1:3425/v1',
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
    baseUrl: 'https://api.deepseek.com/v1',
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
    baseUrl: 'https://api.cheaperinference.com/v1',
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
    baseUrl: 'https://futureinfra.ai/v1/ai',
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
    baseUrl: 'https://atmorouter.dev/v1',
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
    baseUrl: 'https://api.y-api.bestvirtualgoods.com/v1',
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
    baseUrl: 'https://xxapi.ai/v1',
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
    baseUrl: 'https://api.llm.buzz/api/v1',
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
    baseUrl: 'https://api.apimodels.app/v1',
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
    baseUrl: 'https://global.api-route.com/v1',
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
    baseUrl: 'https://api.runinfra.ai/v1',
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
    baseUrl: 'https://api.greenpt.ai/v1',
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
    baseUrl: 'https://developer.amd.com.cn/radeon/api/v1',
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
    baseUrl: 'https://api.apimart.ai/v1',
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
    baseUrl: 'https://api.qnaigc.com/v1',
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
    baseUrl: 'https://api.siliconflow.cn/v1',
    websites: {
      official: 'https://www.siliconflow.cn/',
      apiKey: 'https://cloud.siliconflow.cn/account/ak',
      docs: 'https://docs.siliconflow.cn/',
      models: 'https://docs.siliconflow.cn/docs/model-names'
    }
  },

  {
    id: 'ppio',
    name: 'PPIO',
    baseUrl: 'https://api.ppinfra.com/v3/openai',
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
    baseUrl: 'https://api.jiekou.ai/openai',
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
    baseUrl: 'https://zenmux.ai/api/v1/',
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
    baseUrl: 'https://tokenflux.ai/v1',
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
    baseUrl: 'https://api.tokenlab.sh/v1',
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
    baseUrl: 'https://daoxe.com/v1',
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
    baseUrl: 'https://ai.burncloud.com',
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
    baseUrl: 'https://api.openai.com/v1',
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
    baseUrl: 'https://api.openai.com/v1',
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
    baseUrl: '',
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
    baseUrl: 'https://open.cherryin.ai/v1',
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
    baseUrl: 'https://www.newapi.ai',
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
    baseUrl: 'https://api.openai.com/v1',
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
    baseUrl: 'https://dev.voice.ai',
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
    baseUrl: 'https://generativelanguage.googleapis.com',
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
    baseUrl: '',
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
    baseUrl: 'https://api.anthropic.com',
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
    baseUrl: 'https://api.anonrouter.ai/v1',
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
    baseUrl: 'https://openrouter.ai/api/v1/',
    websites: {
      official: 'https://openrouter.ai/',
      apiKey: 'https://openrouter.ai/settings/keys',
      docs: 'https://openrouter.ai/docs/quick-start',
      models: 'https://openrouter.ai/docs/models'
    }
  },
  {
    id: 'tokendance',
    name: 'TokenDance',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: TOKENDANCE_BASE_URL,
    websites: {
      official: 'https://tokendance.space',
      apiKey: 'https://tokendance.space/keys',
      docs: 'https://tokendance.space/docs/quickstart',
      models: 'https://tokendance.space/models'
    }
  },
  {
    id: 'atlascloud',
    name: 'Atlas Cloud',
    baseUrl: 'https://api.atlascloud.ai/v1',
    websites: {
      official: 'https://atlascloud.ai/?utm_source=github&utm_medium=link&utm_campaign=deepchat',
      apiKey:
        'https://console.atlascloud.ai/api-keys?utm_source=github&utm_medium=link&utm_campaign=deepchat',
      docs: 'https://docs.atlascloud.ai/',
      models:
        'https://console.atlascloud.ai/models?utm_source=github&utm_medium=link&utm_campaign=deepchat'
    }
  },
  {
    id: 'requesty',
    name: 'Requesty',
    baseUrl: 'https://router.requesty.ai/v1',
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
    baseUrl: 'http://localhost:4000/v1',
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
    baseUrl: 'http://localhost:8000/v1',
    websites: {
      official: 'https://rapidmlx.com',
      apiKey: 'https://github.com/raullenchai/Rapid-MLX/blob/main/docs/guides/server.md',
      docs: 'https://github.com/raullenchai/Rapid-MLX#readme',
      models: 'https://github.com/raullenchai/Rapid-MLX#choose-your-model'
    }
  },
  {
    id: 'dory2-metal',
    name: 'dory2-metal',
    baseUrl: 'http://127.0.0.1:8427/v1',
    websites: {
      official: 'https://github.com/maralski/dory2-metal',
      apiKey: 'https://github.com/maralski/dory2-metal/blob/main/docs/api.md#security',
      docs: 'https://github.com/maralski/dory2-metal#start',
      models: 'https://github.com/maralski/dory2-metal/blob/main/docs/api.md#models-and-loops'
    }
  },
  {
    id: 'trace-engine',
    name: 'Trace Engine',
    baseUrl: 'http://127.0.0.1:47631/v1',
    websites: {
      official: 'https://yourtraceapp.com/engine',
      apiKey: 'https://github.com/YourTraceApps/trace-engine#connect-an-app',
      docs: 'https://github.com/YourTraceApps/trace-engine#readme',
      models: 'https://github.com/YourTraceApps/trace-engine#what-it-does'
    }
  },
  {
    id: 'openllm',
    name: 'OpenLLM',
    baseUrl: 'http://127.0.0.1:8787/v1',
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
    baseUrl: 'https://api.opper.ai/v3/compat',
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
    baseUrl: 'https://api.trustedrouter.com/v1',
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
    baseUrl: 'https://api.stdcmpt.com/v1',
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
    baseUrl: 'https://api.runcrate.ai/v1',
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
    baseUrl: 'https://cloudgpu.app/v1',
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
    baseUrl: 'https://inference.runanywhere.ai/v1',
    websites: {
      official: 'https://www.runwally.com/',
      apiKey: 'https://console.runanywhere.ai/',
      docs: 'https://docs.runanywhere.ai/wally-cloud/api',
      models: 'https://www.runwally.com/pricing'
    }
  },
  {
    id: 'uberllm',
    name: 'MartLLM',
    baseUrl: 'https://api.martllm.com/v1',
    websites: {
      official: 'https://martllm.com/?ref=agent:deepchat',
      apiKey: 'https://martllm.com/signup?ref=agent:deepchat&next=/dashboard/keys',
      docs: 'https://martllm.com/docs/quickstart',
      models: 'https://martllm.com/models'
    }
  },
  {
    id: 'wiro',
    name: 'Wiro AI',
    baseUrl: 'https://llm.wiro.ai/v1',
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
    baseUrl: 'https://api.cheapaimodel.ai/v1',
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
    baseUrl: 'https://onomeo.com/v1',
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
    baseUrl: 'https://freeai.jembatanai.com/v1',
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
    baseUrl: 'https://synap402.com/v1',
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
    baseUrl: 'https://api.apistore.cloud/v1',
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
    baseUrl: 'https://llmtr.com/v1',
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
    baseUrl: 'https://api.teamorouter.com/v1',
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
    baseUrl: 'https://api.straitly.ai/v1',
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
    baseUrl: 'https://inference.trymorse.ai/v1',
    websites: {
      official: 'https://trymorse.ai/inference',
      apiKey: 'https://console.trymorse.ai',
      docs: 'https://trymorse.ai/inference/docs',
      models: 'https://trymorse.ai/inference/models'
    }
  },
  {
    id: 'impact-relay',
    name: 'Impact Relay',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.impact-relay.com/v1',
    websites: {
      official: 'https://impact-relay.com',
      apiKey: 'https://impact-relay.com/api-keys',
      docs: 'https://impact-relay.com/docs',
      models: 'https://impact-relay.com/models'
    }
  },
  {
    id: 'brocoding',
    name: 'Brocoding',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://brocod.ing/v1',
    websites: {
      official: 'https://brocod.ing',
      apiKey: 'https://brocod.ing/keys',
      docs: 'https://brocod.ing/docs',
      models: 'https://brocod.ing/models'
    }
  },
  {
    id: 'ruapi',
    name: 'RuAPI',
    baseUrl: RUAPI_BASE_URL,
    websites: {
      official: 'https://www.ruapi.ai/?lng=en&utm_source=deepchat',
      apiKey: 'https://www.ruapi.ai/register?lng=en&utm_source=deepchat',
      docs: 'https://docs.ruapi.ai/en?utm_source=deepchat',
      models: 'https://www.ruapi.ai/pricing?lng=en&utm_source=deepchat'
    }
  },
  {
    id: 'airub',
    name: 'airub',
    baseUrl: AIRUB_BASE_URL,
    websites: {
      official: 'https://airub.ru',
      apiKey: 'https://airub.ru/cabinet/keys',
      docs: 'https://airub.ru/docs',
      models: 'https://airub.ru/models'
    }
  },
  {
    id: 'xiuai',
    name: 'XiuAI',
    baseUrl: XIUAI_BASE_URL,
    websites: {
      official: 'https://xiu.ai',
      apiKey: 'https://router.xiu.ai/console/token',
      docs: 'https://docs.xiu.ai/en/router/integrations/',
      models: 'https://xiu.ai/pricing'
    }
  },
  {
    id: 'fluence',
    name: 'Fluence',
    baseUrl: FLUENCE_BASE_URL,
    websites: {
      official: 'https://inference.fluence.cloud',
      apiKey: 'https://inference.fluence.cloud/app/keys',
      docs: 'https://inference.fluence.cloud/docs',
      models: 'https://inference.fluence.cloud/docs#models'
    }
  },
  {
    id: 'heabsy',
    name: 'Heabsy',
    baseUrl: HEABSY_BASE_URL,
    websites: {
      official: 'https://heabsy.com',
      apiKey: 'https://platform.heabsy.com/keys',
      docs: 'https://api.heabsy.com/docs',
      models: 'https://heabsy.com/models'
    }
  },
  {
    id: 'hopscotch',
    name: 'Hopscotch',
    baseUrl: HOPSCOTCH_BASE_URL,
    websites: {
      official: 'https://hopscotchlabs.ai',
      apiKey: 'https://platform.hopscotchlabs.ai/keys',
      docs: 'https://docs.hopscotchlabs.ai/integrations/overview',
      models: 'https://hopscotchlabs.ai/models'
    }
  },
  {
    id: 'amuxai',
    name: 'Amux AI',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: DEFAULT_AMUX_BASE_URL,
    websites: {
      official: 'https://amux.ai',
      apiKey: 'https://amux.ai/keys',
      docs: 'https://amux.ai/docs',
      models: 'https://amux.ai/models'
    }
  },
  {
    id: 'topxai',
    name: 'TopxAI',
    baseUrl: TOPXAI_BASE_URL,
    websites: {
      official: 'https://api.topxai.xyz',
      apiKey: 'https://api.topxai.xyz/keys',
      docs: 'https://api.topxai.xyz/docs/create-an-api-key-and-choose-a-route',
      models: 'https://api.topxai.xyz/pricing'
    }
  },
  {
    id: 'lunomi',
    name: 'Lunomi',
    baseUrl: LUNOMI_BASE_URL,
    websites: {
      official: 'https://lunomi.io',
      apiKey: 'https://lunomi.io/keys',
      docs: 'https://lunomi.io/docs',
      models: 'https://lunomi.io/pricing'
    }
  },
  {
    id: 'inferencenet',
    name: 'Inference.net',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.inference.net/v1',
    websites: {
      official: 'https://inference.net',
      apiKey: 'https://inference.net/dashboard/api-keys',
      docs: 'https://inference.net/docs',
      models: 'https://inference.net/models'
    }
  },
  {
    id: 'bf16',
    name: 'bf16.ai',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: 'https://api.bf16.ai/v1',
    websites: {
      official: 'https://bf16.ai',
      apiKey: 'https://bf16.ai/dashboard/keys',
      docs: 'https://bf16.ai/docs',
      models: 'https://bf16.ai/models'
    }
  },
  {
    id: 'sidehop',
    name: 'Sidehop',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: SIDEHOP_BASE_URL,
    websites: {
      official: 'https://sidehop.com',
      apiKey: 'https://sidehop.com/dashboard/keys/',
      docs: 'https://sidehop.com/docs/',
      models: 'https://sidehop.com/models/'
    }
  },
  {
    id: 'kunavo',
    name: 'Kunavo',
    baseUrl: KUNAVO_BASE_URL,
    websites: {
      official: 'https://kunavo.com',
      apiKey: 'https://kunavo.com/app/keys',
      docs: 'https://kunavo.com/docs/chat',
      models: 'https://kunavo.com/models'
    }
  },
  {
    id: 'hopbase',
    name: 'HopBase',
    baseUrl: HOPBASE_BASE_URL,
    websites: {
      official: 'https://hop-base.com',
      apiKey: 'https://api.hop-base.com/login',
      docs: 'https://hop-base.com/en/docs',
      models: 'https://hop-base.com/models'
    }
  },
  {
    id: 'scrokroad',
    name: 'Scrokroad',
    baseUrl: SCROKROAD_BASE_URL,
    websites: {
      official: 'https://scrokroad.com/?utm_source=deepchat',
      apiKey: 'https://scrokroad.com/dashboard/keys?utm_source=deepchat',
      docs: 'https://scrokroad.com/docs?utm_source=deepchat',
      models: 'https://scrokroad.com/models?utm_source=deepchat'
    }
  },
  {
    id: 'beatapi',
    name: 'BeatAPI',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: BEATAPI_BASE_URL,
    websites: {
      official: 'https://beatapi.io',
      apiKey: 'https://beatapi.io/dashboard/apikeys',
      docs: 'https://docs.beatapi.io',
      models: 'https://beatapi.io/model'
    }
  },
  {
    id: 'gutsverse',
    name: 'Guts Verse',
    baseUrl: GUTSVERSE_BASE_URL,
    websites: {
      official: 'https://gutsverse.com',
      apiKey: 'https://gutsverse.com/console',
      docs: 'https://gutsverse.com/docs',
      models: 'https://gutsverse.com/models'
    }
  },
  {
    id: 'ainestra',
    name: 'Ainestra Cloud',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: AINESTRA_BASE_URL,
    websites: {
      official: 'https://ainestracloud.com',
      apiKey: 'https://api.ainestracloud.com/home',
      docs: 'https://docs.ainestracloud.com',
      models: 'https://ainestracloud.com/models/'
    }
  },
  {
    id: 'xindu',
    name: 'Xindu',
    baseUrl: XINDU_BASE_URL,
    websites: {
      official: 'https://xindu.xyz',
      apiKey: 'https://xindu.xyz/console/token',
      docs: 'https://xindu.xyz',
      models: 'https://xindu.xyz/pricing'
    }
  },
  {
    id: 'scenepond',
    name: 'Scenepond',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: SCENEPOND_BASE_URL,
    websites: {
      official: 'https://open.scenepond.ai',
      apiKey: 'https://open.scenepond.ai/keys',
      docs: 'https://open.scenepond.ai/docs',
      models: 'https://open.scenepond.ai/models'
    }
  },
  {
    id: 'droprouter',
    name: 'DropRouter',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: DROPROUTER_BASE_URL,
    websites: {
      official: 'https://droprouter.com',
      apiKey: 'https://droprouter.com/#api-keys',
      docs: 'https://droprouter.com/docs',
      models: 'https://droprouter.com/models'
    }
  },
  {
    id: 'voight',
    name: 'Voight',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: VOIGHT_BASE_URL,
    websites: {
      official: 'https://voight.xyz',
      apiKey: 'https://dashboard.voight.xyz/keys',
      docs: 'https://docs.voight.xyz/gateway/quickstart',
      models: 'https://voight.xyz/models'
    }
  },
  {
    id: 'haryai',
    name: 'HaryAI',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: HARYAI_BASE_URL,
    websites: {
      official: 'https://haryai.com/en',
      apiKey: 'https://haryai.com/en/dashboard',
      docs: 'https://haryai.com/en/docs/api',
      models: 'https://haryai.com/en/pricing'
    }
  },
  {
    id: 'llmhub',
    name: 'LLM Hub',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: LLMHUB_BASE_URL,
    websites: {
      official: 'https://www.llmhub.com.cn/',
      apiKey: 'https://www.llmhub.com.cn/keys',
      docs: 'https://docs.llmhub.com.cn/395160172e0',
      models: 'https://www.llmhub.com.cn/pricing'
    }
  },
  {
    id: 'oaklm',
    name: 'OakLM',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: OAKLM_BASE_URL,
    websites: {
      official: 'https://oaklm.com',
      apiKey: 'https://oaklm.com/#keys',
      docs: 'https://oaklm.com/docs',
      models: 'https://oaklm.com/models'
    }
  },
  {
    id: 'nodecode',
    name: 'Nodecode',
    baseUrl: NODECODE_BASE_URL,
    websites: {
      official: 'https://nodecode.ai',
      apiKey: 'https://nodecode.ai/account/keys',
      docs: 'https://nodecode.ai/docs/cyber',
      models: 'https://nodecode.ai/cyber'
    }
  },
  {
    id: 'cysuo',
    name: 'Cysuo',
    baseUrl: 'https://api.cysuo.com/v1',
    websites: {
      official: 'https://cysuo.com',
      apiKey: 'https://cysuo.com/docs/userguide/apikey',
      docs: 'https://cysuo.com/docs/api-reference/guide',
      models: 'https://cysuo.com/model-market'
    }
  },
  {
    id: 'assetfeed',
    name: 'AssetFeed',
    baseUrl: ASSETFEED_BASE_URL,
    websites: {
      official: 'https://assetfeed.com',
      apiKey: 'https://assetfeed.com/api-keys',
      docs: 'https://assetfeed.com/models/embeddings/api',
      models: 'https://assetfeed.com/models'
    }
  },
  {
    id: 'atlara',
    name: 'Atlara',
    baseUrl: 'https://api.atlara.ai/v1',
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
    baseUrl: 'https://www.genmagic.co/api/v1',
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
    baseUrl: 'https://api.lazu.ai/v1',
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
    baseUrl: 'https://uncensoredlabs.dev/v1',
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
    baseUrl: 'https://infer.flow7.org/v1',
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
    baseUrl: 'https://obscurify.ai/v1',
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
    baseUrl: 'https://aistupidlevel.info/v1',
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
    baseUrl: 'https://api.demonroute.com/v1',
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
    baseUrl: 'https://api.orcarouter.ai/v1',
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
    baseUrl: 'https://synthorai.io/v1',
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
    baseUrl: 'https://opencode.ai/zen/go/v1',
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
    baseUrl: 'https://routerra.ai/v1',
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
    baseUrl: 'https://modelsell.com/v1',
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
    baseUrl: 'https://api.straico.com/v2',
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
    baseUrl: 'https://api.poe.com/v1',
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
    baseUrl: 'https://api.302.ai/v1',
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
    baseUrl: 'https://integrate.api.nvidia.com/v1',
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
    baseUrl: 'https://router.huggingface.co/v1',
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
    baseUrl: 'https://ai-gateway.vercel.sh/v1',
    websites: {
      official: 'https://vercel.com/ai',
      apiKey: 'https://vercel.com/dashboard',
      docs: 'https://vercel.com/docs/ai-gateway',
      models: 'https://vercel.com/docs/ai-gateway/models-and-providers'
    }
  },
  {
    id: 'together',
    name: 'Together',
    apiType: 'together',
    baseUrl: 'https://api.together.xyz/v1',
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
    baseUrl: 'https://models.inference.ai.azure.com',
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
    baseUrl: 'https://api.githubcopilot.com',
    websites: {
      official: 'https://github.com/features/copilot',
      apiKey: 'https://github.com/settings/tokens',
      docs: 'https://docs.github.com/en/copilot',
      models:
        'https://docs.github.com/en/copilot/using-github-copilot/using-github-copilot-chat-in-your-ide'
    }
  },
  {
    id: 'doubao',
    name: 'Doubao',
    apiType: 'doubao',
    baseUrl: 'https://ark.cn-beijing.volces.com/api/v3',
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
    baseUrl: 'https://api.minimaxi.com/anthropic',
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
    baseUrl: 'https://api.minimax.io/anthropic/v1',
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
    baseUrl: 'https://api.fireworks.ai/inference/v1',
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
    baseUrl: 'https://open.bigmodel.cn/api/paas/v4/',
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
    baseUrl: 'https://api.moonshot.cn/v1',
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
    baseUrl: 'https://api.moonshot.ai/v1',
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
    baseUrl: 'https://api.kimi.com/coding/',
    websites: {
      official: 'https://www.kimi.com/code',
      apiKey: 'https://www.kimi.com/code/console',
      docs: 'https://www.kimi.com/code/docs/en/third-party-tools/other-coding-agents.html',
      models: 'https://www.kimi.com/code/docs/en/third-party-tools/other-coding-agents.html'
    }
  },
  {
    id: 'dashscope',
    name: 'DashScope',
    apiType: 'dashscope',
    baseUrl: 'https://dashscope.aliyuncs.com/compatible-mode/v1/',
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
    baseUrl: 'https://token-plan.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1',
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
    baseUrl: 'https://token-plan.cn-beijing.maas.aliyuncs.com/compatible-mode/v1',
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
    baseUrl: 'http://127.0.0.1:1234/v1',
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
    baseUrl: 'https://api.stepfun.com/v1',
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
    baseUrl: 'https://api.stepfun.com/step_plan/v1',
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
    baseUrl: 'https://api.groq.com/openai/v1',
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
    baseUrl: 'https://api.mistral.ai/v1',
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
    baseUrl: 'https://api.x.ai/v1',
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
    baseUrl: 'https://api.upstage.ai/v1/solar',
    websites: {
      official: 'https://www.upstage.ai/',
      apiKey: 'https://console.upstage.ai/api-keys?api=chat',
      docs: 'https://developers.upstage.ai/docs/apis/chat',
      models: 'https://developers.upstage.ai/docs/getting-started/models'
    }
  },
  {
    id: 'aihubmix',
    name: 'AIHubMix',
    baseUrl: 'https://aihubmix.com/v1',
    websites: {
      official: 'https://aihubmix.com',
      apiKey: 'https://aihubmix.com/token',
      docs: 'https://doc.aihubmix.com/',
      models: 'https://docs.aihubmix.com/cn/api/Model-Information'
    }
  },
  {
    id: 'hunyuan',
    name: 'Hunyuan',
    baseUrl: 'https://api.hunyuan.cloud.tencent.com/v1',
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
    baseUrl: '',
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
    baseUrl: 'https://api-inference.modelscope.cn/v1/',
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
    baseUrl: '',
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
    baseUrl: 'https://api.xiaomimimo.com/v1',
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
    baseUrl: 'https://token-plan-cn.xiaomimimo.com/v1',
    websites: xiaomiTokenPlanWebsites
  },
  {
    id: 'xiaomi-token-plan-sgp',
    name: 'Xiaomi Token Plan (Singapore)',
    baseUrl: 'https://token-plan-sgp.xiaomimimo.com/v1',
    websites: xiaomiTokenPlanWebsites
  },
  {
    id: 'xiaomi-token-plan-ams',
    name: 'Xiaomi Token Plan (Europe)',
    baseUrl: 'https://token-plan-ams.xiaomimimo.com/v1',
    websites: xiaomiTokenPlanWebsites
  },
  {
    id: 'o3fan',
    name: 'o3.fan',
    apiType: 'o3fan',
    baseUrl: 'https://api.o3.fan/v1',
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
    baseUrl: 'https://api.novita.ai/openai',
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
    baseUrl: 'https://api-us-ca.umodelverse.ai/v1',
    websites: astraflowWebsites
  },
  {
    id: 'astraflow-cn',
    name: 'Astraflow CN',
    baseUrl: 'https://api.modelverse.cn/v1',
    websites: astraflowWebsites
  },
  {
    id: 'worldrouter',
    name: 'WorldRouter',
    baseUrl: 'https://inference-api.worldrouter.ai/v1',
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
    baseUrl: 'https://aigrow.gg/v1',
    websites: {
      official: 'https://aigrow.gg/ai-api',
      apiKey: 'https://aigrow.gg/dashboard/api',
      docs: 'https://aigrow.gg/ai-api/guide',
      models: 'https://aigrow.gg/ai-api'
    }
  },
  {
    id: 'spicyapi',
    name: 'SpicyAPI',
    apiType: 'openai-completions',
    apiKey: '',
    baseUrl: SPICYAPI_BASE_URL,
    websites: {
      official: 'https://spicyapi.ai',
      apiKey: 'https://spicyapi.ai/console/keys',
      docs: 'https://docs.spicyapi.ai/docs/migrate-from-openai',
      models: 'https://spicyapi.ai/models'
    }
  },
  {
    id: 'bullmodel',
    name: 'BullModel',
    baseUrl: BULLMODEL_BASE_URL,
    websites: {
      official: 'https://www.bullmodel.com',
      apiKey: 'https://www.bullmodel.com/console/',
      docs: 'https://www.bullmodel.com/docs',
      models: 'https://www.bullmodel.com/models'
    }
  },
  {
    id: 'aiapi-network',
    name: 'AI API (aiapi.network)',
    baseUrl: AIAPI_NETWORK_BASE_URL,
    websites: {
      official: 'https://aiapi.network',
      apiKey: 'https://aiapi.network/keys',
      docs: 'https://docs.aiapi.network',
      models: 'https://aiapi.network/models'
    }
  },
  {
    id: 'quicksilverpro',
    name: 'QuickSilver Pro',
    baseUrl: QUICKSILVERPRO_BASE_URL,
    websites: {
      official: 'https://quicksilverpro.io',
      apiKey: 'https://quicksilverpro.io/dashboard/',
      docs: 'https://quicksilverpro.io/docs/',
      models: 'https://quicksilverpro.io/models/'
    }
  }
]

export const DEFAULT_PROVIDERS: LLM_PROVIDER_BASE[] = PROVIDER_DEFAULTS.map((preset) => {
  const provider: LLM_PROVIDER_BASE = {
    id: preset.id,
    name: preset.name,
    apiType: preset.apiType ?? 'openai-completions',
    apiKey: preset.apiKey ?? '',
    baseUrl: preset.baseUrl,
    enable: false
  }
  if ('models' in preset) provider.models = preset.models
  provider.websites = preset.websites && {
    ...preset.websites,
    defaultBaseUrl: preset.websites.defaultBaseUrl ?? preset.baseUrl
  }
  return provider
})
