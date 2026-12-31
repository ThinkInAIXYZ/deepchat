import type { ProviderSettingsPort } from '@/provider/settings'
import { isJevJudgmentModelId } from '@shared/jevProtocol'
import {
  ModelType,
  isNewApiEndpointType,
  isOpenAIImageGenerationModelId,
  resolveNewApiEndpointTypeFromRoute,
  resolveNewApiModelTypeFromMetadata,
  type NewApiEndpointType
} from '@shared/model'
import type { ResolvedCapabilityIdentity } from '@shared/types/model-capabilities'
import { isReasoningEffort } from '@shared/types/model-db'
import type {
  AWS_BEDROCK_PROVIDER,
  KeyStatus,
  LLM_PROVIDER,
  MODEL_META,
  ModelConfig,
  VERTEX_PROVIDER
} from '@shared/types/provider'
import { getGlobalXaiGrokAuth } from '../../provider/auth/xaiGrok'
import { isTrustedXaiApiEndpoint } from '../../provider/auth/xaiGrok/constants'
import { providerDbLoader } from '../../provider/providerDbLoader'
import { BaseLLMProvider } from '../baseProvider'
import { isOpenCodeGoAnthropicRoute, resolveCapabilityFamilyHint } from '../capabilityIdentity'
import { NODECODE_CYBER_MODEL_ID } from '../defaults'
import { modelCapabilities } from '../modelCapabilities'
import { getGlobalChatGPTAuth } from '../../provider/auth/chatgpt'
import { CHATGPT_API_BASE_URL } from '../../provider/auth/chatgpt/constants'
import type { ProviderLocalePort } from '../ports'
import type { ProviderTransportKind } from '../providerEndpoints'
import {
  normalizeAzureBaseUrl,
  normalizeGeminiBaseUrl,
  normalizeNewApiOpenAIBaseUrl
} from '../providerEndpoints'
import { fetchWithProviderHeaders } from '../providerHeaders'
import {
  resolveAiSdkProviderDefinition,
  type AiSdkCredentialStrategy,
  type AiSdkEmbeddingStrategy,
  type AiSdkKeyStatusStrategy,
  type AiSdkModelSourceStrategy,
  type AiSdkProviderDefinition,
  type AiSdkRouteStrategy
} from '../providerRegistry'
import { shouldUseXaiGrokOAuthFetch } from '../xaiGrokAuthAdapter'

const GREENPT_RECOMMENDED_MODEL_IDS = [
  'glm-5.2',
  'kimi-k2.7-code',
  'green-embedding',
  'green-rerank'
]
const GREENPT_NON_OPENAI_MODEL_IDS = new Set(['green-s', 'green-s-pro'])

export type RouteDecision = {
  providerKind: ProviderTransportKind
  providerPatch?: Partial<LLM_PROVIDER>
  modelConfigPatch?: Partial<ModelConfig>
  resolvedModelConfig?: ModelConfig
  endpointType?: NewApiEndpointType | 'grok-image'
  supportsOfficialAnthropicReasoning?: boolean
  capabilityIdentity?: ResolvedCapabilityIdentity
}

type ProviderRequestOptions = {
  timeout?: number
  signal?: AbortSignal
}

class ProviderHttpError extends Error {
  status?: number

  constructor(message: string, status?: number) {
    super(message)
    this.name = 'ProviderHttpError'
    this.status = status
  }
}

function hasModelRecordArray(payload: unknown): boolean {
  if (Array.isArray(payload)) {
    return true
  }

  if (!payload || typeof payload !== 'object') {
    return false
  }

  const record = payload as Record<string, unknown>
  return ['data', 'body', 'models'].some((key) => Array.isArray(record[key]))
}

function toModelRecordArray(payload: unknown): Array<Record<string, unknown>> {
  if (Array.isArray(payload)) {
    return payload.filter(
      (item): item is Record<string, unknown> =>
        Boolean(item) && typeof item === 'object' && !Array.isArray(item)
    )
  }

  if (!payload || typeof payload !== 'object') {
    return []
  }

  const record = payload as Record<string, unknown>
  for (const key of ['data', 'body', 'models']) {
    const value = record[key]
    if (Array.isArray(value)) {
      return value.filter(
        (item): item is Record<string, unknown> =>
          Boolean(item) && typeof item === 'object' && !Array.isArray(item)
      )
    }
  }

  return []
}

function isHtmlPayload(text: string, contentType = ''): boolean {
  return (
    /\b(?:text\/html|application\/xhtml\+xml)\b/i.test(contentType) ||
    /^\s*(?:<!doctype\s+html\b|<html[\s>])/i.test(text)
  )
}

function formatProviderHttpErrorText(
  errorText: string,
  contentType: string,
  status: number,
  statusText?: string
): string {
  if (isHtmlPayload(errorText, contentType)) {
    const titleMatch = /<title[^>]*>([\s\S]*?)<\/title>/i.exec(errorText)
    const rawTitle = titleMatch?.[1]
      ?.replace(/<[^>]+>/g, ' ')
      .replace(/\s+/g, ' ')
      .trim()
    if (rawTitle) {
      const cleanedTitle =
        rawTitle.replace(new RegExp(`^${status}\\s*[:\\-–|]?\\s*`), '').trim() || rawTitle
      return `HTTP ${status}: ${cleanedTitle.slice(0, 120)}`
    }
    const cleanStatusText = statusText?.trim()
    return cleanStatusText
      ? `HTTP ${status}: ${cleanStatusText}`
      : `Request failed with status ${status}`
  }

  return errorText || `Request failed with status ${status}`
}

function extractGatewayErrorFromPayload(
  payload: unknown
): { message: string; status?: number } | null {
  if (!payload || typeof payload !== 'object' || Array.isArray(payload)) {
    return null
  }

  const record = payload as Record<string, unknown>
  if (
    'error' in record &&
    record.error !== null &&
    record.error !== undefined &&
    record.error !== false
  ) {
    if (typeof record.error === 'string' && record.error.trim().length > 0) {
      return { message: record.error.trim() }
    }
    if (typeof record.error === 'object' && !Array.isArray(record.error)) {
      const errObj = record.error as Record<string, unknown>
      const message =
        typeof errObj.message === 'string' && errObj.message.trim().length > 0
          ? errObj.message.trim()
          : typeof errObj.code === 'string' && errObj.code.trim().length > 0
            ? errObj.code.trim()
            : 'Provider returned an error response'
      const status = typeof errObj.status === 'number' ? errObj.status : undefined
      return { message, status }
    }
  }

  if (record.success === false) {
    const message =
      typeof record.message === 'string' && record.message.trim().length > 0
        ? record.message.trim()
        : 'Provider returned an unsuccessful response'
    return { message }
  }

  return null
}

const EXPLICIT_OPENAI_CHAT_ENDPOINT_TYPES = new Set([
  'chat',
  'chat-completions',
  'chat_completions',
  'chat/completions'
])

const EXPLICIT_OPENAI_RESPONSES_ENDPOINT_TYPES = new Set([
  'openai-response',
  'openai-responses',
  'responses'
])

const OPENAI_EMBEDDING_ENDPOINT_TYPES = new Set([
  'embeddings',
  'embedding',
  'openai-embedding',
  'openai-embeddings'
])

const AMBIGUOUS_OPENAI_MEDIA_ENDPOINT_TYPES = new Set([
  'image-generation',
  'image_generation',
  'image',
  'openai-image',
  'dall-e-3',
  'video-generation',
  'video_generation',
  'video',
  'openai-video',
  'sora-video',
  'kling-video',
  'jimeng-video'
])

function resolveOpenAICatalogEndpointOutcome(
  rawEndpoints: unknown,
  providerKind: ProviderTransportKind,
  embeddingStrategy: AiSdkEmbeddingStrategy | undefined
): { include: boolean; type?: ModelType } {
  if (!Array.isArray(rawEndpoints)) {
    return { include: true }
  }

  const endpoints = rawEndpoints
    .filter((item): item is string => typeof item === 'string')
    .map((item) => item.trim().toLowerCase())
    .filter((item) => item.length > 0)

  if (endpoints.length === 0) {
    return { include: false }
  }

  const isResponsesTransport = providerKind === 'openai-responses'
  const hasExplicitChatEndpoint =
    !isResponsesTransport &&
    endpoints.some((endpoint) => EXPLICIT_OPENAI_CHAT_ENDPOINT_TYPES.has(endpoint))
  const hasExplicitResponsesEndpoint =
    isResponsesTransport &&
    endpoints.some((endpoint) => EXPLICIT_OPENAI_RESPONSES_ENDPOINT_TYPES.has(endpoint))

  if (hasExplicitChatEndpoint || hasExplicitResponsesEndpoint) {
    return { include: true }
  }

  if (
    endpoints.includes('openai') &&
    !endpoints.some((endpoint) => AMBIGUOUS_OPENAI_MEDIA_ENDPOINT_TYPES.has(endpoint))
  ) {
    return { include: true }
  }

  if (
    embeddingStrategy === 'openai' &&
    endpoints.some((endpoint) => OPENAI_EMBEDDING_ENDPOINT_TYPES.has(endpoint))
  ) {
    return { include: true, type: ModelType.Embedding }
  }

  return { include: false }
}

// Video and audio models use other endpoints.
const AIAPI_NETWORK_MODEL_TYPES = new Map<unknown, ModelType>([
  ['text', ModelType.Chat],
  ['image', ModelType.ImageGeneration],
  ['embeddings', ModelType.Embedding]
])

const LITELLM_MODE_TYPES: Record<string, ModelType | undefined> = {
  chat: ModelType.Chat,
  responses: ModelType.Chat,
  embedding: ModelType.Embedding,
  image_generation: ModelType.ImageGeneration,
  video_generation: ModelType.VideoGeneration,
  audio_speech: ModelType.TTS
}

function toLiteLLMProviderGroup(value: unknown): string {
  if (typeof value !== 'string' || !value) return 'default'
  return value.replace(/^text-completion-/i, '').split('-')[0] || 'default'
}

function toPositiveFiniteNumber(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isFinite(value) && value > 0 ? value : undefined
}

function chatGPTEfforts(levels: unknown): MODEL_META['reasoningEffortOptions'] {
  if (!Array.isArray(levels)) return undefined
  const efforts = levels
    .map((level: unknown) =>
      level && typeof level === 'object' && 'effort' in level ? level.effort : level
    )
    .filter(isReasoningEffort)
  // An empty list disables reasoning. Unknown levels leave the catalog fallback intact.
  return efforts.length || !levels.length ? [...new Set(efforts)] : undefined
}

const NON_CHAT_MODEL_ID_PATTERNS = [
  'embed',
  'rerank',
  'image',
  'flux-',
  'audio',
  'speech',
  'tts',
  'whisper',
  '-asr',
  'transcri'
]

function isNonChatCatalogModelId(modelId: string): boolean {
  const lower = modelId.toLowerCase()
  return NON_CHAT_MODEL_ID_PATTERNS.some((pattern) => lower.includes(pattern))
}

function toErrorMessage(error: unknown, fallback: string): string {
  if (error instanceof Error && error.message) {
    return error.message
  }
  if (typeof error === 'string' && error.trim()) {
    return error
  }
  return fallback
}

const GUTSVERSE_MODEL_IDS = new Set([
  'deepseek-v4-flash',
  'deepseek-v4-pro',
  'deepseek-v4.1-flash',
  'deepseek-v4.1-flash-1214',
  'glm-5.3',
  'glm-5.3-flash',
  'glm-5.4',
  'kimi-k3',
  'kimi-k3.1-pro',
  'minimax-m3.1-flash'
])

export class AiSdkProvider extends BaseLLMProvider {
  private definition: AiSdkProviderDefinition

  constructor(
    provider: LLM_PROVIDER,
    providerSettings: ProviderSettingsPort,
    locale: ProviderLocalePort
  ) {
    super(provider, providerSettings, locale)
    const definition = resolveAiSdkProviderDefinition(provider)
    if (!definition) {
      throw new Error(
        `No AI SDK definition found for provider ${provider.id} (${provider.apiType})`
      )
    }
    this.definition = definition
    this.init()
  }

  public override updateConfig(provider: LLM_PROVIDER): void {
    const definition = resolveAiSdkProviderDefinition(provider)
    if (!definition) {
      throw new Error(
        `No AI SDK definition found for provider ${provider.id} (${provider.apiType})`
      )
    }

    super.updateConfig(provider)
    this.definition = definition
  }

  private getRouteStrategy(): AiSdkRouteStrategy {
    return this.definition.routeStrategy ?? 'none'
  }

  private getTrustedDefaultBaseUrl(providerId = this.provider.id): string | undefined {
    const definedDefault = this.definition.defaultBaseUrl?.trim()
    if (definedDefault) {
      return definedDefault
    }
    const normalizedId = providerId.trim().toLowerCase()
    if (normalizedId === 'openai' || normalizedId === 'openai-responses') {
      return 'https://api.openai.com/v1'
    }
    return undefined
  }

  private getRuntimeProvider(decision: RouteDecision): LLM_PROVIDER {
    const base: LLM_PROVIDER = {
      ...this.provider,
      ...decision.providerPatch
    }

    if (
      this.definition.providerDbSourceId === 'fireworks-ai' &&
      /^https:\/\/api\.fireworks\.ai\/inference\/?$/.test(base.baseUrl)
    ) {
      base.baseUrl = 'https://api.fireworks.ai/inference/v1'
    }

    const trustedDefaultBaseUrl = this.getTrustedDefaultBaseUrl(base.id)
    const trimmedBaseUrl = base.baseUrl?.trim()
    if (trimmedBaseUrl) {
      base.baseUrl = trimmedBaseUrl
    } else if (trustedDefaultBaseUrl) {
      base.baseUrl = trustedDefaultBaseUrl
    } else {
      base.baseUrl = ''
    }

    if (shouldUseXaiGrokOAuthFetch(base)) {
      const oauthToken = getGlobalXaiGrokAuth().peekAccessToken()
      if (oauthToken) {
        return {
          ...base,
          oauthToken
        }
      }
    }

    return base
  }

  private isAzureOpenAI(decision: RouteDecision, runtimeProvider: LLM_PROVIDER): boolean {
    return decision.providerKind === 'azure' || runtimeProvider.id === 'azure-openai'
  }

  private usesGeminiApiKeyHeader(runtimeProvider: LLM_PROVIDER): boolean {
    return runtimeProvider.apiType === 'gemini'
  }

  private getRequestHeaders(
    decision: RouteDecision,
    runtimeProvider: LLM_PROVIDER,
    defaultHeaders: Record<string, string>,
    contentType?: string
  ): Record<string, string> {
    const headers: Record<string, string> = {
      ...defaultHeaders
    }

    if (contentType) {
      headers['Content-Type'] = contentType
    }

    if (this.isAzureOpenAI(decision, runtimeProvider)) {
      headers['api-key'] = runtimeProvider.apiKey
    } else if (this.usesGeminiApiKeyHeader(runtimeProvider)) {
      headers['x-goog-api-key'] = runtimeProvider.oauthToken || runtimeProvider.apiKey
    } else {
      headers.Authorization = `Bearer ${runtimeProvider.oauthToken || runtimeProvider.apiKey}`
    }

    return headers
  }

  protected override fetchProvider(
    input: string | URL | Request,
    init?: RequestInit
  ): Promise<Response> {
    const configuredBaseUrl = this.provider.baseUrl?.trim()
    const effectiveBaseUrl = configuredBaseUrl || this.getTrustedDefaultBaseUrl()
    if (effectiveBaseUrl && effectiveBaseUrl !== this.provider.baseUrl) {
      return fetchWithProviderHeaders({ ...this.provider, baseUrl: effectiveBaseUrl }, input, init)
    }
    return super.fetchProvider(input, init)
  }

  private parseNormalizedOpenAIBaseUrl(
    baseUrl: string | undefined,
    providerKind?: ProviderTransportKind
  ): URL {
    const trimmed = baseUrl?.trim() || this.getTrustedDefaultBaseUrl()
    if (!trimmed) {
      throw new Error('Provider API base URL is required')
    }

    let parsed: URL
    try {
      parsed = new URL(trimmed)
    } catch (error) {
      throw new Error('Invalid provider API base URL', { cause: error })
    }

    let normalizedPathname = parsed.pathname.replace(/\/+$/, '')
    normalizedPathname = normalizedPathname.replace(/\/chat\/completions$/i, '')
    if (providerKind === 'openai-responses') {
      normalizedPathname = normalizedPathname.replace(/\/responses$/i, '')
    }
    parsed.pathname = normalizedPathname || '/'

    return parsed
  }

  private normalizeOpenAIBaseUrl(
    baseUrl: string | undefined,
    providerKind?: ProviderTransportKind
  ): string {
    const parsed = this.parseNormalizedOpenAIBaseUrl(baseUrl, providerKind)
    if (!parsed.search && !parsed.hash) {
      return parsed.toString().replace(/\/+$/, '')
    }
    return parsed.toString()
  }

  private buildModelsUrl(decision: RouteDecision, runtimeProvider: LLM_PROVIDER): string {
    if (this.isAzureOpenAI(decision, runtimeProvider)) {
      const azureApiVersion = this.providerSettings.getAzureApiVersion()
      const azureConfig = normalizeAzureBaseUrl(
        runtimeProvider.baseUrl || undefined,
        azureApiVersion
      )
      const baseURL = azureConfig.baseURL?.replace(/\/+$/, '') || ''
      return `${baseURL}/models?api-version=${encodeURIComponent(azureConfig.apiVersion)}`
    }

    const parsed = this.parseNormalizedOpenAIBaseUrl(runtimeProvider.baseUrl, decision.providerKind)
    const basePath = parsed.pathname.replace(/\/+$/, '')
    parsed.pathname = `${basePath}/models`
    return parsed.toString()
  }

  public async requestProviderJson<T>(
    url: string,
    init: RequestInit = {},
    options?: number | ProviderRequestOptions,
    decision?: RouteDecision
  ): Promise<T> {
    const resolvedDecision = decision ?? { providerKind: this.definition.runtimeKind }
    const defaultHeaders = {
      ...this.defaultHeaders,
      ...this.definition.defaultHeadersPatch
    }
    const resolvedOptions =
      typeof options === 'number'
        ? { timeout: options }
        : (options ?? ({} as ProviderRequestOptions))
    const controller = new AbortController()
    const timeoutMs = this.resolveModelRequestTimeout({ timeout: resolvedOptions.timeout })
    const timeoutId =
      timeoutMs !== undefined
        ? setTimeout(() => {
            controller.abort(this.createModelRequestTimeoutError(timeoutMs))
          }, timeoutMs)
        : undefined
    const externalSignal = resolvedOptions.signal
    const onExternalAbort = () => {
      controller.abort(externalSignal?.reason)
    }

    if (externalSignal) {
      if (externalSignal.aborted) {
        controller.abort(externalSignal.reason)
      } else {
        externalSignal.addEventListener('abort', onExternalAbort, { once: true })
      }
    }

    try {
      const runtimeProvider = this.getRuntimeProvider(resolvedDecision)
      const useGrokOAuth =
        shouldUseXaiGrokOAuthFetch(runtimeProvider) && isTrustedXaiApiEndpoint(url)
      if (useGrokOAuth) {
        await getGlobalXaiGrokAuth()
          .ensureAccessToken()
          .catch(() => null)
      }
      const refreshedRuntimeProvider = this.getRuntimeProvider(resolvedDecision)
      const requestRuntimeProvider = useGrokOAuth
        ? refreshedRuntimeProvider
        : { ...refreshedRuntimeProvider, oauthToken: undefined }
      const requestHeaders = this.getRequestHeaders(
        resolvedDecision,
        requestRuntimeProvider,
        defaultHeaders,
        init.body && !(init.body instanceof FormData) ? 'application/json' : undefined
      )
      new Headers(init.headers).forEach((value, name) => {
        for (const existingName of Object.keys(requestHeaders)) {
          if (existingName.toLowerCase() === name.toLowerCase()) {
            delete requestHeaders[existingName]
          }
        }
        requestHeaders[name] = value
      })
      const response = await this.fetchProvider(url, {
        ...init,
        headers: requestHeaders,
        signal: controller.signal
      })

      const contentType = response.headers?.get?.('content-type') ?? ''
      if (!response.ok) {
        let errorText = ''
        try {
          errorText = await response.text()
        } catch (error) {
          if (controller.signal.aborted) {
            throw controller.signal.reason ?? error
          }
          throw error
        }
        throw new ProviderHttpError(
          formatProviderHttpErrorText(errorText, contentType, response.status, response.statusText),
          response.status
        )
      }

      let payload: unknown
      if (/\b(?:text\/html|application\/xhtml\+xml)\b/i.test(contentType)) {
        let rawText = ''
        if (typeof response.text === 'function') {
          try {
            rawText = await response.text()
          } catch (error) {
            if (controller.signal.aborted) {
              throw controller.signal.reason ?? error
            }
            throw error
          }
        }
        const trimmedBody = rawText.trim()
        let parsedMislabeledJson = false
        if (trimmedBody.startsWith('{') || trimmedBody.startsWith('[')) {
          try {
            payload = JSON.parse(trimmedBody)
            parsedMislabeledJson = payload !== null && typeof payload === 'object'
          } catch {
            parsedMislabeledJson = false
          }
        }
        if (!parsedMislabeledJson) {
          throw new ProviderHttpError(
            'Expected JSON response from provider endpoint, but received HTML (check the API base URL)',
            response.status
          )
        }
      } else {
        try {
          payload = await response.json()
        } catch (error) {
          if (controller.signal.aborted) {
            throw controller.signal.reason ?? error
          }
          if (!(error instanceof SyntaxError)) {
            throw error
          }
          throw new Error('Invalid JSON response from provider endpoint (check the API base URL)', {
            cause: error
          })
        }
      }

      const gatewayError = extractGatewayErrorFromPayload(payload)
      if (gatewayError) {
        throw new ProviderHttpError(gatewayError.message, gatewayError.status)
      }

      return payload as T
    } finally {
      if (timeoutId) {
        clearTimeout(timeoutId)
      }
      externalSignal?.removeEventListener('abort', onExternalAbort)
    }
  }

  public async fetchOpenAIModelRecords(
    options?: { timeout: number },
    decision?: RouteDecision
  ): Promise<Array<Record<string, unknown>>> {
    const resolvedDecision = decision ?? { providerKind: this.definition.runtimeKind }
    const runtimeProvider = this.getRuntimeProvider(resolvedDecision)
    const payload = await this.requestProviderJson<unknown>(
      this.buildModelsUrl(resolvedDecision, runtimeProvider),
      { method: 'GET' },
      options?.timeout,
      resolvedDecision
    )
    if (!hasModelRecordArray(payload)) {
      throw new Error('Invalid model list JSON response: expected a models array')
    }
    return toModelRecordArray(payload)
  }

  public async fetchDefaultOpenAIModels(
    options?: { timeout: number },
    decision?: RouteDecision
  ): Promise<MODEL_META[]> {
    const resolvedDecision = decision ?? { providerKind: this.definition.runtimeKind }
    const response = await this.fetchOpenAIModelRecords(options, resolvedDecision)
    const models: MODEL_META[] = []
    const seenModelIds = new Set<string>()

    for (const model of response) {
      const modelId = typeof model.id === 'string' ? model.id.trim() : ''
      if (!modelId || seenModelIds.has(modelId)) {
        continue
      }

      const endpointOutcome = resolveOpenAICatalogEndpointOutcome(
        model.supported_endpoint_types,
        resolvedDecision.providerKind,
        this.definition.embeddingStrategy
      )
      if (!endpointOutcome.include) {
        continue
      }

      if (this.provider.id === 'ruapi' && /image|banana|seedance|video|embed/i.test(modelId)) {
        continue
      }

      // The airub catalog also lists image, video and embedding models.
      if (
        this.provider.id === 'airub' &&
        /image|banana|video|veo|vidu|kling|pixverse|embed/i.test(modelId)
      ) {
        continue
      }

      // The XiuAI catalog also lists image and video generation models.
      if (this.provider.id === 'xiuai' && /image|seedance|minimax-h\d|video|embed/i.test(modelId)) {
        continue
      }

      // Kunavo's catalog also includes image, video and music routes.
      if (this.provider.id.trim().toLowerCase() === 'kunavo') {
        const meta = model.kunavo
        if (
          !meta ||
          typeof meta !== 'object' ||
          !('endpoint' in meta) ||
          meta.endpoint !== 'chat'
        ) {
          continue
        }
      }

      // Heabsy marks embedding, rerank, speech and transcription models with `type`.
      if (
        this.provider.id.trim().toLowerCase() === 'heabsy' &&
        typeof model.type === 'string' &&
        model.type !== 'chat'
      ) {
        continue
      }

      // DropRouter marks chat models with `type`; its catalog also has image, video and embedding models.
      if (this.provider.id.trim().toLowerCase() === 'droprouter' && model.type !== 'chat') {
        continue
      }

      // LLM Hub also advertises the OpenAI endpoint on Gemini image-generation routes.
      if (this.provider.id === 'llmhub') {
        const endpoints = model.supported_endpoint_types
        if (
          !Array.isArray(endpoints) ||
          !endpoints.includes('openai') ||
          /^gemini-(?:.*-image|nano-banana)(?:-|$)/i.test(modelId)
        ) {
          continue
        }
      }

      // SpicyAPI's /v1/models lists text, image, video and audio models; keep text/chat models here.
      if (this.provider.id.trim().toLowerCase() === 'spicyapi') {
        const modality = typeof model.modality === 'string' ? model.modality : undefined
        const task = typeof model.task === 'string' ? model.task : undefined
        const isChat =
          task === 'chat' ||
          (task === undefined && (modality === 'text' || modelId.endsWith('/chat')))
        if (!isChat) {
          continue
        }
      }

      // Hopscotch lists each model's endpoints in `uniblock.endpoint_families`; the catalog also
      // has embedding, image, video and speech models.
      if (this.provider.id.trim().toLowerCase() === 'hopscotch') {
        const metadata = model.uniblock as { endpoint_families?: unknown } | undefined
        const families = metadata?.endpoint_families
        if (!Array.isArray(families) || !families.includes('chat_completions')) {
          continue
        }
      }

      // MiMo speech synthesis also advertises the Chat Completions transport.
      if (
        this.provider.id === 'tokendance' &&
        (!Array.isArray(model.supported_protocols) ||
          !model.supported_protocols.includes('openai:chat-completions') ||
          /(?:^|-)tts(?:-|$)/i.test(modelId))
      ) {
        continue
      }

      // The Guts Verse catalog is wider than this preset; keep the open-weight chat models.
      if (this.provider.id === 'gutsverse' && !GUTSVERSE_MODEL_IDS.has(modelId)) {
        continue
      }

      // The Fluence catalog lists the protocols each model accepts, and also has an image
      // generation model that advertises chat/completions.
      if (this.provider.id === 'fluence') {
        const protocols = model.protocols
        if (
          !Array.isArray(protocols) ||
          !protocols.includes('chat/completions') ||
          /image|video|embed/i.test(modelId)
        ) {
          continue
        }
      }

      if (
        this.provider.id === 'infer' &&
        (!/^infer\/gpt-\d/i.test(modelId) ||
          (model.relay &&
            typeof model.relay === 'object' &&
            'generation' in model.relay &&
            model.relay.generation))
      ) {
        continue
      }

      seenModelIds.add(modelId)
      models.push({
        id: modelId,
        name: modelId,
        group: 'default',
        providerId: this.provider.id,
        isCustom: false,
        ...(endpointOutcome.type ? { type: endpointOutcome.type } : {}),
        ...(typeof model.owned_by === 'string' && model.owned_by.trim().length > 0
          ? { ownedBy: model.owned_by.trim() }
          : {})
      })
    }

    return models
  }

  private mapConfigDbModels(providerId = this.provider.id): MODEL_META[] {
    return this.mapProviderDbModels('default', providerId)
  }

  private async fetchAnthropicModelsWithFallback(): Promise<MODEL_META[]> {
    const fallbackModels = this.mapConfigDbModels(this.definition.providerDbSourceId)
    const apiKey = this.provider.apiKey?.trim()
    if (!apiKey) {
      return fallbackModels
    }

    const normalizedBaseUrl = (this.provider.baseUrl || 'https://api.anthropic.com')
      .trim()
      .replace(/\/+$/, '')
    const modelsUrl = /\/v1$/i.test(normalizedBaseUrl)
      ? `${normalizedBaseUrl}/models`
      : `${normalizedBaseUrl}/v1/models`
    const { signal, dispose } = this.createModelRequestSignal({
      timeout: this.getModelFetchTimeout()
    })

    try {
      const models: MODEL_META[] = []
      const seenModelIds = new Set<string>()
      const seenCursors = new Set<string>()
      let afterId: string | undefined
      const maxPages = 100

      for (let page = 0; page < maxPages; page++) {
        let pageUrl = modelsUrl
        if (afterId) {
          const url = new URL(modelsUrl)
          url.searchParams.set('after_id', afterId)
          pageUrl = url.toString()
        }

        const response = await this.fetchProvider(pageUrl, {
          method: 'GET',
          headers: {
            'Content-Type': 'application/json',
            'anthropic-version': '2023-06-01',
            'x-api-key': apiKey,
            ...this.defaultHeaders,
            ...this.definition.defaultHeadersPatch
          },
          signal
        })

        if (!response.ok) {
          const errorText = await response.text()
          throw new Error(errorText || `Failed to fetch Anthropic models: ${response.status}`)
        }

        const payload = (await response.json()) as {
          data?: Array<{ id?: string; display_name?: string }>
          has_more?: boolean
          last_id?: string
        }

        if (Array.isArray(payload.data)) {
          for (const model of payload.data) {
            if (!model?.id || seenModelIds.has(model.id)) {
              continue
            }
            seenModelIds.add(model.id)
            models.push({
              id: model.id,
              name: model.display_name || model.id,
              providerId: this.provider.id,
              group: 'Claude',
              isCustom: false
            })
          }
        }

        const nextAfterId =
          payload.has_more && typeof payload.last_id === 'string' ? payload.last_id.trim() : ''
        if (!nextAfterId || seenCursors.has(nextAfterId)) {
          break
        }
        seenCursors.add(nextAfterId)
        afterId = nextAfterId
      }

      return models.length > 0 ? models : fallbackModels
    } catch (error) {
      console.error('Failed to fetch Anthropic models:', error)
      if (fallbackModels.length > 0 && !this.provider.custom) {
        return fallbackModels
      }
      throw error
    } finally {
      dispose()
    }
  }

  private async fetchGeminiModelsWithFallback(): Promise<MODEL_META[]> {
    const fallbackModels = this.mapConfigDbModels(this.definition.providerDbSourceId)
    const apiKey = this.provider.apiKey?.trim()
    if (!apiKey) {
      return fallbackModels
    }

    const modelsUrl = `${normalizeGeminiBaseUrl(this.provider.baseUrl || undefined).replace(/\/+$/, '')}/models`
    const { signal, dispose } = this.createModelRequestSignal({
      timeout: this.getModelFetchTimeout()
    })

    try {
      const models: MODEL_META[] = []
      const seenModelIds = new Set<string>()
      const seenTokens = new Set<string>()
      let pageToken: string | undefined
      const maxPages = 100

      for (let page = 0; page < maxPages; page++) {
        let pageUrl = modelsUrl
        if (pageToken) {
          const url = new URL(modelsUrl)
          url.searchParams.set('pageToken', pageToken)
          pageUrl = url.toString()
        }

        const response = await this.fetchProvider(pageUrl, {
          method: 'GET',
          headers: {
            'Content-Type': 'application/json',
            'x-goog-api-key': apiKey,
            ...this.defaultHeaders,
            ...this.definition.defaultHeadersPatch
          },
          signal
        })

        if (!response.ok) {
          const errorText = await response.text()
          throw new Error(errorText || `Failed to fetch Gemini models: ${response.status}`)
        }

        const payload = (await response.json()) as {
          models?: Array<{
            name?: string
            displayName?: string
            inputTokenLimit?: number
            outputTokenLimit?: number
          }>
          nextPageToken?: string
        }

        if (Array.isArray(payload.models)) {
          for (const model of payload.models) {
            if (!model?.name || seenModelIds.has(model.name)) {
              continue
            }
            const lowerName = model.name.toLowerCase()
            if (
              lowerName.includes('embedding') ||
              lowerName.includes('aqa') ||
              lowerName.includes('text-embedding') ||
              lowerName.includes('gemma-3n-e4b-it')
            ) {
              continue
            }
            seenModelIds.add(model.name)
            const contextLength = toPositiveFiniteNumber(model.inputTokenLimit)
            const maxTokens = toPositiveFiniteNumber(model.outputTokenLimit)
            models.push({
              id: model.name,
              name: model.displayName || model.name,
              group: /\b(exp|preview)\b/i.test(model.name)
                ? 'experimental'
                : /\bgemma\b/i.test(model.name)
                  ? 'gemma'
                  : 'default',
              providerId: this.provider.id,
              isCustom: false,
              ...(contextLength !== undefined ? { contextLength } : {}),
              ...(maxTokens !== undefined ? { maxTokens } : {})
            })
          }
        }

        const nextPageToken =
          typeof payload.nextPageToken === 'string' ? payload.nextPageToken.trim() : ''
        if (!nextPageToken || seenTokens.has(nextPageToken)) {
          break
        }
        seenTokens.add(nextPageToken)
        pageToken = nextPageToken
      }

      return models.length > 0 ? models : fallbackModels
    } catch (error) {
      console.error('Failed to fetch Gemini models:', error)
      if (fallbackModels.length > 0 && !this.provider.custom) {
        return fallbackModels
      }
      throw error
    } finally {
      dispose()
    }
  }

  private async fetchConfigDbModels(): Promise<MODEL_META[]> {
    if (!this.provider.custom) {
      return this.mapConfigDbModels(this.definition.providerDbSourceId)
    }

    switch (this.definition.runtimeKind) {
      case 'anthropic':
        return this.fetchAnthropicModelsWithFallback()
      case 'gemini':
        return this.fetchGeminiModelsWithFallback()
      default:
        return this.mapConfigDbModels(this.definition.providerDbSourceId)
    }
  }

  private mapProviderDbModels(
    group: string,
    sourceId = this.definition.providerDbSourceId || this.provider.id
  ): MODEL_META[] {
    const resolvedId = modelCapabilities.resolveProviderId(sourceId) || sourceId
    const provider = providerDbLoader.getProvider(resolvedId)
    if (!provider || !Array.isArray(provider.models)) {
      return []
    }

    return provider.models.map((model) => ({
      id: model.id,
      name: model.display_name || model.name || model.id,
      group,
      providerId: this.provider.id,
      isCustom: false
    }))
  }

  private async fetchChatGPTModels(): Promise<MODEL_META[]> {
    const accessToken = await getGlobalChatGPTAuth().getAccessToken()
    const { signal, dispose } = this.createModelRequestSignal({
      timeout: this.getModelFetchTimeout()
    })
    try {
      const response = await fetch(`${CHATGPT_API_BASE_URL}/models`, {
        method: 'GET',
        headers: { Accept: 'application/json', Authorization: `Bearer ${accessToken}` },
        redirect: 'error',
        signal
      })
      if (!response.ok) {
        throw new ProviderHttpError(
          `ChatGPT model list request failed with status ${response.status}`,
          response.status
        )
      }
      const payload: unknown = await response.json()
      if (
        !payload ||
        typeof payload !== 'object' ||
        !Array.isArray((payload as { models?: unknown }).models)
      ) {
        throw new Error('Invalid ChatGPT model list JSON response')
      }
      const list = (payload as { models: unknown[] }).models
      const records = list.filter(
        (record): record is Record<string, unknown> =>
          Boolean(record) && typeof record === 'object' && !Array.isArray(record)
      )
      const seen = new Set<string>()
      return records.flatMap((record) => {
        const id = typeof record.slug === 'string' ? record.slug.trim() : ''
        if (
          !id ||
          record.visibility !== 'list' ||
          seen.has(id) ||
          isOpenAIImageGenerationModelId(id)
        ) {
          return []
        }
        seen.add(id)
        const name =
          typeof record.display_name === 'string' && record.display_name.trim()
            ? record.display_name.trim()
            : id
        const contextLength = toPositiveFiniteNumber(record.context_window)
        const description = typeof record.description === 'string' ? record.description.trim() : ''
        const modalities = Array.isArray(record.input_modalities) ? record.input_modalities : null
        const efforts = chatGPTEfforts(record.supported_reasoning_levels)
        return [
          {
            id,
            name,
            group: 'ChatGPT',
            providerId: this.provider.id,
            isCustom: false,
            type: ModelType.Chat,
            functionCall: true,
            ...(description ? { description } : {}),
            ...(contextLength ? { contextLength } : {}),
            ...(modalities ? { vision: modalities.includes('image') } : {}),
            ...(efforts
              ? {
                  reasoning: efforts.some((effort) => effort !== 'none'),
                  reasoningEffortOptions: efforts
                }
              : {})
          } satisfies MODEL_META
        ]
      })
    } finally {
      dispose()
    }
  }

  private mapKimiForCodingModels(): MODEL_META[] {
    const models = this.mapProviderDbModels(this.definition.providerDbGroup || 'Kimi Code')
    const stableModel = models.find((model) => model.id === 'kimi-for-coding')
    return stableModel ? [stableModel] : models
  }

  private async fetchProviderModelsByStrategy(
    strategy: AiSdkModelSourceStrategy
  ): Promise<MODEL_META[]> {
    switch (strategy) {
      case 'config-db':
        return this.fetchConfigDbModels()
      case 'provider-db':
        return this.mapProviderDbModels(this.definition.providerDbGroup || 'default')
      case 'chatgpt':
        return this.fetchChatGPTModels()
      case 'opencode-go':
        return this.fetchOpenCodeGoModels()
      case 'kimi-for-coding':
        return this.mapKimiForCodingModels()
      case 'github': {
        const response = await this.fetchOpenAIModelRecords({
          timeout: this.getModelFetchTimeout()
        })
        return response
          .filter((model) => typeof model.name === 'string')
          .map((model) => ({
            id: model.name as string,
            name: model.name as string,
            group: 'default',
            providerId: this.provider.id,
            isCustom: false,
            description: typeof model.description === 'string' ? model.description : undefined
          }))
      }
      case 'assetfeed': {
        // The catalog also lists an OCR model served only through non-streaming
        // chat completions; it cannot back a chat session, so it is not listed.
        const response = await this.fetchOpenAIModelRecords({
          timeout: this.getModelFetchTimeout()
        })
        return response.flatMap((model): MODEL_META[] => {
          const id = typeof model.id === 'string' ? model.id : ''
          const type = id.includes('embed')
            ? ModelType.Embedding
            : id.includes('rerank')
              ? ModelType.Rerank
              : undefined
          return type
            ? [{ id, name: id, group: type, providerId: this.provider.id, isCustom: false, type }]
            : []
        })
      }
      case 'greenpt': {
        const response = await this.fetchOpenAIModelRecords({
          timeout: this.getModelFetchTimeout()
        })
        const priority = new Map(
          GREENPT_RECOMMENDED_MODEL_IDS.map((modelId, index) => [modelId, index])
        )

        return response
          .filter(
            (model) => typeof model.id === 'string' && !GREENPT_NON_OPENAI_MODEL_IDS.has(model.id)
          )
          .map((model) => {
            const id = model.id as string
            const type = id.includes('embedding')
              ? ModelType.Embedding
              : id.includes('rerank')
                ? ModelType.Rerank
                : ModelType.Chat

            return {
              id,
              name: id,
              group: type === ModelType.Chat ? 'Chat' : type,
              providerId: this.provider.id,
              isCustom: false,
              type,
              ownedBy: typeof model.owned_by === 'string' ? model.owned_by : undefined
            } satisfies MODEL_META
          })
          .sort(
            (a, b) =>
              (priority.get(a.id) ?? Number.MAX_SAFE_INTEGER) -
              (priority.get(b.id) ?? Number.MAX_SAFE_INTEGER)
          )
      }
      case 'together': {
        const response = await this.fetchOpenAIModelRecords({
          timeout: this.getModelFetchTimeout()
        })
        return response
          .filter((model) => model.type === 'chat' || model.type === 'language')
          .map((model) => ({
            id: model.id as string,
            name: model.id as string,
            group: 'default',
            providerId: this.provider.id,
            isCustom: false
          }))
      }
      case 'astraflow': {
        const response = await this.fetchOpenAIModelRecords({
          timeout: this.getModelFetchTimeout()
        })
        const NON_CHAT_PATTERNS = [
          'embedding',
          'reranker',
          'speech',
          'suno-',
          'whisper',
          '-codex',
          'tts-',
          'uploads'
        ]
        return response
          .filter((model) => {
            if (typeof model.id !== 'string') return false
            const lower = model.id.toLowerCase()
            return !NON_CHAT_PATTERNS.some((p) => lower.includes(p))
          })
          .map((model) => ({
            id: model.id as string,
            name: model.id as string,
            group: 'default',
            providerId: this.provider.id,
            isCustom: false
          }))
      }
      case 'openrouter':
      case 'ppio':
      case 'groq':
      case 'tokenflux':
      case '302ai':
        return this.fetchOpenAiDerivedModels(strategy)
      case 'requesty':
        return this.fetchRequestyModels()
      case 'litellm':
        return this.fetchLiteLLMModels()
      case 'rapid-mlx':
        return this.fetchRapidMlxModels()
      case 'openllm':
        return this.fetchOpenLLMModels()
      case 'demonroute':
        return this.fetchDemonRouteModels()
      case 'apimodels': {
        const records = await this.fetchOpenAIModelRecords({
          timeout: this.getModelFetchTimeout()
        })
        const models: MODEL_META[] = []
        for (const model of records) {
          if (typeof model.id !== 'string' || !model.id.trim() || model.modality !== 'chat') {
            continue
          }
          models.push({
            id: model.id,
            name: model.id,
            group: 'default',
            providerId: this.provider.id,
            isCustom: false,
            type: ModelType.Chat,
            ...(typeof model.owned_by === 'string' && model.owned_by.trim().length > 0
              ? { ownedBy: model.owned_by.trim() }
              : {})
          })
        }
        return models
      }
      case 'aiapi-network':
        return this.fetchAiApiNetworkModels()
      case 'haryai':
        return this.fetchHaryAiModels()
      case 'runcrate':
        return this.fetchRuncrateModels()
      case 'topxai':
        return this.fetchTopxAiModels()
      case 'cloudgpu':
        return this.fetchCloudgpuModels()
      case 'obscurify':
        return this.fetchObscurifyModels()
      case 'amuxai':
        return this.fetchAmuxModels()
      case 'genmagic':
        return this.fetchGenMagicModels()
      case 'lazu':
        return this.fetchLazuModels()
      case 'nodecode': {
        // The catalog is public without a key, but rejects invalid Bearer credentials.
        if (!this.provider.apiKey?.trim()) throw new Error('Missing API key')
        const models = await this.fetchCapabilityCatalogModels()
        // The catalog also includes an image generator and a classifier marked as chat.
        return models.filter((model) => model.id === NODECODE_CYBER_MODEL_ID)
      }
      case 'impact-relay':
      case 'uncensoredlabs':
        return this.fetchCapabilityCatalogModels()
      case 'wiro':
        return this.fetchWiroModels()
      case 'apistore':
        return this.fetchApiStoreModels()
      case 'bedrock':
        return this.fetchBedrockModels()
      case 'new-api':
        return this.fetchNewApiModels()
      case 'apimart':
        throw new Error('APIMart model discovery requires ApimartProvider')
      case 'workers-ai':
        throw new Error('Workers AI model discovery requires WorkersAiProvider')
      case 'openai':
      default:
        return this.fetchDefaultOpenAIModels({ timeout: this.getModelFetchTimeout() }).then(
          (models) =>
            this.getRouteStrategy() === 'zenmux'
              ? models.map((model) => ({
                  ...model,
                  group: 'ZenMux'
                }))
              : models
        )
    }
  }

  private async fetchOpenAiDerivedModels(
    strategy: 'openrouter' | 'ppio' | 'groq' | 'tokenflux' | '302ai'
  ): Promise<MODEL_META[]> {
    const response = await this.fetchOpenAIModelRecords({ timeout: this.getModelFetchTimeout() })
    const models: MODEL_META[] = []

    for (const model of response) {
      const modelId = typeof model.id === 'string' ? model.id : ''
      if (!modelId) {
        continue
      }

      if (strategy === 'groq') {
        const status =
          typeof model.status === 'number'
            ? model.status
            : typeof model.active === 'boolean'
              ? model.active
                ? 1
                : 0
              : 1
        if (status === 0 || model.active === false) {
          continue
        }
      }

      // QuickSilver Pro also lists image and speech models, which have no context_length, and
      // System One models, which do not accept chat requests.
      if (
        this.provider.id === 'quicksilverpro' &&
        (!toPositiveFiniteNumber(model.context_length) || /^(?:jev|trio-spark)-/.test(modelId))
      ) {
        continue
      }

      const rawFeatures = model.features
      const hasFeatureFacts = Array.isArray(rawFeatures)
      const features = Array.isArray(rawFeatures)
        ? rawFeatures.filter((item): item is string => typeof item === 'string')
        : []
      const rawSupportedParameters = model.supported_parameters
      const hasSupportedParameterFacts = Array.isArray(rawSupportedParameters)
      const supportedParameters = Array.isArray(rawSupportedParameters)
        ? rawSupportedParameters.filter((item): item is string => typeof item === 'string')
        : []
      const hasInputModalityFacts = Array.isArray(
        (model.architecture as Record<string, unknown>)?.input_modalities
      )
      const inputModalities = hasInputModalityFacts
        ? ((model.architecture as Record<string, unknown>).input_modalities as unknown[]).filter(
            (item): item is string => typeof item === 'string'
          )
        : []

      const contextLength =
        strategy === 'openrouter'
          ? (toPositiveFiniteNumber(model.context_length) ??
            toPositiveFiniteNumber((model.top_provider as Record<string, unknown>)?.context_length))
          : strategy === 'ppio'
            ? toPositiveFiniteNumber(model.context_size)
            : strategy === 'groq'
              ? (toPositiveFiniteNumber(model.context_size) ??
                toPositiveFiniteNumber(model.context_window))
              : strategy === 'tokenflux'
                ? toPositiveFiniteNumber(model.context_length)
                : toPositiveFiniteNumber(model.content_length)

      const maxTokens =
        strategy === 'openrouter'
          ? toPositiveFiniteNumber(
              (model.top_provider as Record<string, unknown>)?.max_completion_tokens
            )
          : strategy === 'ppio'
            ? toPositiveFiniteNumber(model.max_output_tokens)
            : strategy === 'groq'
              ? (toPositiveFiniteNumber(model.max_output_tokens) ??
                toPositiveFiniteNumber(model.max_tokens))
              : strategy === 'tokenflux'
                ? undefined
                : toPositiveFiniteNumber(model.max_completion_tokens)

      const hasFunctionCalling =
        strategy === 'openrouter'
          ? hasSupportedParameterFacts
            ? supportedParameters.includes('tools')
            : undefined
          : strategy === 'ppio'
            ? hasFeatureFacts
              ? features.includes('function-calling')
              : undefined
            : strategy === 'groq'
              ? hasFeatureFacts
                ? features.includes('function-calling')
                : undefined
              : strategy === 'tokenflux'
                ? undefined
                : typeof model.supported_tools === 'boolean'
                  ? model.supported_tools
                  : undefined

      const hasVision =
        strategy === 'openrouter'
          ? hasInputModalityFacts
            ? inputModalities.includes('image')
            : undefined
          : strategy === 'ppio'
            ? hasFeatureFacts
              ? features.includes('vision')
              : undefined
            : strategy === 'groq'
              ? hasFeatureFacts
                ? features.includes('vision')
                : undefined
              : strategy === 'tokenflux'
                ? typeof model.supports_vision === 'boolean'
                  ? model.supports_vision
                  : undefined
                : typeof model.supports_vision === 'boolean'
                  ? model.supports_vision
                  : hasInputModalityFacts
                    ? inputModalities.includes('image')
                    : undefined

      const reasoning =
        strategy === 'openrouter' && hasSupportedParameterFacts
          ? supportedParameters.includes('reasoning') ||
            supportedParameters.includes('include_reasoning')
          : undefined

      // OpenRouter declares only negative evidence: a parameter absent from
      // supported_parameters is unsupported, but presence may be true for
      // just one routed endpoint and must not mark the model as supported.
      const temperatureCapability =
        strategy === 'openrouter' &&
        hasSupportedParameterFacts &&
        !supportedParameters.includes('temperature')
          ? false
          : undefined
      const topPCapability =
        strategy === 'openrouter' &&
        hasSupportedParameterFacts &&
        !supportedParameters.includes('top_p')
          ? false
          : undefined

      models.push({
        id: modelId,
        name:
          strategy === 'ppio' && typeof model.display_name === 'string'
            ? model.display_name
            : strategy === 'groq' && typeof model.display_name === 'string'
              ? model.display_name
              : strategy === 'tokenflux' && typeof model.name === 'string'
                ? model.name
                : strategy === 'openrouter' && typeof model.name === 'string'
                  ? model.name
                  : modelId,
        group: 'default',
        providerId: this.provider.id,
        isCustom: false,
        ...(contextLength !== undefined ? { contextLength } : {}),
        ...(maxTokens !== undefined ? { maxTokens } : {}),
        description:
          typeof model.description === 'string'
            ? model.description
            : strategy === 'groq'
              ? `Groq model ${modelId}`
              : undefined,
        ...(hasVision !== undefined ? { vision: hasVision } : {}),
        ...(hasFunctionCalling !== undefined ? { functionCall: hasFunctionCalling } : {}),
        ...(reasoning !== undefined ? { reasoning } : {}),
        ...(temperatureCapability !== undefined ? { temperatureCapability } : {}),
        ...(topPCapability !== undefined ? { topPCapability } : {})
      })
    }

    return models
  }

  private async fetchRequestyModels(): Promise<MODEL_META[]> {
    const timeout = this.getModelFetchTimeout()
    const catalog = await this.fetchOpenAIModelRecords({ timeout })
    const managedUrl = `${(this.provider.baseUrl || '').replace(/\/+$/, '')}/models/managed`
    const managed = await this.requestProviderJson<unknown>(managedUrl, { method: 'GET' }, timeout)
      .then(toModelRecordArray)
      .catch((error) => {
        console.warn('Error fetching Requesty managed models:', error)
        return []
      })

    const models: MODEL_META[] = []
    const seen = new Set<string>()
    const append = (records: Array<Record<string, unknown>>, group: string) => {
      for (const model of records) {
        const modelId = typeof model.id === 'string' ? model.id : ''
        const api = typeof model.api === 'string' ? model.api : 'chat'
        if (!modelId || seen.has(modelId) || (api !== 'chat' && api !== 'embedding')) {
          continue
        }
        seen.add(modelId)
        const contextLength = toPositiveFiniteNumber(model.context_window)
        const maxTokens = toPositiveFiniteNumber(model.max_output_tokens)
        models.push({
          id: modelId,
          name: modelId,
          group,
          providerId: this.provider.id,
          isCustom: false,
          type: api === 'embedding' ? ModelType.Embedding : ModelType.Chat,
          ...(contextLength !== undefined ? { contextLength } : {}),
          ...(maxTokens !== undefined ? { maxTokens } : {}),
          description: typeof model.description === 'string' ? model.description : undefined,
          ...(typeof model.supports_vision === 'boolean' ? { vision: model.supports_vision } : {}),
          ...(typeof model.supports_tool_calling === 'boolean'
            ? { functionCall: model.supports_tool_calling }
            : {}),
          ...(typeof model.supports_reasoning === 'boolean'
            ? { reasoning: model.supports_reasoning }
            : {})
        })
      }
    }

    append(managed, 'Managed')
    append(catalog, 'default')
    return models
  }

  private getLiteLLMProxyRoot(): string {
    return (this.provider.baseUrl || '').replace(/\/+$/, '').replace(/\/v1$/i, '')
  }

  private async fetchLiteLLMModels(): Promise<MODEL_META[]> {
    const timeout = this.getModelFetchTimeout()
    const infoUrl = `${this.getLiteLLMProxyRoot()}/model/info`
    let records: Array<Record<string, unknown>>
    try {
      records = toModelRecordArray(
        await this.requestProviderJson<unknown>(infoUrl, { method: 'GET' }, timeout)
      )
    } catch (error) {
      if (!(error instanceof ProviderHttpError) || ![401, 403, 404].includes(error.status ?? 0)) {
        throw error
      }
      console.warn('LiteLLM model info unavailable, falling back to /models:', error.status)
      records = []
    }

    if (records.length === 0) {
      const listed = await this.fetchDefaultOpenAIModels({ timeout })
      return listed.filter((model) => !model.id.includes('*'))
    }

    const models = new Map<string, MODEL_META>()
    for (const record of records) {
      const modelId = typeof record.model_name === 'string' ? record.model_name : ''
      const info =
        record.model_info && typeof record.model_info === 'object'
          ? (record.model_info as Record<string, unknown>)
          : {}
      const type = LITELLM_MODE_TYPES[typeof info.mode === 'string' ? info.mode : 'chat']
      if (!modelId || modelId.includes('*') || !type) {
        continue
      }
      const contextLength = toPositiveFiniteNumber(info.max_input_tokens)
      const maxTokens = toPositiveFiniteNumber(info.max_output_tokens)
      const existing = models.get(modelId)
      if (existing) {
        if (contextLength !== undefined) {
          existing.contextLength = Math.min(existing.contextLength ?? contextLength, contextLength)
        }
        if (maxTokens !== undefined) {
          existing.maxTokens = Math.min(existing.maxTokens ?? maxTokens, maxTokens)
        }
        existing.vision = existing.vision === true && info.supports_vision === true
        existing.functionCall =
          existing.functionCall === true && info.supports_function_calling === true
        existing.reasoning = existing.reasoning === true && info.supports_reasoning === true
        continue
      }
      models.set(modelId, {
        id: modelId,
        name: modelId,
        group: toLiteLLMProviderGroup(info.litellm_provider),
        providerId: this.provider.id,
        isCustom: false,
        type,
        ...(contextLength !== undefined ? { contextLength } : {}),
        ...(maxTokens !== undefined ? { maxTokens } : {}),
        ...(typeof info.supports_vision === 'boolean' ? { vision: info.supports_vision } : {}),
        ...(typeof info.supports_function_calling === 'boolean'
          ? { functionCall: info.supports_function_calling }
          : {}),
        ...(typeof info.supports_reasoning === 'boolean'
          ? { reasoning: info.supports_reasoning }
          : {})
      })
    }
    return [...models.values()]
  }

  private async fetchRapidMlxModels(): Promise<MODEL_META[]> {
    const records = await this.fetchOpenAIModelRecords({ timeout: this.getModelFetchTimeout() })
    const models: MODEL_META[] = []
    for (const model of records) {
      if (typeof model.id !== 'string' || !model.id.trim()) continue
      const capabilities = Array.isArray(model.capabilities) ? model.capabilities : []
      if (model.capabilities !== undefined && !capabilities.includes('text')) continue
      const contextLength = toPositiveFiniteNumber(model.max_model_len ?? model.context_window)
      models.push({
        id: model.id,
        name: model.id,
        group: 'default',
        providerId: this.provider.id,
        isCustom: false,
        type: ModelType.Chat,
        ...(contextLength !== undefined ? { contextLength } : {}),
        vision: capabilities.includes('vision'),
        functionCall: capabilities.includes('tools'),
        ...(typeof model.owned_by === 'string' && model.owned_by.trim()
          ? { ownedBy: model.owned_by.trim() }
          : {})
      })
    }
    return models
  }

  private async fetchOpenLLMModels(): Promise<MODEL_META[]> {
    const records = await this.fetchOpenAIModelRecords({ timeout: this.getModelFetchTimeout() })
    const models: MODEL_META[] = []
    for (const model of records) {
      const modelId = typeof model.id === 'string' ? model.id.trim() : ''
      const capabilities = Array.isArray(model.capabilities)
        ? model.capabilities.filter((item): item is string => typeof item === 'string')
        : []
      if (!modelId || !capabilities.includes('chat')) {
        continue
      }
      const contextLength =
        toPositiveFiniteNumber(model.context_window) ??
        toPositiveFiniteNumber(model.max_input_tokens)
      const maxTokens = toPositiveFiniteNumber(model.max_output_tokens)
      const displayName = typeof model.display_name === 'string' ? model.display_name.trim() : ''
      models.push({
        id: modelId,
        name: displayName || modelId,
        group: 'default',
        providerId: this.provider.id,
        isCustom: false,
        type: ModelType.Chat,
        ...(contextLength !== undefined ? { contextLength } : {}),
        ...(maxTokens !== undefined ? { maxTokens } : {}),
        vision: capabilities.includes('vision'),
        functionCall: capabilities.includes('tools'),
        reasoning: capabilities.includes('reasoning'),
        ...(typeof model.owned_by === 'string' && model.owned_by.trim()
          ? { ownedBy: model.owned_by.trim() }
          : {})
      })
    }
    return models
  }

  private async fetchDemonRouteModels(): Promise<MODEL_META[]> {
    const timeout = this.getModelFetchTimeout()
    const catalog = await this.fetchOpenAIModelRecords({ timeout })

    const models: MODEL_META[] = []
    for (const model of catalog) {
      const modelId = typeof model.id === 'string' ? model.id : ''
      if (!modelId) {
        continue
      }
      const contextLength =
        toPositiveFiniteNumber(model.context_length) ?? toPositiveFiniteNumber(model.context_window)
      const maxTokens =
        toPositiveFiniteNumber(model.max_output_tokens) ?? toPositiveFiniteNumber(model.max_tokens)
      models.push({
        id: modelId,
        name: modelId,
        group: 'default',
        providerId: this.provider.id,
        isCustom: false,
        type: ModelType.Chat,
        ...(contextLength !== undefined ? { contextLength } : {}),
        ...(maxTokens !== undefined ? { maxTokens } : {}),
        ...(typeof model.description === 'string' ? { description: model.description } : {})
      })
    }
    return models
  }

  private async fetchRuncrateModels(): Promise<MODEL_META[]> {
    const records = await this.fetchOpenAIModelRecords({ timeout: this.getModelFetchTimeout() })
    const toStrings = (value: unknown): string[] | undefined =>
      Array.isArray(value)
        ? value.filter((item): item is string => typeof item === 'string')
        : undefined

    const models: MODEL_META[] = []
    for (const model of records) {
      const modelId = typeof model.id === 'string' ? model.id.trim() : ''
      const outputModalities = toStrings(model.output_modalities)
      const inputModalities = toStrings(model.input_modalities)
      if (!modelId || !outputModalities?.includes('text') || !inputModalities?.includes('text')) {
        continue
      }
      const features = toStrings(model.supported_features)
      const contextLength = toPositiveFiniteNumber(model.context_length)
      const maxTokens = toPositiveFiniteNumber(model.max_output_length)
      models.push({
        id: modelId,
        name: modelId,
        group: 'default',
        providerId: this.provider.id,
        isCustom: false,
        type: ModelType.Chat,
        ...(contextLength !== undefined ? { contextLength } : {}),
        ...(maxTokens !== undefined ? { maxTokens } : {}),
        ...(features
          ? { functionCall: features.includes('tools'), reasoning: features.includes('reasoning') }
          : {}),
        ...(inputModalities ? { vision: inputModalities.includes('image') } : {}),
        ...(typeof model.owned_by === 'string' && model.owned_by.trim()
          ? { ownedBy: model.owned_by.trim() }
          : {})
      })
    }
    return models
  }

  private async fetchCloudgpuModels(): Promise<MODEL_META[]> {
    const records = await this.fetchOpenAIModelRecords({ timeout: this.getModelFetchTimeout() })
    const models: MODEL_META[] = []
    for (const model of records) {
      const modelId = typeof model.id === 'string' ? model.id.trim() : ''
      if (!modelId || isNonChatCatalogModelId(modelId)) {
        continue
      }
      models.push({
        id: modelId,
        name: modelId,
        group: 'default',
        providerId: this.provider.id,
        isCustom: false,
        type: ModelType.Chat,
        ...(typeof model.owned_by === 'string' && model.owned_by.trim()
          ? { ownedBy: model.owned_by.trim() }
          : {})
      })
    }
    return models
  }

  private async fetchObscurifyModels(): Promise<MODEL_META[]> {
    const records = await this.fetchOpenAIModelRecords({ timeout: this.getModelFetchTimeout() })
    const models: MODEL_META[] = []
    for (const model of records) {
      const modelId = typeof model.id === 'string' ? model.id.trim() : ''
      if (
        !modelId ||
        model.decisions === true ||
        isJevJudgmentModelId(modelId) ||
        isNonChatCatalogModelId(modelId)
      ) {
        continue
      }
      const contextLength = toPositiveFiniteNumber(model.context_length)
      models.push({
        id: modelId,
        name: modelId,
        group: 'default',
        providerId: this.provider.id,
        isCustom: false,
        type: ModelType.Chat,
        ...(contextLength !== undefined ? { contextLength } : {}),
        ...(typeof model.tools === 'boolean' ? { functionCall: model.tools } : {})
      })
    }
    return models
  }

  private async fetchCapabilityCatalogModels(): Promise<MODEL_META[]> {
    if (!this.provider.baseUrl?.trim()) throw new Error('Provider API base URL is required')
    const records = await this.fetchOpenAIModelRecords({ timeout: this.getModelFetchTimeout() })
    const models: MODEL_META[] = []
    for (const model of records) {
      const modelId = typeof model.id === 'string' ? model.id.trim() : ''
      if (!modelId) {
        continue
      }
      const displayName =
        (typeof model.display_name === 'string' && model.display_name.trim()) ||
        (typeof model.name === 'string' && model.name.trim()) ||
        modelId
      const inputModalities = (model.architecture as Record<string, unknown>)?.input_modalities
      const contextLength = toPositiveFiniteNumber(model.context_length)
      const maxTokens = toPositiveFiniteNumber(model.max_output_tokens)
      const capabilities = Array.isArray(model.capabilities)
        ? model.capabilities.filter((item): item is string => typeof item === 'string')
        : undefined
      const rawReasoningEfforts = Array.isArray(model.reasoning_efforts)
        ? model.reasoning_efforts
            .filter((item): item is string => typeof item === 'string')
            .map((effort) => effort.trim().toLowerCase())
            .filter((effort) => effort.length > 0)
        : undefined
      const reasoningEffortOptions =
        rawReasoningEfforts !== undefined
          ? Array.from(new Set(rawReasoningEfforts.filter(isReasoningEffort)))
          : undefined
      const reasoning = rawReasoningEfforts?.length
        ? rawReasoningEfforts.some((effort) => effort !== 'none')
        : capabilities?.includes('reasoning') || (rawReasoningEfforts ? false : undefined)
      models.push({
        id: modelId,
        name: displayName,
        group: 'default',
        providerId: this.provider.id,
        isCustom: false,
        type: ModelType.Chat,
        ...(contextLength !== undefined ? { contextLength } : {}),
        ...(maxTokens !== undefined ? { maxTokens } : {}),
        ...(capabilities || Array.isArray(inputModalities)
          ? {
              vision:
                !!capabilities?.includes('images') ||
                !!capabilities?.includes('vision') ||
                (Array.isArray(inputModalities) && inputModalities.includes('image'))
            }
          : {}),
        ...(capabilities ? { functionCall: capabilities.includes('tools') } : {}),
        ...(reasoning !== undefined ? { reasoning } : {}),
        ...(reasoningEffortOptions && reasoningEffortOptions.length > 0
          ? { reasoningEffortOptions }
          : {}),
        ...(typeof model.description === 'string' && model.description.trim().length > 0
          ? { description: model.description.trim() }
          : {}),
        ...(typeof model.owned_by === 'string' && model.owned_by.trim().length > 0
          ? { ownedBy: model.owned_by.trim() }
          : {})
      })
    }
    return models
  }

  private async fetchWiroModels(): Promise<MODEL_META[]> {
    const records = await this.fetchOpenAIModelRecords({ timeout: this.getModelFetchTimeout() })
    const models: MODEL_META[] = []
    for (const model of records) {
      const modelId = typeof model.id === 'string' ? model.id.trim() : ''
      if (!modelId) {
        continue
      }
      const capabilities =
        model.capabilities && typeof model.capabilities === 'object'
          ? (model.capabilities as Record<string, unknown>)
          : {}
      const inputModalities = Array.isArray(capabilities.input_modalities)
        ? capabilities.input_modalities
        : undefined
      const contextLength = toPositiveFiniteNumber(model.context_length)
      const maxTokens = toPositiveFiniteNumber(model.max_tokens)
      models.push({
        id: modelId,
        name: modelId,
        group: 'default',
        providerId: this.provider.id,
        isCustom: false,
        type: ModelType.Chat,
        ...(contextLength !== undefined ? { contextLength } : {}),
        ...(maxTokens !== undefined ? { maxTokens } : {}),
        ...(inputModalities ? { vision: inputModalities.includes('image') } : {}),
        ...(typeof capabilities.function_tools === 'boolean'
          ? { functionCall: capabilities.function_tools }
          : {}),
        ...(typeof model.owned_by === 'string' && model.owned_by.trim()
          ? { ownedBy: model.owned_by.trim() }
          : {})
      })
    }
    return models
  }

  /**
   * API Store's `/v1/models` catalog mixes chat, image and video models and marks each record
   * with `kind`. Only `kind: 'chat'` records are served on Chat Completions, so only those are
   * listed. Chat records publish the context length and the output limit, which are kept; a value
   * the catalog leaves out is not guessed.
   */
  private async fetchApiStoreModels(): Promise<MODEL_META[]> {
    const records = await this.fetchOpenAIModelRecords({ timeout: this.getModelFetchTimeout() })
    const models: MODEL_META[] = []
    for (const model of records) {
      const modelId = typeof model.id === 'string' ? model.id.trim() : ''
      if (!modelId || model.kind !== 'chat') {
        continue
      }
      const contextLength = toPositiveFiniteNumber(model.context_length)
      const maxTokens = toPositiveFiniteNumber(model.max_output_tokens)
      models.push({
        id: modelId,
        name: modelId,
        group: 'default',
        providerId: this.provider.id,
        isCustom: false,
        type: ModelType.Chat,
        ...(contextLength !== undefined ? { contextLength } : {}),
        ...(maxTokens !== undefined ? { maxTokens } : {}),
        ...(typeof model.owned_by === 'string' && model.owned_by.trim()
          ? { ownedBy: model.owned_by.trim() }
          : {})
      })
    }
    return models
  }

  private async fetchBedrockModels(): Promise<MODEL_META[]> {
    const provider = this.provider as AWS_BEDROCK_PROVIDER
    const credential = provider.credential
    const region = credential?.region || process.env.AWS_REGION
    const useProfile = credential?.authMode === 'profile' && credential?.profile

    if (!useProfile) {
      const accessKeyId = credential?.accessKeyId || process.env.AWS_ACCESS_KEY_ID
      const secretAccessKey = credential?.secretAccessKey || process.env.AWS_SECRET_ACCESS_KEY
      if (!accessKeyId || !secretAccessKey || !region) {
        return this.mapConfigDbModels(this.definition.providerDbSourceId).filter((model) =>
          model.id.startsWith('anthropic.')
        )
      }
    }

    if (!region) {
      return this.mapConfigDbModels(this.definition.providerDbSourceId).filter((model) =>
        model.id.startsWith('anthropic.')
      )
    }

    try {
      const [{ BedrockClient, ListFoundationModelsCommand }, { fromNodeProviderChain }] =
        await Promise.all([
          import('@aws-sdk/client-bedrock'),
          import('@aws-sdk/credential-providers')
        ])
      const clientConfig: Record<string, unknown> = { region }
      if (useProfile) {
        clientConfig.credentials = fromNodeProviderChain({ profile: credential.profile })
      } else {
        clientConfig.credentials = {
          accessKeyId: credential?.accessKeyId || process.env.AWS_ACCESS_KEY_ID,
          secretAccessKey: credential?.secretAccessKey || process.env.AWS_SECRET_ACCESS_KEY
        }
      }
      const client = new BedrockClient(clientConfig as any)
      const response = await client.send(new ListFoundationModelsCommand({}))
      return (
        response.modelSummaries
          ?.filter(
            (model) => model.modelId && /^anthropic\.claude-[a-z0-9-]+(:\d+)$/g.test(model.modelId)
          )
          ?.filter((model) => model.modelLifecycle?.status === 'ACTIVE')
          ?.filter(
            (model) => model.inferenceTypesSupported && model.inferenceTypesSupported.length > 0
          )
          .map((model) => ({
            id: model.inferenceTypesSupported?.includes('ON_DEMAND')
              ? model.modelId!
              : `${region.split('-')[0]}.${model.modelId}`,
            name: model.modelId?.replace('anthropic.', '') || '<Unknown>',
            providerId: this.provider.id,
            group: `AWS Bedrock Claude - ${
              model.modelId?.includes('opus')
                ? 'opus'
                : model.modelId?.includes('sonnet')
                  ? 'sonnet'
                  : model.modelId?.includes('haiku')
                    ? 'haiku'
                    : 'other'
            }`,
            isCustom: false
          })) || []
      )
    } catch (error) {
      console.error('获取AWS Bedrock Anthropic模型列表出错:', error)
      return this.mapConfigDbModels(this.definition.providerDbSourceId).filter((model) =>
        model.id.startsWith('anthropic.')
      )
    }
  }

  private async fetchOpenCodeGoModels(): Promise<MODEL_META[]> {
    const records = await this.fetchOpenAIModelRecords({ timeout: this.getModelFetchTimeout() })

    return records
      .filter((model): model is Record<string, unknown> & { id: string } => {
        return typeof model.id === 'string' && model.id.trim().length > 0
      })
      .map((model) => {
        const modelId = model.id.trim()
        const isAnthropicModel = isOpenCodeGoAnthropicRoute(this.provider.id, modelId)
        const endpointType = isAnthropicModel ? 'anthropic' : 'openai'

        return {
          id: modelId,
          name: modelId,
          group: isAnthropicModel ? 'Messages' : 'Chat Completions',
          providerId: this.provider.id,
          isCustom: false,
          endpointType,
          supportedEndpointTypes: [endpointType],
          ownedBy: typeof model.owned_by === 'string' ? model.owned_by : 'opencode',
          type: ModelType.Chat
        } satisfies MODEL_META
      })
  }

  // The list also holds image, video and audio models, which need other endpoints.
  private async fetchHaryAiModels(): Promise<MODEL_META[]> {
    const records = await this.fetchOpenAIModelRecords({ timeout: this.getModelFetchTimeout() })
    const models: MODEL_META[] = []
    for (const model of records) {
      if (typeof model.id !== 'string' || !model.id.trim() || model.model_type !== 'text') {
        continue
      }
      const contextLength = toPositiveFiniteNumber(model.contextTokens)
      models.push({
        id: model.id,
        name:
          typeof model.display_name === 'string' && model.display_name.trim()
            ? model.display_name.trim()
            : model.id,
        group: 'default',
        providerId: this.provider.id,
        isCustom: false,
        type: ModelType.Chat,
        ...(contextLength !== undefined ? { contextLength } : {}),
        ...(typeof model.readsImages === 'boolean' ? { vision: model.readsImages } : {})
      })
    }
    return models
  }

  private async fetchAiApiNetworkModels(): Promise<MODEL_META[]> {
    const records = await this.fetchOpenAIModelRecords({ timeout: this.getModelFetchTimeout() })
    const models: MODEL_META[] = []
    for (const model of records) {
      const modelId = typeof model.id === 'string' ? model.id.trim() : ''
      const type = AIAPI_NETWORK_MODEL_TYPES.get(model.type)
      // Image models ending in -edit only change an existing picture.
      if (!modelId || !type || (type === ModelType.ImageGeneration && modelId.endsWith('-edit'))) {
        continue
      }
      const contextLength = toPositiveFiniteNumber(model.context_length)
      const maxTokens = toPositiveFiniteNumber(model.max_output_tokens)
      const features =
        type !== ModelType.Chat ? [] : Array.isArray(model.features) ? model.features : undefined
      models.push({
        id: modelId,
        name: typeof model.name === 'string' && model.name.trim() ? model.name.trim() : modelId,
        group: 'default',
        providerId: this.provider.id,
        isCustom: false,
        type,
        ...(contextLength !== undefined ? { contextLength } : {}),
        ...(maxTokens !== undefined ? { maxTokens } : {}),
        ...(features
          ? {
              vision: features.includes('vision'),
              functionCall: features.includes('tools'),
              reasoning: features.includes('reasoning')
            }
          : {}),
        ...(typeof model.owned_by === 'string' && model.owned_by.trim().length > 0
          ? { ownedBy: model.owned_by.trim() }
          : {})
      })
    }
    return models
  }

  private async fetchAmuxModels(): Promise<MODEL_META[]> {
    const records = await this.fetchOpenAIModelRecords({ timeout: this.getModelFetchTimeout() })
    const models: MODEL_META[] = []
    for (const model of records) {
      const modelId = typeof model.id === 'string' ? model.id.trim() : ''
      if (!modelId) {
        continue
      }
      const modelType = typeof model.model_type === 'string' ? model.model_type.trim() : ''
      const protocols = Array.isArray(model.protocols)
        ? model.protocols.filter((item): item is string => typeof item === 'string')
        : undefined
      let type: ModelType
      if (modelType === 'chat') {
        if (protocols && !protocols.includes('openai_chat')) {
          continue
        }
        type = ModelType.Chat
      } else if (modelType === 'embedding') {
        if (protocols && !protocols.includes('openai_embeddings')) {
          continue
        }
        type = ModelType.Embedding
      } else {
        continue
      }
      const displayName =
        typeof model.display_name === 'string' && model.display_name.trim().length > 0
          ? model.display_name.trim()
          : modelId
      const contextLength = toPositiveFiniteNumber(model.context_length)
      const maxTokens = toPositiveFiniteNumber(model.max_output)
      const capabilities =
        type === ModelType.Chat &&
        model.capabilities &&
        typeof model.capabilities === 'object' &&
        !Array.isArray(model.capabilities)
          ? (model.capabilities as Record<string, unknown>)
          : undefined
      models.push({
        id: modelId,
        name: displayName,
        group: 'default',
        providerId: this.provider.id,
        isCustom: false,
        type,
        ...(contextLength !== undefined ? { contextLength } : {}),
        ...(maxTokens !== undefined ? { maxTokens } : {}),
        ...(typeof capabilities?.vision === 'boolean' ? { vision: capabilities.vision } : {}),
        ...(typeof capabilities?.tools === 'boolean' ? { functionCall: capabilities.tools } : {}),
        ...(typeof capabilities?.reasoning === 'boolean'
          ? { reasoning: capabilities.reasoning }
          : {}),
        ...(typeof model.owned_by === 'string' && model.owned_by.trim().length > 0
          ? { ownedBy: model.owned_by.trim() }
          : {})
      })
    }
    return models
  }

  private async fetchGenMagicModels(): Promise<MODEL_META[]> {
    const baseUrl = (this.provider.baseUrl || 'https://www.genmagic.co/api/v1').replace(/\/+$/, '')
    const catalog = await this.requestProviderJson<{
      data?: Array<{
        id?: string
        name?: string
        owned_by?: string
        category?: string
        context_length?: number
        max_output_tokens?: number
        capabilities?: { vision?: boolean; tools?: boolean; reasoning?: boolean }
      }>
    }>(`${baseUrl}/models?category=text`, { method: 'GET' }, this.getModelFetchTimeout())
    if (!Array.isArray(catalog?.data)) throw new Error('Invalid GenMagic model catalog')
    const models: MODEL_META[] = []
    for (const model of catalog.data) {
      if (!model?.id || typeof model.id !== 'string') continue
      if (model.category && model.category !== 'text') continue
      models.push({
        id: model.id,
        name: model.name || model.id,
        group: 'default',
        providerId: this.provider.id,
        isCustom: false,
        ...(typeof model.owned_by === 'string' && model.owned_by.trim().length > 0
          ? { ownedBy: model.owned_by.trim() }
          : {}),
        type: ModelType.Chat,
        ...(Number.isFinite(model.context_length) ? { contextLength: model.context_length } : {}),
        ...(Number.isFinite(model.max_output_tokens) ? { maxTokens: model.max_output_tokens } : {}),
        ...(typeof model.capabilities?.vision === 'boolean'
          ? { vision: model.capabilities.vision }
          : {}),
        ...(typeof model.capabilities?.tools === 'boolean'
          ? { functionCall: model.capabilities.tools }
          : {}),
        ...(typeof model.capabilities?.reasoning === 'boolean'
          ? { reasoning: model.capabilities.reasoning }
          : {})
      })
    }
    return models
  }

  private async fetchTopxAiModels(): Promise<MODEL_META[]> {
    const timeout = this.getModelFetchTimeout()
    const available = await this.fetchDefaultOpenAIModels({ timeout })
    if (available.length === 0) return []

    // /v1/models is scoped to the key. The public catalog identifies Chat Completions support.
    const { baseUrl } = this.getRuntimeProvider({ providerKind: this.definition.runtimeKind })
    const base = baseUrl.replace(/\/+$/, '').replace(/\/v1$/, '')
    const response = await this.fetchProvider(`${base}/api/pricing`, {
      signal: AbortSignal.timeout(timeout)
    })
    if (!response.ok) throw new Error(`TopxAI catalog request failed (${response.status})`)
    const catalog = await response.json()
    if (!Array.isArray(catalog?.topx_models)) throw new Error('Invalid TopxAI model catalog')

    const byId = new Map(available.map((model) => [model.id, model]))
    const models: MODEL_META[] = []
    for (const entry of catalog.topx_models) {
      if (
        entry?.kind !== 'text' ||
        !Array.isArray(entry.supported_endpoint_types) ||
        !entry.supported_endpoint_types.includes('openai')
      ) {
        continue
      }
      const model = byId.get(entry.model_name)
      if (!model) continue
      const contextLength = toPositiveFiniteNumber(entry.context_window)
      const maxTokens = toPositiveFiniteNumber(entry.max_output)
      models.push({
        ...model,
        type: ModelType.Chat,
        name:
          typeof entry.display_name === 'string' && entry.display_name.trim()
            ? entry.display_name.trim()
            : model.name,
        ...(contextLength !== undefined ? { contextLength } : {}),
        ...(maxTokens !== undefined ? { maxTokens } : {}),
        ...(typeof entry.capabilities?.vision === 'boolean'
          ? { vision: entry.capabilities.vision }
          : {})
      })
    }
    return models
  }

  private async fetchLazuModels(): Promise<MODEL_META[]> {
    const baseUrl = (this.provider.baseUrl || 'https://api.lazu.ai/v1').replace(/\/+$/, '')
    const catalog = await this.requestProviderJson<{
      data?: Array<{
        id: string
        owned_by?: string
        supported_endpoint_types?: string[]
        modality?: { output?: string[] }
      }>
    }>(
      baseUrl.replace(/\/v1$/, '') + '/api/models/catalog',
      { method: 'GET' },
      this.getModelFetchTimeout()
    )
    if (!Array.isArray(catalog?.data)) throw new Error('Invalid Lazu model catalog')
    const models: MODEL_META[] = []
    for (const model of catalog.data) {
      if (
        !model?.id ||
        typeof model.id !== 'string' ||
        !Array.isArray(model.supported_endpoint_types)
      )
        continue
      const endpoints = model.supported_endpoint_types
      const embedding = endpoints.includes('embeddings')
      if (!embedding && !(endpoints.includes('openai') && model.modality?.output?.includes('text')))
        continue
      models.push({
        id: model.id,
        name: model.id,
        group: 'default',
        providerId: this.provider.id,
        isCustom: false,
        ownedBy: model.owned_by,
        type: embedding ? ModelType.Embedding : ModelType.Chat
      })
    }
    return models
  }

  private async fetchNewApiModels(): Promise<MODEL_META[]> {
    type NewApiModelRecord = {
      id?: unknown
      name?: unknown
      owned_by?: unknown
      description?: unknown
      type?: unknown
      supported_endpoint_types?: unknown
      context_length?: unknown
      contextLength?: unknown
      input_token_limit?: unknown
      max_input_tokens?: unknown
      max_tokens?: unknown
      max_output_tokens?: unknown
      output_token_limit?: unknown
    }

    type NewApiModelsResponse = {
      data?: NewApiModelRecord[]
    }

    const baseUrl = normalizeNewApiOpenAIBaseUrl(this.provider)
    const payload = await this.requestProviderJson<NewApiModelsResponse>(
      `${baseUrl}/models`,
      {
        method: 'GET',
        headers: {
          Authorization: `Bearer ${this.provider.apiKey}`,
          'Content-Type': 'application/json',
          ...this.defaultHeaders
        }
      },
      this.getModelFetchTimeout()
    )
    const rawModels = Array.isArray(payload.data) ? payload.data : []

    const models = rawModels
      .filter((rawModel): rawModel is NewApiModelRecord & { id: string } => {
        return typeof rawModel.id === 'string' && rawModel.id.trim().length > 0
      })
      .map((rawModel) => {
        const ownedBy =
          typeof rawModel.owned_by === 'string' && rawModel.owned_by.trim().length > 0
            ? rawModel.owned_by.trim()
            : undefined
        const supportedEndpointTypeValue = rawModel.supported_endpoint_types
        const hasSupportedEndpointTypes = Array.isArray(supportedEndpointTypeValue)
        const rawSupportedEndpointTypes = hasSupportedEndpointTypes
          ? supportedEndpointTypeValue.filter(isNewApiEndpointType)
          : []

        const normalizedRawType =
          typeof rawModel.type === 'string' ? rawModel.type.trim().toLowerCase() : ''
        const type = resolveNewApiModelTypeFromMetadata(
          rawSupportedEndpointTypes,
          rawModel.id,
          normalizedRawType
        )
        const supportedEndpointTypes = rawSupportedEndpointTypes
        const contextLengthCandidate =
          toPositiveFiniteNumber(rawModel.context_length) ??
          toPositiveFiniteNumber(rawModel.contextLength) ??
          toPositiveFiniteNumber(rawModel.input_token_limit) ??
          toPositiveFiniteNumber(rawModel.max_input_tokens)

        const maxTokensCandidate =
          toPositiveFiniteNumber(rawModel.max_tokens) ??
          toPositiveFiniteNumber(rawModel.max_output_tokens) ??
          toPositiveFiniteNumber(rawModel.output_token_limit)

        const capabilityFamilyHint = resolveCapabilityFamilyHint(rawModel.id, ownedBy)
        const defaultEndpointType = resolveNewApiEndpointTypeFromRoute(
          {
            supportedEndpointTypes,
            type,
            ownedBy,
            capabilityFamilyHint
          },
          rawModel.id
        )
        return {
          id: rawModel.id,
          name: typeof rawModel.name === 'string' ? rawModel.name : rawModel.id,
          group: ownedBy ?? 'default',
          providerId: this.provider.id,
          isCustom: false,
          ...(hasSupportedEndpointTypes ? { supportedEndpointTypes } : {}),
          endpointType: defaultEndpointType,
          ownedBy,
          ...(typeof rawModel.description === 'string'
            ? { description: rawModel.description }
            : {}),
          ...(type ? { type } : {}),
          ...(contextLengthCandidate !== undefined
            ? { contextLength: contextLengthCandidate }
            : {}),
          ...(maxTokensCandidate !== undefined ? { maxTokens: maxTokensCandidate } : {})
        } satisfies MODEL_META
      })

    return models
  }

  protected async fetchProviderModels(): Promise<MODEL_META[]> {
    return this.fetchProviderModelsByStrategy(this.definition.modelSource)
  }

  public onProxyResolved(): void {}

  private resolveKeyStatusStrategy(): AiSdkKeyStatusStrategy {
    return this.definition.keyStatusStrategy ?? 'none'
  }

  private async requestTokenDanceAccount<T>(path: 'key' | 'user/balance'): Promise<T> {
    const credentialError = this.validateCredentials('api-key')
    if (credentialError) throw new Error(credentialError)

    // A custom gateway may use credentials that must never reach the public portal.
    const { baseUrl } = this.getRuntimeProvider({ providerKind: this.definition.runtimeKind })
    if (baseUrl.replace(/\/+$/, '') !== this.definition.defaultBaseUrl) {
      throw new Error('TokenDance account checks require the official gateway')
    }
    try {
      return await this.requestProviderJson<T>(
        `https://tokendance.space/portal/api/v1/${path}`,
        { method: 'GET', redirect: 'error' },
        this.getModelFetchTimeout()
      )
    } catch (error) {
      const status = error instanceof ProviderHttpError ? error.status : undefined
      throw new Error(
        status
          ? `TokenDance account request failed (HTTP ${status})`
          : 'TokenDance account request failed'
      )
    }
  }

  public async getKeyStatus(): Promise<KeyStatus | null> {
    switch (this.resolveKeyStatusStrategy()) {
      case 'openrouter': {
        const response = await this.fetchProvider('https://openrouter.ai/api/v1/key', {
          method: 'GET',
          headers: {
            Authorization: `Bearer ${this.provider.apiKey}`,
            'Content-Type': 'application/json'
          }
        })
        if (response.status !== 200) {
          const errorText = await response.text()
          throw new Error(
            `OpenRouter API key check failed: ${response.status} ${response.statusText} - ${errorText}`
          )
        }
        const payload = (await response.json()) as {
          data: {
            usage: number
            limit_remaining: number | null
          }
        }
        const keyStatus: KeyStatus = {
          usage: '$' + payload.data.usage
        }
        if (payload.data.limit_remaining !== null) {
          keyStatus.limit_remaining = '$' + payload.data.limit_remaining
          keyStatus.remainNum = payload.data.limit_remaining
        }
        return keyStatus
      }
      case 'litellm': {
        if (!this.provider.apiKey) return null
        const { signal, dispose } = this.createModelRequestSignal({
          timeout: this.getModelFetchTimeout()
        })
        try {
          const response = await this.fetchProvider(`${this.getLiteLLMProxyRoot()}/key/info`, {
            method: 'GET',
            headers: { Authorization: `Bearer ${this.provider.apiKey}` },
            signal
          })
          if (response.status === 404) return null
          if (!response.ok) {
            const errorText = await response.text()
            throw new Error(
              `LiteLLM key check failed: ${response.status} ${response.statusText} - ${errorText}`
            )
          }
          const payload = (await response.json()) as {
            info?: { spend?: number | null; max_budget?: number | null }
          }
          const usd = (value: number) => `$${value.toFixed(Math.abs(value) < 0.01 ? 6 : 2)}`
          const spend = Number(payload.info?.spend ?? 0)
          const keyStatus: KeyStatus = { usage: usd(spend) }
          const budget = payload.info?.max_budget
          if (typeof budget === 'number') {
            const remaining = budget - spend
            keyStatus.limit_remaining = usd(remaining)
            keyStatus.remainNum = remaining
          }
          return keyStatus
        } finally {
          dispose()
        }
      }
      case 'deepseek': {
        const response = await this.fetchProvider('https://api.deepseek.com/user/balance', {
          method: 'GET',
          headers: {
            Accept: 'application/json',
            Authorization: `Bearer ${this.provider.apiKey}`
          }
        })
        if (!response.ok) {
          const errorText = await response.text()
          throw new Error(
            `DeepSeek API key check failed: ${response.status} ${response.statusText} - ${errorText}`
          )
        }
        const payload = (await response.json()) as {
          is_available: boolean
          balance_infos: Array<{ currency: string; total_balance: string }>
        }
        if (!payload.is_available) {
          throw new Error('DeepSeek API key is not available')
        }
        const balanceInfo =
          payload.balance_infos.find((info) => info.currency === 'CNY') ||
          payload.balance_infos.find((info) => info.currency === 'USD') ||
          payload.balance_infos[0]
        if (!balanceInfo) {
          throw new Error('No balance information available')
        }
        const totalBalance = Number.parseFloat(balanceInfo.total_balance)
        const currencySymbol = balanceInfo.currency === 'USD' ? '$' : '¥'
        return {
          limit_remaining: `${currencySymbol}${totalBalance}`,
          remainNum: totalBalance
        }
      }
      case 'ppio': {
        const response = await this.fetchProvider('https://api.ppinfra.com/v3/user', {
          method: 'GET',
          headers: {
            Authorization: this.provider.apiKey,
            'Content-Type': 'application/json'
          }
        })
        if (!response.ok) {
          const errorText = await response.text()
          throw new Error(
            `PPIO API key check failed: ${response.status} ${response.statusText} - ${errorText}`
          )
        }
        const payload = (await response.json()) as { credit_balance: number }
        return {
          limit_remaining: '¥' + payload.credit_balance / 10000,
          remainNum: payload.credit_balance
        }
      }
      case 'tokenflux': {
        const baseUrl = this.normalizeOpenAIBaseUrl(
          this.provider.baseUrl?.trim() || 'https://tokenflux.ai/v1'
        )
        const response = await this.fetchProvider(`${baseUrl}/models`, {
          method: 'GET',
          headers: {
            Authorization: `Bearer ${this.provider.apiKey}`,
            'Content-Type': 'application/json'
          }
        })
        if (!response.ok) {
          const errorText = await response.text()
          throw new Error(
            `TokenFlux API key check failed: ${response.status} ${response.statusText} - ${errorText}`
          )
        }
        return {
          limit_remaining: 'Available',
          remainNum: undefined
        }
      }
      case '302ai': {
        const response = await this.fetchProvider('https://api.302.ai/dashboard/balance', {
          method: 'GET',
          headers: {
            Authorization: `Bearer ${this.provider.apiKey}`,
            'Content-Type': 'application/json'
          }
        })
        if (!response.ok) {
          const errorText = await response.text()
          throw new Error(
            `302AI API key check failed: ${response.status} ${response.statusText} - ${errorText}`
          )
        }
        const payload = (await response.json()) as { data: { balance: string } }
        return {
          limit_remaining: `$${payload.data.balance}`,
          remainNum: Number.parseFloat(payload.data.balance)
        }
      }
      case 'cherryin': {
        const baseUrl = (this.provider.baseUrl || 'https://open.cherryin.ai/v1').replace(/\/$/, '')
        const usageResponse = await this.fetchProvider(`${baseUrl}/dashboard/billing/usage`, {
          method: 'GET',
          headers: {
            Authorization: `Bearer ${this.provider.apiKey}`,
            'Content-Type': 'application/json'
          }
        })
        if (!usageResponse.ok) {
          const errorText = await usageResponse.text()
          throw new Error(
            `CherryIn usage check failed: ${usageResponse.status} ${usageResponse.statusText} - ${errorText}`
          )
        }
        const usageData = (await usageResponse.json()) as { total_usage: number }
        const usageUsd = Number.isFinite(Number(usageData.total_usage))
          ? Number(usageData.total_usage) / 100
          : 0
        return {
          usage: `$${usageUsd.toFixed(2)}`
        }
      }
      case 'tokendance': {
        const result = await this.requestTokenDanceAccount<{ balance?: { balance?: number } }>(
          'user/balance'
        )
        const amount = result?.balance?.balance
        if (typeof amount !== 'number' || !Number.isSafeInteger(amount)) {
          throw new Error('Invalid TokenDance account balance')
        }
        // This is the account balance in micro-yuan, independent of per-key limits.
        return { limit_remaining: `¥${amount / 1_000_000}` }
      }
      case 'gutsverse': {
        const credentialError = this.validateCredentials('api-key')
        if (credentialError) throw new Error(credentialError)

        const { baseUrl } = this.getRuntimeProvider({ providerKind: this.definition.runtimeKind })
        await this.requestProviderJson(
          `${baseUrl.replace(/\/+$/, '')}/key`,
          { method: 'GET' },
          this.getModelFetchTimeout()
        )
        return {}
      }
      case 'aiapi-network': {
        const credentialError = this.validateCredentials('api-key')
        if (credentialError) throw new Error(credentialError)

        const { baseUrl } = this.getRuntimeProvider({ providerKind: this.definition.runtimeKind })
        try {
          const credits = await this.requestProviderJson<{
            balance_usd?: unknown
            spent_this_month_usd?: unknown
          } | null>(
            `${baseUrl.replace(/\/+$/, '')}/credits`,
            { method: 'GET' },
            this.getModelFetchTimeout()
          )
          if (
            typeof credits?.balance_usd !== 'number' ||
            typeof credits.spent_this_month_usd !== 'number'
          ) {
            throw new Error('Invalid AI API (aiapi.network) balance response')
          }
          return {
            usage: `$${credits.spent_this_month_usd.toFixed(2)}`,
            limit_remaining: `$${credits.balance_usd.toFixed(2)}`,
            remainNum: credits.balance_usd
          }
        } catch (error) {
          // Sub-keys cannot read the balance (403), and a custom gateway may not offer it (404).
          if (
            error instanceof ProviderHttpError &&
            (error.status === 403 || error.status === 404)
          ) {
            return null
          }
          throw error
        }
      }
      case 'amuxai': {
        const credentialError = this.validateCredentials('api-key')
        if (credentialError) throw new Error(credentialError)

        const { baseUrl } = this.getRuntimeProvider({ providerKind: this.definition.runtimeKind })
        const usage = await this.requestProviderJson<{
          isValid?: unknown
          remaining?: unknown
          balance?: unknown
        } | null>(
          `${baseUrl.replace(/\/+$/, '')}/usage`,
          { method: 'GET' },
          this.getModelFetchTimeout()
        )
        if (!usage || usage.isValid !== true) {
          throw new Error('Invalid Amux AI usage response')
        }
        const remaining =
          typeof usage.remaining === 'number' && Number.isFinite(usage.remaining)
            ? usage.remaining
            : typeof usage.balance === 'number' && Number.isFinite(usage.balance)
              ? usage.balance
              : undefined
        // Valid keys can still have $0 balance (e.g. free-tier models or top-up later),
        // and non-admin org keys omit balance while returning isValid: true.
        return {
          limit_remaining: remaining !== undefined ? `$${remaining.toFixed(2)}` : 'Available'
        }
      }
      case 'genmagic': {
        const credentialError = this.validateCredentials('api-key')
        if (credentialError) throw new Error(credentialError)

        const baseUrl = (this.provider.baseUrl || 'https://www.genmagic.co/api/v1').replace(
          /\/+$/,
          ''
        )
        const usage = await this.requestProviderJson<{
          balance_usd?: number
          spent_usd?: number
        } | null>(`${baseUrl}/usage`, { method: 'GET' }, this.getModelFetchTimeout())
        if (!usage || !Number.isFinite(usage.balance_usd)) {
          throw new Error('Invalid GenMagic usage response')
        }
        // GenMagic can top up the balance before a request, including from zero.
        return {
          limit_remaining: `$${Number(usage.balance_usd).toFixed(2)}`,
          ...(Number.isFinite(usage.spent_usd)
            ? { usage: `$${Number(usage.spent_usd).toFixed(2)}` }
            : {})
        }
      }
      case 'uberllm': {
        const credentialError = this.validateCredentials('api-key')
        if (credentialError) throw new Error(credentialError)

        const baseUrl = this.provider.baseUrl.replace(/\/+$/, '')
        const balance = await this.requestProviderJson<{ available_usd: number } | null>(
          `${baseUrl}/balance`,
          { method: 'GET' },
          this.getModelFetchTimeout()
        )
        if (!balance || !Number.isFinite(balance.available_usd)) {
          throw new Error('Invalid MartLLM balance response')
        }
        return { limit_remaining: `$${balance.available_usd}` }
      }
      case 'modelscope': {
        const response = await this.fetchOpenAIModelRecords({ timeout: 10000 })
        return {
          limit_remaining: 'Available',
          remainNum: response.length
        }
      }
      case 'none':
      default:
        return null
    }
  }

  private validateCredentials(strategy: AiSdkCredentialStrategy): string | null {
    switch (strategy) {
      case 'api-key':
        if (shouldUseXaiGrokOAuthFetch(this.provider)) {
          if (this.provider.apiKey || getGlobalXaiGrokAuth().isAuthenticated()) {
            return null
          }
          return 'Missing API key or xAI Grok OAuth sign-in'
        }
        return this.provider.apiKey ? null : 'Missing API key'
      case 'anthropic':
        return this.provider.apiKey || process.env.ANTHROPIC_API_KEY ? null : 'Missing API key'
      case 'vertex': {
        const provider = this.provider as VERTEX_PROVIDER
        return provider.projectId &&
          provider.location &&
          (provider.apiKey || (provider.accountClientEmail && provider.accountPrivateKey))
          ? null
          : 'projectId, location, and API credentials are required for Vertex AI'
      }
      case 'bedrock': {
        const provider = this.provider as AWS_BEDROCK_PROVIDER
        const credential = provider.credential
        const region = credential?.region || process.env.AWS_REGION

        if (credential?.authMode === 'profile') {
          return credential.profile && region ? null : 'Missing AWS profile name or region'
        }

        const accessKeyId = credential?.accessKeyId || process.env.AWS_ACCESS_KEY_ID
        const secretAccessKey = credential?.secretAccessKey || process.env.AWS_SECRET_ACCESS_KEY
        return accessKeyId && secretAccessKey && region ? null : 'Missing AWS Bedrock credentials'
      }
      case 'none':
      default:
        return null
    }
  }

  public async check(): Promise<{ isOk: boolean; errorMsg: string | null }> {
    switch (this.definition.checkStrategy) {
      case 'tokendance-key': {
        // The gateway's model list is public and cannot validate credentials.
        try {
          const key = await this.requestTokenDanceAccount<{ effective_rpm?: number }>('key')
          if (typeof key?.effective_rpm !== 'number') {
            return { isOk: false, errorMsg: 'Invalid TokenDance key response' }
          }
          return { isOk: true, errorMsg: null }
        } catch (error) {
          return { isOk: false, errorMsg: toErrorMessage(error, 'TokenDance key check failed') }
        }
      }
      case 'embed-probe': {
        const credentialError = this.validateCredentials('api-key')
        if (credentialError) return { isOk: false, errorMsg: credentialError }
        const { baseUrl } = this.getRuntimeProvider({ providerKind: this.definition.runtimeKind })
        // Only the fixed credential probe runs here. User text goes through native embeddings.
        const dimensions = 256
        try {
          const response = await this.requestProviderJson<{ data?: { embedding?: unknown }[] }>(
            `${baseUrl.replace(/\/+$/, '')}/embeddings`,
            {
              method: 'POST',
              body: JSON.stringify({
                model: this.definition.checkModelId,
                input: ['ping'],
                input_type: 'query',
                dimensions
              })
            },
            this.getModelFetchTimeout()
          )
          const vector = response?.data?.[0]?.embedding
          if (
            response?.data?.length !== 1 ||
            !Array.isArray(vector) ||
            vector.length !== dimensions ||
            !vector.every(Number.isFinite)
          ) {
            return { isOk: false, errorMsg: 'Invalid embedding response' }
          }
          return { isOk: true, errorMsg: null }
        } catch (error) {
          const status = error instanceof ProviderHttpError ? error.status : undefined
          return {
            isOk: false,
            errorMsg:
              status === 401 || status === 403
                ? `Authentication failed (HTTP ${status}): check the API key`
                : status
                  ? `Provider check failed (HTTP ${status})`
                  : 'Provider check failed'
          }
        }
      }
      case 'key-status':
        try {
          const keyStatus = await this.getKeyStatus()
          if (keyStatus?.remainNum !== undefined && keyStatus.remainNum <= 0) {
            return {
              isOk: false,
              errorMsg: `API key quota exhausted. Remaining: ${keyStatus.limit_remaining}`
            }
          }
          return { isOk: true, errorMsg: null }
        } catch (error) {
          return {
            isOk: false,
            errorMsg: toErrorMessage(error, 'Provider check failed')
          }
        }
      case 'generate-text':
      case 'vertex-credentials':
        return {
          isOk: false,
          errorMsg:
            this.validateCredentials(this.definition.credentialStrategy ?? 'none') ??
            'Use the native model connection test for this provider'
        }
      case 'fetch-models':
      default:
        try {
          await this.fetchProviderModels()
          return { isOk: true, errorMsg: null }
        } catch (error) {
          return {
            isOk: false,
            errorMsg: toErrorMessage(error, 'Provider check failed')
          }
        }
    }
  }
}
