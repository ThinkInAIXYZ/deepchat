import { isJevJudgmentModelId } from '@shared/jevProtocol'
import { ModelType } from '@shared/model'
import type { MODEL_META } from '@shared/types/provider'
import { AiSdkProvider } from './aiSdkProvider'

export const WORKERS_AI_BASE_URL_HINT =
  'https://api.cloudflare.com/client/v4/accounts/<ACCOUNT_ID>/ai/v1'

export const WORKERS_AI_BASE_URL_ERROR = `Cloudflare base URL must look like ${WORKERS_AI_BASE_URL_HINT}`

const MODEL_SEARCH_PATH = '/models/search'

const LOOPBACK_HOSTNAMES = new Set(['localhost', '127.0.0.1', '[::1]'])

const MODEL_SEARCH_PAGE_SIZE = 100
const MAX_MODEL_SEARCH_PAGES = 5

export const WORKERS_AI_JEV_MODEL_ID = 'typesafe/jev'

const JEV_CONTEXT_LENGTH = 32_000

const OPENAI_COMPATIBLE_TASK_TYPES: Record<string, ModelType> = {
  'text generation': ModelType.Chat,
  'text embeddings': ModelType.Embedding
}

export type WorkersAiModelRecord = {
  name: string
  task?: string
  description?: string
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

const normalizeTaskKey = (value: string | undefined): string =>
  (value ?? '').replace(/[-_]+/g, ' ').replace(/\s+/g, ' ').trim().toLowerCase()

const resolveTaskName = (value: unknown): string | undefined => {
  const raw =
    typeof value === 'string'
      ? normalizeString(value)
      : (normalizeString(asRecord(value)?.name) ?? normalizeString(asRecord(value)?.id))
  return raw ? normalizeTaskKey(raw) : undefined
}

export function extractWorkersAiModelRecords(payload: unknown): WorkersAiModelRecord[] {
  const result = asRecord(payload)?.result
  if (!Array.isArray(result)) return []

  const records: WorkersAiModelRecord[] = []
  for (const entry of result) {
    const record = asRecord(entry)
    const name = normalizeString(record?.name)
    if (!name) continue
    records.push({
      name,
      task: resolveTaskName(record?.task),
      description: normalizeString(record?.description)
    })
  }
  return records
}

function resolveTotalPages(payload: unknown): number | undefined {
  const totalPages = asRecord(asRecord(payload)?.result_info)?.total_pages
  return typeof totalPages === 'number' && Number.isFinite(totalPages) && totalPages > 0
    ? Math.floor(totalPages)
    : undefined
}

export function assertWorkersAiSuccess(payload: unknown): void {
  const root = asRecord(payload)
  if (!root || root.success !== false) return

  const messages = Array.isArray(root.errors)
    ? root.errors
        .map((entry) => normalizeString(asRecord(entry)?.message))
        .filter((message): message is string => Boolean(message))
    : []
  throw new Error(messages.join('; ') || 'Cloudflare reported an unsuccessful response')
}

export function resolveWorkersAiModelType(record: WorkersAiModelRecord): ModelType | undefined {
  if (isJevJudgmentModelId(record.name)) return ModelType.Judgment
  return OPENAI_COMPATIBLE_TASK_TYPES[normalizeTaskKey(record.task)]
}

export function unwrapWorkersAiResult(payload: unknown): unknown {
  const root = asRecord(payload)
  if (!root) return payload
  if (asRecord(root.answers)) return payload
  return asRecord(root.result) ?? payload
}

export class WorkersAiProvider extends AiSdkProvider {
  public override async check(): Promise<{ isOk: boolean; errorMsg: string | null }> {
    if (!this.provider.apiKey) {
      return { isOk: false, errorMsg: 'API key is required' }
    }

    try {
      await this.searchModels()
      return { isOk: true, errorMsg: null }
    } catch (error: unknown) {
      return { isOk: false, errorMsg: this.describeCheckFailure(error) }
    }
  }

  protected override async fetchProviderModels(): Promise<MODEL_META[]> {
    const fallback = this.models.length > 0 ? this.models : (this.provider.models ?? [])
    if (!this.provider.apiKey) return this.withJudgmentModel(fallback)

    try {
      const records = await this.searchModels()
      const models = records.flatMap((record) => this.toModelMeta(record))
      return this.withJudgmentModel(models.length > 0 ? models : fallback)
    } catch (error) {
      console.error(
        '[WorkersAI] Failed to fetch models, falling back to the last-known catalog:',
        error
      )
      return this.withJudgmentModel(fallback)
    }
  }

  private toModelMeta(record: WorkersAiModelRecord): MODEL_META[] {
    const type = resolveWorkersAiModelType(record)
    if (!type) return []

    return [
      {
        id: record.name,
        name: record.name,
        group: 'default',
        providerId: this.provider.id,
        isCustom: false,
        type,
        ...(type === ModelType.Judgment ? { contextLength: JEV_CONTEXT_LENGTH } : {}),
        ...(record.description ? { description: record.description } : {})
      }
    ]
  }

  private withJudgmentModel(models: MODEL_META[]): MODEL_META[] {
    const seeded = (this.provider.models ?? []).find(
      (model) => model.id === WORKERS_AI_JEV_MODEL_ID
    )

    return [
      ...models.filter((model) => model.id !== WORKERS_AI_JEV_MODEL_ID),
      seeded ?? this.buildJudgmentModel()
    ]
  }

  private buildJudgmentModel(): MODEL_META {
    return {
      id: WORKERS_AI_JEV_MODEL_ID,
      name: 'Jev',
      group: 'default',
      providerId: this.provider.id,
      isCustom: false,
      type: ModelType.Judgment,
      contextLength: JEV_CONTEXT_LENGTH,
      description: "TypeSafe's System One decision model, served through Workers AI."
    }
  }

  private async searchModels(): Promise<WorkersAiModelRecord[]> {
    const records = new Map<string, WorkersAiModelRecord>()
    for (let page = 1; page <= MAX_MODEL_SEARCH_PAGES; page += 1) {
      const payload = await this.requestProviderJson<unknown>(
        `${this.resolveApiRoot()}${MODEL_SEARCH_PATH}?per_page=${MODEL_SEARCH_PAGE_SIZE}&page=${page}`,
        { method: 'GET' },
        this.getModelFetchTimeout()
      )
      assertWorkersAiSuccess(payload)

      const pageRecords = extractWorkersAiModelRecords(payload)
      for (const record of pageRecords) {
        records.set(record.name, record)
      }

      const totalPages = resolveTotalPages(payload)
      if (pageRecords.length === 0 || (totalPages !== undefined && page >= totalPages)) break
    }
    return [...records.values()]
  }

  private resolveApiRoot(): string {
    const raw = this.provider.baseUrl?.trim().replace(/\/+$/, '') ?? ''
    if (!raw || raw.includes('<') || raw.includes('>')) {
      throw new Error(WORKERS_AI_BASE_URL_ERROR)
    }

    let url: URL
    try {
      url = new URL(raw)
    } catch {
      throw new Error(WORKERS_AI_BASE_URL_ERROR)
    }

    const isLoopback = LOOPBACK_HOSTNAMES.has(url.hostname.toLowerCase())
    if (url.protocol !== 'https:' && !(url.protocol === 'http:' && isLoopback)) {
      throw new Error(WORKERS_AI_BASE_URL_ERROR)
    }

    const path = url.pathname.replace(/\/+$/, '')
    if (url.search || url.hash || !/\/accounts\/[^/]+\/ai\/v1$/.test(path)) {
      throw new Error(WORKERS_AI_BASE_URL_ERROR)
    }

    return `${url.origin}${path.replace(/\/v1$/, '')}`
  }

  private describeCheckFailure(error: unknown): string {
    const message = (error instanceof Error ? error.message : String(error)).trim()
    const status = (error as { status?: unknown } | undefined)?.status
    if (typeof status !== 'number') return message

    const detail = message.slice(0, 200)
    return detail
      ? `Cloudflare model search failed (HTTP ${status}): ${detail}`
      : `Cloudflare model search failed (HTTP ${status})`
  }
}
