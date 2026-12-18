import type { ProviderSettingsPort } from '@/provider/settings'
import type { LLM_PROVIDER } from '@shared/types/provider'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { AiSdkProvider } from '../../../src/main/provider/providers/aiSdkProvider'

const { mockGetProvider } = vi.hoisted(() => ({ mockGetProvider: vi.fn() }))

vi.mock('electron', () => ({
  app: {
    getName: vi.fn(() => 'DeepChat'),
    getVersion: vi.fn(() => '0.0.0-test'),
    getPath: vi.fn(() => '/mock/path'),
    isReady: vi.fn(() => true),
    on: vi.fn()
  }
}))

vi.mock('../../../src/main/provider/providerDbLoader', () => ({
  providerDbLoader: {
    subscribeCatalogChanges: vi.fn(),
    getDb: vi.fn().mockReturnValue(null),
    getProvider: mockGetProvider,
    getModel: vi.fn()
  }
}))

const createProvider = (overrides?: Partial<LLM_PROVIDER>): LLM_PROVIDER => ({
  id: 'anthropic',
  name: 'Anthropic',
  apiType: 'anthropic',
  apiKey: 'test-key',
  baseUrl: 'https://api.anthropic.com',
  enable: false,
  ...overrides
})

const createProviderSettings = (): ProviderSettingsPort =>
  ({
    getProviderModels: vi.fn().mockReturnValue([]),
    getCustomModels: vi.fn().mockReturnValue([]),
    getModelConfig: vi.fn().mockReturnValue(undefined),
    setProviderModels: vi.fn(),
    getModelStatus: vi.fn().mockReturnValue(true)
  }) as unknown as ProviderSettingsPort

describe('AiSdkProvider anthropic', () => {
  const originalEnvKey = process.env.ANTHROPIC_API_KEY

  beforeEach(() => {
    vi.clearAllMocks()
    mockGetProvider.mockReturnValue({
      id: 'anthropic',
      name: 'Anthropic',
      models: [
        {
          id: 'claude-sonnet-4-5-20250929',
          display_name: 'Claude Sonnet 4.5',
          modalities: {
            input: ['text', 'image'],
            output: ['text']
          },
          limit: {
            context: 200000,
            output: 64000
          },
          tool_call: true,
          reasoning: {
            supported: true
          },
          type: 'chat'
        }
      ]
    })
    delete process.env.ANTHROPIC_API_KEY
  })

  afterEach(() => {
    if (originalEnvKey === undefined) {
      delete process.env.ANTHROPIC_API_KEY
      return
    }

    process.env.ANTHROPIC_API_KEY = originalEnvKey
  })

  it('fetches remote models for custom anthropic-compatible providers', async () => {
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      json: vi.fn().mockResolvedValue({
        data: [{ id: 'claude-3-7-sonnet-latest', display_name: 'Claude 3.7 Sonnet' }]
      })
    })
    vi.stubGlobal('fetch', fetchMock)

    const provider = new AiSdkProvider(
      createProvider({
        id: 'custom-anthropic',
        name: 'Custom Anthropic',
        custom: true
      }),
      createProviderSettings()
    )
    const models = await provider.fetchModels()

    expect(fetchMock).toHaveBeenCalledWith(
      'https://api.anthropic.com/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({
          'x-api-key': 'test-key',
          'anthropic-version': '2023-06-01'
        })
      })
    )
    expect(models).toEqual([
      expect.objectContaining({
        id: 'claude-3-7-sonnet-latest',
        providerId: 'custom-anthropic',
        name: 'Claude 3.7 Sonnet'
      })
    ])
    expect(models[0]).not.toHaveProperty('contextLength')
    expect(models[0]).not.toHaveProperty('maxTokens')
  })

  it('paginates remote models using has_more and last_id', async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce({
        ok: true,
        json: vi.fn().mockResolvedValue({
          data: [{ id: 'claude-3-7-sonnet-latest', display_name: 'Claude 3.7 Sonnet' }],
          has_more: true,
          last_id: 'claude-3-7-sonnet-latest'
        })
      })
      .mockResolvedValueOnce({
        ok: true,
        json: vi.fn().mockResolvedValue({
          data: [{ id: 'claude-3-5-haiku-latest', display_name: 'Claude 3.5 Haiku' }],
          has_more: false,
          last_id: 'claude-3-5-haiku-latest'
        })
      })
    vi.stubGlobal('fetch', fetchMock)

    const provider = new AiSdkProvider(
      createProvider({
        id: 'custom-anthropic',
        name: 'Custom Anthropic',
        custom: true
      }),
      createProviderSettings()
    )
    const models = await provider.fetchModels()

    expect(fetchMock).toHaveBeenCalledTimes(2)
    expect(fetchMock).toHaveBeenNthCalledWith(
      1,
      'https://api.anthropic.com/v1/models',
      expect.objectContaining({ method: 'GET' })
    )
    expect(fetchMock).toHaveBeenNthCalledWith(
      2,
      'https://api.anthropic.com/v1/models?after_id=claude-3-7-sonnet-latest',
      expect.objectContaining({ method: 'GET' })
    )
    expect(models.map((m) => m.id)).toEqual(['claude-3-7-sonnet-latest', 'claude-3-5-haiku-latest'])
  })
})
