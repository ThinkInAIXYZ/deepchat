import type { ProviderSettingsPort } from '@/provider/settings'
import logger from '@shared/logger'
import type { KeyStatus, LLM_PROVIDER, MODEL_META, ModelConfig } from '@shared/types/provider'
import { DeviceService } from '../device'
import type { ProviderLocalePort } from './ports'
import { buildProviderTraceHeaders, fetchWithProviderHeaders } from './providerHeaders'
import { resolveRequestTraceContext, type ProviderRequestTracePayload } from './requestTrace'

export interface ProviderGenerateTextOptions {
  signal?: AbortSignal
}

export abstract class BaseLLMProvider {
  protected static readonly DEFAULT_MODEL_FETCH_TIMEOUT = 12000

  protected provider: LLM_PROVIDER
  protected models: MODEL_META[] = []
  protected customModels: MODEL_META[] = []
  protected isInitialized: boolean = false
  protected providerSettings: ProviderSettingsPort
  private modelFetchPromise: Promise<MODEL_META[]> | null = null

  protected defaultHeaders: Record<string, string> = {
    'HTTP-Referer': 'https://deepchatai.cn',
    'X-Title': 'DeepChat'
  }

  constructor(
    provider: LLM_PROVIDER,
    providerSettings: ProviderSettingsPort,
    _locale: ProviderLocalePort
  ) {
    this.provider = provider
    this.providerSettings = providerSettings
    this.defaultHeaders = DeviceService.getDefaultHeaders()

    this.loadCachedModels()
  }

  protected getModelFetchTimeout(): number {
    return BaseLLMProvider.DEFAULT_MODEL_FETCH_TIMEOUT
  }

  protected resolveModelRequestTimeout(
    modelConfig?: Pick<ModelConfig, 'timeout'> | null
  ): number | undefined {
    const timeout = modelConfig?.timeout
    if (typeof timeout !== 'number' || !Number.isFinite(timeout) || timeout <= 0) {
      return undefined
    }

    return Math.round(timeout)
  }

  protected createModelRequestTimeoutError(timeoutMs: number): Error {
    const error = new Error(`Request timed out after ${timeoutMs}ms`) as Error & {
      code: string
    }
    error.name = 'AbortError'
    error.code = 'provider_request_timeout'
    return error
  }

  public updateConfig(provider: LLM_PROVIDER): void {
    this.provider = { ...provider }
    this.modelFetchPromise = null
    this.loadCachedModels()
  }

  protected fetchProvider(input: string | URL | Request, init?: RequestInit): Promise<Response> {
    return fetchWithProviderHeaders(this.provider, input, init)
  }

  protected createModelRequestSignal(
    modelConfig?: Pick<ModelConfig, 'timeout'> | null,
    callerSignal?: AbortSignal
  ): {
    signal?: AbortSignal
    timeoutMs?: number
    dispose: () => void
  } {
    const timeoutMs = this.resolveModelRequestTimeout(modelConfig)
    if (!timeoutMs && !callerSignal) {
      return {
        dispose: () => {}
      }
    }

    if (!timeoutMs) {
      return {
        signal: callerSignal,
        dispose: () => {}
      }
    }

    const controller = new AbortController()
    const timeoutId = setTimeout(() => {
      controller.abort(this.createModelRequestTimeoutError(timeoutMs))
    }, timeoutMs)
    const onCallerAbort = () => controller.abort(callerSignal?.reason)

    if (callerSignal) {
      if (callerSignal.aborted) onCallerAbort()
      else callerSignal.addEventListener('abort', onCallerAbort, { once: true })
    }

    return {
      signal: controller.signal,
      timeoutMs,
      dispose: () => {
        clearTimeout(timeoutId)
        callerSignal?.removeEventListener('abort', onCallerAbort)
      }
    }
  }

  private loadCachedModels(): void {
    try {
      const cachedModels = this.providerSettings.getProviderModels(this.provider.id)
      if (cachedModels && cachedModels.length > 0) {
        this.models = cachedModels
        logger.info(
          `Loaded ${cachedModels.length} cached models for provider: ${this.provider.name}`
        )
      }

      const cachedCustomModels = this.providerSettings.getCustomModels(this.provider.id)
      if (cachedCustomModels && cachedCustomModels.length > 0) {
        this.customModels = cachedCustomModels
        logger.info(
          `Loaded ${cachedCustomModels.length} cached custom models for provider: ${this.provider.name}`
        )
      }
    } catch (error) {
      logger.warn(`Failed to load cached models for provider: ${this.provider.name}`, error)
      this.models = []
      this.customModels = []
    }
  }

  protected async init() {
    this.isInitialized = true
  }

  public async fetchModels(options?: { suppressErrors?: boolean }): Promise<MODEL_META[]> {
    const provider = this.provider
    const suppressErrors = options?.suppressErrors ?? true
    let models: MODEL_META[]

    try {
      if (!this.modelFetchPromise) {
        const pending = this.fetchProviderModels().finally(() => {
          if (this.modelFetchPromise === pending) {
            this.modelFetchPromise = null
          }
        })
        this.modelFetchPromise = pending
      }
      models = await this.modelFetchPromise
    } catch (e) {
      logger.error(
        `[Provider] fetchModels: Failed to fetch models for provider "${this.provider.id}":`,
        e
      )
      if (!suppressErrors) {
        throw e
      }
      if (!this.models) {
        this.models = []
      }
      return []
    }

    logger.info(
      `[Provider] fetchModels: fetched ${models?.length || 0} models for provider "${this.provider.id}"`
    )
    if (provider !== this.provider) return []

    const validatedModels = structuredClone(models).map((model) => {
      if (model.providerId !== this.provider.id) {
        logger.warn(
          `[Provider] fetchModels: Model ${model.id} has incorrect providerId: expected "${this.provider.id}", got "${model.providerId}". Fixing it.`
        )
        model.providerId = this.provider.id
      }
      return model
    })
    this.models = validatedModels
    return structuredClone(validatedModels)
  }

  public async fetchCatalog(): Promise<MODEL_META[]> {
    return await this.fetchProviderModels()
  }

  public reloadModelsFromSettings(): void {
    this.loadCachedModels()
    this.modelFetchPromise = null
  }

  protected abstract fetchProviderModels(): Promise<MODEL_META[]>

  public getModels(): MODEL_META[] {
    return [...this.models, ...this.customModels]
  }

  public addCustomModel(model: Omit<MODEL_META, 'providerId' | 'isCustom' | 'group'>): MODEL_META {
    const newModel: MODEL_META = {
      ...model,
      providerId: this.provider.id,
      isCustom: true,
      group: 'default'
    }

    const existingIndex = this.customModels.findIndex((m) => m.id === newModel.id)
    if (existingIndex !== -1) {
      this.customModels[existingIndex] = newModel
    } else {
      this.customModels.push(newModel)
    }

    this.providerSettings.addCustomModel(this.provider.id, newModel)

    return newModel
  }

  public removeCustomModel(modelId: string): boolean {
    const index = this.customModels.findIndex((model) => model.id === modelId)
    if (index !== -1) {
      this.customModels.splice(index, 1)
      this.providerSettings.removeCustomModel(this.provider.id, modelId)
      return true
    }
    return false
  }

  public updateCustomModel(modelId: string, updates: Partial<MODEL_META>): boolean {
    const model = this.customModels.find((m) => m.id === modelId)
    if (model) {
      Object.assign(model, updates)
      this.providerSettings.updateCustomModel(this.provider.id, modelId, updates)
      return true
    }
    return false
  }

  public getCustomModels(): MODEL_META[] {
    return this.customModels
  }

  public abstract onProxyResolved(): void

  public abstract check(): Promise<{ isOk: boolean; errorMsg: string | null }>

  public async getKeyStatus(): Promise<KeyStatus | null> {
    return null
  }

  protected async emitRequestTrace(
    modelConfig: ModelConfig,
    payload: {
      endpoint: string
      headers?: Record<string, string>
      body?: unknown
    }
  ): Promise<void> {
    const context = resolveRequestTraceContext(modelConfig)
    if (!context) {
      return
    }

    const tracePayload: ProviderRequestTracePayload = {
      endpoint: payload.endpoint,
      headers: buildProviderTraceHeaders(this.provider, payload.endpoint, payload.headers ?? {}),
      body: payload.body ?? null
    }

    try {
      await context.persist(tracePayload)
    } catch (error) {
      logger.warn(
        `[Trace] Failed to persist request trace for provider "${this.provider.id}"`,
        error
      )
    }
  }
}
export const SUMMARY_TITLES_PROMPT = `
You need to summarize the user's conversation into a title of no more than 10 words, with the title language matching the user's primary language, without using punctuation or other special symbols,only output the title,here is the conversation:
`
