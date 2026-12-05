import type { ProviderSettingsPort } from '@/provider/settings'
import { ModelType } from '@shared/model'
import type { LLM_PROVIDER, MODEL_META } from '@shared/types/provider'
import { BaseLLMProvider } from '../baseProvider'
import type { ProviderLocalePort } from '../ports'
import { createProviderHttpErrorFromResponse, ProviderHttpError } from '../providerFailure'

const DEFAULT_BASE_URL = 'https://api.typesafe.ai/v1/systemone'

const CATALOG_SEGMENT = 'models'
const DEFAULT_REQUEST_TIMEOUT_MS = 30_000

const JEV_BASE_URL_HINT = 'https://api.typesafe.ai/v1/systemone'
export const JEV_BASE_URL_ERROR = `System One endpoint must look like ${JEV_BASE_URL_HINT}`

const JEV_CONTEXT_LENGTH = 64_000

export const JEV_UNSUPPORTED_CAPABILITY_ERROR = 'jev-unsupported-capability'

export function isJevUnsupportedCapabilityError(error: unknown): boolean {
  return error instanceof Error && error.message === JEV_UNSUPPORTED_CAPABILITY_ERROR
}

export function resolveJevCatalogUrl(endpoint: string): string | undefined {
  try {
    const url = new URL(endpoint)
    const segments = url.pathname.replace(/\/+$/, '').split('/')
    if (segments.length < 2) return undefined

    segments[segments.length - 1] = CATALOG_SEGMENT
    url.pathname = segments.join('/')
    url.search = ''
    url.hash = ''
    return url.toString()
  } catch {
    return undefined
  }
}

const isMissingCatalogError = (error: unknown): boolean =>
  error instanceof ProviderHttpError &&
  (error.failure.statusCode === 404 || error.failure.statusCode === 405)

type JevModelRecord = {
  name: string
  description?: string
  release_date?: string
}

const asRecord = (value: unknown): Record<string, unknown> | undefined =>
  value && typeof value === 'object' && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : undefined

const normalizeString = (value: unknown): string | undefined => {
  if (typeof value !== 'string') return undefined
  const trimmed = value.trim()
  return trimmed || undefined
}

export function extractJevModelRecords(payload: unknown): JevModelRecord[] {
  const root = asRecord(payload)
  const models = root?.models
  if (!Array.isArray(models)) {
    throw new Error('Invalid TypeSafe model catalog response')
  }

  const records: JevModelRecord[] = []
  for (const entry of models) {
    const record = asRecord(entry)
    const name = normalizeString(record?.name)
    if (!name) continue
    records.push({
      name,
      description: normalizeString(record?.description),
      release_date: normalizeString(record?.release_date)
    })
  }
  return records
}

export class JevProvider extends BaseLLMProvider {
  constructor(
    provider: LLM_PROVIDER,
    providerSettings: ProviderSettingsPort,
    locale: ProviderLocalePort
  ) {
    super(provider, providerSettings, locale)
    this.init()
  }

  public onProxyResolved(): void {}

  public async check(): Promise<{ isOk: boolean; errorMsg: string | null }> {
    if (!this.provider.apiKey) {
      return { isOk: false, errorMsg: 'API key is required' }
    }

    try {
      await this.listModels()
      return { isOk: true, errorMsg: null }
    } catch (error: unknown) {
      if (isMissingCatalogError(error)) {
        return { isOk: true, errorMsg: null }
      }
      return { isOk: false, errorMsg: error instanceof Error ? error.message : String(error) }
    }
  }

  protected async fetchProviderModels(): Promise<MODEL_META[]> {
    const fallback = this.models.length > 0 ? this.models : this.getBundledCatalog()
    if (!this.provider.apiKey) return fallback

    try {
      const records = await this.listModels()
      if (records.length === 0) return fallback
      return records.map((record) => this.toModelMeta(record))
    } catch (error) {
      console.error('[Jev] Failed to fetch models, falling back to the last-known catalog:', error)
      return fallback
    }
  }

  private getBundledCatalog(): MODEL_META[] {
    return this.provider.models ?? []
  }

  private toModelMeta(record: JevModelRecord): MODEL_META {
    return {
      id: record.name,
      name: record.name,
      group: 'default',
      providerId: this.provider.id,
      isCustom: false,
      type: ModelType.Judgment,
      contextLength: JEV_CONTEXT_LENGTH,
      description: record.description
    }
  }

  private async listModels(signal?: AbortSignal): Promise<JevModelRecord[]> {
    const { catalogUrl } = this.resolveEndpoint()

    const { signal: requestSignal, cleanup } = this.createRequestSignal(signal)
    try {
      const response = await this.fetchProvider(catalogUrl, {
        method: 'GET',
        headers: this.getAuthHeaders(),
        signal: requestSignal
      })

      if (!response.ok) {
        throw createProviderHttpErrorFromResponse(
          `TypeSafe model catalog failed: ${response.status} ${response.statusText}`,
          response,
          'jev_models_http_error'
        )
      }

      return extractJevModelRecords(await response.json())
    } finally {
      cleanup()
    }
  }

  private getBaseUrl(): string {
    const raw = this.provider.baseUrl?.trim()
    if (raw && raw.length > 0) {
      return raw.replace(/\/+$/, '')
    }
    return DEFAULT_BASE_URL
  }

  private resolveEndpoint(): { endpoint: string; catalogUrl: string } {
    const endpoint = this.getBaseUrl()

    let protocol = ''
    try {
      protocol = new URL(endpoint).protocol
    } catch {
      throw new Error(JEV_BASE_URL_ERROR)
    }

    const catalogUrl = resolveJevCatalogUrl(endpoint)
    if (!catalogUrl || (protocol !== 'https:' && protocol !== 'http:')) {
      throw new Error(JEV_BASE_URL_ERROR)
    }

    return { endpoint, catalogUrl }
  }

  private getAuthHeaders(): Record<string, string> {
    if (!this.provider.apiKey) {
      throw new Error('API key is required')
    }

    return {
      Authorization: `Bearer ${this.provider.apiKey}`,
      'Content-Type': 'application/json',
      ...this.defaultHeaders
    }
  }

  private createRequestSignal(callerSignal?: AbortSignal): {
    signal: AbortSignal | undefined
    cleanup: () => void
  } {
    const { signal, dispose } = this.createModelRequestSignal(
      { timeout: DEFAULT_REQUEST_TIMEOUT_MS },
      callerSignal
    )
    return { signal, cleanup: dispose }
  }
}
