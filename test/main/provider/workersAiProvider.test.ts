import type { ProviderSettingsPort } from '@/provider/settings'
import { ModelType } from '@shared/model'
import type { LLM_PROVIDER } from '@shared/types/provider'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import {
  assertWorkersAiSuccess,
  extractWorkersAiModelRecords,
  unwrapWorkersAiResult,
  WorkersAiProvider
} from '../../../src/main/provider/providers/workersAiProvider'

vi.mock('@shared/logger', () => ({
  default: {
    info: vi.fn(),
    warn: vi.fn(),
    error: vi.fn(),
    debug: vi.fn(),
    verbose: vi.fn(),
    silly: vi.fn(),
    log: vi.fn()
  }
}))

vi.mock('electron', () => ({
  app: {
    getName: vi.fn(() => 'DeepChat'),
    getVersion: vi.fn(() => '0.0.0-test'),
    getPath: vi.fn(() => '/mock/path'),
    isReady: vi.fn(() => true),
    on: vi.fn()
  }
}))

vi.mock('../../../src/main/platform/proxy', () => ({
  proxyConfig: {
    getProxyUrl: vi.fn().mockReturnValue(null)
  }
}))

const ACCOUNT_BASE_URL = 'https://api.cloudflare.com/client/v4/accounts/test-account/ai/v1'
const ACCOUNT_API_ROOT = 'https://api.cloudflare.com/client/v4/accounts/test-account/ai'

const createProvider = (overrides?: Partial<LLM_PROVIDER>): LLM_PROVIDER => ({
  id: 'cloudflare',
  name: 'Cloudflare',
  apiType: 'workers-ai',
  apiKey: 'test-key',
  baseUrl: ACCOUNT_BASE_URL,
  enable: false,
  ...overrides
})

const createProviderSettings = (): ProviderSettingsPort =>
  ({
    getProviders: vi.fn().mockReturnValue([]),
    getProviderModels: vi.fn().mockReturnValue([]),
    getCustomModels: vi.fn().mockReturnValue([]),
    getProviderModelRouteMetadata: vi.fn().mockReturnValue(undefined),
    getModelConfig: vi.fn().mockReturnValue(undefined),
    getModelRouteConfig: vi.fn().mockReturnValue(undefined),
    getSetting: vi.fn().mockReturnValue(undefined),
    getModelStatus: vi.fn().mockReturnValue(false),
    setProviderModels: vi.fn(),
    setModelConfig: vi.fn(),
    hasUserModelConfig: vi.fn().mockReturnValue(false)
  }) as unknown as ProviderSettingsPort

const createProviderInstance = (overrides?: Partial<LLM_PROVIDER>) =>
  new WorkersAiProvider(createProvider(overrides), createProviderSettings(), {
    getLanguage: vi.fn().mockReturnValue('en-US')
  })

const jsonResponse = (payload: unknown, status = 200): Response =>
  new Response(JSON.stringify(payload), {
    status,
    headers: { 'Content-Type': 'application/json' }
  })

const searchResponse = (
  records: Array<{ name: string; task?: string }>,
  totalPages = 1
): Response =>
  jsonResponse({
    result: records,
    result_info: { page: 1, per_page: 100, total_pages: totalPages },
    success: true,
    errors: []
  })

const bundledCatalog = [
  {
    id: 'typesafe/jev',
    name: 'Jev',
    group: 'default',
    providerId: 'cloudflare',
    type: ModelType.Judgment
  }
]

describe('WorkersAiProvider', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  afterEach(() => {
    vi.unstubAllGlobals()
  })

  describe('model catalog', () => {
    it('reads records out of the search envelope and tolerates other shapes', () => {
      expect(
        extractWorkersAiModelRecords({
          result: [{ name: '@cf/meta/llama-3.1-8b-instruct', task: { name: 'Text Generation' } }]
        })
      ).toEqual([{ name: '@cf/meta/llama-3.1-8b-instruct', task: 'text generation' }])
      // The task may also arrive as a hyphenated id.
      expect(
        extractWorkersAiModelRecords({
          result: [{ name: '@cf/meta/llama-3.1-8b-instruct', task: { id: 'text-generation' } }]
        })
      ).toEqual([{ name: '@cf/meta/llama-3.1-8b-instruct', task: 'text generation' }])
      expect(extractWorkersAiModelRecords({ result: {} })).toEqual([])
      expect(extractWorkersAiModelRecords({ detail: 'boom' })).toEqual([])
      expect(extractWorkersAiModelRecords(null)).toEqual([])
    })

    it('treats an envelope that reports failure as a failure, even with a 2xx status', () => {
      expect(() => assertWorkersAiSuccess({ success: true, result: [] })).not.toThrow()
      expect(() => assertWorkersAiSuccess({ result: [] })).not.toThrow()
      expect(() =>
        assertWorkersAiSuccess({
          success: false,
          errors: [{ code: 10000, message: 'Authentication error' }]
        })
      ).toThrow('Authentication error')
    })

    it('discovers chat, embedding and judgment models as their own types', async () => {
      const fetchMock = vi.fn().mockResolvedValue(
        searchResponse([
          { name: '@cf/meta/llama-3.1-8b-instruct', task: 'Text Generation' },
          { name: '@cf/baai/bge-large-en-v1.5', task: 'Text Embeddings' },
          { name: 'typesafe/jev', task: 'Text Generation' },
          { name: '@cf/black-forest-labs/flux-1-schnell', task: 'Text-to-Image' }
        ])
      )
      vi.stubGlobal('fetch', fetchMock)

      const models = await createProviderInstance().fetchModels()

      expect(models.map((model) => [model.id, model.type])).toEqual([
        ['@cf/meta/llama-3.1-8b-instruct', ModelType.Chat],
        ['@cf/baai/bge-large-en-v1.5', ModelType.Embedding],
        ['typesafe/jev', ModelType.Judgment]
      ])
      expect(models.find((model) => model.id === 'typesafe/jev')?.contextLength).toBe(32000)
      expect(fetchMock).toHaveBeenCalledWith(
        `${ACCOUNT_API_ROOT}/models/search?per_page=100&page=1`,
        expect.objectContaining({
          method: 'GET',
          headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
        })
      )
    })

    it('keeps the last-known then bundled catalog when the search is unavailable', async () => {
      const provider = createProviderInstance({ models: bundledCatalog })

      vi.stubGlobal('fetch', vi.fn().mockResolvedValue(jsonResponse({ detail: 'boom' }, 500)))
      expect((await provider.fetchModels()).map((model) => model.id)).toEqual(['typesafe/jev'])

      vi.stubGlobal(
        'fetch',
        vi
          .fn()
          .mockResolvedValue(
            searchResponse([{ name: '@cf/meta/llama-3.1-8b-instruct', task: 'Text Generation' }])
          )
      )
      expect((await provider.fetchModels()).map((model) => model.id)).toEqual([
        '@cf/meta/llama-3.1-8b-instruct',
        'typesafe/jev'
      ])

      // The last-known catalog wins over the bundled seed once discovery has succeeded once.
      vi.stubGlobal('fetch', vi.fn().mockResolvedValue(jsonResponse({ detail: 'boom' }, 500)))
      expect((await provider.fetchModels()).map((model) => model.id)).toEqual([
        '@cf/meta/llama-3.1-8b-instruct',
        'typesafe/jev'
      ])

      const noKey = createProviderInstance({ apiKey: '', models: bundledCatalog })
      expect((await noKey.fetchModels()).map((model) => model.id)).toEqual(['typesafe/jev'])
    })
  })

  describe('check', () => {
    it('accepts an already-unwrapped answer body', () => {
      const answers = { model: 'jev-1.13.0', answers: { is_urgent: { type: 'noul', noul: 0.9 } } }

      expect(unwrapWorkersAiResult({ result: answers, success: true })).toEqual(answers)
      expect(unwrapWorkersAiResult(answers)).toEqual(answers)
      expect(unwrapWorkersAiResult(undefined)).toBeUndefined()
    })
  })
})
