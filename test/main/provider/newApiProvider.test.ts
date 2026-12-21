import type { ProviderSettingsPort } from '@/provider/settings'
import type { LLM_PROVIDER, ModelConfig } from '@shared/types/provider'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { modelCapabilities } from '../../../src/main/provider/modelCapabilities'
import { AiSdkProvider } from '../../../src/main/provider/providers/aiSdkProvider'
import { ApiEndpointType, ModelType } from '../../../src/shared/model'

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

const createProvider = (overrides?: Partial<LLM_PROVIDER>): LLM_PROVIDER => ({
  id: 'new-api',
  name: 'New API',
  apiType: 'new-api',
  apiKey: 'test-key',
  baseUrl: 'https://www.newapi.ai',
  enable: false,
  models: [],
  customModels: [],
  enabledModels: [],
  disabledModels: [],
  ...overrides
})

const createProviderSettings = (
  modelConfigById: Record<string, Partial<ModelConfig>> = {},
  providerModelsByProviderId: Record<string, unknown[]> = {}
): ProviderSettingsPort =>
  ({
    getProviders: vi.fn().mockReturnValue([]),
    getProviderModels: vi.fn((providerId: string) => providerModelsByProviderId[providerId] ?? []),
    getProviderModelRouteMetadata: vi.fn((providerId: string, modelId: string) => {
      const model = providerModelsByProviderId[providerId]?.find(
        (candidate: any) => candidate.id === modelId
      ) as any
      return model
        ? {
            endpointType: model.endpointType,
            supportedEndpointTypes: model.supportedEndpointTypes,
            type: model.type,
            ownedBy: model.ownedBy
          }
        : undefined
    }),
    getCustomModels: vi.fn().mockReturnValue([]),
    getDbProviderModels: vi.fn().mockReturnValue([]),
    getModelConfig: vi.fn((modelId: string) => ({
      type: ModelType.Chat,
      apiEndpoint: ApiEndpointType.Chat,
      ...modelConfigById[modelId]
    })),
    getModelRouteConfig: vi.fn((modelId: string) => ({
      type: ModelType.Chat,
      apiEndpoint: ApiEndpointType.Chat,
      ...modelConfigById[modelId]
    })),
    getSetting: vi.fn().mockReturnValue(undefined),
    getModelStatus: vi.fn().mockReturnValue(false),
    setProviderModels: vi.fn(),
    hasUserModelConfig: vi.fn().mockReturnValue(false),
    setModelConfig: vi.fn()
  }) as unknown as ProviderSettingsPort

describe('NewApiProvider capability routing', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  afterEach(() => {
    vi.unstubAllGlobals()
    vi.restoreAllMocks()
  })

  it.each(['   ', '/v1'])('uses the default host for model discovery with %j', async (baseUrl) => {
    const fetchMock = vi.fn().mockResolvedValue(Response.json({ data: [] }))
    vi.stubGlobal('fetch', fetchMock)
    const provider = new AiSdkProvider(createProvider({ baseUrl }), createProviderSettings())

    await provider.fetchCatalog()

    expect(fetchMock).toHaveBeenCalledWith('https://www.newapi.ai/v1/models', expect.anything())
  })

  it.each(['', '   ', '/v1'])(
    'rejects custom gateways without a host before discovery (%j)',
    async (baseUrl) => {
      const fetchMock = vi.fn()
      vi.stubGlobal('fetch', fetchMock)
      const provider = new AiSdkProvider(
        createProvider({ id: 'custom-new-api', custom: true, baseUrl }),
        createProviderSettings()
      )

      await expect(provider.fetchCatalog()).rejects.toThrow('New API gateway URL is required')
      expect(fetchMock).not.toHaveBeenCalled()
    }
  )

  it('classifies explicit media models from endpoint metadata', async () => {
    vi.spyOn(modelCapabilities, 'findCapabilityModelMatch').mockReturnValue(undefined)
    vi.spyOn(modelCapabilities, 'supportsReasoning').mockReturnValue(false)
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue({
        ok: true,
        json: vi.fn().mockResolvedValue({
          data: [
            {
              id: 'gpt-image-2',
              object: 'model',
              owned_by: 'openai',
              supported_endpoint_types: ['openai', 'image-generation'],
              type: 'image'
            },
            {
              id: 'sora-3',
              object: 'model',
              owned_by: 'openai',
              supported_endpoint_types: ['openai', 'video-generation'],
              type: 'video'
            }
          ]
        })
      })
    )

    const provider = new AiSdkProvider(createProvider(), createProviderSettings())
    const models = await (provider as any).fetchProviderModels()

    expect(models[0]).toMatchObject({
      id: 'gpt-image-2',
      type: ModelType.ImageGeneration,
      endpointType: 'image-generation'
    })
    expect(models[1]).toMatchObject({
      id: 'sora-3',
      type: ModelType.VideoGeneration,
      endpointType: 'video-generation'
    })
  })

  it('classifies openai-only audio models without persisting UI projection', async () => {
    vi.spyOn(modelCapabilities, 'findCapabilityModelMatch').mockReturnValue(undefined)
    vi.spyOn(modelCapabilities, 'supportsReasoning').mockReturnValue(false)
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue({
        ok: true,
        json: vi.fn().mockResolvedValue({
          data: [
            {
              id: 'tts-1',
              object: 'model',
              owned_by: 'openai',
              supported_endpoint_types: ['openai'],
              type: 'chat'
            },
            {
              id: 'whisper-1',
              object: 'model',
              owned_by: 'openai',
              supported_endpoint_types: ['openai']
            }
          ]
        })
      })
    )

    const provider = new AiSdkProvider(createProvider(), createProviderSettings())
    const models = await (provider as any).fetchProviderModels()

    expect(models).toHaveLength(2)
    for (const model of models) {
      expect(model.supportedEndpointTypes).toEqual(['openai'])
      expect(model.endpointType).toBe('openai')
      expect(model).not.toHaveProperty('selectableEndpointTypes')
    }
  })
})
