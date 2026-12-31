import type { LLM_PROVIDER } from '@shared/types/provider'
import { DEFAULT_AMUX_BASE_URL, LUNOMI_BASE_URL, TOPXAI_BASE_URL } from './providerEndpoints'
import type { ProviderTransportKind } from './providerEndpoints'
import {
  AIAPI_NETWORK_BASE_URL,
  QUICKSILVERPRO_BASE_URL,
  AINESTRA_BASE_URL,
  AIRUB_BASE_URL,
  ASSETFEED_BASE_URL,
  BEATAPI_BASE_URL,
  FLUENCE_BASE_URL,
  TOKENDANCE_APP_URL,
  TOKENDANCE_BASE_URL,
  GUTSVERSE_BASE_URL,
  HEABSY_BASE_URL,
  HOPBASE_BASE_URL,
  HOPSCOTCH_BASE_URL,
  BULLMODEL_BASE_URL,
  KUNAVO_BASE_URL,
  RUAPI_BASE_URL,
  SCENEPOND_BASE_URL,
  DROPROUTER_BASE_URL,
  VOIGHT_BASE_URL,
  SPICYAPI_BASE_URL,
  HARYAI_BASE_URL,
  LLMHUB_BASE_URL,
  NODECODE_BASE_URL,
  OAKLM_BASE_URL,
  SCROKROAD_BASE_URL,
  XINDU_BASE_URL,
  SIDEHOP_BASE_URL,
  XIUAI_BASE_URL
} from './defaults'

export type AiSdkBehaviorPreset =
  | 'openai'
  | 'title-summary'
  | 'english-summary'
  | 'chinese-summary'
  | 'anthropic'
  | 'google'

export type AiSdkModelSourceStrategy =
  | 'openai'
  | 'aiapi-network'
  | 'amuxai'
  | 'apimodels'
  | 'haryai'
  | 'runcrate'
  | 'topxai'
  | 'cloudgpu'
  | 'obscurify'
  | 'genmagic'
  | 'assetfeed'
  | 'lazu'
  | 'nodecode'
  | 'uncensoredlabs'
  | 'impact-relay'
  | 'wiro'
  | 'apistore'
  | 'apimart'
  | 'chatgpt'
  | 'opencode-go'
  | 'kimi-for-coding'
  | 'github'
  | 'greenpt'
  | 'together'
  | 'provider-db'
  | 'config-db'
  | 'bedrock'
  | 'new-api'
  | 'openrouter'
  | 'requesty'
  | 'litellm'
  | 'rapid-mlx'
  | 'openllm'
  | 'demonroute'
  | 'ppio'
  | 'groq'
  | 'tokenflux'
  | '302ai'
  | 'astraflow'
  | 'workers-ai'

export type AiSdkKeyStatusStrategy =
  | 'none'
  | 'litellm'
  | 'openrouter'
  | 'deepseek'
  | 'ppio'
  | 'tokenflux'
  | '302ai'
  | 'cherryin'
  | 'modelscope'
  | 'genmagic'
  | 'uberllm'
  | 'amuxai'
  | 'tokendance'
  | 'gutsverse'
  | 'aiapi-network'

export type AiSdkCheckStrategy =
  | 'fetch-models'
  | 'key-status'
  | 'generate-text'
  | 'vertex-credentials'
  | 'tokendance-key'
  | 'embed-probe'

export type AiSdkCredentialStrategy = 'none' | 'api-key' | 'anthropic' | 'vertex' | 'bedrock'

export type AiSdkRouteStrategy = 'none' | 'apimart' | 'grok' | 'new-api' | 'opencode-go' | 'zenmux'

export type AiSdkEmbeddingStrategy = 'none' | 'openai' | 'google' | 'new-api' | 'zenmux'

export interface AiSdkProviderDefinition {
  runtimeKind: ProviderTransportKind
  behaviorPreset: AiSdkBehaviorPreset
  modelSource: AiSdkModelSourceStrategy
  checkStrategy: AiSdkCheckStrategy
  credentialStrategy?: AiSdkCredentialStrategy
  keyStatusStrategy?: AiSdkKeyStatusStrategy
  routeStrategy?: AiSdkRouteStrategy
  embeddingStrategy?: AiSdkEmbeddingStrategy
  embeddingOptions?: { inputType?: boolean; dimensions?: boolean }
  providerDbGroup?: string
  providerDbSourceId?: string
  checkModelId?: string
  checkPrompt?: string
  checkTemperature?: number
  checkMaxTokens?: number
  defaultBaseUrl?: string
  defaultHeadersPatch?: Record<string, string>
  anthropicBaseUrl?: string
  textOnlyInput?: boolean
}

const createDefinition = (definition: AiSdkProviderDefinition): AiSdkProviderDefinition =>
  definition

const OPENAI_BASE = createDefinition({
  runtimeKind: 'openai-compatible',
  behaviorPreset: 'openai',
  modelSource: 'openai',
  checkStrategy: 'fetch-models',
  keyStatusStrategy: 'none',
  routeStrategy: 'none',
  embeddingStrategy: 'openai'
})

const WORKERS_AI = createDefinition({
  ...OPENAI_BASE,
  modelSource: 'workers-ai',
  credentialStrategy: 'api-key'
})

const TITLE_SUMMARY_OPENAI = createDefinition({
  ...OPENAI_BASE,
  behaviorPreset: 'title-summary'
})

const ENGLISH_SUMMARY_OPENAI = createDefinition({
  ...OPENAI_BASE,
  behaviorPreset: 'english-summary'
})

const CHINESE_SUMMARY_OPENAI = createDefinition({
  ...OPENAI_BASE,
  behaviorPreset: 'chinese-summary'
})

const CHATGPT = createDefinition({
  runtimeKind: 'openai-responses',
  behaviorPreset: 'openai',
  modelSource: 'chatgpt',
  checkStrategy: 'fetch-models',
  credentialStrategy: 'none',
  keyStatusStrategy: 'none',
  routeStrategy: 'none',
  embeddingStrategy: 'none',
  providerDbSourceId: 'openai'
})

const PROVIDER_ID_REGISTRY = new Map<string, AiSdkProviderDefinition>([
  [
    '302ai',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: '302ai',
      checkStrategy: 'key-status',
      keyStatusStrategy: '302ai'
    })
  ],
  [
    'aihubmix',
    createDefinition({
      ...OPENAI_BASE,
      defaultHeadersPatch: {
        'APP-Code': 'SMUE7630'
      }
    })
  ],
  [
    'aistupidlevel',
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key',
      textOnlyInput: true
    })
  ],
  [
    'anonrouter',
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key'
    })
  ],
  [
    'cheaper-inference',
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'api-route',
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'atlascloud',
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'amd-developer',
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key'
    })
  ],
  [
    'apimart',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'apimart',
      credentialStrategy: 'api-key',
      routeStrategy: 'apimart'
    })
  ],
  [
    'alibaba-token-plan',
    createDefinition({
      ...ENGLISH_SUMMARY_OPENAI,
      modelSource: 'provider-db',
      providerDbSourceId: 'alibaba-token-plan',
      providerDbGroup: 'Token Plan',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      checkModelId: 'deepseek-v4-flash',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'alibaba-token-plan-cn',
    createDefinition({
      ...CHINESE_SUMMARY_OPENAI,
      modelSource: 'provider-db',
      providerDbSourceId: 'alibaba-token-plan-cn',
      providerDbGroup: 'Token Plan',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      checkModelId: 'deepseek-v4-flash',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'anthropic',
    createDefinition({
      runtimeKind: 'anthropic',
      behaviorPreset: 'anthropic',
      modelSource: 'config-db',
      checkStrategy: 'generate-text',
      credentialStrategy: 'anthropic',
      keyStatusStrategy: 'none',
      routeStrategy: 'none',
      embeddingStrategy: 'none',
      checkModelId: 'claude-sonnet-5-5',
      checkPrompt: 'Hello',
      checkMaxTokens: 16
    })
  ],
  [
    'aws-bedrock',
    createDefinition({
      runtimeKind: 'aws-bedrock',
      behaviorPreset: 'anthropic',
      modelSource: 'bedrock',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'bedrock',
      keyStatusStrategy: 'none',
      routeStrategy: 'none',
      embeddingStrategy: 'none',
      providerDbSourceId: 'amazon-bedrock'
    })
  ],
  [
    'azure-openai',
    createDefinition({
      ...OPENAI_BASE,
      runtimeKind: 'azure'
    })
  ],
  [
    'cherryin',
    createDefinition({
      ...OPENAI_BASE,
      checkStrategy: 'key-status',
      keyStatusStrategy: 'cherryin'
    })
  ],
  [
    'dashscope',
    createDefinition({
      ...ENGLISH_SUMMARY_OPENAI
    })
  ],
  [
    'deepseek',
    createDefinition({
      ...OPENAI_BASE,
      checkStrategy: 'key-status',
      keyStatusStrategy: 'deepseek'
    })
  ],
  [
    'doubao',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'provider-db',
      providerDbGroup: 'default'
    })
  ],
  [
    'fireworks',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'provider-db',
      providerDbSourceId: 'fireworks-ai',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      checkModelId: 'accounts/fireworks/models/gpt-oss-120b'
    })
  ],
  [
    'futureinfra',
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'atmorouter',
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'cheapaimodel',
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'jembatanai',
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'synap',
    createDefinition({
      ...OPENAI_BASE,
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      checkModelId: 'qwen3-coder-30b',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'apistore',
    // The public /v1/models catalog answers without a key, so check with a chat request.
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'apistore',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      checkModelId: 'claude-haiku-5-5',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'onomeo',
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'teamorouter',
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'llmtr',
    createDefinition({
      ...OPENAI_BASE,
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      checkModelId: 'qwen/qwen3.8-27b-free',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'yapi',
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'xxapi',
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'worldrouter',
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'aigrow',
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'llmbuzz',
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'apimodels',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'apimodels',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      checkModelId: 'gpt-5.6-luna'
    })
  ],
  [
    'gemini',
    createDefinition({
      runtimeKind: 'gemini',
      behaviorPreset: 'google',
      modelSource: 'config-db',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      keyStatusStrategy: 'none',
      routeStrategy: 'none',
      embeddingStrategy: 'google',
      checkModelId: 'gemini-3.8-flash',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'github',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'github'
    })
  ],
  [
    'grok',
    createDefinition({
      ...OPENAI_BASE,
      routeStrategy: 'grok'
    })
  ],
  [
    'groq',
    createDefinition({
      ...ENGLISH_SUMMARY_OPENAI,
      modelSource: 'groq'
    })
  ],
  [
    'greenpt',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'greenpt',
      credentialStrategy: 'api-key'
    })
  ],
  [
    'huggingface',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'provider-db',
      providerDbSourceId: 'huggingface',
      providerDbGroup: 'default',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      checkModelId: 'Qwen/Qwen3-Coder-Next',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'jiekou',
    createDefinition({
      ...OPENAI_BASE
    })
  ],
  [
    'kimi-for-coding',
    createDefinition({
      runtimeKind: 'anthropic',
      behaviorPreset: 'anthropic',
      modelSource: 'kimi-for-coding',
      providerDbSourceId: 'kimi-for-coding',
      providerDbGroup: 'Kimi Code',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      keyStatusStrategy: 'none',
      routeStrategy: 'none',
      embeddingStrategy: 'none',
      checkModelId: 'kimi-for-coding',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'lmstudio',
    createDefinition({
      ...OPENAI_BASE
    })
  ],
  [
    'astrlink',
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'magpie',
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'mistral',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'provider-db',
      providerDbSourceId: 'mistral',
      providerDbGroup: 'default',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      checkModelId: 'mistral-small-latest',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'minimax',
    createDefinition({
      runtimeKind: 'anthropic',
      behaviorPreset: 'anthropic',
      modelSource: 'provider-db',
      providerDbGroup: 'default',
      checkStrategy: 'generate-text',
      credentialStrategy: 'anthropic',
      keyStatusStrategy: 'none',
      routeStrategy: 'none',
      embeddingStrategy: 'none',
      checkModelId: 'claude-sonnet-4-5-20250929',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'minimax-global',
    createDefinition({
      runtimeKind: 'anthropic',
      behaviorPreset: 'anthropic',
      modelSource: 'provider-db',
      providerDbSourceId: 'minimax',
      providerDbGroup: 'default',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      keyStatusStrategy: 'none',
      routeStrategy: 'none',
      embeddingStrategy: 'none',
      checkModelId: 'MiniMax-M2.1',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'modelscope',
    createDefinition({
      ...TITLE_SUMMARY_OPENAI,
      checkStrategy: 'key-status',
      keyStatusStrategy: 'modelscope'
    })
  ],
  [
    'new-api',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'new-api',
      routeStrategy: 'new-api',
      embeddingStrategy: 'new-api'
    })
  ],
  [
    'moonshot-ai',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'provider-db',
      providerDbSourceId: 'moonshot-ai',
      providerDbGroup: 'default',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      checkModelId: 'kimi-k2-0905-preview',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'nvidia',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'provider-db',
      providerDbSourceId: 'nvidia',
      providerDbGroup: 'default',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      checkModelId: 'microsoft/phi-4-mini-instruct',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'o3fan',
    createDefinition({
      ...TITLE_SUMMARY_OPENAI,
      modelSource: 'provider-db',
      providerDbGroup: 'o3fan'
    })
  ],
  [
    'opencode-go',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'opencode-go',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      routeStrategy: 'opencode-go',
      embeddingStrategy: 'none',
      checkModelId: 'kimi-k2.7-code',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'openai',
    createDefinition({
      ...OPENAI_BASE,
      runtimeKind: 'openai-responses'
    })
  ],
  [
    'openai-responses',
    createDefinition({
      ...OPENAI_BASE,
      runtimeKind: 'openai-responses'
    })
  ],
  ['chatgpt', CHATGPT],
  [
    'openrouter',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'openrouter',
      checkStrategy: 'key-status',
      keyStatusStrategy: 'openrouter'
    })
  ],
  [
    'opper',
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key'
    })
  ],
  [
    'trustedrouter',
    createDefinition({
      ...OPENAI_BASE,
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      checkModelId: 'trustedrouter/auto',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'straitly',
    createDefinition({
      ...OPENAI_BASE,
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      checkModelId: 'claude-haiku-5-5',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'morse',
    createDefinition({
      ...OPENAI_BASE,
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      checkModelId: 'deepseek/deepseek-v4.1-flash',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'impact-relay',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'impact-relay',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'brocoding',
    // GET /v1/models needs a valid key, so the default model-list check validates it.
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'ruapi',
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: RUAPI_BASE_URL,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'airub',
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: AIRUB_BASE_URL,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'xiuai',
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: XIUAI_BASE_URL,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'fluence',
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: FLUENCE_BASE_URL,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'heabsy',
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: HEABSY_BASE_URL,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'hopscotch',
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: HOPSCOTCH_BASE_URL,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'bullmodel',
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: BULLMODEL_BASE_URL,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'amuxai',
    // /v1/models is public; verify credentials against authenticated GET /v1/usage.
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: DEFAULT_AMUX_BASE_URL,
      modelSource: 'amuxai',
      checkStrategy: 'key-status',
      keyStatusStrategy: 'amuxai',
      credentialStrategy: 'api-key'
    })
  ],
  [
    'topxai',
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: TOPXAI_BASE_URL,
      modelSource: 'topxai',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'lunomi',
    // GET /v1/models requires a valid key (401 otherwise) and lists Lunomi's text chat models.
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: LUNOMI_BASE_URL,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'inferencenet',
    // GET /v1/models is public; validate credentials with a minimal chat completion.
    createDefinition({
      ...OPENAI_BASE,
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      checkModelId: 'deepseek-v4.1-flash-1017',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'bf16',
    // GET /v1/models is public; validate credentials with a minimal chat completion.
    createDefinition({
      ...OPENAI_BASE,
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      checkModelId: 'deepseek/deepseek-v4.1-flash-uncensored',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'sidehop',
    // GET /v1/models is public; validate credentials with a minimal chat completion.
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: SIDEHOP_BASE_URL,
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      checkModelId: 'gpt-oss-20b',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'kunavo',
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: KUNAVO_BASE_URL,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'hopbase',
    // GET /v1/models needs a valid key (401 otherwise), so the default model-list check validates it.
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: HOPBASE_BASE_URL,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'scrokroad',
    // GET /v1/models needs a valid key (401 otherwise), so the default model-list check validates it.
    // No embeddings endpoint.
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: SCROKROAD_BASE_URL,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'beatapi',
    // GET /v1/models is public without Authorization, but rejects empty or invalid Bearer tokens with 401.
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: BEATAPI_BASE_URL,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'tokendance',
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: TOKENDANCE_BASE_URL,
      defaultHeadersPatch: {
        'X-App-URL': TOKENDANCE_APP_URL
      },
      checkStrategy: 'tokendance-key',
      keyStatusStrategy: 'tokendance',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'gutsverse',
    // /v1/models is public; verify credentials against authenticated GET /v1/key.
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: GUTSVERSE_BASE_URL,
      checkStrategy: 'key-status',
      keyStatusStrategy: 'gutsverse',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'ainestra',
    // GET /v1/models requires a valid Bearer key (401 otherwise), so the default model-list check validates it.
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: AINESTRA_BASE_URL,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'xindu',
    // GET /v1/models needs a valid key (401 otherwise) and lists supported_endpoint_types per model.
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: XINDU_BASE_URL,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'scenepond',
    // GET /v1/models requires a valid Bearer key (401 otherwise), so the default fetch-models check validates it.
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: SCENEPOND_BASE_URL,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'droprouter',
    // GET /v1/models is public; validate credentials with a minimal chat completion.
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: DROPROUTER_BASE_URL,
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      checkModelId: 'deepseek-v4.1-flash',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'voight',
    // GET /v1/models is public; validate credentials with a minimal chat completion.
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: VOIGHT_BASE_URL,
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      checkModelId: 'z-ai/glm-5.3-flash',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'spicyapi',
    // GET /v1/models requires a valid Bearer key (401 otherwise), so the default model-list check validates it.
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: SPICYAPI_BASE_URL,
      credentialStrategy: 'api-key'
    })
  ],
  [
    'haryai',
    // GET /v1/models needs a valid key (401 otherwise), so the default model-list check validates it.
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'haryai',
      defaultBaseUrl: HARYAI_BASE_URL,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'llmhub',
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: LLMHUB_BASE_URL,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'oaklm',
    // GET /v1/models needs a valid key (401 otherwise), so the default model-list check validates it.
    // Its entries carry OpenRouter's fields for names, limits, input types and tool support.
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'openrouter',
      defaultBaseUrl: OAKLM_BASE_URL,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'nodecode',
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: NODECODE_BASE_URL,
      credentialStrategy: 'api-key',
      modelSource: 'nodecode',
      embeddingStrategy: 'none'
    })
  ],
  [
    'aiapi-network',
    // GET /v1/models needs a valid key (401 otherwise), so the default model-list check validates it.
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'aiapi-network',
      defaultBaseUrl: AIAPI_NETWORK_BASE_URL,
      credentialStrategy: 'api-key',
      keyStatusStrategy: 'aiapi-network'
    })
  ],
  [
    'quicksilverpro',
    // GET /v1/models needs a valid key (401 otherwise), so the default model-list check validates it.
    // Its text models carry OpenRouter's context_length field.
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'openrouter',
      defaultBaseUrl: QUICKSILVERPRO_BASE_URL,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'cysuo',
    // GET /v1/models needs a valid key (401 otherwise), so the default model-list check validates it.
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'assetfeed',
    // GET /models is public, so the check sends one authenticated embeddings request instead.
    createDefinition({
      ...OPENAI_BASE,
      defaultBaseUrl: ASSETFEED_BASE_URL,
      embeddingOptions: { inputType: true, dimensions: true },
      checkStrategy: 'embed-probe',
      checkModelId: 'assetfeed/assetfeed-embed-v1.3',
      modelSource: 'assetfeed',
      credentialStrategy: 'api-key'
    })
  ],
  [
    'atlara',
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key'
    })
  ],
  [
    'genmagic',
    // /api/v1/models is public; verify credentials against authenticated GET /api/v1/usage.
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'genmagic',
      checkStrategy: 'key-status',
      keyStatusStrategy: 'genmagic',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'lazu',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'lazu',
      credentialStrategy: 'api-key'
    })
  ],
  [
    'uncensoredlabs',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'uncensoredlabs',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      checkModelId: 'deepseek-v4.1-flash-fast',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'infer',
    createDefinition({
      ...OPENAI_BASE,
      runtimeKind: 'openai-responses',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'standardcompute',
    createDefinition({
      ...OPENAI_BASE,
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      checkModelId: 'StandardCompute',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'runcrate',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'runcrate',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      checkModelId: 'deepseek-ai/DeepSeek-V4.1-Flash',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'cloudgpu',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'cloudgpu',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      checkModelId: 'deepseek-v4.1-flash',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'wally',
    createDefinition({
      ...OPENAI_BASE,
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      checkModelId: 'deepseek-v4.1-flash',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'uberllm',
    createDefinition({
      ...OPENAI_BASE,
      checkStrategy: 'key-status',
      credentialStrategy: 'api-key',
      keyStatusStrategy: 'uberllm',
      embeddingStrategy: 'none'
    })
  ],
  [
    'wiro',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'wiro',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'obscurify',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'obscurify',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      checkModelId: 'meta-llama/llama-3.3-70b-instruct',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'poe',
    createDefinition({
      ...OPENAI_BASE
    })
  ],
  [
    'ppio',
    createDefinition({
      ...TITLE_SUMMARY_OPENAI,
      modelSource: 'ppio',
      checkStrategy: 'key-status',
      keyStatusStrategy: 'ppio'
    })
  ],
  [
    'requesty',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'requesty',
      credentialStrategy: 'api-key'
    })
  ],
  [
    'litellm',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'litellm',
      keyStatusStrategy: 'litellm'
    })
  ],
  [
    'rapid-mlx',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'rapid-mlx'
    })
  ],
  [
    'dory2-metal',
    // Its model list has the same capability and limit fields as OpenLLM's.
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'openllm',
      embeddingStrategy: 'none'
    })
  ],
  [
    'trace-engine',
    // Runs on this computer, but every app needs a key the user approved (401 otherwise).
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'openllm',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'openllm',
      embeddingStrategy: 'none'
    })
  ],
  [
    'demonroute',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'demonroute',
      credentialStrategy: 'api-key'
    })
  ],
  [
    'runinfra',
    createDefinition({
      ...OPENAI_BASE,
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
  ],
  [
    'silicon',
    createDefinition({
      ...CHINESE_SUMMARY_OPENAI
    })
  ],
  [
    'siliconcloud',
    createDefinition({
      ...CHINESE_SUMMARY_OPENAI
    })
  ],
  [
    'stepfun',
    createDefinition({
      ...CHINESE_SUMMARY_OPENAI,
      modelSource: 'provider-db',
      providerDbSourceId: 'stepfun',
      providerDbGroup: 'default',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      checkModelId: 'step-3.5-flash',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'stepfun-step-plan',
    createDefinition({
      ...CHINESE_SUMMARY_OPENAI,
      modelSource: 'provider-db',
      providerDbSourceId: 'stepfun-step-plan',
      providerDbGroup: 'Token Plan',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      checkModelId: 'step-3.7-flash',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'together',
    createDefinition({
      ...CHINESE_SUMMARY_OPENAI,
      modelSource: 'together'
    })
  ],
  [
    'tokenflux',
    createDefinition({
      ...TITLE_SUMMARY_OPENAI,
      defaultBaseUrl: 'https://tokenflux.ai/v1',
      modelSource: 'tokenflux',
      checkStrategy: 'key-status',
      keyStatusStrategy: 'tokenflux'
    })
  ],
  [
    'tokenlab',
    createDefinition({
      ...OPENAI_BASE,
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      checkModelId: 'gpt-5.4-mini',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'daoxe',
    createDefinition({
      ...OPENAI_BASE,
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key'
    })
  ],
  [
    'upstage',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'provider-db',
      providerDbSourceId: 'upstage',
      providerDbGroup: 'default',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      checkModelId: 'solar-mini',
      checkPrompt: 'Hello',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'vercel-ai-gateway',
    createDefinition({
      ...OPENAI_BASE
    })
  ],
  [
    'vertex',
    createDefinition({
      runtimeKind: 'vertex',
      behaviorPreset: 'google',
      modelSource: 'config-db',
      checkStrategy: 'vertex-credentials',
      credentialStrategy: 'vertex',
      keyStatusStrategy: 'none',
      routeStrategy: 'none',
      embeddingStrategy: 'google',
      checkModelId: 'gemini-3.8-flash',
      checkPrompt: 'Hello from Vertex AI',
      checkTemperature: 0.2,
      checkMaxTokens: 16
    })
  ],
  [
    'zenmux',
    createDefinition({
      ...OPENAI_BASE,
      routeStrategy: 'zenmux',
      embeddingStrategy: 'zenmux',
      anthropicBaseUrl: 'https://zenmux.ai/api/anthropic'
    })
  ],
  [
    'zhipu',
    createDefinition({
      ...TITLE_SUMMARY_OPENAI,
      modelSource: 'provider-db',
      providerDbGroup: 'zhipu'
    })
  ],
  [
    'astraflow',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'astraflow'
    })
  ],
  [
    'astraflow-cn',
    createDefinition({
      ...OPENAI_BASE,
      modelSource: 'astraflow'
    })
  ],
  [
    'xiaomi-token-plan-cn',
    createDefinition({
      ...CHINESE_SUMMARY_OPENAI,
      modelSource: 'provider-db',
      providerDbSourceId: 'xiaomi-token-plan-cn',
      providerDbGroup: 'token-plan'
    })
  ],
  [
    'xiaomi-token-plan-sgp',
    createDefinition({
      ...CHINESE_SUMMARY_OPENAI,
      modelSource: 'provider-db',
      providerDbSourceId: 'xiaomi-token-plan-sgp',
      providerDbGroup: 'token-plan'
    })
  ],
  [
    'xiaomi-token-plan-ams',
    createDefinition({
      ...CHINESE_SUMMARY_OPENAI,
      modelSource: 'provider-db',
      providerDbSourceId: 'xiaomi-token-plan-ams',
      providerDbGroup: 'token-plan'
    })
  ]
])

const PROVIDER_API_TYPE_REGISTRY = new Map<string, AiSdkProviderDefinition>([
  ['apimart', PROVIDER_ID_REGISTRY.get('apimart')!],
  ['anthropic', PROVIDER_ID_REGISTRY.get('anthropic')!],
  ['aws-bedrock', PROVIDER_ID_REGISTRY.get('aws-bedrock')!],
  ['doubao', PROVIDER_ID_REGISTRY.get('doubao')!],
  ['fireworks', PROVIDER_ID_REGISTRY.get('fireworks')!],
  ['gemini', PROVIDER_ID_REGISTRY.get('gemini')!],
  ['grok', PROVIDER_ID_REGISTRY.get('grok')!],
  ['groq', PROVIDER_ID_REGISTRY.get('groq')!],
  ['mistral', PROVIDER_ID_REGISTRY.get('mistral')!],
  ['new-api', PROVIDER_ID_REGISTRY.get('new-api')!],
  ['o3fan', PROVIDER_ID_REGISTRY.get('o3fan')!],
  ['openai', PROVIDER_ID_REGISTRY.get('openai')!],
  ['chatgpt', CHATGPT],
  ['openai-compatible', OPENAI_BASE],
  ['openai-completions', OPENAI_BASE],
  ['openai-responses', PROVIDER_ID_REGISTRY.get('openai-responses')!],
  ['together', PROVIDER_ID_REGISTRY.get('together')!],
  ['vertex', PROVIDER_ID_REGISTRY.get('vertex')!],
  ['workers-ai', WORKERS_AI],
  ['zenmux', PROVIDER_ID_REGISTRY.get('zenmux')!]
])

export function resolveAiSdkProviderDefinition(
  provider: LLM_PROVIDER
): AiSdkProviderDefinition | null {
  const providerId = provider.id.trim().toLowerCase()
  const apiType = provider.apiType.trim().toLowerCase()

  return PROVIDER_ID_REGISTRY.get(providerId) || PROVIDER_API_TYPE_REGISTRY.get(apiType) || null
}

export function isProviderDbBackedProvider(providerId: string | undefined | null): boolean {
  const source = PROVIDER_ID_REGISTRY.get(providerId?.trim().toLowerCase() ?? '')?.modelSource
  return source === 'provider-db' || source === 'kimi-for-coding'
}

export function isTextOnlyInputProvider(providerId: string | undefined | null): boolean {
  return PROVIDER_ID_REGISTRY.get(providerId?.trim().toLowerCase() ?? '')?.textOnlyInput === true
}

export function getSupportedEmbeddingOptions(providerId: string) {
  return PROVIDER_ID_REGISTRY.get(providerId.trim().toLowerCase())?.embeddingOptions
}
