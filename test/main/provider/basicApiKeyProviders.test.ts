import type { ProviderSettingsPort } from '@/provider/settings'
import { getReasoningEffortOptions } from '@shared/types/model-db'
import type { LLM_PROVIDER } from '@shared/types/provider'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { DEFAULT_PROVIDERS } from '../../../src/main/provider/defaults'
import { resolveAiSdkProviderDefinition } from '../../../src/main/provider/providerRegistry'
import { AiSdkProvider } from '../../../src/main/provider/providers/aiSdkProvider'
import { ProviderSettings } from '../../../src/main/provider/settings'

const { mockGetProvider } = vi.hoisted(() => ({ mockGetProvider: vi.fn() }))

const originalFetch = global.fetch

vi.mock('electron', () => {
  const electronMock = {
    app: {
      getName: vi.fn(() => 'DeepChat'),
      getVersion: vi.fn(() => '0.0.0-test'),
      getPath: vi.fn(() => '/mock/path'),
      isReady: vi.fn(() => true),
      on: vi.fn()
    },
    ipcMain: {
      on: vi.fn(),
      handle: vi.fn(),
      removeHandler: vi.fn()
    }
  }
  return { ...electronMock, default: electronMock }
})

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

const createProvider = (overrides: Partial<LLM_PROVIDER>): LLM_PROVIDER => ({
  id: 'nvidia',
  name: 'NVIDIA',
  apiType: 'openai-completions',
  apiKey: 'test-key',
  baseUrl: 'https://integrate.api.nvidia.com/v1',
  enable: false,
  ...overrides
})

const createProviderSettings = (): ProviderSettingsPort =>
  ({
    getProviderModels: vi.fn().mockReturnValue([]),
    getCustomModels: vi.fn().mockReturnValue([]),
    getModelRouteConfig: vi.fn().mockReturnValue(undefined),
    getModelConfig: vi.fn().mockReturnValue(undefined),
    getSetting: vi.fn().mockReturnValue(undefined),
    setProviderModels: vi.fn(),
    getModelStatus: vi.fn().mockReturnValue(true),
    setModelConfig: vi.fn(),
    hasUserModelConfig: vi.fn().mockReturnValue(false)
  }) as unknown as ProviderSettingsPort

describe('basic API-key provider registrations', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    global.fetch = originalFetch
  })

  afterEach(() => {
    global.fetch = originalFetch
  })

  describe('AI API (aiapi.network)', () => {
    const createAiApiProvider = (overrides: Partial<LLM_PROVIDER> = {}) =>
      new AiSdkProvider(
        {
          ...DEFAULT_PROVIDERS.find(({ id }) => id === 'aiapi-network')!,
          apiKey: 'test-key',
          ...overrides
        },
        createProviderSettings()
      )

    it('reads model types, limits and features and checks the key against the list', async () => {
      const fetchMock = vi
        .fn()
        .mockResolvedValueOnce(
          Response.json({
            object: 'list',
            data: [
              {
                id: 'chat-model',
                name: 'Chat Model',
                owned_by: 'Lab',
                type: 'text',
                context_length: 128000,
                max_output_tokens: 16000,
                features: ['tools', 'vision']
              },
              { id: 'plain-model', type: 'text' },
              { id: 'image-model', name: 'Image Model', type: 'image' },
              { id: 'image-model-edit', name: 'Image Model (edit)', type: 'image' },
              { id: 'embedding-model', name: 'Embedding Model', type: 'embeddings' },
              { id: 'video-model', type: 'video' },
              { id: 'speech-model', type: 'audio' }
            ]
          })
        )
        .mockResolvedValueOnce(new Response('Unauthorized', { status: 401 }))
      global.fetch = fetchMock
      const provider = createAiApiProvider()

      const models = await provider.fetchModels({ suppressErrors: false })
      expect(models.map(({ id, type }) => [id, type])).toEqual([
        ['chat-model', 'chat'],
        ['plain-model', 'chat'],
        ['image-model', 'imageGeneration'],
        ['embedding-model', 'embedding']
      ])
      expect(models[0]).toMatchObject({
        name: 'Chat Model',
        ownedBy: 'Lab',
        contextLength: 128000,
        maxTokens: 16000,
        functionCall: true,
        vision: true,
        reasoning: false
      })
      expect(models[1]).not.toHaveProperty('functionCall')
      expect(models[2]).toMatchObject({ functionCall: false, vision: false, reasoning: false })
      await expect(provider.check()).resolves.toMatchObject({ isOk: false })
      for (const [target, init] of fetchMock.mock.calls) {
        expect(target).toBe('https://api.aiapi.network/v1/models')
        expect(init.headers.Authorization).toBe('Bearer test-key')
      }
    })

    it('shows the balance and hides it where the key or gateway cannot read it', async () => {
      const fetchMock = vi
        .fn()
        .mockResolvedValueOnce(Response.json({ balance_usd: 12.5, spent_this_month_usd: 3.25 }))
        .mockResolvedValueOnce(new Response('{}', { status: 403 }))
        .mockResolvedValueOnce(new Response('{}', { status: 404 }))
        .mockResolvedValueOnce(new Response('{}', { status: 401 }))
      global.fetch = fetchMock
      const provider = createAiApiProvider({ baseUrl: 'https://proxy.test/v1/' })

      await expect(provider.getKeyStatus()).resolves.toEqual({
        usage: '$3.25',
        limit_remaining: '$12.50',
        remainNum: 12.5
      })
      expect(fetchMock.mock.calls[0][0]).toBe('https://proxy.test/v1/credits')
      await expect(provider.getKeyStatus()).resolves.toBeNull()
      await expect(provider.getKeyStatus()).resolves.toBeNull()
      await expect(provider.getKeyStatus()).rejects.toMatchObject({ status: 401 })
    })
  })

  it('lists only QuickSilver Pro chat models and checks the key against the list', async () => {
    const defaults = DEFAULT_PROVIDERS.find(({ id }) => id === 'quicksilverpro')!
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        Response.json({
          object: 'list',
          data: [
            {
              id: 'deepseek-v4.1-flash-1214',
              object: 'model',
              owned_by: 'quicksilverpro',
              context_length: 1048576,
              pricing: { prompt: '0.0000000750', completion: '0.0000003000' }
            },
            { id: 'jev-1.13', object: 'model', context_length: 32000 },
            { id: 'trio-spark-v1.3', object: 'model', context_length: 1024 },
            { id: 'flux.2-pro', object: 'model', owned_by: 'quicksilverpro' },
            { id: 'qwen3-tts', object: 'model', supported_apis: ['audio.speech'] }
          ]
        })
      )
      .mockResolvedValueOnce(new Response('Unauthorized', { status: 401 }))
    global.fetch = fetchMock
    const provider = new AiSdkProvider(
      { ...defaults, apiKey: 'test-key' },
      createProviderSettings()
    )

    const models = await provider.fetchModels({ suppressErrors: false })
    expect(models).toHaveLength(1)
    expect(models[0]).toMatchObject({
      id: 'deepseek-v4.1-flash-1214',
      providerId: 'quicksilverpro',
      contextLength: 1048576
    })
    // The list has no capability fields, so tools and vision stay with the model catalog.
    expect(models[0]).not.toHaveProperty('functionCall')
    expect(models[0]).not.toHaveProperty('vision')
    await expect(provider.check()).resolves.toMatchObject({ isOk: false })
    expect(fetchMock).toHaveBeenCalledTimes(2)
    for (const [target, init] of fetchMock.mock.calls) {
      expect(target).toBe('https://api.quicksilverpro.io/v1/models')
      expect(init.headers.Authorization).toBe('Bearer test-key')
    }
  })

  it('checks the Nodecode key and discovers only Cyber v1 with its advertised limits', async () => {
    const defaults = DEFAULT_PROVIDERS.find(({ id }) => id === 'nodecode')!
    expect(defaults).toMatchObject({
      name: 'Nodecode',
      enable: false,
      apiType: 'openai-completions',
      apiKey: '',
      baseUrl: 'https://api.nodecode.ai/v1',
      websites: { apiKey: 'https://nodecode.ai/account/keys' }
    })
    expect(resolveAiSdkProviderDefinition(defaults)).toMatchObject({
      runtimeKind: 'openai-compatible',
      credentialStrategy: 'api-key',
      checkStrategy: 'fetch-models',
      modelSource: 'nodecode',
      embeddingStrategy: 'none'
    })
    const fetchMock = vi.fn().mockResolvedValue(
      Response.json({
        data: [
          { id: 'nodecode-decide-v1', kind: 'chat' },
          { id: 'nodecode-image-v1', kind: 'image' },
          {
            id: 'nodecode-cyber-v1',
            kind: 'chat',
            context_length: 1048576,
            max_output_tokens: 131072
          }
        ]
      })
    )
    global.fetch = fetchMock
    const missingKey = new AiSdkProvider(defaults, createProviderSettings())
    expect(await missingKey.check()).toMatchObject({ isOk: false, errorMsg: 'Missing API key' })
    expect(fetchMock).not.toHaveBeenCalled()

    const provider = new AiSdkProvider(
      { ...defaults, apiKey: 'test-key' },
      createProviderSettings()
    )
    expect(await provider.fetchModels({ suppressErrors: false })).toEqual([
      expect.objectContaining({
        id: 'nodecode-cyber-v1',
        providerId: 'nodecode',
        contextLength: 1048576,
        maxTokens: 131072
      })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'https://api.nodecode.ai/v1/models',
      expect.objectContaining({
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
    fetchMock.mockResolvedValueOnce(Response.json({ error: 'invalid key' }, { status: 401 }))
    expect(await provider.check()).toMatchObject({ isOk: false })
  })

  it('loads Fireworks catalog identities and rejects a missing key without network access', async () => {
    const defaults = DEFAULT_PROVIDERS.find(({ id }) => id === 'fireworks')!
    expect(defaults.baseUrl).toBe('https://api.fireworks.ai/inference/v1')
    const modelId = 'accounts/fireworks/models/gpt-oss-120b'
    mockGetProvider.mockReturnValue({
      id: 'fireworks-ai',
      models: [{ id: modelId, display_name: 'GPT OSS 120B' }]
    })
    const provider = new AiSdkProvider(defaults, createProviderSettings())
    expect(await provider.fetchModels({ suppressErrors: false })).toEqual([
      {
        id: modelId,
        name: 'GPT OSS 120B',
        group: 'default',
        providerId: 'fireworks',
        isCustom: false
      }
    ])
    expect(mockGetProvider).toHaveBeenCalledWith('fireworks-ai')
    expect(await provider.check()).toMatchObject({ isOk: false })
  })

  it('resolves OpenAI-compatible providers through provider-db backed definitions', () => {
    const expectations = [
      ['nvidia', 'nvidia', 'microsoft/phi-4-mini-instruct'],
      ['huggingface', 'huggingface', 'Qwen/Qwen3-Coder-Next'],
      ['moonshot-ai', 'moonshot-ai', 'kimi-k2-0905-preview'],
      ['stepfun', 'stepfun', 'step-3.5-flash'],
      ['stepfun-step-plan', 'stepfun-step-plan', 'step-3.7-flash'],
      ['upstage', 'upstage', 'solar-mini'],
      ['alibaba-token-plan', 'alibaba-token-plan', 'deepseek-v4-flash'],
      ['alibaba-token-plan-cn', 'alibaba-token-plan-cn', 'deepseek-v4-flash']
    ] as const

    for (const [providerId, sourceId, checkModelId] of expectations) {
      expect(
        resolveAiSdkProviderDefinition(
          createProvider({
            id: providerId
          })
        )
      ).toMatchObject({
        runtimeKind: 'openai-compatible',
        modelSource: 'provider-db',
        providerDbSourceId: sourceId,
        checkStrategy: 'generate-text',
        credentialStrategy: 'api-key',
        checkModelId
      })
    }
  })

  it('resolves OpenCode Go through its mixed-route provider definition', () => {
    expect(
      resolveAiSdkProviderDefinition(
        createProvider({
          id: 'opencode-go',
          name: 'OpenCode Go',
          baseUrl: 'https://opencode.ai/zen/go/v1'
        })
      )
    ).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'opencode-go',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      routeStrategy: 'opencode-go',
      embeddingStrategy: 'none',
      checkModelId: 'kimi-k2.7-code'
    })
  })

  it('resolves DaoXE through authenticated OpenAI-compatible model discovery', () => {
    expect(
      resolveAiSdkProviderDefinition(
        createProvider({
          id: 'daoxe',
          name: 'DaoXE',
          baseUrl: 'https://daoxe.com/v1'
        })
      )
    ).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      routeStrategy: 'none',
      embeddingStrategy: 'openai'
    })
  })

  it('discovers AstrLink models with a user token and the configured local port', async () => {
    const defaults = DEFAULT_PROVIDERS.find(({ id }) => id === 'astrlink')!
    expect(defaults).toMatchObject({
      name: 'AstrLink',
      apiType: 'openai-completions',
      apiKey: '',
      baseUrl: 'http://127.0.0.1:18317/v1',
      enable: false,
      websites: { defaultBaseUrl: 'http://127.0.0.1:18317/v1' }
    })
    expect(DEFAULT_PROVIDERS.indexOf(defaults)).toBeLessThan(
      DEFAULT_PROVIDERS.findIndex(({ id }) => id === 'magpie')
    )
    expect(resolveAiSdkProviderDefinition(defaults)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [
          { id: 'claude-sonnet-4-6', owned_by: 'anthropic' },
          { id: 'my-routing-alias', owned_by: 'system' }
        ],
        has_more: false
      })
    )
    global.fetch = fetchMock
    const missingToken = new AiSdkProvider(defaults, createProviderSettings())
    fetchMock.mockResolvedValueOnce(new Response('Unauthorized', { status: 401 }))
    expect(await missingToken.check()).toMatchObject({ isOk: false })

    const provider = new AiSdkProvider(
      { ...defaults, apiKey: 'astrlink-test-token', baseUrl: 'http://127.0.0.1:28419/v1' },
      createProviderSettings()
    )
    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({
        id: 'claude-sonnet-4-6',
        providerId: 'astrlink',
        ownedBy: 'anthropic'
      }),
      expect.objectContaining({
        id: 'my-routing-alias',
        providerId: 'astrlink',
        ownedBy: 'system'
      })
    ])
    await expect(provider.check()).resolves.toEqual({ isOk: true, errorMsg: null })
    expect(fetchMock).toHaveBeenCalledWith(
      'http://127.0.0.1:28419/v1/models',
      expect.objectContaining({
        headers: expect.objectContaining({ Authorization: 'Bearer astrlink-test-token' })
      })
    )

    fetchMock.mockImplementation(async () => new Response('Unauthorized', { status: 401 }))
    expect(await provider.check()).toMatchObject({ isOk: false })
  })

  it('discovers Magpie models and routing groups with the built-in local credentials', async () => {
    const defaults = DEFAULT_PROVIDERS.find(({ id }) => id === 'magpie')!
    expect(defaults).toMatchObject({
      name: 'Magpie',
      apiType: 'openai-completions',
      apiKey: 'magpie',
      baseUrl: 'http://127.0.0.1:3425/v1',
      enable: false,
      websites: { defaultBaseUrl: 'http://127.0.0.1:3425/v1' }
    })
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [
          { id: 'codex/gpt-5.6-luna', owned_by: 'codex' },
          { id: 'group/auto-gpt-5-6-luna', owned_by: 'codex' }
        ]
      })
    )
    global.fetch = fetchMock as typeof fetch

    const provider = new AiSdkProvider(defaults, createProviderSettings())
    expect(resolveAiSdkProviderDefinition(defaults)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      embeddingStrategy: 'none'
    })
    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({
        id: 'codex/gpt-5.6-luna',
        providerId: 'magpie',
        ownedBy: 'codex'
      }),
      expect.objectContaining({
        id: 'group/auto-gpt-5-6-luna',
        providerId: 'magpie',
        ownedBy: 'codex'
      })
    ])
    await expect(provider.check()).resolves.toEqual({ isOk: true, errorMsg: null })
    expect(fetchMock).toHaveBeenCalledWith(
      'http://127.0.0.1:3425/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer magpie' })
      })
    )
  })

  it('discovers AnonRouter models over authenticated OpenAI-compatible discovery', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'anonrouter')!
    expect(defaults).toBeDefined()
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [
          { id: 'meta-llama/llama-3.3-70b', object: 'model', owned_by: 'tinfoil' },
          { id: 'openai/gpt-oss-120b', object: 'model', owned_by: 'venice' }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch

    const config = { ...defaults, apiKey: 'test-key' }
    const provider = new AiSdkProvider(config, createProviderSettings())
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      routeStrategy: 'none',
      embeddingStrategy: 'openai'
    })

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({
        id: 'meta-llama/llama-3.3-70b',
        name: 'meta-llama/llama-3.3-70b',
        providerId: 'anonrouter',
        ownedBy: 'tinfoil'
      }),
      expect.objectContaining({
        id: 'openai/gpt-oss-120b',
        providerId: 'anonrouter',
        ownedBy: 'venice'
      })
    ])
    await expect(provider.check()).resolves.toEqual({ isOk: true, errorMsg: null })
    expect(fetchMock).toHaveBeenCalledWith(
      'https://api.anonrouter.ai/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it('lists Requesty managed policies ahead of the authenticated catalog', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'requesty')!
    expect(defaults).toBeDefined()
    const fetchMock = vi.fn().mockImplementation(async (url: string) =>
      Response.json({
        object: 'list',
        data: url.endsWith('/models/managed')
          ? [
              {
                id: 'gpt-5.4-mini',
                api: 'chat',
                context_window: 400000,
                max_output_tokens: 128000,
                supports_tool_calling: true,
                supports_vision: true,
                supports_reasoning: true
              }
            ]
          : [
              {
                id: 'openai/gpt-4o-mini',
                api: 'chat',
                context_window: 128000,
                max_output_tokens: 16384,
                supports_tool_calling: true,
                supports_vision: true,
                supports_reasoning: false,
                description: 'GPT-4o mini'
              },
              { id: 'openai/text-embedding-3-small', api: 'embedding' }
            ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch

    const config = { ...defaults, apiKey: 'test-key' }
    const provider = new AiSdkProvider(config, createProviderSettings())
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'requesty',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      routeStrategy: 'none',
      embeddingStrategy: 'openai'
    })

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({
        id: 'gpt-5.4-mini',
        group: 'Managed',
        providerId: 'requesty',
        contextLength: 400000,
        maxTokens: 128000,
        vision: true,
        functionCall: true,
        reasoning: true
      }),
      expect.objectContaining({
        id: 'openai/gpt-4o-mini',
        group: 'default',
        providerId: 'requesty',
        contextLength: 128000,
        maxTokens: 16384,
        description: 'GPT-4o mini',
        reasoning: false,
        type: 'chat'
      }),
      expect.objectContaining({
        id: 'openai/text-embedding-3-small',
        group: 'default',
        providerId: 'requesty',
        type: 'embedding'
      })
    ])
    await expect(provider.check()).resolves.toEqual({ isOk: true, errorMsg: null })
    expect(fetchMock).toHaveBeenCalledWith(
      'https://router.requesty.ai/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it('reads LiteLLM aliases with their capabilities from the proxy model info', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'litellm')!
    expect(defaults).toMatchObject({ baseUrl: 'http://localhost:4000/v1', apiKey: '' })
    const deployment = {
      model_name: 'smart',
      model_info: {
        mode: 'chat',
        litellm_provider: 'vertex_ai-language-models',
        max_input_tokens: 1048576,
        max_output_tokens: 65535,
        supports_vision: true,
        supports_function_calling: true,
        supports_reasoning: true
      }
    }
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        data: [
          deployment,
          deployment,
          { model_name: 'fast', model_info: { mode: 'chat', litellm_provider: 'openai' } },
          { model_name: 'embed', model_info: { mode: 'embedding', litellm_provider: 'openai' } },
          {
            model_name: 'draw',
            model_info: { mode: 'image_generation', litellm_provider: 'openai' }
          },
          { model_name: 'speak', model_info: { mode: 'audio_speech', litellm_provider: 'openai' } },
          {
            model_name: 'clip',
            model_info: { mode: 'video_generation', litellm_provider: 'openai' }
          },
          { model_name: 'rank', model_info: { mode: 'rerank', litellm_provider: 'cohere' } },
          { model_name: '*', model_info: { mode: 'chat', litellm_provider: 'openai' } },
          { model_name: 'openai/*', model_info: { mode: 'chat', litellm_provider: 'openai' } },
          {
            model_name: 'code',
            model_info: { mode: 'chat', litellm_provider: 'text-completion-codestral' }
          },
          {
            model_name: 'pool',
            model_info: {
              mode: 'chat',
              litellm_provider: 'openai',
              max_input_tokens: 1047576,
              max_output_tokens: 32768,
              supports_vision: true,
              supports_function_calling: true
            }
          },
          {
            model_name: 'pool',
            model_info: {
              mode: 'chat',
              litellm_provider: 'azure',
              max_input_tokens: 128000,
              max_output_tokens: 16384,
              supports_vision: false,
              supports_function_calling: true
            }
          }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch

    const provider = new AiSdkProvider({ ...defaults }, createProviderSettings())
    expect(resolveAiSdkProviderDefinition(defaults)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'litellm',
      checkStrategy: 'fetch-models',
      embeddingStrategy: 'openai'
    })
    expect(resolveAiSdkProviderDefinition(defaults).credentialStrategy).toBeUndefined()

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({
        id: 'smart',
        group: 'vertex_ai',
        providerId: 'litellm',
        type: 'chat',
        contextLength: 1048576,
        maxTokens: 65535,
        vision: true,
        functionCall: true,
        reasoning: true
      }),
      expect.objectContaining({ id: 'fast', group: 'openai', type: 'chat' }),
      expect.objectContaining({ id: 'embed', group: 'openai', type: 'embedding' }),
      expect.objectContaining({ id: 'draw', group: 'openai', type: 'imageGeneration' }),
      expect.objectContaining({ id: 'speak', group: 'openai', type: 'tts' }),
      expect.objectContaining({ id: 'clip', group: 'openai', type: 'videoGeneration' }),
      expect.objectContaining({ id: 'code', group: 'codestral', type: 'chat' }),
      expect.objectContaining({
        id: 'pool',
        group: 'openai',
        contextLength: 128000,
        maxTokens: 16384,
        vision: false,
        functionCall: true
      })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'http://localhost:4000/model/info',
      expect.objectContaining({ method: 'GET' })
    )
    await expect(provider.check()).resolves.toEqual({ isOk: true, errorMsg: null })
  })

  it.each([false, true])(
    'keeps incomplete LiteLLM deployment capabilities disabled (reversed: %s)',
    async (reversed) => {
      const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'litellm')!
      const deployments = [
        {
          model_name: 'pool',
          model_info: {
            mode: 'chat',
            supports_vision: true,
            supports_function_calling: true,
            supports_reasoning: true
          }
        },
        { model_name: 'pool', model_info: { mode: 'chat' } }
      ]
      if (reversed) deployments.reverse()
      global.fetch = vi.fn().mockImplementation(async () => Response.json({ data: deployments }))

      const provider = new AiSdkProvider({ ...defaults }, createProviderSettings())
      await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
        expect.objectContaining({
          id: 'pool',
          vision: false,
          functionCall: false,
          reasoning: false
        })
      ])
    }
  )

  it('reports LiteLLM virtual key spend and remaining budget', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'litellm')!
    const fetchMock = vi
      .fn()
      .mockImplementation(async (url: string) =>
        url.endsWith('/key/info') && !url.includes('/v1/')
          ? Response.json({ key: 'sk-virtual', info: { spend: 1.25, max_budget: 5 } })
          : new Response('Not Found', { status: 404 })
      )
    global.fetch = fetchMock as unknown as typeof fetch

    const provider = new AiSdkProvider(
      { ...defaults, apiKey: 'sk-virtual' },
      createProviderSettings()
    )

    await expect(provider.getKeyStatus()).resolves.toEqual({
      usage: '$1.25',
      limit_remaining: '$3.75',
      remainNum: 3.75
    })
    expect(fetchMock).toHaveBeenCalledWith(
      'http://localhost:4000/key/info',
      expect.objectContaining({
        headers: expect.objectContaining({ Authorization: 'Bearer sk-virtual' })
      })
    )
  })

  it('reports no LiteLLM key status for the master key or a keyless proxy', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'litellm')!
    const fetchMock = vi
      .fn()
      .mockImplementation(async () =>
        Response.json({ error: { message: 'Key not found in database' } }, { status: 404 })
      )
    global.fetch = fetchMock as unknown as typeof fetch

    const keyless = new AiSdkProvider({ ...defaults }, createProviderSettings())
    await expect(keyless.getKeyStatus()).resolves.toBeNull()
    expect(fetchMock).not.toHaveBeenCalled()

    const master = new AiSdkProvider({ ...defaults, apiKey: 'sk-master' }, createProviderSettings())
    await expect(master.getKeyStatus()).resolves.toBeNull()
  })

  it('times out stalled LiteLLM key status requests', async () => {
    vi.useFakeTimers()
    try {
      const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'litellm')!
      global.fetch = vi.fn().mockImplementation(
        (_url: string, init?: RequestInit) =>
          new Promise<Response>((_resolve, reject) => {
            init?.signal?.addEventListener('abort', () => reject(init.signal?.reason), {
              once: true
            })
          })
      )
      const provider = new AiSdkProvider(
        { ...defaults, apiKey: 'sk-virtual' },
        createProviderSettings()
      )
      const result = expect(provider.getKeyStatus()).rejects.toMatchObject({
        name: 'AbortError',
        code: 'provider_request_timeout'
      })

      await vi.advanceTimersByTimeAsync(12_000)
      await result
      expect(vi.getTimerCount()).toBe(0)
    } finally {
      vi.useRealTimers()
    }
  })

  it.each([401, 403, 404, 'single-model'] as const)(
    'falls back to LiteLLM /models when model info returns %s',
    async (status) => {
      const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'litellm')!
      const fetchMock = vi.fn().mockImplementation(async (url: string) => {
        if (url.endsWith('/model/info')) {
          if (status === 'single-model') {
            return Response.json({
              data: {
                model_name: '*',
                litellm_params: { model: 'gpt-4.1-mini' },
                model_info: { mode: 'chat' }
              }
            })
          }
          return new Response('Unavailable', { status })
        }
        return Response.json({
          object: 'list',
          data: [
            { id: 'gpt-4.1-mini', object: 'model' },
            { id: 'openai/*', object: 'model' }
          ]
        })
      })
      global.fetch = fetchMock as unknown as typeof fetch
      vi.spyOn(console, 'warn').mockImplementation(() => {})

      const provider = new AiSdkProvider(
        { ...defaults, apiKey: 'sk-virtual' },
        createProviderSettings()
      )

      await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
        expect.objectContaining({ id: 'gpt-4.1-mini', group: 'default', providerId: 'litellm' })
      ])
      expect(fetchMock).toHaveBeenLastCalledWith(
        'http://localhost:4000/v1/models',
        expect.objectContaining({
          headers: expect.objectContaining({ Authorization: 'Bearer sk-virtual' })
        })
      )
    }
  )

  it('surfaces LiteLLM model info errors other than a hidden route', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'litellm')!
    const fetchMock = vi
      .fn()
      .mockImplementation(async (url: string) =>
        url.endsWith('/model/info')
          ? new Response('Internal Server Error', { status: 500 })
          : Response.json({ object: 'list', data: [{ id: 'gpt-4.1-mini', object: 'model' }] })
      )
    global.fetch = fetchMock as unknown as typeof fetch

    const provider = new AiSdkProvider(
      { ...defaults, apiKey: 'sk-virtual' },
      createProviderSettings()
    )

    await expect(provider.fetchModels({ suppressErrors: false })).rejects.toThrow(
      'Internal Server Error'
    )
    expect(fetchMock).toHaveBeenCalledTimes(1)
  })

  it('lists DemonRoute models from the authenticated OpenAI-compatible catalog', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'demonroute')!
    expect(defaults).toBeDefined()
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [
          {
            id: 'dolphin3-0-llama3-1-8b',
            object: 'model',
            context_length: 131072,
            description: 'No lecture layer. Answers the prompt you actually wrote.'
          },
          {
            id: 'hermes-3-llama-3-1-8b',
            object: 'model',
            context_window: 131072,
            max_tokens: 16384
          }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch

    const config = { ...defaults, apiKey: 'test-key' }
    const provider = new AiSdkProvider(config, createProviderSettings())
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'demonroute',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      routeStrategy: 'none',
      embeddingStrategy: 'openai'
    })

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({
        id: 'dolphin3-0-llama3-1-8b',
        group: 'default',
        providerId: 'demonroute',
        contextLength: 131072,
        description: 'No lecture layer. Answers the prompt you actually wrote.',
        type: 'chat'
      }),
      expect.objectContaining({
        id: 'hermes-3-llama-3-1-8b',
        group: 'default',
        providerId: 'demonroute',
        contextLength: 131072,
        maxTokens: 16384,
        type: 'chat'
      })
    ])
    await expect(provider.check()).resolves.toEqual({ isOk: true, errorMsg: null })
    expect(fetchMock).toHaveBeenCalledWith(
      'https://api.demonroute.com/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it('discovers Opper pool and pinned-route models over authenticated discovery', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'opper')!
    expect(defaults).toBeDefined()
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [
          { id: 'claude-sonnet-4-6', object: 'model', owned_by: 'opper' },
          { id: 'anthropic/claude-sonnet-4-6', object: 'model', owned_by: 'anthropic' }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch

    const config = { ...defaults, apiKey: 'test-key' }
    const provider = new AiSdkProvider(config, createProviderSettings())
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      routeStrategy: 'none',
      embeddingStrategy: 'openai'
    })

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({
        id: 'claude-sonnet-4-6',
        name: 'claude-sonnet-4-6',
        providerId: 'opper',
        ownedBy: 'opper'
      }),
      expect.objectContaining({
        id: 'anthropic/claude-sonnet-4-6',
        providerId: 'opper',
        ownedBy: 'anthropic'
      })
    ])
    await expect(provider.check()).resolves.toEqual({ isOk: true, errorMsg: null })
    expect(fetchMock).toHaveBeenCalledWith(
      'https://api.opper.ai/v3/compat/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it('resolves AI Stupid Level as a text-only API-key gateway with model discovery', () => {
    expect(
      resolveAiSdkProviderDefinition(DEFAULT_PROVIDERS.find(({ id }) => id === 'aistupidlevel')!)
    ).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      routeStrategy: 'none',
      embeddingStrategy: 'openai',
      textOnlyInput: true
    })
  })

  it('resolves Cheaper Inference through authenticated OpenAI-compatible model discovery', () => {
    expect(
      resolveAiSdkProviderDefinition(
        createProvider({
          id: 'cheaper-inference',
          name: 'Cheaper Inference',
          baseUrl: 'https://api.cheaperinference.com/v1'
        })
      )
    ).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      routeStrategy: 'none',
      embeddingStrategy: 'none'
    })
  })

  it('discovers JembatanAI models with the configured key', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'jembatanai')!
    expect(defaults).toMatchObject({
      name: 'JembatanAI',
      enable: false,
      apiType: 'openai-completions'
    })
    const config = { ...defaults, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
    const fetchMock = vi.fn().mockResolvedValue(Response.json({ data: [{ id: 'catalog-model' }] }))
    global.fetch = fetchMock
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'catalog-model', providerId: 'jembatanai' })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'https://freeai.jembatanai.com/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it('discovers only supported Infer GPT text routes for the Responses driver', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'infer')!
    expect(defaults).toMatchObject({
      name: 'Infer',
      enable: false,
      apiType: 'openai-responses',
      baseUrl: 'https://infer.flow7.org/v1'
    })
    const config = { ...defaults, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-responses',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
    const fetchMock = vi.fn().mockResolvedValue(
      Response.json({
        data: [
          { id: 'infer/gpt-5.6-terra:balanced', relay: { tier: 'balanced' } },
          { id: 'infer/gemini-3.1-pro:official' },
          { id: 'infer/gpt-6-video:stable', relay: { generation: { unit: 'second' } } },
          { id: 'infer/claude-opus-5-5:low-cost', relay: { tier: 'low-cost' } },
          {
            id: 'infer/kling-3.0:stable',
            relay: { tier: 'stable', generation: { unit: 'second', prices: {} } }
          }
        ]
      })
    )
    global.fetch = fetchMock
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'infer/gpt-5.6-terra:balanced', providerId: 'infer' })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'https://infer.flow7.org/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it('resolves LLMTR through a chat check because the model catalog is public', () => {
    expect(
      resolveAiSdkProviderDefinition(
        createProvider({
          id: 'llmtr',
          name: 'LLMTR',
          baseUrl: 'https://llmtr.com/v1'
        })
      )
    ).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      routeStrategy: 'none',
      embeddingStrategy: 'none',
      checkModelId: 'qwen/qwen3.8-27b-free'
    })
  })

  it('registers Synap as a disabled OpenAI-compatible profile checked with a chat request', () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'synap')!
    expect(defaults).toMatchObject({
      name: 'Synap',
      apiType: 'openai-completions',
      baseUrl: 'https://synap402.com/v1',
      enable: false
    })
    expect(resolveAiSdkProviderDefinition({ ...defaults, apiKey: 'test-key' })).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      routeStrategy: 'none',
      embeddingStrategy: 'none',
      checkModelId: 'qwen3-coder-30b'
    })
  })

  it('lists only API Store chat models and keeps the catalog limits', async () => {
    const defaults = DEFAULT_PROVIDERS.find(({ id }) => id === 'apistore')!
    const fetchMock = vi.fn().mockResolvedValue(
      Response.json({
        object: 'list',
        data: [
          { id: 'seedream-5.5', kind: 'image', owned_by: 'apigw', name: 'Seedream 5.5' },
          { id: 'seedance-2-0', kind: 'video', owned_by: 'apigw' },
          {
            id: 'deepseek-v4-1-flash',
            kind: 'chat',
            owned_by: 'apigw',
            context_length: 1048576,
            max_output_tokens: 393216
          },
          // A value the catalog leaves out stays unset instead of becoming a guess.
          { id: 'claude-haiku-5-5', kind: 'chat', context_length: null },
          // A record with no kind is not known to be a chat model.
          { id: 'unlabelled' },
          { id: '  ', kind: 'chat' },
          { id: 7, kind: 'chat' }
        ]
      })
    )
    global.fetch = fetchMock
    const provider = new AiSdkProvider(
      { ...defaults, apiKey: 'test-key' },
      createProviderSettings()
    )

    expect(await provider.fetchModels({ suppressErrors: false })).toEqual([
      {
        id: 'deepseek-v4-1-flash',
        name: 'deepseek-v4-1-flash',
        group: 'default',
        providerId: 'apistore',
        isCustom: false,
        type: 'chat',
        contextLength: 1048576,
        maxTokens: 393216,
        ownedBy: 'apigw'
      },
      {
        id: 'claude-haiku-5-5',
        name: 'claude-haiku-5-5',
        group: 'default',
        providerId: 'apistore',
        isCustom: false,
        type: 'chat'
      }
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'https://api.apistore.cloud/v1/models',
      expect.objectContaining({ method: 'GET' })
    )
  })

  it('resolves Straitly with OpenAI-compatible discovery and a text-generation check', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'straitly')!
    expect(defaults).toBeDefined()
    const config = { ...defaults, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      routeStrategy: 'none',
      embeddingStrategy: 'none',
      checkModelId: 'claude-haiku-5-5'
    })
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        data: [
          { id: 'claude-haiku-5-5', name: 'Claude Haiku 5.5' },
          { id: 'deepseek/deepseek-v4-1-flash-1017', name: 'DeepSeek V4.1 Flash' }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'claude-haiku-5-5', providerId: 'straitly' }),
      expect.objectContaining({ id: 'deepseek/deepseek-v4-1-flash-1017', providerId: 'straitly' })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'https://api.straitly.ai/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it('resolves Morse with OpenAI-compatible discovery and a text-generation check', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'morse')!
    expect(defaults).toBeDefined()
    const config = { ...defaults, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      routeStrategy: 'none',
      embeddingStrategy: 'none',
      checkModelId: 'deepseek/deepseek-v4.1-flash'
    })
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        data: [
          { id: 'deepseek/deepseek-v4.1-flash', label: 'DeepSeek V4.1 Flash' },
          { id: 'z-ai/glm-5.3', label: 'GLM 5.3' }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'deepseek/deepseek-v4.1-flash', providerId: 'morse' }),
      expect.objectContaining({ id: 'z-ai/glm-5.3', providerId: 'morse' })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'https://inference.trymorse.ai/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it('checks Impact Relay credentials against its live model catalog and uses its capabilities', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'impact-relay')!
    expect(defaults).toBeDefined()
    const config = { ...defaults, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'impact-relay',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      routeStrategy: 'none',
      embeddingStrategy: 'none'
    })
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [
          {
            id: 'gpt-6.2-sol',
            display_name: 'GPT-6.2 Sol',
            context_length: 872000,
            max_output_tokens: 128000,
            capabilities: ['reasoning', 'tools'],
            architecture: { input_modalities: ['text', 'image'] },
            reasoning_efforts: ['low', 'medium', 'high']
          },
          {
            id: 'auto',
            name: 'Impact Auto',
            capabilities: ['reasoning', 'vision', 'tools'],
            reasoning_efforts: []
          }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({
        id: 'gpt-6.2-sol',
        name: 'GPT-6.2 Sol',
        contextLength: 872000,
        maxTokens: 128000,
        vision: true,
        functionCall: true,
        reasoning: true,
        reasoningEffortOptions: ['low', 'medium', 'high']
      }),
      expect.objectContaining({ id: 'auto', name: 'Impact Auto', vision: true, reasoning: true })
    ])
    fetchMock.mockResolvedValueOnce(new Response('Invalid API key', { status: 401 }))
    await expect(provider.check()).resolves.toMatchObject({ isOk: false })
    expect(fetchMock).toHaveBeenLastCalledWith(
      'https://api.impact-relay.com/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it('does not send an Impact Relay key to another service when its base URL is empty', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'impact-relay')!
    const provider = new AiSdkProvider(
      { ...defaults, apiKey: 'test-key', baseUrl: '' },
      createProviderSettings()
    )
    const fetchMock = vi.fn()
    global.fetch = fetchMock
    await expect(provider.check()).resolves.toMatchObject({ isOk: false })
    expect(fetchMock).not.toHaveBeenCalled()
  })

  it('resolves UncensoredLabs with live capability discovery and a text-generation check', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'uncensoredlabs')!
    expect(defaults).toBeDefined()
    const config = { ...defaults, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'uncensoredlabs',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      routeStrategy: 'none',
      embeddingStrategy: 'none',
      checkModelId: 'deepseek-v4.1-flash-fast'
    })
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [
          {
            id: 'deepseek-v4.1-flash-abliterated-fast',
            owned_by: 'DeepSeek',
            name: 'DeepSeek V4.1 Flash 1017 Fast Abliterated',
            description: 'Abliterated model weights.',
            context_length: 1048576,
            max_output_tokens: 65536,
            capabilities: ['text', 'streaming', 'tools', 'images'],
            reasoning_efforts: ['none', 'low', 'high', 'max']
          },
          {
            id: 'glm-5.3-abliterated',
            owned_by: 'Zhipu AI',
            name: 'GLM-5.3 Abliterated',
            context_length: 1048576,
            max_output_tokens: 131072,
            capabilities: ['text', 'streaming', 'tools'],
            reasoning_efforts: ['low', 'high', 'max']
          },
          { id: 'example/partial' },
          { id: '  ' }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    const discoveredModels = await provider.fetchModels({ suppressErrors: false })
    expect(discoveredModels).toEqual([
      {
        id: 'deepseek-v4.1-flash-abliterated-fast',
        name: 'DeepSeek V4.1 Flash 1017 Fast Abliterated',
        group: 'default',
        providerId: 'uncensoredlabs',
        isCustom: false,
        type: 'chat',
        contextLength: 1048576,
        maxTokens: 65536,
        vision: true,
        functionCall: true,
        reasoning: true,
        reasoningEffortOptions: ['none', 'low', 'high', 'max'],
        description: 'Abliterated model weights.',
        ownedBy: 'DeepSeek'
      },
      {
        id: 'glm-5.3-abliterated',
        name: 'GLM-5.3 Abliterated',
        group: 'default',
        providerId: 'uncensoredlabs',
        isCustom: false,
        type: 'chat',
        contextLength: 1048576,
        maxTokens: 131072,
        vision: false,
        functionCall: true,
        reasoning: true,
        reasoningEffortOptions: ['low', 'high', 'max'],
        ownedBy: 'Zhipu AI'
      },
      {
        id: 'example/partial',
        name: 'example/partial',
        group: 'default',
        providerId: 'uncensoredlabs',
        isCustom: false,
        type: 'chat'
      }
    ])
    const providerSettings = Object.assign(Object.create(ProviderSettings.prototype), {
      providerHelper: {
        getProviderById: (providerId: string) =>
          providerId === 'uncensoredlabs' ? config : undefined
      },
      providerModelHelper: {
        getProviderModel: (providerId: string, modelId: string) =>
          providerId === 'uncensoredlabs'
            ? discoveredModels.find((model) => model.id === modelId)
            : undefined,
        resolveProviderModelRouteMetadata: (
          _providerId: string,
          model: { ownedBy?: string; type?: string }
        ) => ({
          ownedBy: model.ownedBy,
          type: model.type
        })
      },
      getModelRouteConfig: () => ({})
    }) as InstanceType<typeof ProviderSettings>

    const deepSeekSnapshot = providerSettings.getCapabilitySnapshot({
      providerId: 'uncensoredlabs',
      modelId: 'deepseek-v4.1-flash-abliterated-fast'
    })
    expect(deepSeekSnapshot.supportsReasoning).toBe(true)
    expect(deepSeekSnapshot.supportsReasoningEffort).toBe(true)
    expect(getReasoningEffortOptions(deepSeekSnapshot.reasoningPortrait)).toEqual([
      'none',
      'low',
      'high',
      'max'
    ])

    const glmSnapshot = providerSettings.getCapabilitySnapshot({
      providerId: 'uncensoredlabs',
      modelId: 'glm-5.3-abliterated'
    })
    expect(glmSnapshot.supportsReasoning).toBe(true)
    expect(glmSnapshot.supportsReasoningEffort).toBe(true)
    expect(getReasoningEffortOptions(glmSnapshot.reasoningPortrait)).toEqual(['low', 'high', 'max'])
    expect(fetchMock).toHaveBeenCalledWith(
      'https://uncensoredlabs.dev/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it('resolves Atlara with key-gated OpenAI-compatible discovery', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'atlara')!
    expect(defaults).toBeDefined()
    const config = { ...defaults, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      routeStrategy: 'none'
    })
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [
          { id: 'DeepSeek-V4.1-Flash', object: 'model', owned_by: 'atlara' },
          { id: 'moonshotai/kimi-k3.1-pro', object: 'model', owned_by: 'atlara' }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'DeepSeek-V4.1-Flash', providerId: 'atlara' }),
      expect.objectContaining({ id: 'moonshotai/kimi-k3.1-pro', providerId: 'atlara' })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'https://api.atlara.ai/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it('resolves Cysuo with key-gated OpenAI-compatible discovery', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'cysuo')!
    expect(defaults).toBeDefined()
    const config = { ...defaults, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      routeStrategy: 'none'
    })
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [
          { id: 'deepseek-v4.1-flash', object: 'model', owned_by: '深度求索' },
          { id: 'glm-5.3', object: 'model', owned_by: '智谱' },
          { id: 'ernie-5.1', object: 'model', owned_by: '百度智能云' }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'deepseek-v4.1-flash', providerId: 'cysuo' }),
      expect.objectContaining({ id: 'glm-5.3', providerId: 'cysuo' }),
      expect.objectContaining({ id: 'ernie-5.1', providerId: 'cysuo' })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'https://api.cysuo.com/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it.each([
    ['', 'https://api.lunomi.io/v1'],
    ['https://proxy.test/lunomi/v1/', 'https://proxy.test/lunomi/v1']
  ])(
    'resolves Lunomi with key-gated OpenAI-compatible discovery for %j',
    async (baseUrl, endpoint) => {
      const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'lunomi')!
      expect(defaults).toBeDefined()
      const config = { ...defaults, baseUrl, apiKey: 'test-key' }
      expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
        runtimeKind: 'openai-compatible',
        modelSource: 'openai',
        checkStrategy: 'fetch-models',
        credentialStrategy: 'api-key',
        embeddingStrategy: 'none',
        routeStrategy: 'none'
      })
      const fetchMock = vi.fn().mockImplementation(async () =>
        Response.json({
          object: 'list',
          data: [
            { id: 'deepseek-v4.1-flash-uncensored', object: 'model', owned_by: 'lunomi' },
            { id: 'deepseek-v4.1-flash-uncensored-nothink', object: 'model', owned_by: 'lunomi' },
            { id: 'qwen4-35b-a3b-uncensored', object: 'model', owned_by: 'lunomi' },
            { id: 'qwen4-35b-a3b-uncensored-nothink', object: 'model', owned_by: 'lunomi' }
          ]
        })
      )
      global.fetch = fetchMock as unknown as typeof fetch
      const provider = new AiSdkProvider(config, createProviderSettings())

      await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
        expect.objectContaining({ id: 'deepseek-v4.1-flash-uncensored', providerId: 'lunomi' }),
        expect.objectContaining({
          id: 'deepseek-v4.1-flash-uncensored-nothink',
          providerId: 'lunomi'
        }),
        expect.objectContaining({ id: 'qwen4-35b-a3b-uncensored', providerId: 'lunomi' }),
        expect.objectContaining({ id: 'qwen4-35b-a3b-uncensored-nothink', providerId: 'lunomi' })
      ])
      expect(fetchMock).toHaveBeenCalledWith(
        `${endpoint}/models`,
        expect.objectContaining({
          method: 'GET',
          headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
        })
      )
    }
  )

  it.each([
    ['', 'https://api.topxai.xyz'],
    ['https://proxy.test/topx/v1/', 'https://proxy.test/topx']
  ])('resolves the key-gated TopxAI chat catalog for %j', async (baseUrl, endpoint) => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'topxai')!
    expect(defaults).toBeDefined()
    const config = { ...defaults, baseUrl, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'topxai',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      routeStrategy: 'none'
    })
    const fetchMock = vi.fn(async (url: string, init?: RequestInit) => {
      if (url === `${endpoint}/v1/models`) {
        return Response.json({
          data: ['topx-pip', 'topx-image', 'topx-video', 'topx-decision', 'messages-only'].map(
            (id) => ({ id, owned_by: 'topxai' })
          )
        })
      }
      expect(url).toBe(`${endpoint}/api/pricing`)
      expect(new Headers(init?.headers).has('Authorization')).toBe(false)
      return Response.json({
        topx_models: [
          {
            model_name: 'topx-pip',
            display_name: 'TopxAI Pip',
            kind: 'text',
            supported_endpoint_types: ['anthropic', 'openai'],
            context_window: 1000000,
            max_output: 128000,
            capabilities: { vision: true }
          },
          { model_name: 'topx-orb', kind: 'text', supported_endpoint_types: ['openai'] },
          { model_name: 'messages-only', kind: 'text', supported_endpoint_types: ['anthropic'] },
          {
            model_name: 'topx-image',
            kind: 'image',
            supported_endpoint_types: ['image-generation']
          },
          { model_name: 'topx-video', kind: 'video', supported_endpoint_types: ['openai-video'] },
          {
            model_name: 'topx-decision',
            kind: 'systemone',
            supported_endpoint_types: ['systemone']
          }
        ]
      })
    })
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({
        id: 'topx-pip',
        providerId: 'topxai',
        name: 'TopxAI Pip',
        contextLength: 1000000,
        maxTokens: 128000,
        vision: true
      })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      `${endpoint}/v1/models`,
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it('resolves Brocoding with key-gated OpenAI-compatible discovery', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'brocoding')!
    expect(defaults).toBeDefined()
    const config = { ...defaults, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      routeStrategy: 'none'
    })
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [
          { id: 'claude-haiku-5-5', object: 'model', owned_by: 'Anthropic' },
          { id: 'gpt-5.2', object: 'model', owned_by: 'OpenAI' },
          { id: 'deepseek-v4.1-flash', object: 'model', owned_by: 'DeepSeek' },
          { id: 'grok-5', object: 'model', owned_by: 'xAI' }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'claude-haiku-5-5', providerId: 'brocoding' }),
      expect.objectContaining({ id: 'gpt-5.2', providerId: 'brocoding' }),
      expect.objectContaining({ id: 'deepseek-v4.1-flash', providerId: 'brocoding' }),
      expect.objectContaining({ id: 'grok-5', providerId: 'brocoding' })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'https://brocod.ing/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it.each([
    ['', 'https://www.ruapi.ai/v1/models'],
    ['https://proxy.test/ru/v1/', 'https://proxy.test/ru/v1/models']
  ])('resolves the key-gated RuAPI chat catalog for %j', async (baseUrl, expectedUrl) => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'ruapi')!
    expect(defaults).toBeDefined()
    const config = { ...defaults, baseUrl, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      routeStrategy: 'none'
    })
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [
          { id: 'deepseek-flash', owned_by: 'deepseek', supported_endpoint_types: ['openai'] },
          {
            id: 'claude-haiku-5-5',
            owned_by: 'anthropic',
            supported_endpoint_types: ['anthropic', 'openai']
          },
          { id: 'gpt-6-luna', owned_by: 'openai' },
          { id: 'gpt-image-2', supported_endpoint_types: ['image-generation', 'openai'] },
          { id: 'nano-banana-pro', supported_endpoint_types: ['gemini', 'openai'] },
          { id: 'doubao-seedance-2.0' },
          { id: 'text-embedding-3-small' },
          { id: 'video-gen' },
          { id: 'media-a', supported_endpoint_types: ['openai-video'] },
          { id: 'media-b', supported_endpoint_types: ['image-generation', 'openai'] }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'deepseek-flash', providerId: 'ruapi' }),
      expect.objectContaining({ id: 'claude-haiku-5-5', providerId: 'ruapi' }),
      expect.objectContaining({ id: 'gpt-6-luna', providerId: 'ruapi' })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      expectedUrl,
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it.each([
    ['', 'https://api.airub.ru/v1/models'],
    ['https://proxy.test/airub/v1/', 'https://proxy.test/airub/v1/models']
  ])('resolves the key-gated airub chat catalog for %j', async (baseUrl, expectedUrl) => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'airub')!
    expect(defaults).toBeDefined()
    const config = { ...defaults, baseUrl, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      routeStrategy: 'none'
    })
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [
          { id: 'gpt-5.5', object: 'model', owned_by: 'openai' },
          { id: 'claude-sonnet-5-5', object: 'model', owned_by: 'anthropic' },
          { id: 'gemini-4-argon', object: 'model', owned_by: 'google' },
          { id: 'grok-4.7', object: 'model', owned_by: 'xai' },
          { id: 'gpt-image-2', object: 'model', owned_by: 'openai' },
          { id: 'gemini-3-pro-image', object: 'model', owned_by: 'google' },
          { id: 'gemini-nano-banana-2.1', object: 'model', owned_by: 'google' },
          { id: 'kling-video', object: 'model', owned_by: 'kling' },
          { id: 'veo_3_1', object: 'model', owned_by: 'google' },
          { id: 'viduq3-pro', object: 'model', owned_by: 'vidu' },
          { id: 'text-embedding-3-small', object: 'model', owned_by: 'openai' }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'gpt-5.5', providerId: 'airub' }),
      expect.objectContaining({ id: 'claude-sonnet-5-5', providerId: 'airub' }),
      expect.objectContaining({ id: 'gemini-4-argon', providerId: 'airub' }),
      expect.objectContaining({ id: 'grok-4.7', providerId: 'airub' })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      expectedUrl,
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it.each([
    ['', 'https://router-api.xiu.ai/v1/models'],
    ['https://proxy.test/xiuai/v1/', 'https://proxy.test/xiuai/v1/models']
  ])('resolves the key-gated XiuAI chat catalog for %j', async (baseUrl, expectedUrl) => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'xiuai')!
    expect(defaults).toBeDefined()
    const config = { ...defaults, baseUrl, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      routeStrategy: 'none'
    })
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [
          { id: 'claude-sonnet-4-6', object: 'model', owned_by: 'anthropic' },
          { id: 'gpt-6-sol', object: 'model', owned_by: 'openai' },
          { id: 'gemini-4-argon', object: 'model', owned_by: 'google' },
          { id: 'deepseek-v4.1-flash-uncensored', object: 'model', owned_by: 'deepseek' },
          { id: 'gpt-image-2', object: 'model', owned_by: 'openai' },
          { id: 'gemini-3.1-flash-image', object: 'model', owned_by: 'google' },
          { id: 'doubao-seedance-2-5-260628', object: 'model', owned_by: 'bytedance' },
          { id: 'MiniMax-H3-uncensored', object: 'model', owned_by: 'minimax' }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'claude-sonnet-4-6', providerId: 'xiuai' }),
      expect.objectContaining({ id: 'gpt-6-sol', providerId: 'xiuai' }),
      expect.objectContaining({ id: 'gemini-4-argon', providerId: 'xiuai' }),
      expect.objectContaining({ id: 'deepseek-v4.1-flash-uncensored', providerId: 'xiuai' })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      expectedUrl,
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it.each([
    ['kunavo', '', 'https://api.kunavo.com/v1/models'],
    ['Kunavo', 'https://proxy.test/kunavo/v1/', 'https://proxy.test/kunavo/v1/models']
  ])('checks credentials and lists only Kunavo chat models for %j %j', async (id, baseUrl, url) => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'kunavo')!
    expect(defaults).toMatchObject({
      apiType: 'openai-completions',
      baseUrl: 'https://api.kunavo.com/v1'
    })
    const config = { ...defaults, id, baseUrl, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        Response.json({
          data: [
            { id: 'nano-banana', kunavo: { endpoint: 'image' } },
            { id: 'claude-haiku-4-5', kunavo: { endpoint: 'chat' } },
            { id: 'veo-3', kunavo: { endpoint: 'video' } },
            { id: 'unclassified' },
            { id: 'gpt-6-sol', kunavo: { endpoint: 'chat' } }
          ]
        })
      )
      .mockResolvedValueOnce(new Response('Unauthorized', { status: 401 }))
    global.fetch = fetchMock
    const provider = new AiSdkProvider(config, createProviderSettings(), {
      getLanguage: () => 'en-US'
    })
    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'claude-haiku-4-5', providerId: id }),
      expect.objectContaining({ id: 'gpt-6-sol', providerId: id })
    ])
    await expect(provider.check()).resolves.toMatchObject({ isOk: false })
    expect(fetchMock).toHaveBeenCalledTimes(2)
    for (const [target, init] of fetchMock.mock.calls) {
      expect(target).toBe(url)
      expect(init.method).toBe('GET')
      expect(init.headers.Authorization).toBe('Bearer test-key')
    }
  })

  it.each([
    ['hopbase', '', 'https://api.hop-base.com/v1/models'],
    ['HopBase', 'https://proxy.test/hopbase/v1/', 'https://proxy.test/hopbase/v1/models']
  ])('checks credentials and lists HopBase models for %j %j', async (id, baseUrl, url) => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'hopbase')!
    expect(defaults).toMatchObject({
      apiType: 'openai-completions',
      baseUrl: 'https://api.hop-base.com/v1'
    })
    const config = { ...defaults, id, baseUrl, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        Response.json({
          object: 'list',
          data: [
            { id: 'claude-sonnet-5-5', object: 'model', owned_by: 'anthropic' },
            { id: 'gpt-6-sol', object: 'model', owned_by: 'openai' },
            { id: 'deepseek-v4.1-flash', object: 'model', owned_by: 'deepseek' }
          ]
        })
      )
      .mockResolvedValueOnce(new Response('Unauthorized', { status: 401 }))
    global.fetch = fetchMock
    const provider = new AiSdkProvider(config, createProviderSettings(), {
      getLanguage: () => 'en-US'
    })
    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'claude-sonnet-5-5', providerId: id }),
      expect.objectContaining({ id: 'gpt-6-sol', providerId: id }),
      expect.objectContaining({ id: 'deepseek-v4.1-flash', providerId: id })
    ])
    await expect(provider.check()).resolves.toMatchObject({ isOk: false })
    expect(fetchMock).toHaveBeenCalledTimes(2)
    for (const [target, init] of fetchMock.mock.calls) {
      expect(target).toBe(url)
      expect(init.method).toBe('GET')
      expect(init.headers.Authorization).toBe('Bearer test-key')
    }
  })

  it.each([
    ['scrokroad', '', 'https://api.scrokroad.com/v1/models'],
    ['Scrokroad', 'https://proxy.test/scrokroad/v1/', 'https://proxy.test/scrokroad/v1/models']
  ])('checks credentials and lists Scrokroad models for %j %j', async (id, baseUrl, url) => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'scrokroad')!
    expect(defaults).toMatchObject({
      apiType: 'openai-completions',
      baseUrl: 'https://api.scrokroad.com/v1'
    })
    const config = { ...defaults, id, baseUrl, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        Response.json({
          object: 'list',
          data: [
            { id: 'minimax-m3.1-flash', object: 'model', owned_by: 'scrokroad' },
            { id: 'deepseek-v4.1-flash', object: 'model', owned_by: 'scrokroad' },
            { id: 'qwen4-35b-uncensored', object: 'model', owned_by: 'scrokroad' }
          ]
        })
      )
      .mockResolvedValueOnce(new Response('Unauthorized', { status: 401 }))
    global.fetch = fetchMock
    const provider = new AiSdkProvider(config, createProviderSettings(), {
      getLanguage: () => 'en-US'
    })
    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'minimax-m3.1-flash', providerId: id }),
      expect.objectContaining({ id: 'deepseek-v4.1-flash', providerId: id }),
      expect.objectContaining({ id: 'qwen4-35b-uncensored', providerId: id })
    ])
    await expect(provider.check()).resolves.toMatchObject({ isOk: false })
    expect(fetchMock).toHaveBeenCalledTimes(2)
    for (const [target, init] of fetchMock.mock.calls) {
      expect(target).toBe(url)
      expect(init.method).toBe('GET')
      expect(init.headers.Authorization).toBe('Bearer test-key')
    }
  })

  it.each([
    ['beatapi', '', 'https://api.beatapi.io/v1/models'],
    ['BeatAPI', 'https://proxy.test/beatapi/v1/', 'https://proxy.test/beatapi/v1/models']
  ])('checks credentials and lists BeatAPI models for %j %j', async (id, baseUrl, url) => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'beatapi')!
    expect(defaults).toMatchObject({
      apiType: 'openai-completions',
      baseUrl: 'https://api.beatapi.io/v1'
    })
    const config = { ...defaults, id, baseUrl, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      routeStrategy: 'none'
    })
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        Response.json({
          object: 'list',
          data: [
            { id: 'gpt-6.2-astra', object: 'model', owned_by: 'openai' },
            { id: 'deepseek-v4.1-flash', object: 'model', owned_by: 'deepseek' },
            { id: 'glm-5.3', object: 'model', owned_by: 'zhipu' }
          ]
        })
      )
      .mockResolvedValueOnce(new Response('Unauthorized', { status: 401 }))
    global.fetch = fetchMock
    const provider = new AiSdkProvider(config, createProviderSettings(), {
      getLanguage: () => 'en-US'
    })
    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'gpt-6.2-astra', providerId: id }),
      expect.objectContaining({ id: 'deepseek-v4.1-flash', providerId: id }),
      expect.objectContaining({ id: 'glm-5.3', providerId: id })
    ])
    await expect(provider.check()).resolves.toMatchObject({ isOk: false })
    expect(fetchMock).toHaveBeenCalledTimes(2)
    for (const [target, init] of fetchMock.mock.calls) {
      expect(target).toBe(url)
      expect(init.method).toBe('GET')
      expect(init.headers.Authorization).toBe('Bearer test-key')
    }
  })

  it.each([
    ['ainestra', '', 'https://api.ainestracloud.com/v1/models'],
    ['Ainestra', 'https://proxy.test/ainestra/v1/', 'https://proxy.test/ainestra/v1/models']
  ])('checks credentials and lists Ainestra Cloud models for %j %j', async (id, baseUrl, url) => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'ainestra')!
    expect(defaults).toMatchObject({
      apiType: 'openai-completions',
      baseUrl: 'https://api.ainestracloud.com/v1'
    })
    const config = { ...defaults, id, baseUrl, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      routeStrategy: 'none'
    })
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        Response.json({
          object: 'list',
          data: [
            { id: 'gpt-5.6-sol', object: 'model', owned_by: 'openai' },
            { id: 'claude-opus-4-8', object: 'model', owned_by: 'anthropic' },
            { id: 'deepseek-v4-pro', object: 'model', owned_by: 'deepseek' }
          ]
        })
      )
      .mockResolvedValueOnce(new Response('Unauthorized', { status: 401 }))
    global.fetch = fetchMock
    const provider = new AiSdkProvider(config, createProviderSettings(), {
      getLanguage: () => 'en-US'
    })
    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'gpt-5.6-sol', providerId: id }),
      expect.objectContaining({ id: 'claude-opus-4-8', providerId: id }),
      expect.objectContaining({ id: 'deepseek-v4-pro', providerId: id })
    ])
    await expect(provider.check()).resolves.toMatchObject({ isOk: false })
    expect(fetchMock).toHaveBeenCalledTimes(2)
    for (const [target, init] of fetchMock.mock.calls) {
      expect(target).toBe(url)
      expect(init.method).toBe('GET')
      expect(init.headers.Authorization).toBe('Bearer test-key')
    }
  })

  it.each([
    ['xindu', '', 'https://xindu.xyz/v1/models'],
    ['Xindu', 'https://proxy.test/xindu/v1/', 'https://proxy.test/xindu/v1/models']
  ])(
    'checks credentials and filters Xindu chat models by supported_endpoint_types for %j %j',
    async (id, baseUrl, url) => {
      const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'xindu')!
      expect(defaults).toMatchObject({
        apiType: 'openai-completions',
        apiKey: '',
        baseUrl: 'https://xindu.xyz/v1',
        enable: false
      })
      const config = { ...defaults, id, baseUrl, apiKey: 'test-key' }
      expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
        runtimeKind: 'openai-compatible',
        modelSource: 'openai',
        checkStrategy: 'fetch-models',
        credentialStrategy: 'api-key',
        embeddingStrategy: 'none',
        routeStrategy: 'none'
      })
      const fetchMock = vi
        .fn()
        .mockResolvedValueOnce(
          Response.json({
            object: 'list',
            data: [
              { id: 'deepseek-v3.2', owned_by: 'deepseek', supported_endpoint_types: ['openai'] },
              {
                id: 'claude-sonnet-4-6',
                owned_by: 'anthropic',
                supported_endpoint_types: ['anthropic', 'openai']
              },
              { id: 'claude-messages-only', supported_endpoint_types: ['anthropic'] },
              { id: 'gpt-image-1', supported_endpoint_types: ['openai', 'image-generation'] },
              { id: 'veo-3', supported_endpoint_types: ['openai-video'] },
              { id: 'text-embedding-3-small', supported_endpoint_types: ['embeddings'] },
              { id: 'bge-reranker-v2-m3', supported_endpoint_types: ['rerank'] }
            ]
          })
        )
        .mockResolvedValueOnce(new Response('Unauthorized', { status: 401 }))
      global.fetch = fetchMock
      const provider = new AiSdkProvider(config, createProviderSettings(), {
        getLanguage: () => 'en-US'
      })
      await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
        expect.objectContaining({ id: 'deepseek-v3.2', providerId: id, ownedBy: 'deepseek' }),
        expect.objectContaining({ id: 'claude-sonnet-4-6', providerId: id, ownedBy: 'anthropic' })
      ])
      await expect(provider.check()).resolves.toMatchObject({ isOk: false })
      expect(fetchMock).toHaveBeenCalledTimes(2)
      for (const [target, init] of fetchMock.mock.calls) {
        expect(target).toBe(url)
        expect(init.method).toBe('GET')
        expect(init.headers.Authorization).toBe('Bearer test-key')
      }
    }
  )

  it.each([
    ['scenepond', '', 'https://open.scenepond.ai/v1/models'],
    ['Scenepond', 'https://proxy.test/scenepond/v1/', 'https://proxy.test/scenepond/v1/models']
  ])('checks credentials and lists Scenepond models for %j %j', async (id, baseUrl, url) => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'scenepond')!
    expect(defaults).toMatchObject({
      apiType: 'openai-completions',
      baseUrl: 'https://open.scenepond.ai/v1'
    })
    const config = { ...defaults, id, baseUrl, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      routeStrategy: 'none'
    })
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        Response.json({
          object: 'list',
          data: [
            { id: 'deepseek-flash', object: 'model', owned_by: 'deepseek' },
            { id: 'deepseek-v4-pro', object: 'model', owned_by: 'deepseek' },
            { id: 'gpt-6.1-sol', object: 'model', owned_by: 'openai' }
          ]
        })
      )
      .mockResolvedValueOnce(new Response('Unauthorized', { status: 401 }))
    global.fetch = fetchMock
    const provider = new AiSdkProvider(config, createProviderSettings(), {
      getLanguage: () => 'en-US'
    })
    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'deepseek-flash', providerId: id }),
      expect.objectContaining({ id: 'deepseek-v4-pro', providerId: id }),
      expect.objectContaining({ id: 'gpt-6.1-sol', providerId: id })
    ])
    await expect(provider.check()).resolves.toMatchObject({ isOk: false })
    expect(fetchMock).toHaveBeenCalledTimes(2)
    for (const [target, init] of fetchMock.mock.calls) {
      expect(target).toBe(url)
      expect(init.method).toBe('GET')
      expect(init.headers.Authorization).toBe('Bearer test-key')
    }
  })

  it.each([
    ['heabsy', '', 'https://api.heabsy.com/v1/models'],
    ['heabsy', 'https://proxy.test/heabsy/v1/', 'https://proxy.test/heabsy/v1/models'],
    ['Heabsy', '', 'https://api.heabsy.com/v1/models']
  ])('resolves the key-gated Heabsy chat catalog for %j %j', async (id, baseUrl, expectedUrl) => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'heabsy')!
    expect(defaults).toBeDefined()
    const config = { ...defaults, id, baseUrl, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      routeStrategy: 'none'
    })
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [
          { id: 'qwen38', object: 'model', owned_by: 'heabsy' },
          { id: 'deepseek-v4.1-flash', object: 'model', owned_by: 'heabsy' },
          { id: 'qwen3-embedding-8b', object: 'model', owned_by: 'heabsy', type: 'embedding' },
          { id: 'qwen3-reranker-0.6b', object: 'model', owned_by: 'heabsy', type: 'rerank' },
          { id: 'kokoro-82m', object: 'model', owned_by: 'heabsy', type: 'speech' }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'qwen38', providerId: id }),
      expect.objectContaining({ id: 'deepseek-v4.1-flash', providerId: id })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      expectedUrl,
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it.each([
    ['bullmodel', '', 'https://api.bullmodel.com/v1/models'],
    ['bullmodel', 'https://proxy.test/bullmodel/v1/', 'https://proxy.test/bullmodel/v1/models'],
    ['BullModel', '', 'https://api.bullmodel.com/v1/models']
  ])(
    'resolves the key-gated BullModel chat catalog for %j %j',
    async (id, baseUrl, expectedUrl) => {
      const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'bullmodel')!
      expect(defaults).toBeDefined()
      const config = { ...defaults, id, baseUrl, apiKey: 'test-key' }
      expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
        runtimeKind: 'openai-compatible',
        modelSource: 'openai',
        checkStrategy: 'fetch-models',
        credentialStrategy: 'api-key',
        embeddingStrategy: 'none',
        routeStrategy: 'none'
      })
      const fetchMock = vi.fn().mockImplementation(async () =>
        Response.json({
          object: 'list',
          data: [
            { id: 'deepseek-v4.1-flash', object: 'model', owned_by: 'bullmodel' },
            { id: 'claude-sonnet-5.5', object: 'model', owned_by: 'bullmodel' }
          ]
        })
      )
      global.fetch = fetchMock as unknown as typeof fetch
      const provider = new AiSdkProvider(config, createProviderSettings())

      await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
        expect.objectContaining({ id: 'deepseek-v4.1-flash', providerId: id }),
        expect.objectContaining({ id: 'claude-sonnet-5.5', providerId: id })
      ])
      expect(fetchMock).toHaveBeenCalledWith(
        expectedUrl,
        expect.objectContaining({
          method: 'GET',
          headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
        })
      )
    }
  )

  it.each([
    ['hopscotch', '', 'https://api.hopscotchlabs.ai/v1/models'],
    ['hopscotch', 'https://proxy.test/hopscotch/v1/', 'https://proxy.test/hopscotch/v1/models'],
    ['Hopscotch', '', 'https://api.hopscotchlabs.ai/v1/models']
  ])(
    'resolves the key-gated Hopscotch chat catalog for %j %j',
    async (id, baseUrl, expectedUrl) => {
      const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'hopscotch')!
      expect(defaults).toBeDefined()
      const config = { ...defaults, id, baseUrl, apiKey: 'test-key' }
      expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
        runtimeKind: 'openai-compatible',
        modelSource: 'openai',
        checkStrategy: 'fetch-models',
        credentialStrategy: 'api-key',
        embeddingStrategy: 'none',
        routeStrategy: 'none'
      })
      const model = (modelId: string, endpointFamilies?: string[]) => ({
        id: modelId,
        object: 'model',
        owned_by: 'fixture',
        ...(endpointFamilies ? { uniblock: { endpoint_families: endpointFamilies } } : {})
      })
      const fetchMock = vi.fn().mockImplementation(async () =>
        Response.json({
          object: 'list',
          data: [
            model('z-ai/glm-5.3', ['chat_completions']),
            model('anthropic/claude-sonnet-5-5', ['chat_completions', 'messages']),
            model('deepinfra/Qwen3-Embedding-8B', ['embeddings']),
            model('openai-main/gpt-image-2', ['image_generations']),
            model('deepinfra/whisper-large-v3', ['audio_transcriptions']),
            model('fixture/unclassified')
          ]
        })
      )
      global.fetch = fetchMock as unknown as typeof fetch
      const provider = new AiSdkProvider(config, createProviderSettings())

      await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
        expect.objectContaining({ id: 'z-ai/glm-5.3', providerId: id }),
        expect.objectContaining({ id: 'anthropic/claude-sonnet-5-5', providerId: id })
      ])
      expect(fetchMock).toHaveBeenCalledWith(
        expectedUrl,
        expect.objectContaining({
          method: 'GET',
          headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
        })
      )
    }
  )

  it.each([
    ['', 'https://api.fluence.cloud/v1/models'],
    ['https://proxy.test/fluence/v1/', 'https://proxy.test/fluence/v1/models']
  ])('resolves the Fluence chat catalog for %j', async (baseUrl, expectedUrl) => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'fluence')!
    expect(defaults).toBeDefined()
    const config = { ...defaults, baseUrl, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none',
      routeStrategy: 'none'
    })
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [
          {
            id: 'anthropic/claude-sonnet-5.5',
            object: 'model',
            owned_by: 'Anthropic',
            protocols: ['chat/completions', 'messages']
          },
          {
            id: 'deepseek/deepseek-v4.1-flash',
            object: 'model',
            owned_by: 'DeepSeek',
            protocols: ['chat/completions']
          },
          {
            id: 'z-ai/glm-5.3-flashx',
            object: 'model',
            owned_by: 'Z.ai',
            protocols: ['chat/completions']
          },
          {
            id: 'google/gemini-3-pro-image-preview',
            object: 'model',
            owned_by: 'Google',
            protocols: ['chat/completions']
          },
          {
            id: 'anthropic/claude-opus-4.1',
            object: 'model',
            owned_by: 'Anthropic',
            protocols: ['messages']
          },
          {
            id: 'cloudflare/clairic',
            object: 'model',
            owned_by: 'Cloudflare',
            protocols: ['systemone']
          },
          { id: 'acme/no-protocols', object: 'model', owned_by: 'Acme' }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'anthropic/claude-sonnet-5.5', providerId: 'fluence' }),
      expect.objectContaining({ id: 'deepseek/deepseek-v4.1-flash', providerId: 'fluence' }),
      expect.objectContaining({ id: 'z-ai/glm-5.3-flashx', providerId: 'fluence' })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      expectedUrl,
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it('checks TokenDance keys independently of the public catalog and account balance', async () => {
    const preset = DEFAULT_PROVIDERS.find(({ id }) => id === 'tokendance')!
    expect(preset).toMatchObject({
      apiType: 'openai-completions',
      baseUrl: 'https://tokendance.space/gateway/v1'
    })
    const provider = new AiSdkProvider({ ...preset, apiKey: 'test-key' }, createProviderSettings())
    const fetchMock = vi
      .fn<typeof fetch>()
      .mockResolvedValueOnce(
        Response.json({
          data: [
            { id: 'deepseek-v4.1-flash', supported_protocols: ['openai:chat-completions'] },
            { id: 'mimo-v2.5-tts-voiceclone', supported_protocols: ['openai:chat-completions'] },
            { id: 'image', supported_protocols: ['openai:images'] },
            { id: 'unknown', supported_protocols: null }
          ]
        })
      )
      .mockResolvedValueOnce(new Response('secret echo', { status: 401 }))
      .mockResolvedValueOnce(Response.json({}))
      .mockResolvedValueOnce(Response.json({ effective_rpm: 60 }))
      .mockResolvedValueOnce(Response.json({ balance: { balance: 162811, credits: 1000000 } }))
      .mockResolvedValueOnce(Response.json({ balance: { balance: 0 } }))
      .mockResolvedValueOnce(Response.json({ balance: {} }))
    global.fetch = fetchMock
    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'deepseek-v4.1-flash', providerId: 'tokendance' })
    ])
    expect(fetchMock.mock.calls[0][0]).toBe('https://tokendance.space/gateway/v1/models')
    expect(new Headers(fetchMock.mock.calls[0][1]?.headers).get('X-App-URL')).toBe(
      'https://deepchatai.cn'
    )
    await expect(provider.check()).resolves.toEqual({
      isOk: false,
      errorMsg: 'TokenDance account request failed (HTTP 401)'
    })
    await expect(provider.check()).resolves.toMatchObject({ isOk: false })
    await expect(provider.check()).resolves.toMatchObject({ isOk: true })
    await expect(provider.getKeyStatus()).resolves.toEqual({ limit_remaining: '¥0.162811' })
    await expect(provider.getKeyStatus()).resolves.toEqual({ limit_remaining: '¥0' })
    await expect(provider.getKeyStatus()).rejects.toThrow('Invalid TokenDance account balance')
    for (const path of ['key', 'user/balance']) {
      expect(fetchMock).toHaveBeenCalledWith(
        `https://tokendance.space/portal/api/v1/${path}`,
        expect.objectContaining({
          method: 'GET',
          redirect: 'error',
          headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
        })
      )
    }
  })

  it('does not send custom gateway credentials to the TokenDance portal', async () => {
    const preset = DEFAULT_PROVIDERS.find(({ id }) => id === 'tokendance')!
    const provider = new AiSdkProvider(
      { ...preset, apiKey: 'test-key', baseUrl: 'https://proxy.test/v1' },
      createProviderSettings()
    )
    const fetchMock = vi.fn<typeof fetch>().mockResolvedValue(Response.json({ data: [] }))
    global.fetch = fetchMock
    await provider.fetchModels({ suppressErrors: false })
    expect(fetchMock.mock.calls[0][0]).toBe('https://proxy.test/v1/models')
    expect(new Headers(fetchMock.mock.calls[0][1]?.headers).get('X-App-URL')).toBe(
      'https://deepchatai.cn'
    )
    await expect(provider.check()).resolves.toMatchObject({ isOk: false })
    await expect(provider.getKeyStatus()).rejects.toThrow('official gateway')
    expect(fetchMock).toHaveBeenCalledOnce()
  })

  it.each([
    ['', 'https://api.gutsverse.com/v1'],
    ['https://proxy.test/gutsverse/v1/', 'https://proxy.test/gutsverse/v1']
  ])('checks Guts Verse keys on /key and filters the catalog for %j', async (baseUrl, root) => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'gutsverse')!
    const config = { ...defaults, baseUrl, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'key-status',
      keyStatusStrategy: 'gutsverse',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
    const fetchMock = vi.fn().mockImplementation(async (url: string) =>
      url.endsWith('/models')
        ? Response.json({
            object: 'list',
            data: [
              { id: 'glm-5.3', object: 'model' },
              { id: 'not-in-preset', object: 'model' }
            ]
          })
        : Response.json({ data: {} })
    )
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'glm-5.3', providerId: 'gutsverse' })
    ])
    await expect(provider.check()).resolves.toMatchObject({ isOk: true })
    expect(fetchMock).toHaveBeenCalledWith(
      `${root}/key`,
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )

    fetchMock.mockResolvedValueOnce(new Response('Unauthorized', { status: 401 }))
    await expect(provider.check()).resolves.toMatchObject({ isOk: false })
  })

  it('resolves Inference.net with OpenAI-compatible discovery and a text-generation check', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'inferencenet')!
    expect(defaults).toBeDefined()
    const config = { ...defaults, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      routeStrategy: 'none',
      embeddingStrategy: 'none',
      checkModelId: 'deepseek-v4.1-flash-1017'
    })
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [
          { id: 'deepseek-v4.1-flash-1017', object: 'model', owned_by: 'deepseek' },
          { id: 'moonshotai/kimi-k3.1-pro', object: 'model', owned_by: 'moonshotai' },
          { id: 'glm-5.3', object: 'model', owned_by: 'zai' }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'deepseek-v4.1-flash-1017', providerId: 'inferencenet' }),
      expect.objectContaining({ id: 'moonshotai/kimi-k3.1-pro', providerId: 'inferencenet' }),
      expect.objectContaining({ id: 'glm-5.3', providerId: 'inferencenet' })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'https://api.inference.net/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it('resolves DropRouter with chat-only model discovery and a text-generation check', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'droprouter')!
    expect(defaults).toBeDefined()
    const config = { ...defaults, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      routeStrategy: 'none',
      embeddingStrategy: 'none',
      checkModelId: 'deepseek-v4.1-flash'
    })
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [
          { id: 'deepseek-v4.1-flash', object: 'model', type: 'chat' },
          { id: 'kimi-k3.1-pro', object: 'model', type: 'chat' },
          { id: 'glm-5.4', object: 'model', type: 'chat' },
          { id: 'example-image', object: 'model', type: 'image' },
          { id: 'example-embedding', object: 'model', kind: 'embedding' }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'deepseek-v4.1-flash', providerId: 'droprouter' }),
      expect.objectContaining({ id: 'kimi-k3.1-pro', providerId: 'droprouter' }),
      expect.objectContaining({ id: 'glm-5.4', providerId: 'droprouter' })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'https://droprouter.com/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it('resolves Voight with public model discovery and a text-generation check', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'voight')!
    expect(defaults).toBeDefined()
    const config = { ...defaults, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      routeStrategy: 'none',
      embeddingStrategy: 'none',
      checkModelId: 'z-ai/glm-5.3-flash'
    })
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [
          { id: 'z-ai/glm-5.3-flash', object: 'model', owned_by: 'z-ai' },
          { id: 'qwen/qwen4-35b-a3b', object: 'model', owned_by: 'qwen' }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'z-ai/glm-5.3-flash', providerId: 'voight' }),
      expect.objectContaining({ id: 'qwen/qwen4-35b-a3b', providerId: 'voight' })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'https://gateway.voight.xyz/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it('shows only LLM Hub chat models allowed by the current key', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'llmhub')!
    expect(defaults).toMatchObject({
      name: 'LLM Hub',
      enable: false,
      apiKey: '',
      baseUrl: 'https://api.llmhub.com.cn/v1',
      apiType: 'openai-completions'
    })
    const config = { ...defaults, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      checkStrategy: 'fetch-models',
      embeddingStrategy: 'none'
    })
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [
          { id: 'qwen4-max', supported_endpoint_types: ['openai'] },
          { id: 'gpt-6-luna', supported_endpoint_types: ['openai-response', 'openai'] },
          { id: 'other', supported_endpoint_types: ['openai-response'] },
          { id: 'embedding', supported_endpoint_types: ['embeddings'] },
          { id: 'gemini-3-pro-image', supported_endpoint_types: ['gemini', 'openai'] },
          { id: 'gemini-nano-banana-3', supported_endpoint_types: ['openai'] },
          { id: 'unknown' }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())
    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'qwen4-max', providerId: 'llmhub' }),
      expect.objectContaining({ id: 'gpt-6-luna', providerId: 'llmhub' })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'https://api.llmhub.com.cn/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it('resolves SpicyAPI with OpenAI-compatible discovery filtered to chat models', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'spicyapi')!
    expect(defaults).toBeDefined()
    const config = { ...defaults, apiKey: 'sk-spicy-test' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      credentialStrategy: 'api-key',
      routeStrategy: 'none'
    })
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [
          {
            id: 'deepseek/v4.1-flash/chat',
            object: 'model',
            owned_by: 'deepseek',
            modality: 'text',
            task: 'chat'
          },
          {
            id: 'openai/gpt-5.4/chat',
            object: 'model',
            owned_by: 'openai',
            modality: 'text',
            task: 'chat'
          },
          {
            id: 'bytedance/seedream-5.0-pro/text-to-image',
            object: 'model',
            owned_by: 'bytedance',
            modality: 'image',
            task: 'text-to-image'
          }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'deepseek/v4.1-flash/chat', providerId: 'spicyapi' }),
      expect.objectContaining({ id: 'openai/gpt-5.4/chat', providerId: 'spicyapi' })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'https://api.spicyapi.ai/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer sk-spicy-test' })
      })
    )
  })

  it('lists only HaryAI chat models and checks the key against the model list', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'haryai')!
    expect(defaults).toBeDefined()
    const config = { ...defaults, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'haryai',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      routeStrategy: 'none',
      embeddingStrategy: 'none'
    })
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        Response.json({
          object: 'list',
          data: [
            {
              id: 'deepseek-flash',
              display_name: 'DeepSeek V4.1 Flash',
              model_type: 'text',
              contextTokens: 1048576,
              readsImages: true
            },
            { id: 'deepseek-v4-pro', model_type: 'text', readsImages: false },
            { id: 'image-model', model_type: 'image' },
            { id: 'video-model', model_type: 'video' },
            { id: 'audio-model', model_type: 'audio' },
            { id: 'untyped-model' }
          ]
        })
      )
      .mockResolvedValueOnce(new Response('Unauthorized', { status: 401 }))
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      {
        id: 'deepseek-flash',
        name: 'DeepSeek V4.1 Flash',
        group: 'default',
        providerId: 'haryai',
        isCustom: false,
        type: 'chat',
        contextLength: 1048576,
        vision: true
      },
      {
        id: 'deepseek-v4-pro',
        name: 'deepseek-v4-pro',
        group: 'default',
        providerId: 'haryai',
        isCustom: false,
        type: 'chat',
        vision: false
      }
    ])
    await expect(provider.check()).resolves.toMatchObject({ isOk: false })
    expect(fetchMock).toHaveBeenCalledTimes(2)
    for (const [target, init] of fetchMock.mock.calls) {
      expect(target).toBe('https://api.haryai.com/v1/models')
      expect(init.headers.Authorization).toBe('Bearer test-key')
    }
  })

  it('reads OakLM names and limits and checks the key against the model list', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'oaklm')!
    expect(defaults).toBeDefined()
    const config = { ...defaults, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openrouter',
      checkStrategy: 'fetch-models',
      keyStatusStrategy: 'none',
      credentialStrategy: 'api-key',
      routeStrategy: 'none',
      embeddingStrategy: 'none'
    })
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        Response.json({
          object: 'list',
          data: [
            {
              id: 'deepseek-flash-4.1-cyber',
              object: 'model',
              owned_by: 'oaklm',
              context_length: 1000000,
              created: 1797811200,
              name: 'DeepSeek Flash 4.1 Cyber',
              max_output_tokens: 16384,
              architecture: { input_modalities: ['text'], output_modalities: ['text'] },
              pricing: {
                prompt: '0.00000012',
                completion: '0.0000003',
                input_cache_read: '0.0000000029'
              },
              top_provider: { context_length: 1000000, max_completion_tokens: 16384 },
              supported_parameters: [
                'max_tokens',
                'stop',
                'tools',
                'tool_choice',
                'temperature',
                'top_p',
                'reasoning',
                'reasoning_effort'
              ]
            }
          ]
        })
      )
      .mockResolvedValueOnce(new Response('Unauthorized', { status: 401 }))
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({
        id: 'deepseek-flash-4.1-cyber',
        name: 'DeepSeek Flash 4.1 Cyber',
        providerId: 'oaklm',
        contextLength: 1000000,
        maxTokens: 16384,
        functionCall: true,
        vision: false,
        reasoning: true
      })
    ])
    await expect(provider.check()).resolves.toMatchObject({ isOk: false })
    expect(fetchMock).toHaveBeenCalledTimes(2)
    for (const [target, init] of fetchMock.mock.calls) {
      expect(target).toBe('https://api.oaklm.com/v1/models')
      expect(init.headers.Authorization).toBe('Bearer test-key')
    }
  })

  it.each([
    ['default', undefined, 'https://api.sidehop.com/v1/models'],
    ['empty', '', 'https://api.sidehop.com/v1/models'],
    ['whitespace', '   ', 'https://api.sidehop.com/v1/models'],
    ['proxy', 'https://proxy.test/sidehop/v1/', 'https://proxy.test/sidehop/v1/models']
  ])('resolves Sidehop discovery for a %s base URL', async (_label, baseUrl, url) => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'sidehop')!
    expect(defaults).toMatchObject({
      apiType: 'openai-completions',
      baseUrl: 'https://api.sidehop.com/v1'
    })
    const config = {
      ...defaults,
      ...(baseUrl === undefined ? {} : { baseUrl }),
      apiKey: 'test-key'
    }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      routeStrategy: 'none',
      embeddingStrategy: 'none',
      checkModelId: 'gpt-oss-20b'
    })
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [
          { id: 'glm-5.3', object: 'model', owned_by: 'Z.ai' },
          { id: 'gpt-oss-20b', object: 'model', owned_by: 'OpenAI' },
          { id: 'deepseek-v4.1-flash-uncensored', object: 'model', owned_by: 'DeepSeek' }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'glm-5.3', providerId: 'sidehop' }),
      expect.objectContaining({ id: 'gpt-oss-20b', providerId: 'sidehop' }),
      expect.objectContaining({ id: 'deepseek-v4.1-flash-uncensored', providerId: 'sidehop' })
    ])
    expect(fetchMock).toHaveBeenCalledTimes(1)
    expect(fetchMock).toHaveBeenCalledWith(
      url,
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it('resolves bf16.ai with OpenAI-compatible discovery and a text-generation check', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'bf16')!
    expect(defaults).toBeDefined()
    const config = { ...defaults, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      routeStrategy: 'none',
      embeddingStrategy: 'none',
      checkModelId: 'deepseek/deepseek-v4.1-flash-uncensored'
    })
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [
          { id: 'bf16/auto', object: 'model', owned_by: 'bf16' },
          {
            id: 'deepseek/deepseek-v4.1-flash-uncensored',
            object: 'model',
            owned_by: 'deepseek'
          },
          { id: 'qwen/qwen4-35b-a3b-uncensored', object: 'model', owned_by: 'qwen' }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'bf16/auto', providerId: 'bf16' }),
      expect.objectContaining({
        id: 'deepseek/deepseek-v4.1-flash-uncensored',
        providerId: 'bf16'
      }),
      expect.objectContaining({ id: 'qwen/qwen4-35b-a3b-uncensored', providerId: 'bf16' })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'https://api.bf16.ai/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  it('lists only embedding and rerank models for AssetFeed', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'assetfeed')!
    expect(defaults).toBeDefined()
    const config = { ...defaults, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'assetfeed',
      embeddingOptions: { inputType: true, dimensions: true },
      checkStrategy: 'embed-probe',
      credentialStrategy: 'api-key'
    })
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [
          { id: 'assetfeed/assetfeed-rerank-v1', object: 'model', owned_by: 'assetfeed' },
          { id: 'assetfeed/assetfeed-ocr-v1', object: 'model', owned_by: 'assetfeed' },
          { id: 'assetfeed/assetfeed-embed-v1.3', object: 'model', owned_by: 'assetfeed' }
        ]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({
        id: 'assetfeed/assetfeed-rerank-v1',
        providerId: 'assetfeed',
        type: 'rerank'
      }),
      expect.objectContaining({
        id: 'assetfeed/assetfeed-embed-v1.3',
        providerId: 'assetfeed',
        type: 'embedding'
      })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'https://api.assetfeed.com/api/v1/models/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )
  })

  describe('AssetFeed embeddings', () => {
    const makeProvider = () => {
      const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'assetfeed')!
      return new AiSdkProvider({ ...defaults, apiKey: 'test-key' }, createProviderSettings())
    }

    it('checks the key with an authenticated embeddings request', async () => {
      const fetchMock = vi.fn(async () =>
        Response.json({ data: [{ index: 0, embedding: Array(256).fill(0.1) }] })
      )
      global.fetch = fetchMock as unknown as typeof fetch

      await expect(makeProvider().check()).resolves.toEqual({ isOk: true, errorMsg: null })
      const [url, init] = fetchMock.mock.calls[0] as unknown as [string, RequestInit]
      expect(url).toBe('https://api.assetfeed.com/api/v1/models/embeddings')
      expect(init.method).toBe('POST')
      expect(init.headers).toEqual(expect.objectContaining({ Authorization: 'Bearer test-key' }))
      expect(JSON.parse(init.body as string)).toMatchObject({
        model: 'assetfeed/assetfeed-embed-v1.3',
        input: ['ping'],
        input_type: 'query',
        dimensions: 256
      })
    })

    it('rejects malformed credential probe responses', async () => {
      for (const embedding of [[], [1], [...Array(255).fill(1), null]]) {
        global.fetch = vi.fn(async () => Response.json({ data: [{ embedding }] }))
        await expect(makeProvider().check()).resolves.toMatchObject({ isOk: false })
      }
    })

    it('reports an authentication error for an invalid key', async () => {
      global.fetch = vi.fn(
        async () => new Response('{"error":"invalid api key"}', { status: 401 })
      ) as unknown as typeof fetch

      const result = await makeProvider().check()
      expect(result.isOk).toBe(false)
      expect(result.errorMsg).toContain('Authentication failed')
      expect(result.errorMsg).toContain('401')
    })
  })

  it('checks scoped Lazu keys against the authenticated catalog without generating text', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'lazu')!
    const config = { ...defaults, apiKey: 'scoped-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      checkStrategy: 'fetch-models'
    })
    const catalog = {
      data: [
        { id: 'gpt-6-luna', supported_endpoint_types: ['openai'], modality: { output: ['text'] } },
        { id: 'text-embedding-3-small', supported_endpoint_types: ['embeddings'] },
        {
          id: 'gpt-image-2',
          supported_endpoint_types: ['openai', 'image-generation'],
          modality: { output: ['image'] }
        },
        { id: 'minimax-h3', supported_endpoint_types: ['video-generation'] }
      ]
    }
    const fetchMock = vi.fn().mockImplementation(async () => Response.json(catalog))
    global.fetch = fetchMock
    const provider = new AiSdkProvider(config, createProviderSettings())
    await expect(provider.check()).resolves.toEqual({ isOk: true, errorMsg: null })
    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'gpt-6-luna', type: 'chat' }),
      expect.objectContaining({ id: 'text-embedding-3-small', type: 'embedding' })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'https://api.lazu.ai/api/models/catalog',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer scoped-key' })
      })
    )
    fetchMock.mockResolvedValueOnce(new Response('Invalid API key', { status: 401 }))
    await expect(provider.check()).resolves.toEqual({ isOk: false, errorMsg: 'Invalid API key' })
  })

  it('resolves apimodels.app with chat-only discovery and a text-generation check', () => {
    expect(
      resolveAiSdkProviderDefinition(
        createProvider({
          id: 'apimodels',
          name: 'apimodels.app',
          baseUrl: 'https://api.apimodels.app/v1'
        })
      )
    ).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'apimodels',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      routeStrategy: 'none',
      embeddingStrategy: 'none',
      checkModelId: 'gpt-5.6-luna'
    })
  })

  it('lists only chat models from the public apimodels.app catalog', async () => {
    const defaults = DEFAULT_PROVIDERS.find(({ id }) => id === 'apimodels')!
    const fetchMock = vi.fn().mockResolvedValue(
      Response.json({
        object: 'list',
        data: [
          { id: 'gpt-5.6-luna', modality: 'chat', owned_by: 'apimodels' },
          ...['video', 'image', 'audio', 'embedding', 'decision', 'unknown'].map((modality) => ({
            id: `${modality}-model`,
            modality
          })),
          { id: 'missing-modality' },
          { id: 123, modality: 'chat' },
          { id: ' ', modality: 'chat' }
        ]
      })
    )
    global.fetch = fetchMock
    const provider = new AiSdkProvider(defaults, createProviderSettings())

    expect(await provider.fetchModels({ suppressErrors: false })).toEqual([
      {
        id: 'gpt-5.6-luna',
        name: 'gpt-5.6-luna',
        group: 'default',
        providerId: 'apimodels',
        isCustom: false,
        type: 'chat',
        ownedBy: 'apimodels'
      }
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'https://api.apimodels.app/v1/models',
      expect.objectContaining({ method: 'GET' })
    )
    fetchMock.mockResolvedValueOnce(new Response('Catalog unavailable', { status: 503 }))
    await expect(provider.fetchModels({ suppressErrors: false })).rejects.toThrow(
      'Catalog unavailable'
    )
    expect(await provider.check()).toMatchObject({ isOk: false, errorMsg: 'Missing API key' })
  })

  it('discovers RunInfra models and checks credentials without generating text', async () => {
    const defaults = DEFAULT_PROVIDERS.find((provider) => provider.id === 'runinfra')!
    expect(defaults).toBeDefined()
    const fetchMock = vi.fn().mockImplementation(async () =>
      Response.json({
        object: 'list',
        data: [{ id: 'deepseek-v4-flash', object: 'model', owned_by: 'runinfra' }]
      })
    )
    global.fetch = fetchMock as unknown as typeof fetch

    const config = { ...defaults, apiKey: 'test-key' }
    const provider = new AiSdkProvider(config, createProviderSettings())
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({
        id: 'deepseek-v4-flash',
        providerId: 'runinfra',
        ownedBy: 'runinfra'
      })
    ])
    await expect(provider.check()).resolves.toEqual({ isOk: true, errorMsg: null })
    expect(fetchMock).toHaveBeenCalledWith(
      'https://api.runinfra.ai/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    )

    fetchMock.mockResolvedValueOnce(
      Response.json(
        { error: { message: 'Invalid API key', type: 'authentication_error' } },
        { status: 401 }
      )
    )
    await expect(provider.check()).resolves.toMatchObject({
      isOk: false,
      errorMsg: expect.stringContaining('Invalid API key')
    })
  })

  it('discovers AMD GPU Cloud models through the OpenAI-compatible endpoint', async () => {
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      json: vi.fn().mockResolvedValue({
        object: 'list',
        data: [
          { id: 'DeepSeek-V4-Flash', owned_by: 'deepseek' },
          { id: 'Qwen3.6-35B-A3B', owned_by: 'qwen' },
          { id: 'MiniCPM5-1B', owned_by: 'openbmb' },
          { id: 'MiniCPM-V46', owned_by: 'openbmb' }
        ]
      })
    })
    global.fetch = fetchMock as unknown as typeof fetch

    const provider = new AiSdkProvider(
      createProvider({
        id: 'amd-developer',
        name: 'AMD GPU Cloud',
        baseUrl: 'https://developer.amd.com.cn/radeon/api/v1'
      }),
      createProviderSettings()
    )
    const models = await provider.fetchModels()

    expect(resolveAiSdkProviderDefinition(createProvider({ id: 'amd-developer' }))).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      routeStrategy: 'none',
      embeddingStrategy: 'openai'
    })
    expect(fetchMock).toHaveBeenCalledWith(
      'https://developer.amd.com.cn/radeon/api/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({
          Authorization: 'Bearer test-key'
        })
      })
    )
    expect(models.map(({ id }) => id)).toEqual([
      'DeepSeek-V4-Flash',
      'Qwen3.6-35B-A3B',
      'MiniCPM5-1B',
      'MiniCPM-V46'
    ])
    expect(models).toEqual([
      expect.objectContaining({
        id: 'DeepSeek-V4-Flash',
        providerId: 'amd-developer',
        ownedBy: 'deepseek'
      }),
      expect.objectContaining({
        id: 'Qwen3.6-35B-A3B',
        providerId: 'amd-developer',
        ownedBy: 'qwen'
      }),
      expect.objectContaining({
        id: 'MiniCPM5-1B',
        providerId: 'amd-developer',
        ownedBy: 'openbmb'
      }),
      expect.objectContaining({
        id: 'MiniCPM-V46',
        providerId: 'amd-developer',
        ownedBy: 'openbmb'
      })
    ])
  })

  it('discovers OrcaRouter models through the OpenAI-compatible endpoint', async () => {
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      json: vi.fn().mockResolvedValue({
        object: 'list',
        data: [
          { id: 'anthropic/claude-sonnet-4.6', owned_by: 'anthropic' },
          { id: 'orcarouter/auto', owned_by: 'orcarouter' }
        ]
      })
    })
    global.fetch = fetchMock as unknown as typeof fetch

    const provider = new AiSdkProvider(
      createProvider({
        id: 'orcarouter',
        name: 'OrcaRouter',
        baseUrl: 'https://api.orcarouter.ai/v1'
      }),
      createProviderSettings()
    )
    const models = await provider.fetchModels()

    expect(resolveAiSdkProviderDefinition(createProvider({ id: 'orcarouter' }))).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      routeStrategy: 'none',
      embeddingStrategy: 'openai'
    })
    expect(fetchMock).toHaveBeenCalledWith(
      'https://api.orcarouter.ai/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({
          Authorization: 'Bearer test-key'
        })
      })
    )
    expect(models).toEqual([
      expect.objectContaining({
        id: 'anthropic/claude-sonnet-4.6',
        providerId: 'orcarouter',
        ownedBy: 'anthropic'
      }),
      expect.objectContaining({
        id: 'orcarouter/auto',
        providerId: 'orcarouter',
        ownedBy: 'orcarouter'
      })
    ])
  })

  it('discovers Synthorai models through the OpenAI-compatible endpoint', async () => {
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      json: vi.fn().mockResolvedValue({
        object: 'list',
        data: [
          { id: 'claude-opus-5', owned_by: 'synthorai' },
          { id: 'deepseek-v4-pro', owned_by: 'synthorai' }
        ]
      })
    })
    global.fetch = fetchMock as unknown as typeof fetch

    const provider = new AiSdkProvider(
      createProvider({
        id: 'synthorai',
        name: 'Synthorai',
        baseUrl: 'https://synthorai.io/v1'
      }),
      createProviderSettings()
    )
    const models = await provider.fetchModels()

    expect(resolveAiSdkProviderDefinition(createProvider({ id: 'synthorai' }))).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      routeStrategy: 'none',
      embeddingStrategy: 'openai'
    })
    expect(fetchMock).toHaveBeenCalledWith(
      'https://synthorai.io/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({
          Authorization: 'Bearer test-key'
        })
      })
    )
    expect(models.map((model) => model.id)).toEqual(['claude-opus-5', 'deepseek-v4-pro'])
  })

  it('discovers Modelsell models through the OpenAI-compatible endpoint', async () => {
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      json: vi.fn().mockResolvedValue({
        object: 'list',
        data: [{ id: 'example-chat-model', owned_by: 'modelsell' }]
      })
    })
    global.fetch = fetchMock as unknown as typeof fetch

    const provider = new AiSdkProvider(
      createProvider({
        id: 'modelsell',
        name: 'Modelsell',
        baseUrl: 'https://modelsell.com/v1'
      }),
      createProviderSettings()
    )
    const models = await provider.fetchModels()

    expect(resolveAiSdkProviderDefinition(createProvider({ id: 'modelsell' }))).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openai',
      checkStrategy: 'fetch-models',
      routeStrategy: 'none',
      embeddingStrategy: 'openai'
    })
    expect(fetchMock).toHaveBeenCalledWith(
      'https://modelsell.com/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({
          Authorization: 'Bearer test-key'
        })
      })
    )
    expect(models).toEqual([
      expect.objectContaining({
        id: 'example-chat-model',
        providerId: 'modelsell',
        ownedBy: 'modelsell'
      })
    ])
    expect(models[0]).not.toHaveProperty('contextLength')
    expect(models[0]).not.toHaveProperty('maxTokens')
  })

  it('keeps omitted OpenRouter capability metadata sparse', async () => {
    global.fetch = vi.fn().mockResolvedValue({
      ok: true,
      json: vi.fn().mockResolvedValue({
        data: [{ id: 'openai/gpt-future', name: 'GPT Future' }]
      })
    }) as unknown as typeof fetch

    const provider = new AiSdkProvider(
      createProvider({
        id: 'openrouter',
        name: 'OpenRouter',
        baseUrl: 'https://openrouter.ai/api/v1'
      }),
      createProviderSettings()
    )
    const models = await provider.fetchModels()

    expect(models).toEqual([
      expect.objectContaining({
        id: 'openai/gpt-future',
        name: 'GPT Future',
        providerId: 'openrouter'
      })
    ])
    expect(models[0]).not.toHaveProperty('contextLength')
    expect(models[0]).not.toHaveProperty('maxTokens')
    expect(models[0]).not.toHaveProperty('vision')
    expect(models[0]).not.toHaveProperty('functionCall')
    expect(models[0]).not.toHaveProperty('reasoning')
  })

  it('records only negative OpenRouter sampling capability evidence', async () => {
    global.fetch = vi.fn().mockResolvedValue({
      ok: true,
      json: vi.fn().mockResolvedValue({
        data: [
          {
            id: 'anthropic/claude-sonnet-5.5',
            supported_parameters: ['max_tokens', 'reasoning', 'tools']
          },
          {
            id: 'openai/gpt-5',
            supported_parameters: ['temperature', 'top_p', 'tools']
          }
        ]
      })
    }) as unknown as typeof fetch

    const provider = new AiSdkProvider(
      createProvider({
        id: 'openrouter',
        name: 'OpenRouter',
        baseUrl: 'https://openrouter.ai/api/v1'
      }),
      createProviderSettings()
    )
    const models = await provider.fetchModels()

    expect(models[0]).toMatchObject({
      id: 'anthropic/claude-sonnet-5.5',
      temperatureCapability: false,
      topPCapability: false
    })
    expect(models[1]).toMatchObject({ id: 'openai/gpt-5' })
    expect(models[1]).not.toHaveProperty('temperatureCapability')
    expect(models[1]).not.toHaveProperty('topPCapability')
  })

  it('keeps inferred remote capabilities and invalid limits out of provider facts', async () => {
    const cases = [
      { providerId: 'groq', modelId: 'opaque-model' },
      { providerId: 'tokenflux', modelId: 'opaque-model' },
      { providerId: '302ai', modelId: 'gpt-4o-future' }
    ] as const

    for (const { providerId, modelId } of cases) {
      global.fetch = vi.fn().mockResolvedValue({
        ok: true,
        json: vi.fn().mockResolvedValue({
          data: [
            {
              id: modelId,
              context_length: -1,
              context_size: Number.NaN,
              context_window: Number.POSITIVE_INFINITY,
              content_length: 0,
              max_tokens: Number.NaN,
              max_output_tokens: -1,
              max_completion_tokens: Number.POSITIVE_INFINITY
            }
          ]
        })
      }) as unknown as typeof fetch

      const provider = new AiSdkProvider(
        createProvider({
          id: providerId,
          name: providerId,
          baseUrl: `https://${providerId}.example/v1`
        }),
        createProviderSettings()
      )
      const models = await provider.fetchModels()

      expect(models).toHaveLength(1)
      expect(models[0]).toMatchObject({ id: modelId, providerId })
      expect(models[0]).not.toHaveProperty('contextLength')
      expect(models[0]).not.toHaveProperty('maxTokens')
      expect(models[0]).not.toHaveProperty('vision')
      expect(models[0]).not.toHaveProperty('functionCall')
      expect(models[0]).not.toHaveProperty('reasoning')
    }
  })

  it('discovers and classifies GreenPT models with flagship models first', async () => {
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      json: vi.fn().mockResolvedValue({
        object: 'list',
        data: [
          { id: 'green-rerank', owned_by: 'greenpt' },
          { id: 'other-chat-model', owned_by: 'other' },
          { id: 'green-s', owned_by: 'greenpt' },
          { id: 'green-embedding', owned_by: 'greenpt' },
          { id: 'kimi-k2.7-code', owned_by: 'moonshot' },
          { id: 'glm-5.2', owned_by: 'z.ai' }
        ]
      })
    })
    global.fetch = fetchMock as unknown as typeof fetch

    const provider = new AiSdkProvider(
      createProvider({
        id: 'greenpt',
        name: 'GreenPT',
        baseUrl: 'https://api.greenpt.ai/v1'
      }),
      createProviderSettings()
    )
    const models = await provider.fetchModels()

    expect(resolveAiSdkProviderDefinition(createProvider({ id: 'greenpt' }))).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'greenpt',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'openai'
    })
    expect(fetchMock).toHaveBeenCalledWith(
      'https://api.greenpt.ai/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({
          Authorization: 'Bearer test-key'
        })
      })
    )
    expect(models.map(({ id }) => id)).toEqual([
      'glm-5.2',
      'kimi-k2.7-code',
      'green-embedding',
      'green-rerank',
      'other-chat-model'
    ])
    expect(models).toEqual([
      expect.objectContaining({ id: 'glm-5.2', type: 'chat' }),
      expect.objectContaining({ id: 'kimi-k2.7-code', type: 'chat' }),
      expect.objectContaining({ id: 'green-embedding', type: 'embedding' }),
      expect.objectContaining({ id: 'green-rerank', type: 'rerank' }),
      expect.objectContaining({ id: 'other-chat-model', type: 'chat' })
    ])
  })

  it('resolves MiniMax global through the Anthropic-compatible runtime', () => {
    expect(
      resolveAiSdkProviderDefinition(
        createProvider({
          id: 'minimax-global',
          name: 'MiniMax Global',
          apiType: 'anthropic',
          baseUrl: 'https://api.minimax.io/anthropic/v1'
        })
      )
    ).toMatchObject({
      runtimeKind: 'anthropic',
      behaviorPreset: 'anthropic',
      modelSource: 'provider-db',
      providerDbSourceId: 'minimax',
      checkStrategy: 'generate-text',
      credentialStrategy: 'api-key',
      checkModelId: 'MiniMax-M2.1'
    })
  })

  it('maps OpenCode Go model records and marks messages models for Anthropic routing', async () => {
    const fetchMock = vi.fn().mockResolvedValue({
      ok: true,
      json: vi.fn().mockResolvedValue({
        object: 'list',
        data: [
          { id: 'kimi-k2.7-code', object: 'model', owned_by: 'opencode' },
          { id: 'minimax-m3', object: 'model', owned_by: 'opencode' },
          { id: 'hy3-preview', object: 'model', owned_by: 'opencode' }
        ]
      })
    })
    global.fetch = fetchMock as unknown as typeof fetch

    const provider = new AiSdkProvider(
      createProvider({
        id: 'opencode-go',
        name: 'OpenCode Go',
        baseUrl: 'https://opencode.ai/zen/go/v1'
      }),
      createProviderSettings()
    )
    const models = await provider.fetchModels()

    expect(fetchMock).toHaveBeenCalledWith(
      'https://opencode.ai/zen/go/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({
          Authorization: 'Bearer test-key'
        })
      })
    )
    expect(models).toEqual([
      expect.objectContaining({
        id: 'kimi-k2.7-code',
        group: 'Chat Completions',
        providerId: 'opencode-go',
        endpointType: 'openai',
        supportedEndpointTypes: ['openai'],
        ownedBy: 'opencode'
      }),
      expect.objectContaining({
        id: 'minimax-m3',
        group: 'Messages',
        providerId: 'opencode-go',
        endpointType: 'anthropic',
        supportedEndpointTypes: ['anthropic'],
        ownedBy: 'opencode'
      }),
      expect.objectContaining({
        id: 'hy3-preview',
        group: 'Chat Completions',
        providerId: 'opencode-go',
        endpointType: 'openai',
        supportedEndpointTypes: ['openai'],
        ownedBy: 'opencode'
      })
    ])
  })

  it('keeps catalog-backed provider models free of duplicated capability state', async () => {
    mockGetProvider.mockReturnValue({
      id: 'nvidia',
      name: 'NVIDIA',
      models: [
        {
          id: 'microsoft/phi-4-mini-instruct',
          display_name: 'Phi-4 Mini',
          tool_call: true,
          reasoning: {
            supported: false
          },
          modalities: {
            input: ['text'],
            output: ['text']
          },
          limit: {
            context: 131072,
            output: 8192
          }
        }
      ]
    })

    const provider = new AiSdkProvider(createProvider({}), createProviderSettings())
    const models = await provider.fetchModels()

    expect(mockGetProvider).toHaveBeenCalledWith('nvidia')
    expect(models).toEqual([
      {
        id: 'microsoft/phi-4-mini-instruct',
        name: 'Phi-4 Mini',
        group: 'default',
        providerId: 'nvidia',
        isCustom: false
      }
    ])
  })

  it('maps StepFun Token Plan models from its dedicated provider DB catalog', async () => {
    mockGetProvider.mockReturnValue({
      id: 'stepfun-step-plan',
      name: 'StepFun Step Plan (China)',
      models: [
        {
          id: 'step-router-v1',
          display_name: 'Step Router v1',
          tool_call: true,
          reasoning: {
            supported: false
          },
          modalities: {
            input: ['text'],
            output: ['text']
          },
          limit: {
            context: 256000,
            output: 256000
          }
        }
      ]
    })

    const provider = new AiSdkProvider(
      createProvider({
        id: 'stepfun-step-plan',
        name: 'StepFun Token Plan',
        baseUrl: 'https://api.stepfun.com/step_plan/v1'
      }),
      createProviderSettings()
    )
    const models = await provider.fetchModels()

    expect(mockGetProvider).toHaveBeenCalledWith('stepfun-step-plan')
    expect(models).toEqual([
      {
        id: 'step-router-v1',
        name: 'Step Router v1',
        group: 'Token Plan',
        providerId: 'stepfun-step-plan',
        isCustom: false
      }
    ])
  })

  it('accepts a zero-balance MartLLM key without calling a model', async () => {
    const defaults = DEFAULT_PROVIDERS.find(({ id }) => id === 'uberllm')!
    const provider = new AiSdkProvider(
      { ...defaults, apiKey: 'ull_byok_test', baseUrl: `${defaults.baseUrl}/` },
      createProviderSettings()
    )
    const fetchMock = vi
      .fn()
      .mockResolvedValue(Response.json({ balance_usd: 0, held_usd: 0, available_usd: 0 }))
    global.fetch = fetchMock

    await expect(provider.check()).resolves.toEqual({ isOk: true, errorMsg: null })
    expect(fetchMock).toHaveBeenCalledExactlyOnceWith(
      'https://api.martllm.com/v1/balance',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer ull_byok_test' })
      })
    )
  })

  it('rejects a missing or invalid MartLLM key', async () => {
    const defaults = DEFAULT_PROVIDERS.find(({ id }) => id === 'uberllm')!
    const fetchMock = vi
      .fn()
      .mockResolvedValue(Response.json({ error: { message: 'Invalid API key' } }, { status: 401 }))
    global.fetch = fetchMock

    const missingKey = new AiSdkProvider(defaults, createProviderSettings())
    await expect(missingKey.check()).resolves.toEqual({
      isOk: false,
      errorMsg: 'Missing API key'
    })
    expect(fetchMock).not.toHaveBeenCalled()

    const invalidKey = new AiSdkProvider(
      { ...defaults, apiKey: 'ull_invalid_test' },
      createProviderSettings()
    )
    await expect(invalidKey.check()).resolves.toEqual({
      isOk: false,
      errorMsg: expect.stringContaining('Invalid API key')
    })
  })

  it('lists Rapid-MLX models and checks the local server without an API key', async () => {
    const defaults = DEFAULT_PROVIDERS.find(({ id }) => id === 'rapid-mlx')!
    expect(resolveAiSdkProviderDefinition(defaults)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'rapid-mlx',
      checkStrategy: 'fetch-models',
      embeddingStrategy: 'openai'
    })
    expect(resolveAiSdkProviderDefinition(defaults)?.credentialStrategy).toBeUndefined()
    const modelId = 'mlx-community/Qwen3.5-4B-MLX-4bit'
    const fetchMock = vi.fn().mockImplementation(() =>
      Promise.resolve(
        Response.json({
          object: 'list',
          data: [
            {
              id: modelId,
              owned_by: 'rapid-mlx',
              capabilities: ['text', 'vision', 'tools'],
              max_model_len: 262144,
              context_window: 131072
            },
            { id: 'embeddinggemma', capabilities: ['embedding'] },
            { id: 'Qwen3-Reranker', capabilities: ['rerank'] },
            { id: 'flux', capabilities: ['image.generation'] },
            { id: 'image-edit', capabilities: ['image.editing'] },
            { id: 'video', capabilities: ['video.generation'] },
            { id: 'empty-capabilities', capabilities: [] },
            { id: 'legacy/model', max_model_len: null, context_window: 32768 },
            { id: ' text/alias ', capabilities: ['text'] },
            { id: '  ', capabilities: ['text'] },
            { id: 7, capabilities: ['text'] }
          ]
        })
      )
    )
    global.fetch = fetchMock
    const provider = new AiSdkProvider(defaults, createProviderSettings())

    expect(await provider.fetchModels({ suppressErrors: false })).toEqual([
      {
        id: modelId,
        name: modelId,
        group: 'default',
        providerId: 'rapid-mlx',
        isCustom: false,
        ownedBy: 'rapid-mlx',
        type: 'chat',
        contextLength: 262144,
        vision: true,
        functionCall: true
      },
      {
        id: 'legacy/model',
        name: 'legacy/model',
        group: 'default',
        providerId: 'rapid-mlx',
        isCustom: false,
        type: 'chat',
        contextLength: 32768,
        vision: false,
        functionCall: false
      },
      {
        id: ' text/alias ',
        name: ' text/alias ',
        group: 'default',
        providerId: 'rapid-mlx',
        isCustom: false,
        type: 'chat',
        vision: false,
        functionCall: false
      }
    ])
    await expect(provider.check()).resolves.toEqual({ isOk: true, errorMsg: null })
    expect(fetchMock).toHaveBeenCalledWith(
      'http://localhost:8000/v1/models',
      expect.objectContaining({ method: 'GET' })
    )
    provider.updateConfig({ ...defaults, apiKey: 'optional-local-key' })
    await expect(provider.check()).resolves.toEqual({ isOk: true, errorMsg: null })
    expect(new Headers(fetchMock.mock.calls.at(-1)![1].headers).get('Authorization')).toBe(
      'Bearer optional-local-key'
    )
  })

  it('lists dory2-metal models with their loop counts and needs no API key', async () => {
    const defaults = DEFAULT_PROVIDERS.find(({ id }) => id === 'dory2-metal')!
    expect(resolveAiSdkProviderDefinition(defaults)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openllm',
      checkStrategy: 'fetch-models',
      embeddingStrategy: 'none'
    })
    const card = (id: string, display_name: string) => ({
      id,
      display_name,
      object: 'model',
      owned_by: 'nvidia',
      context_window: 65536,
      capabilities: ['text', 'chat', 'tools', 'reasoning']
    })
    const fetchMock = vi.fn().mockImplementation(() =>
      Promise.resolve(
        Response.json({
          object: 'list',
          data: [card('dory2-4b', 'Dory2.0-4B'), card('dory2-4b-k1', 'Dory2.0-4B, 1 loop')]
        })
      )
    )
    global.fetch = fetchMock
    const provider = new AiSdkProvider(defaults, createProviderSettings())

    const shared = {
      group: 'default',
      providerId: 'dory2-metal',
      isCustom: false,
      ownedBy: 'nvidia',
      type: 'chat',
      contextLength: 65536,
      vision: false,
      functionCall: true,
      reasoning: true
    }
    expect(await provider.fetchModels({ suppressErrors: false })).toEqual([
      { ...shared, id: 'dory2-4b', name: 'Dory2.0-4B' },
      { ...shared, id: 'dory2-4b-k1', name: 'Dory2.0-4B, 1 loop' }
    ])
    await expect(provider.check()).resolves.toEqual({ isOk: true, errorMsg: null })
    expect(fetchMock).toHaveBeenCalledWith(
      'http://127.0.0.1:8427/v1/models',
      expect.objectContaining({ method: 'GET' })
    )
  })

  it('lists Trace Engine models and checks the key against the model list', async () => {
    const defaults = DEFAULT_PROVIDERS.find(({ id }) => id === 'trace-engine')!
    const config = { ...defaults, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'none'
    })
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        Response.json({
          object: 'list',
          data: [{ id: 'llama3.2:3b', object: 'model', created: 0, owned_by: 'local' }]
        })
      )
      .mockResolvedValueOnce(
        Response.json({ error: { message: 'This app is not connected.' } }, { status: 401 })
      )
    global.fetch = fetchMock as unknown as typeof fetch
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      expect.objectContaining({ id: 'llama3.2:3b', providerId: 'trace-engine' })
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'http://127.0.0.1:47631/v1/models',
      expect.objectContaining({ method: 'GET' })
    )
    expect(new Headers(fetchMock.mock.calls[0][1].headers).get('Authorization')).toBe(
      'Bearer test-key'
    )
    await expect(provider.check()).resolves.toMatchObject({ isOk: false })
  })

  it('checks OpenLLM by listing models without requiring an API key', async () => {
    const defaults = DEFAULT_PROVIDERS.find(({ id }) => id === 'openllm')!
    expect(defaults).toBeDefined()
    expect(defaults.apiKey).toBe('')
    expect(resolveAiSdkProviderDefinition(defaults)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'openllm',
      checkStrategy: 'fetch-models',
      embeddingStrategy: 'none'
    })
    expect(resolveAiSdkProviderDefinition(defaults)?.credentialStrategy).toBeUndefined()
    const fetchMock = vi.fn().mockResolvedValue(Response.json({ object: 'list', data: [] }))
    global.fetch = fetchMock
    const provider = new AiSdkProvider(defaults, createProviderSettings())

    await expect(provider.check()).resolves.toEqual({ isOk: true, errorMsg: null })
    expect(fetchMock).toHaveBeenCalledWith(
      'http://127.0.0.1:8787/v1/models',
      expect.objectContaining({ method: 'GET' })
    )
    expect(fetchMock).toHaveBeenCalledTimes(1)
  })

  it('lists OpenLLM chat models with limits and capabilities from the catalog', async () => {
    const defaults = DEFAULT_PROVIDERS.find(({ id }) => id === 'openllm')!
    const fetchMock = vi.fn().mockResolvedValue(
      Response.json({
        object: 'list',
        data: [
          {
            id: 'plus',
            owned_by: 'fallback-chain',
            display_name: 'plus',
            capabilities: ['chat', 'vision', 'tools', 'streaming', 'reasoning'],
            context_window: 1000000,
            max_output_tokens: 128000
          },
          {
            id: 'custom:local/small-model',
            capabilities: ['chat'],
            max_input_tokens: 32768
          },
          { id: 'gpt-image-2', capabilities: ['image_generation'] },
          { id: 'whisper-1', capabilities: ['transcription'] },
          { id: 'no-capabilities' },
          { id: '  ', capabilities: ['chat'] },
          { id: 7, capabilities: ['chat'] }
        ]
      })
    )
    global.fetch = fetchMock
    const provider = new AiSdkProvider(defaults, createProviderSettings())

    expect(await provider.fetchModels({ suppressErrors: false })).toEqual([
      {
        id: 'plus',
        name: 'plus',
        group: 'default',
        providerId: 'openllm',
        isCustom: false,
        type: 'chat',
        contextLength: 1000000,
        maxTokens: 128000,
        vision: true,
        functionCall: true,
        reasoning: true,
        ownedBy: 'fallback-chain'
      },
      {
        id: 'custom:local/small-model',
        name: 'custom:local/small-model',
        group: 'default',
        providerId: 'openllm',
        isCustom: false,
        type: 'chat',
        contextLength: 32768,
        vision: false,
        functionCall: false,
        reasoning: false
      }
    ])
  })

  it('checks Wiro AI by listing models, which requires the API key', async () => {
    const defaults = DEFAULT_PROVIDERS.find(({ id }) => id === 'wiro')!
    const config = { ...defaults, apiKey: 'test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'wiro',
      checkStrategy: 'fetch-models',
      credentialStrategy: 'api-key',
      routeStrategy: 'none',
      embeddingStrategy: 'none'
    })
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(Response.json({ object: 'list', data: [] }))
      .mockResolvedValueOnce(
        Response.json(
          { error: { message: 'The supplied API credentials are invalid.' } },
          { status: 401 }
        )
      )
    global.fetch = fetchMock
    const provider = new AiSdkProvider(config, createProviderSettings())

    await expect(provider.check()).resolves.toEqual({ isOk: true, errorMsg: null })
    await expect(provider.check()).resolves.toEqual({
      isOk: false,
      errorMsg: expect.stringContaining('The supplied API credentials are invalid.')
    })
    const catalogRequest = [
      'https://llm.wiro.ai/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer test-key' })
      })
    ]
    expect(fetchMock.mock.calls).toEqual([catalogRequest, catalogRequest])
  })

  it('lists Wiro AI models with limits and capabilities from the catalog', async () => {
    const defaults = DEFAULT_PROVIDERS.find(({ id }) => id === 'wiro')!
    const fetchMock = vi.fn().mockResolvedValue(
      Response.json({
        object: 'list',
        data: [
          {
            id: 'openai/gpt-5-4-nano',
            owned_by: 'openai',
            context_length: 400000,
            max_tokens: 65536,
            capabilities: {
              input_modalities: ['text', 'image', 'document'],
              function_tools: true
            }
          },
          {
            id: 'deepseek/v4-flash',
            owned_by: 'deepseek',
            context_length: 1048576,
            max_tokens: 384000,
            capabilities: { input_modalities: ['text'], function_tools: true }
          },
          { id: 'example/partial', context_length: null, max_tokens: null },
          { id: '  ' },
          { id: 7 }
        ]
      })
    )
    global.fetch = fetchMock
    const provider = new AiSdkProvider(
      { ...defaults, apiKey: 'test-key' },
      createProviderSettings()
    )

    expect(await provider.fetchModels({ suppressErrors: false })).toEqual([
      {
        id: 'openai/gpt-5-4-nano',
        name: 'openai/gpt-5-4-nano',
        group: 'default',
        providerId: 'wiro',
        isCustom: false,
        type: 'chat',
        contextLength: 400000,
        maxTokens: 65536,
        vision: true,
        functionCall: true,
        ownedBy: 'openai'
      },
      {
        id: 'deepseek/v4-flash',
        name: 'deepseek/v4-flash',
        group: 'default',
        providerId: 'wiro',
        isCustom: false,
        type: 'chat',
        contextLength: 1048576,
        maxTokens: 384000,
        vision: false,
        functionCall: true,
        ownedBy: 'deepseek'
      },
      {
        id: 'example/partial',
        name: 'example/partial',
        group: 'default',
        providerId: 'wiro',
        isCustom: false,
        type: 'chat'
      }
    ])
  })

  it('lists every CloudGPU catalog id except non-chat models', async () => {
    const defaults = DEFAULT_PROVIDERS.find(({ id }) => id === 'cloudgpu')!
    const fetchMock = vi.fn().mockResolvedValue(
      Response.json({
        object: 'list',
        data: [
          { id: 'auto', owned_by: 'cloudgpu' },
          { id: 'deepseek-v4.1-flash', owned_by: 'cloudgpu' },
          { id: 'kimi-k3', owned_by: 'cloudgpu' },
          { id: 'glm-5.1', owned_by: '  ' },
          { id: 'minimax-m3' },
          { id: 'vendor-chat-large' },
          { id: 'flux-1-schnell' },
          { id: 'glm-image' },
          { id: 'deepseek-embed' },
          { id: 'vendor-reranker' },
          { id: 'whisper-v3' },
          { id: 'kokoro-tts' },
          { id: 'vendor-asr' },
          { id: 'vendor-audio-preview' },
          { id: '  ' },
          { id: 12 }
        ]
      })
    )
    global.fetch = fetchMock
    const provider = new AiSdkProvider(defaults, createProviderSettings())

    const models = await provider.fetchModels({ suppressErrors: false })
    expect(models.map(({ id }) => id)).toEqual([
      'auto',
      'deepseek-v4.1-flash',
      'kimi-k3',
      'glm-5.1',
      'minimax-m3',
      'vendor-chat-large'
    ])
    expect(models).toContainEqual({
      id: 'auto',
      name: 'auto',
      group: 'default',
      providerId: 'cloudgpu',
      isCustom: false,
      type: 'chat',
      ownedBy: 'cloudgpu'
    })
    expect(models.find(({ id }) => id === 'glm-5.1')).not.toHaveProperty('ownedBy')
    expect(fetchMock).toHaveBeenCalledWith(
      'https://cloudgpu.app/v1/models',
      expect.objectContaining({ method: 'GET' })
    )
  })

  it('reads chat models with context length and tool support from the Obscurify.ai catalog', async () => {
    const defaults = DEFAULT_PROVIDERS.find(({ id }) => id === 'obscurify')!
    const fetchMock = vi.fn().mockResolvedValue(
      Response.json({
        object: 'list',
        data: [
          { id: 'moonshotai/kimi-k2-0905', context_length: 262144, tools: true },
          { id: 'vendor/plain-model', context_length: 0, tools: false },
          { id: 'vendor/no-metadata' },
          { id: 'google/gemini-2.5-flash-image', context_length: 32768, tools: false },
          { id: 'typesafe/jev-1.14', decisions: true, tools: false },
          { id: 'typesafe/jev-latest', tools: false },
          { id: 'vendor/decider-small', decisions: true, tools: false },
          { id: '  ' },
          { id: 7 }
        ]
      })
    )
    global.fetch = fetchMock
    const provider = new AiSdkProvider(defaults, createProviderSettings())

    expect(await provider.fetchModels({ suppressErrors: false })).toEqual([
      {
        id: 'moonshotai/kimi-k2-0905',
        name: 'moonshotai/kimi-k2-0905',
        group: 'default',
        providerId: 'obscurify',
        isCustom: false,
        type: 'chat',
        contextLength: 262144,
        functionCall: true
      },
      {
        id: 'vendor/plain-model',
        name: 'vendor/plain-model',
        group: 'default',
        providerId: 'obscurify',
        isCustom: false,
        type: 'chat',
        functionCall: false
      },
      {
        id: 'vendor/no-metadata',
        name: 'vendor/no-metadata',
        group: 'default',
        providerId: 'obscurify',
        isCustom: false,
        type: 'chat'
      }
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'https://obscurify.ai/v1/models',
      expect.objectContaining({ method: 'GET' })
    )
  })

  it('lists only text chat models from the public Runcrate catalog', async () => {
    const defaults = DEFAULT_PROVIDERS.find(({ id }) => id === 'runcrate')!
    const fetchMock = vi.fn().mockResolvedValue(
      Response.json({
        object: 'list',
        data: [
          {
            id: 'Qwen/Qwen3-Next-80B-A3B-Instruct',
            owned_by: 'Qwen',
            input_modalities: ['text'],
            output_modalities: ['text'],
            context_length: 262144,
            max_output_length: 235929,
            supported_features: ['tools', 'json_mode']
          },
          { id: 'Qwen/Qwen-Image', input_modalities: ['text'], output_modalities: ['image'] },
          { id: 'BAAI/bge-m3', input_modalities: ['text'], output_modalities: ['embeddings'] },
          {
            id: 'openai/whisper-large-v3-turbo',
            input_modalities: ['audio'],
            output_modalities: ['text']
          },
          { id: 'missing-input-modalities', output_modalities: ['text'] },
          { id: 'missing-modalities' }
        ]
      })
    )
    global.fetch = fetchMock
    const provider = new AiSdkProvider(defaults, createProviderSettings())

    expect(await provider.fetchModels({ suppressErrors: false })).toEqual([
      {
        id: 'Qwen/Qwen3-Next-80B-A3B-Instruct',
        name: 'Qwen/Qwen3-Next-80B-A3B-Instruct',
        group: 'default',
        providerId: 'runcrate',
        isCustom: false,
        type: 'chat',
        contextLength: 262144,
        maxTokens: 235929,
        functionCall: true,
        reasoning: false,
        vision: false,
        ownedBy: 'Qwen'
      }
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'https://api.runcrate.ai/v1/models',
      expect.objectContaining({ method: 'GET' })
    )
  })

  it('checks GenMagic keys against /usage and lists text chat models from /models', async () => {
    const defaults = DEFAULT_PROVIDERS.find(({ id }) => id === 'genmagic')!
    const config = { ...defaults, apiKey: 'gm_test_key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'genmagic',
      checkStrategy: 'key-status',
      keyStatusStrategy: 'genmagic'
    })

    const fetchMock = vi.fn().mockImplementation(async (url: string) => {
      if (url === 'https://www.genmagic.co/api/v1/usage') {
        return Response.json({
          object: 'usage',
          currency: 'usd',
          balance_usd: 18.5,
          spent_usd: 1.5
        })
      }
      if (url === 'https://www.genmagic.co/api/v1/models?category=text') {
        return Response.json({
          object: 'list',
          data: [
            {
              id: 'qwen/qwen4-35b-a3b',
              name: 'Qwen: Qwen4 35B A3B',
              owned_by: 'Qwen',
              category: 'text',
              context_length: 1048576,
              max_output_tokens: 65536,
              capabilities: { vision: true, tools: true, reasoning: true }
            },
            {
              id: 'inference-net/schematron-v2-turbo',
              category: 'text',
              capabilities: { vision: false, tools: false, reasoning: false }
            },
            {
              id: 'google/veo-3',
              name: 'Veo 3',
              owned_by: 'Google',
              category: 'video'
            }
          ]
        })
      }
      return new Response('Not Found', { status: 404 })
    })
    global.fetch = fetchMock as unknown as typeof fetch

    const provider = new AiSdkProvider(config, createProviderSettings())
    await expect(provider.getKeyStatus()).resolves.toEqual({
      limit_remaining: '$18.50',
      usage: '$1.50'
    })
    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      {
        id: 'qwen/qwen4-35b-a3b',
        name: 'Qwen: Qwen4 35B A3B',
        group: 'default',
        providerId: 'genmagic',
        isCustom: false,
        ownedBy: 'Qwen',
        type: 'chat',
        contextLength: 1048576,
        maxTokens: 65536,
        vision: true,
        functionCall: true,
        reasoning: true
      },
      {
        id: 'inference-net/schematron-v2-turbo',
        name: 'inference-net/schematron-v2-turbo',
        group: 'default',
        providerId: 'genmagic',
        isCustom: false,
        type: 'chat',
        vision: false,
        functionCall: false,
        reasoning: false
      }
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'https://www.genmagic.co/api/v1/usage',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer gm_test_key' })
      })
    )
    expect(fetchMock).toHaveBeenCalledWith(
      'https://www.genmagic.co/api/v1/models?category=text',
      expect.objectContaining({ method: 'GET' })
    )

    fetchMock.mockResolvedValueOnce(Response.json({ balance_usd: 0 }))
    await expect(provider.check()).resolves.toEqual({ isOk: true, errorMsg: null })
    fetchMock.mockResolvedValueOnce(new Response('Unauthorized', { status: 401 }))
    await expect(provider.check()).resolves.toMatchObject({ isOk: false })
  })

  it('checks Amux AI keys against /usage and lists chat and embedding models from /models', async () => {
    const defaults = DEFAULT_PROVIDERS.find(({ id }) => id === 'amuxai')!
    const config = { ...defaults, apiKey: 'amux-test-key' }
    expect(resolveAiSdkProviderDefinition(config)).toMatchObject({
      runtimeKind: 'openai-compatible',
      modelSource: 'amuxai',
      checkStrategy: 'key-status',
      keyStatusStrategy: 'amuxai',
      credentialStrategy: 'api-key',
      embeddingStrategy: 'openai'
    })

    const fetchMock = vi.fn().mockImplementation(async (url: string) => {
      if (url === 'https://gateway.amux.ai/v1/usage') {
        return Response.json({
          isValid: true,
          planName: 'Amux',
          unit: 'USD',
          mode: 'unrestricted',
          remaining: 12.5,
          balance: 12.5
        })
      }
      if (url === 'https://gateway.amux.ai/v1/models') {
        return Response.json({
          object: 'list',
          data: [
            {
              id: 'claude-sonnet-5-5',
              canonical_id: 'anthropic/claude-sonnet-5-5',
              display_name: 'Anthropic: Claude Sonnet 5.5',
              owned_by: 'anthropic',
              model_type: 'chat',
              context_length: 1000000,
              max_output: 128000,
              protocols: ['openai_chat', 'anthropic_messages'],
              capabilities: { vision: true, tools: true, reasoning: true }
            },
            {
              id: 'jina-embeddings-v3',
              canonical_id: 'jina/jina-embeddings-v3',
              display_name: 'Jina AI: Jina Embeddings v3',
              owned_by: 'jina',
              model_type: 'embedding',
              context_length: 8192,
              max_output: null,
              protocols: ['openai_embeddings'],
              capabilities: { vision: false, tools: false, reasoning: false }
            },
            {
              id: 'jina-ocr-v1',
              model_type: 'ocr',
              protocols: ['openai_chat']
            },
            {
              id: 'responses-only-chat',
              model_type: 'chat',
              protocols: ['openai_responses']
            },
            {
              id: 'flux-image',
              model_type: 'image',
              protocols: ['openai_images']
            },
            {
              id: '  ',
              model_type: 'chat'
            }
          ]
        })
      }
      return new Response('Not Found', { status: 404 })
    })
    global.fetch = fetchMock as unknown as typeof fetch

    const missingKeyProvider = new AiSdkProvider(defaults, createProviderSettings())
    await expect(missingKeyProvider.check()).resolves.toEqual({
      isOk: false,
      errorMsg: 'Missing API key'
    })
    expect(fetchMock).not.toHaveBeenCalled()

    const provider = new AiSdkProvider(config, createProviderSettings())
    await expect(provider.getKeyStatus()).resolves.toEqual({ limit_remaining: '$12.50' })
    await expect(provider.fetchModels({ suppressErrors: false })).resolves.toEqual([
      {
        id: 'claude-sonnet-5-5',
        name: 'Anthropic: Claude Sonnet 5.5',
        group: 'default',
        providerId: 'amuxai',
        isCustom: false,
        type: 'chat',
        contextLength: 1000000,
        maxTokens: 128000,
        vision: true,
        functionCall: true,
        reasoning: true,
        ownedBy: 'anthropic'
      },
      {
        id: 'jina-embeddings-v3',
        name: 'Jina AI: Jina Embeddings v3',
        group: 'default',
        providerId: 'amuxai',
        isCustom: false,
        type: 'embedding',
        contextLength: 8192,
        ownedBy: 'jina'
      }
    ])
    expect(fetchMock).toHaveBeenCalledWith(
      'https://gateway.amux.ai/v1/usage',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer amux-test-key' })
      })
    )
    expect(fetchMock).toHaveBeenCalledWith(
      'https://gateway.amux.ai/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer amux-test-key' })
      })
    )

    fetchMock.mockResolvedValueOnce(
      Response.json({
        isValid: true,
        planName: 'Amux',
        unit: 'USD',
        mode: 'unrestricted',
        remaining: 0
      })
    )
    await expect(provider.check()).resolves.toEqual({ isOk: true, errorMsg: null })

    fetchMock.mockResolvedValueOnce(
      Response.json({ isValid: true, planName: 'Amux', unit: 'USD', mode: 'unrestricted' })
    )
    await expect(provider.getKeyStatus()).resolves.toEqual({ limit_remaining: 'Available' })

    fetchMock.mockResolvedValueOnce(Response.json({ isValid: false }))
    await expect(provider.check()).resolves.toMatchObject({ isOk: false })

    fetchMock.mockResolvedValueOnce(new Response('Unauthorized', { status: 401 }))
    await expect(provider.check()).resolves.toMatchObject({ isOk: false })

    fetchMock.mockClear()
    const emptyBaseUrlProvider = new AiSdkProvider(
      { ...config, baseUrl: '   ' },
      createProviderSettings()
    )
    await expect(emptyBaseUrlProvider.fetchModels({ suppressErrors: false })).resolves.toHaveLength(
      2
    )
    await expect(emptyBaseUrlProvider.check()).resolves.toEqual({ isOk: true, errorMsg: null })
    expect(fetchMock).toHaveBeenNthCalledWith(
      1,
      'https://gateway.amux.ai/v1/models',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer amux-test-key' })
      })
    )
    expect(fetchMock).toHaveBeenNthCalledWith(
      2,
      'https://gateway.amux.ai/v1/usage',
      expect.objectContaining({
        method: 'GET',
        headers: expect.objectContaining({ Authorization: 'Bearer amux-test-key' })
      })
    )
  })
})
