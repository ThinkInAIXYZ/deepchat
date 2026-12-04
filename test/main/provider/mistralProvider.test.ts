import type { LLM_PROVIDER } from '@shared/types/provider'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import { resolveAiSdkProviderDefinition } from '../../../src/main/provider/providerRegistry'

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

vi.mock('../../../src/main/platform/proxy', () => ({
  proxyConfig: {
    getProxyUrl: vi.fn().mockReturnValue(null)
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
  id: 'mistral',
  name: 'Mistral',
  apiType: 'mistral',
  apiKey: 'test-key',
  baseUrl: 'https://api.mistral.ai/v1',
  enable: false,
  ...overrides
})

describe('AiSdkProvider mistral', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('resolves Mistral by id and by custom provider apiType', () => {
    expect(resolveAiSdkProviderDefinition(createProvider())).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'provider-db',
      providerDbSourceId: 'mistral',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      checkModelId: 'mistral-small-latest'
    })

    expect(
      resolveAiSdkProviderDefinition(
        createProvider({
          id: 'custom-mistral',
          apiType: 'mistral'
        })
      )
    ).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'provider-db'
    })
  })
})
