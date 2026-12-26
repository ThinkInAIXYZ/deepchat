import type { ProviderSettingsPort } from '@/provider/settings'
import type { LLM_PROVIDER } from '@shared/types/provider'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { ProviderCatalogService } from '../../../src/main/provider/catalog/providerCatalogService'
import { AiSdkProvider } from '../../../src/main/provider/providers/aiSdkProvider'

const { mockGetProxyUrl } = vi.hoisted(() => ({ mockGetProxyUrl: vi.fn().mockReturnValue(null) }))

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
    getProxyUrl: mockGetProxyUrl
  }
}))

const createProvider = (overrides?: Partial<LLM_PROVIDER>): LLM_PROVIDER => ({
  id: 'novita',
  name: 'Novita',
  apiType: 'openai-completions',
  apiKey: 'test-key',
  baseUrl: 'https://mock.example.com/v1',
  enable: false,
  ...overrides
})

const createProviderSettings = (): ProviderSettingsPort =>
  ({
    getProviderModels: vi.fn().mockReturnValue([]),
    getCustomModels: vi.fn().mockReturnValue([]),
    getModelConfig: vi.fn().mockReturnValue(undefined),
    getSetting: vi.fn().mockReturnValue(undefined),
    setProviderModels: vi.fn(),
    getModelStatus: vi.fn().mockReturnValue(true)
  }) as unknown as ProviderSettingsPort

describe('AiSdkProvider openai-compatible', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    vi.unstubAllGlobals()
    mockGetProxyUrl.mockReturnValue(null)
  })

  afterEach(() => {
    vi.unstubAllGlobals()
  })

  it.each([
    {
      label: 'Headers',
      headers: new Headers({ Authorization: 'Bearer request-key', 'X-Tenant-ID': 'team-a' })
    },
    {
      label: 'tuple array',
      headers: [
        ['Authorization', 'Bearer request-key'],
        ['X-Tenant-ID', 'team-a']
      ] as Array<[string, string]>
    }
  ])('preserves $label request headers and their precedence', async ({ headers }) => {
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      json: vi.fn().mockResolvedValue({ data: [] })
    })
    vi.stubGlobal('fetch', fetchMock)

    const provider = new AiSdkProvider(createProvider(), createProviderSettings())
    await provider.requestProviderJson('https://mock.example.com/v1/models', {
      method: 'GET',
      headers
    })

    const requestInit = fetchMock.mock.calls[0]?.[1] as RequestInit
    const requestHeaders = new Headers(requestInit.headers)
    expect(requestHeaders.get('authorization')).toBe('Bearer request-key')
    expect(requestHeaders.get('x-tenant-id')).toBe('team-a')
  })

  it('filters incompatible gateway supported_endpoint_types and classifies embeddings according to embeddingStrategy', async () => {
    const catalogPayload = {
      object: 'list',
      data: [
        { id: 'gpt-5.4', owned_by: 'openai', supported_endpoint_types: ['openai'] },
        { id: 'gpt-5.4', owned_by: 'duplicate-channel', supported_endpoint_types: ['openai'] },
        {
          id: 'claude-sonnet-4-6',
          owned_by: 'anthropic',
          supported_endpoint_types: ['anthropic', 'openai']
        },
        {
          id: 'gpt-4o-multimodal-realtime',
          owned_by: 'openai',
          supported_endpoint_types: ['chat-completions', 'realtime']
        },
        { id: 'legacy-model-without-endpoints', owned_by: 'custom' },
        { id: 'claude-messages-only', supported_endpoint_types: ['anthropic'] },
        { id: 'gemini-native-only', supported_endpoint_types: ['gemini'] },
        { id: 'responses-only-model', supported_endpoint_types: ['openai-response'] },
        { id: 'gpt-image-1', supported_endpoint_types: ['openai', 'image-generation'] },
        { id: 'sora-2', supported_endpoint_types: ['openai-video'] },
        { id: 'bge-reranker-v2-m3', supported_endpoint_types: ['rerank'] },
        { id: 'whisper-large-v3', supported_endpoint_types: ['transcription'] },
        { id: 'gpt-4o-realtime', supported_endpoint_types: ['realtime'] },
        { id: 'omni-moderation-latest', supported_endpoint_types: ['moderation'] },
        {
          id: 'text-embedding-3-small',
          owned_by: 'openai',
          supported_endpoint_types: ['embeddings']
        },
        { id: '   ', supported_endpoint_types: ['openai'] }
      ]
    }
    vi.stubGlobal(
      'fetch',
      vi.fn().mockImplementation(async () => Response.json(catalogPayload))
    )

    // Provider with embeddingStrategy: 'openai' (e.g. novita / custom OpenAI-compatible)
    const withEmbeddings = new AiSdkProvider(createProvider(), createProviderSettings())
    await expect(withEmbeddings.fetchModels({ suppressErrors: false })).resolves.toEqual([
      {
        id: 'gpt-5.4',
        name: 'gpt-5.4',
        group: 'default',
        providerId: 'novita',
        isCustom: false,
        ownedBy: 'openai'
      },
      {
        id: 'claude-sonnet-4-6',
        name: 'claude-sonnet-4-6',
        group: 'default',
        providerId: 'novita',
        isCustom: false,
        ownedBy: 'anthropic'
      },
      {
        id: 'gpt-4o-multimodal-realtime',
        name: 'gpt-4o-multimodal-realtime',
        group: 'default',
        providerId: 'novita',
        isCustom: false,
        ownedBy: 'openai'
      },
      {
        id: 'legacy-model-without-endpoints',
        name: 'legacy-model-without-endpoints',
        group: 'default',
        providerId: 'novita',
        isCustom: false,
        ownedBy: 'custom'
      },
      {
        id: 'text-embedding-3-small',
        name: 'text-embedding-3-small',
        group: 'default',
        providerId: 'novita',
        isCustom: false,
        ownedBy: 'openai',
        type: 'embedding'
      }
    ])

    // Provider with embeddingStrategy: 'none' (e.g. hopbase)
    const withoutEmbeddings = new AiSdkProvider(
      createProvider({ id: 'hopbase', name: 'HopBase', baseUrl: 'https://api.hop-base.com/v1' }),
      createProviderSettings()
    )
    const chatOnlyIds = (await withoutEmbeddings.fetchModels({ suppressErrors: false })).map(
      (model) => model.id
    )
    expect(chatOnlyIds).toEqual([
      'gpt-5.4',
      'claude-sonnet-4-6',
      'gpt-4o-multimodal-realtime',
      'legacy-model-without-endpoints'
    ])

    // Provider with runtimeKind: 'openai-responses' accepts openai-response endpoints
    const responsesProvider = new AiSdkProvider(
      createProvider({
        id: 'openai-responses',
        apiType: 'openai-responses',
        baseUrl: 'https://mock.example.com/v1'
      }),
      createProviderSettings()
    )
    const responsesIds = (await responsesProvider.fetchModels({ suppressErrors: false })).map(
      (model) => model.id
    )
    expect(responsesIds).toContain('responses-only-model')
    expect(responsesIds).not.toContain('gpt-4o-multimodal-realtime')
    expect(responsesIds).not.toContain('claude-messages-only')
  })

  it.each([
    {
      label: 'HTTP 200 OpenAI error envelope',
      response: () =>
        Response.json({ error: { message: 'Invalid API token', type: 'one_api_error' } }),
      expectedError: 'Invalid API token'
    },
    {
      label: 'HTTP 200 NewAPI/OneAPI success:false envelope',
      response: () => Response.json({ success: false, message: 'Access token expired' }),
      expectedError: 'Access token expired'
    },
    {
      label: 'HTTP 200 non-catalog JSON object',
      response: () => Response.json({ status: 'ok', service: 'gateway-root' }),
      expectedError: 'Invalid model list JSON response'
    },
    {
      label: 'HTTP 200 HTML SPA fallback page',
      response: () =>
        new Response('<!DOCTYPE html><html><head><title>Portal</title></head></html>', {
          status: 200,
          headers: { 'Content-Type': 'text/html; charset=utf-8' }
        }),
      expectedError: 'received HTML'
    },
    {
      label: 'HTTP 502 HTML gateway error page',
      response: () =>
        new Response(
          '<!DOCTYPE html><html><head><title>502 Bad Gateway</title></head><body><h1>502</h1></body></html>',
          { status: 502, statusText: 'Bad Gateway', headers: { 'Content-Type': 'text/html' } }
        ),
      expectedError: 'HTTP 502: Bad Gateway'
    }
  ])('fails check() and model discovery cleanly on $label', async ({ response, expectedError }) => {
    vi.stubGlobal(
      'fetch',
      vi.fn().mockImplementation(async () => response())
    )
    const provider = new AiSdkProvider(createProvider(), createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).rejects.toThrow(expectedError)
    const checkResult = await provider.check()
    expect(checkResult.isOk).toBe(false)
    expect(checkResult.errorMsg).toContain(expectedError)
    expect(checkResult.errorMsg).not.toContain('<!DOCTYPE')
  })

  it('normalizes whitespace and pasted endpoint suffixes in baseUrl and preserves customHeaders on defaultBaseUrl', async () => {
    const fetchMock = vi
      .fn()
      .mockImplementation(async () => Response.json({ object: 'list', data: [{ id: 'gpt-5.4' }] }))
    vi.stubGlobal('fetch', fetchMock)

    const pastedChatUrl = new AiSdkProvider(
      createProvider({ baseUrl: '  https://mock.example.com/v1/chat/completions/  ' }),
      createProviderSettings()
    )
    await pastedChatUrl.fetchModels({ suppressErrors: false })
    expect(fetchMock).toHaveBeenNthCalledWith(
      1,
      'https://mock.example.com/v1/models',
      expect.objectContaining({ method: 'GET' })
    )

    // Provider without a trusted defaultBaseUrl (e.g. novita / custom) fails closed without contacting api.openai.com
    const whitespaceNovita = new AiSdkProvider(
      createProvider({ baseUrl: '   ' }),
      createProviderSettings()
    )
    await expect(whitespaceNovita.fetchModels({ suppressErrors: false })).rejects.toThrow(
      'Provider API base URL is required'
    )
    await expect(whitespaceNovita.check()).resolves.toMatchObject({ isOk: false })
    expect(fetchMock).toHaveBeenCalledTimes(1)

    // TokenFlux with whitespace-only baseUrl trims first and contacts tokenflux.ai, never api.openai.com
    const whitespaceTokenFlux = new AiSdkProvider(
      createProvider({ id: 'tokenflux', name: 'TokenFlux', baseUrl: '   ' }),
      createProviderSettings()
    )
    await whitespaceTokenFlux.fetchModels({ suppressErrors: false })
    expect(String(fetchMock.mock.calls[1]?.[0])).toBe('https://tokenflux.ai/v1/models')
    await expect(whitespaceTokenFlux.check()).resolves.toMatchObject({ isOk: true })
    expect(String(fetchMock.mock.calls[2]?.[0])).toBe('https://tokenflux.ai/v1/models')

    // Built-in provider with defaultBaseUrl and blank user baseUrl still sends customHeaders
    const defaultBaseWithCustomHeaders = new AiSdkProvider(
      createProvider({
        id: 'hopbase',
        name: 'HopBase',
        baseUrl: '   ',
        customHeaders: { 'X-Tenant-ID': 'team-hop' }
      }),
      createProviderSettings()
    )
    await defaultBaseWithCustomHeaders.fetchModels({ suppressErrors: false })
    expect(String(fetchMock.mock.calls[3]?.[0])).toBe('https://api.hop-base.com/v1/models')
    expect(new Headers(fetchMock.mock.calls[3]?.[1]?.headers).get('x-tenant-id')).toBe('team-hop')

    // Single-label hostnames matching endpoint segments preserve their authority/origin
    const singleLabelChatHost = new AiSdkProvider(
      createProvider({ baseUrl: 'https://chat/completions' }),
      createProviderSettings()
    )
    await singleLabelChatHost.fetchModels({ suppressErrors: false })
    expect(String(fetchMock.mock.calls[4]?.[0])).toBe('https://chat/completions/models')

    const singleLabelResponsesHost = new AiSdkProvider(
      createProvider({
        id: 'openai-responses',
        apiType: 'openai-responses',
        baseUrl: 'https://responses'
      }),
      createProviderSettings()
    )
    await singleLabelResponsesHost.fetchModels({ suppressErrors: false })
    expect(String(fetchMock.mock.calls[5]?.[0])).toBe('https://responses/models')
  })

  it('rethrows HTML body-read transport errors and accepts valid JSON catalogs mislabeled as text/html', async () => {
    const socketReset = new TypeError('socket reset during HTML body')
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue({
        ok: true,
        status: 200,
        headers: new Headers({ 'Content-Type': 'text/html; charset=utf-8' }),
        text: () => Promise.reject(socketReset)
      } as unknown as Response)
    )
    const provider = new AiSdkProvider(createProvider(), createProviderSettings())
    await expect(provider.fetchModels({ suppressErrors: false })).rejects.toBe(socketReset)
    await expect(provider.check()).resolves.toEqual({
      isOk: false,
      errorMsg: 'socket reset during HTML body'
    })

    vi.stubGlobal(
      'fetch',
      vi.fn().mockImplementation(
        async () =>
          new Response(
            JSON.stringify({ object: 'list', data: [{ id: 'mislabeled-json-model' }] }),
            {
              status: 200,
              headers: { 'Content-Type': 'text/html; charset=utf-8' }
            }
          )
      )
    )
    const models = await provider.fetchModels({ suppressErrors: false })
    expect(models.map((model) => model.id)).toEqual(['mislabeled-json-model'])
  })

  it('preserves timeout and transport errors when response headers arrive before body stalls or disconnects', async () => {
    vi.useFakeTimers()
    try {
      const stalledBodyFetch = vi.fn().mockImplementation((_url: string, init?: RequestInit) =>
        Promise.resolve({
          ok: true,
          status: 200,
          headers: new Headers({ 'Content-Type': 'application/json' }),
          json: () =>
            new Promise((_resolve, reject) => {
              init?.signal?.addEventListener('abort', () => reject(init.signal?.reason), {
                once: true
              })
            })
        } as unknown as Response)
      )
      vi.stubGlobal('fetch', stalledBodyFetch)

      const provider = new AiSdkProvider(createProvider(), createProviderSettings())
      const pendingTimeout = expect(
        provider.fetchModels({ suppressErrors: false })
      ).rejects.toMatchObject({
        name: 'AbortError',
        code: 'provider_request_timeout'
      })

      await vi.advanceTimersByTimeAsync(12_000)
      await pendingTimeout
    } finally {
      vi.useRealTimers()
    }

    const socketResetError = new TypeError('fetch failed: socket hang up')
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue({
        ok: true,
        status: 200,
        headers: new Headers({ 'Content-Type': 'application/json' }),
        json: vi.fn().mockRejectedValue(socketResetError)
      })
    )
    const provider = new AiSdkProvider(createProvider(), createProviderSettings())
    await expect(provider.fetchModels({ suppressErrors: false })).rejects.toBe(socketResetError)
  })

  it('tags requestProviderJson timeouts with provider_request_timeout and does not double-fetch OpenAI-derived strategies', async () => {
    vi.useFakeTimers()
    try {
      const stalledFetch = vi.fn().mockImplementation(
        (_url: string, init?: RequestInit) =>
          new Promise<Response>((_resolve, reject) => {
            init?.signal?.addEventListener('abort', () => reject(init.signal?.reason), {
              once: true
            })
          })
      )
      vi.stubGlobal('fetch', stalledFetch)

      const openrouter = new AiSdkProvider(
        createProvider({
          id: 'openrouter',
          name: 'OpenRouter',
          baseUrl: 'https://openrouter.ai/api/v1'
        }),
        createProviderSettings()
      )
      const pending = expect(
        openrouter.fetchModels({ suppressErrors: false })
      ).rejects.toMatchObject({
        name: 'AbortError',
        code: 'provider_request_timeout'
      })

      await vi.advanceTimersByTimeAsync(12_000)
      await pending
      expect(stalledFetch).toHaveBeenCalledTimes(1)
    } finally {
      vi.useRealTimers()
    }
  })

  it('preserves cached catalog models when a gateway returns an HTTP-200 error or non-list JSON', async () => {
    const providerConfig = createProvider({ enable: true })
    const aiProvider = new AiSdkProvider(providerConfig, createProviderSettings())
    const persistedModels = [
      {
        id: 'gpt-5.4',
        name: 'gpt-5.4',
        group: 'default',
        providerId: providerConfig.id,
        isCustom: false
      }
    ]
    let storedModels = structuredClone(persistedModels)
    let catalogState: any

    const catalogService = new ProviderCatalogService({
      settings: {
        getProviders: () => [providerConfig],
        getProviderById: (id) => (id === providerConfig.id ? providerConfig : undefined),
        getRawProviderModels: () => storedModels,
        getRawCustomModels: () => [],
        getDbProviderModels: () => [],
        resolveEffectiveModels: (models) => models,
        getBatchModelStatus: (_id, modelIds) => Object.fromEntries(modelIds.map((m) => [m, true])),
        applyProviderCatalogUpdate: (_id, models, patch) => {
          if (models) storedModels = structuredClone(models)
          catalogState = { ...catalogState, ...patch, revision: (catalogState?.revision ?? 0) + 1 }
          return catalogState
        },
        getProviderCatalogState: () => catalogState,
        setProviderCatalogState: (_id, patch) => {
          catalogState = { ...catalogState, ...patch, revision: (catalogState?.revision ?? 0) + 1 }
          return catalogState
        },
        deleteProviderCatalogState: () => {
          catalogState = undefined
        },
        notifyModelsChanged: vi.fn(),
        refreshProviderDb: vi.fn()
      } as any,
      source: {
        fetchCatalog: () => aiProvider.fetchCatalog(),
        reloadModels: vi.fn()
      },
      publishEvent: vi.fn() as never
    })

    vi.stubGlobal(
      'fetch',
      vi
        .fn()
        .mockImplementation(async () =>
          Response.json({ status: 'ok', message: 'gateway root healthcheck' })
        )
    )
    const nonListRefresh = await catalogService.refresh(providerConfig.id, 'user')
    expect(nonListRefresh.status).toBe('failed')
    expect(nonListRefresh.errorCode).toBe('invalid-response')
    expect(storedModels).toEqual(persistedModels)

    vi.stubGlobal(
      'fetch',
      vi
        .fn()
        .mockImplementation(async () =>
          Response.json({ success: false, message: 'System maintenance' })
        )
    )
    const errorEnvelopeRefresh = await catalogService.refresh(providerConfig.id, 'user')
    expect(errorEnvelopeRefresh.status).toBe('failed')
    expect(storedModels).toEqual(persistedModels)
  })
})
