import { AcpRuntimeOwner } from '@/agent/acp/client'
import { AcpSessionPersistence } from '@/agent/acp/runtime'
import { DimAuxiliaryModels } from '@/agent/dim/auxiliaryModels'
import { DimDecisions } from '@/agent/dim/decisions'
import { DimEmbeddingModels } from '@/agent/dim/embeddingModels'
import { DimMediaModels } from '@/agent/dim/mediaModels'
import { DimMediaSubmissionError } from '@/agent/dim/modality'
import { DimModelCatalog } from '@/agent/dim/modelCatalog'
import { DEFAULT_PROVIDERS } from '@/provider/defaults'
import { ProviderInstanceManager } from '@/provider/managers/providerInstanceManager'
import { ProviderHelper } from '@/provider/providerHelper'
import { resolveAiSdkProviderDefinition } from '@/provider/providerRegistry'
import type { LLM_PROVIDER } from '@shared/types/provider'
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest'
import type { MainDatabase } from '../../../src/main/data/mainDatabase'
import { ProviderRuntime } from '../../../src/main/provider/index'
import { ProviderSettings } from '../../../src/main/provider/settings'

vi.mock('electron', () => {
  return {
    app: {
      getName: vi.fn(() => 'DeepChat'),
      getVersion: vi.fn(() => '0.0.0-test'),
      getPath: vi.fn(() => '/mock/path'),
      isReady: vi.fn(() => true),
      on: vi.fn()
    },
    session: {},
    ipcMain: {
      on: vi.fn(),
      handle: vi.fn(),
      removeHandler: vi.fn()
    },
    BrowserWindow: vi.fn(function BrowserWindow() {
      return {
        loadURL: vi.fn(),
        loadFile: vi.fn(),
        on: vi.fn(),
        webContents: { send: vi.fn(), on: vi.fn(), isDestroyed: vi.fn(() => false) },
        isDestroyed: vi.fn(() => false),
        close: vi.fn(),
        show: vi.fn(),
        hide: vi.fn()
      }
    }),
    dialog: {
      showOpenDialog: vi.fn()
    },
    shell: {
      openExternal: vi.fn()
    }
  }
})

const googleAuthMock = vi.hoisted(() => ({
  options: [] as unknown[],
  getAccessToken: vi.fn()
}))

vi.mock('google-auth-library', () => ({
  GoogleAuth: vi.fn().mockImplementation(function (options: unknown) {
    googleAuthMock.options.push(options)
    return { getAccessToken: googleAuthMock.getAccessToken }
  })
}))

vi.mock('@/platform/proxy', () => ({
  proxyConfig: {
    getProxyUrl: vi.fn().mockReturnValue(null)
  }
}))

function legacyInferenceTrap(provider: object, method: string) {
  const trap = vi.fn(() => {
    throw new Error('Retired Node inference was called')
  })
  Object.defineProperty(provider, method, { configurable: true, value: trap })
  return trap
}

describe('ProviderRuntime Integration Tests', () => {
  let providerRuntime: ProviderRuntime
  let mockProviderSettings: ProviderSettings
  const mockSqlitePresenter: MainDatabase = {
    getAcpSession: vi.fn().mockResolvedValue(null),
    upsertAcpSession: vi.fn().mockResolvedValue(undefined),
    updateAcpSessionId: vi.fn().mockResolvedValue(undefined),
    updateAcpWorkdir: vi.fn().mockResolvedValue(undefined),
    updateAcpSessionStatus: vi.fn().mockResolvedValue(undefined),
    deleteAcpSession: vi.fn().mockResolvedValue(undefined),
    deleteAcpSessions: vi.fn().mockResolvedValue(undefined),
    close: vi.fn(),
    createConversation: vi.fn(),
    deleteConversation: vi.fn(),
    renameConversation: vi.fn(),
    getConversation: vi.fn(),
    updateConversation: vi.fn(),
    getConversationList: vi.fn(),
    getConversationCount: vi.fn(),
    insertMessage: vi.fn(),
    queryMessages: vi.fn(),
    deleteAllMessages: vi.fn(),
    runTransaction: vi.fn(),
    getMessage: vi.fn(),
    getMessageVariants: vi.fn(),
    updateMessage: vi.fn(),
    updateMessageParentId: vi.fn(),
    deleteMessage: vi.fn(),
    getMaxOrderSeq: vi.fn(),
    addMessageAttachment: vi.fn(),
    getMessageAttachments: vi.fn(),
    getLastUserMessage: vi.fn(),
    getMainMessageByParentId: vi.fn(),
    deleteAllMessagesInConversation: vi.fn()
  } as unknown as MainDatabase

  const createProviderRuntime = (providerSettings: ProviderSettings) => {
    const persistence = new AcpSessionPersistence(
      mockSqlitePresenter,
      mockSqlitePresenter as never,
      {
        newEnvironmentsTable: { listPathsForSession: () => [], syncPath: vi.fn() }
      } as never
    )
    return new ProviderRuntime(
      providerSettings,
      { getLanguage: vi.fn().mockReturnValue('en-US') },
      {} as never,
      {} as never,
      new AcpRuntimeOwner(() => {
        throw new Error('ACP runtime is not used in this test')
      }),
      persistence,
      vi.fn()
    )
  }

  const mockProvider: LLM_PROVIDER = {
    id: 'mock-openai-api',
    name: 'Mock OpenAI API',
    apiType: 'openai-compatible',
    apiKey: 'deepchatIsAwesome',
    baseUrl: 'https://mockllm.anya2a.com/v1',
    enable: true
  }

  beforeAll(() => {
    const mockProviderSettingsInstance = {
      getProviders: vi.fn().mockReturnValue([mockProvider]),
      getProviderById: vi.fn().mockReturnValue(mockProvider),
      getModelConfig: vi.fn().mockReturnValue({
        maxTokens: 4096,
        contextLength: 4096,
        temperature: 0.7,
        vision: false,
        functionCall: false,
        reasoning: false
      }),
      getCapabilitySnapshot: vi.fn().mockReturnValue({ supportsAudioInput: false }),
      getProviderModelRouteMetadata: vi.fn().mockReturnValue(undefined),
      getSetting: vi.fn().mockImplementation((key: string) => {
        if (key === 'azureApiVersion') return '2024-02-01'
        return undefined
      }),
      setModelStatus: vi.fn(),
      updateCustomModel: vi.fn(),
      setProviderModels: vi.fn(),
      getCustomModels: vi.fn().mockReturnValue([]),
      getProviderModels: vi.fn().mockReturnValue([]),
      getModelStatus: vi.fn().mockReturnValue(true),
      enableModel: vi.fn(),
      setCustomModels: vi.fn(),
      addCustomModel: vi.fn(),
      removeCustomModel: vi.fn()
    }

    mockProviderSettings = mockProviderSettingsInstance as unknown as ProviderSettings
  })

  beforeEach(() => {
    vi.clearAllMocks()
    vi.unstubAllGlobals()

    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue({
        ok: true,
        json: vi.fn().mockResolvedValue({
          data: [{ id: 'mock-gpt-thinking' }, { id: 'gpt-4-mock' }, { id: 'mock-gpt-markdown' }]
        }),
        text: vi.fn().mockResolvedValue('')
      })
    )

    mockProviderSettings.getProviders = vi.fn().mockReturnValue([mockProvider])
    mockProviderSettings.getProviderById = vi.fn().mockReturnValue(mockProvider)
    mockProviderSettings.getModelConfig = vi.fn().mockReturnValue({
      maxTokens: 4096,
      contextLength: 4096,
      temperature: 0.7,
      vision: false,
      functionCall: false,
      reasoning: false,
      type: 'chat'
    })
    mockProviderSettings.enableModel = vi.fn()
    mockProviderSettings.setProviderModels = vi.fn()
    mockProviderSettings.getCustomModels = vi.fn().mockReturnValue([])
    mockProviderSettings.getProviderModels = vi.fn().mockReturnValue([])
    mockProviderSettings.getModelStatus = vi.fn().mockReturnValue(true)
    mockProviderSettings.resolveEffectiveModels = vi.fn((models, providerId) =>
      models.map((model) => ({
        ...model,
        ...mockProviderSettings.getModelConfig(model.id, providerId)
      }))
    )

    providerRuntime = createProviderRuntime(mockProviderSettings)
  })

  afterEach(async () => {
    await providerRuntime.shutdown()
    vi.unstubAllGlobals()
  })

  it('instantiates every built-in profile without an extra special-provider allowlist', () => {
    const manager = new ProviderInstanceManager({
      providerSettings: mockProviderSettings,
      locale: { getLanguage: () => 'en-US' },
      agentSettings: { getAcpEnabled: () => false, getAcpAgents: () => [] },
      rateLimitManager: { cleanupProviderRateLimit: vi.fn(), syncProviders: vi.fn() } as never,
      getCurrentProviderId: () => null,
      setCurrentProviderId: vi.fn(),
      acpRuntimeOwner: new AcpRuntimeOwner(() => ({}) as never),
      publishEvent: vi.fn()
    })
    manager.setProviders(DEFAULT_PROVIDERS.map((provider) => ({ ...provider, enable: false })))
    try {
      expect(DEFAULT_PROVIDERS.length).toBeGreaterThan(0)
      for (const provider of DEFAULT_PROVIDERS) {
        expect(manager.getProviderInstance(provider.id), provider.id).toBeDefined()
      }
    } finally {
      manager.shutdown()
    }
  })

  it.each(
    DEFAULT_PROVIDERS.filter(
      (provider) => resolveAiSdkProviderDefinition(provider)?.checkStrategy === 'generate-text'
    )
  )('checks $id credentials when the probe model is disabled for chat', async (provider) => {
    const definition = resolveAiSdkProviderDefinition(provider)!
    expect(definition.checkModelId).toBeTruthy()
    const saved = { ...provider, enable: true }
    mockProviderSettings.getProviderById = vi.fn().mockReturnValue(saved)
    mockProviderSettings.getModelStatus = vi.fn().mockReturnValue(false)
    const completeDraft = vi.fn().mockResolvedValue({ text: '', stopReason: 'max_tokens' })
    providerRuntime.setNativeModels({ completeDraft } as never)
    const construct = vi.spyOn(providerRuntime, 'getProviderInstance').mockImplementation(() => {
      throw new Error('Node provider must not be constructed')
    })
    await expect(providerRuntime.check(provider.id)).resolves.toEqual({
      isOk: true,
      errorMsg: null
    })
    expect(completeDraft).toHaveBeenCalledWith(
      saved,
      definition.checkModelId,
      'hi',
      expect.any(AbortSignal)
    )
    expect(mockProviderSettings.enableModel).not.toHaveBeenCalled()
    expect(construct).not.toHaveBeenCalled()
  })

  describe('Draft credential validation', () => {
    it.each([
      ['alibaba-token-plan-cn', 'openai-completions', 'deepseek-v4-flash'],
      ['anthropic', 'anthropic', 'claude-sonnet-5-5'],
      ['gemini', 'gemini', 'gemini-3.8-flash'],
      ['vertex', 'vertex', 'gemini-3.8-flash']
    ])(
      'validates %s without background catalog writes or replacing the live instance',
      async (id, apiType, modelId) => {
        const saved = { ...mockProvider, id, apiType, enable: false, apiKey: 'saved-key' }
        mockProviderSettings.getProviders = vi.fn().mockReturnValue([saved])
        mockProviderSettings.getProviderById = vi.fn().mockReturnValue(saved)
        await providerRuntime.shutdown()
        providerRuntime = createProviderRuntime(mockProviderSettings)
        const liveInstance = providerRuntime.getProviderInstance(id)
        const draft = { ...saved, enable: true, apiKey: 'replacement-key' }
        const completeDraft = vi.fn().mockResolvedValue({ text: 'checked', stopReason: 'end_turn' })
        providerRuntime.setNativeModels({ completeDraft } as never)

        await expect(providerRuntime.validateDraft(draft, { loadModels: false })).resolves.toEqual({
          isOk: true,
          errorMsg: null,
          models: []
        })

        expect(completeDraft).toHaveBeenCalledOnce()
        expect(completeDraft).toHaveBeenCalledWith(
          draft,
          modelId,
          expect.any(String),
          expect.any(AbortSignal)
        )
        expect(global.fetch).not.toHaveBeenCalled()
        expect(mockProviderSettings.setProviderModels).not.toHaveBeenCalled()
        expect(mockProviderSettings.enableModel).not.toHaveBeenCalled()
        expect(providerRuntime.getExistingProviderInstance(id)).toBe(liveInstance)
        expect(providerRuntime.getProviderById(id)).toEqual(saved)
        expect(draft).toMatchObject({ enable: true, apiKey: 'replacement-key' })
      }
    )

    describe('Vertex service account check', () => {
      const vertexDraft = (overrides: Record<string, unknown> = {}) => ({
        ...mockProvider,
        id: 'vertex',
        apiType: 'vertex',
        apiKey: '',
        baseUrl: '',
        projectId: 'demo-project',
        location: 'us-central1',
        accountClientEmail: 'checker@demo-project.iam.gserviceaccount.com',
        accountPrivateKey: 'private-key',
        ...overrides
      })
      const probeResponse = (status: number, body = '') =>
        ({
          ok: status >= 200 && status < 300,
          status,
          body: null,
          text: vi.fn().mockResolvedValue(body)
        }) as never
      const probeModelNotFound = (location = 'us-central1', shortWording = false) =>
        probeResponse(
          404,
          JSON.stringify({
            error: {
              code: 404,
              message: `Publisher Model \`projects/demo-project/locations/${location}/publishers/google/models/deepchat-connection-check\` ${shortWording ? 'not found.' : 'was not found or your project does not have access to it.'}`,
              status: 'NOT_FOUND'
            }
          })
        )

      beforeEach(() => {
        vi.stubEnv('GOOGLE_VERTEX_API_KEY', '')
        googleAuthMock.options.length = 0
        googleAuthMock.getAccessToken.mockResolvedValue('sa-token')
      })

      afterEach(() => {
        vi.unstubAllEnvs()
      })

      it.each([
        ['us-central1', 'https://us-central1-aiplatform.googleapis.com'],
        ['global', 'https://aiplatform.googleapis.com'],
        ['eu', 'https://aiplatform.eu.rep.googleapis.com']
      ])(
        'accepts a %s service account allowed to predict but not to list endpoints',
        async (location, host) => {
          vi.mocked(global.fetch).mockImplementation(async (input) =>
            String(input).includes('/endpoints')
              ? probeResponse(403, 'Permission aiplatform.endpoints.list denied')
              : probeModelNotFound(location)
          )
          const completeDraft = vi.fn()
          providerRuntime.setNativeModels({ completeDraft } as never)

          await expect(
            providerRuntime.validateDraft(vertexDraft({ location }), { loadModels: false })
          ).resolves.toEqual({ isOk: true, errorMsg: null, models: [] })

          expect(completeDraft).not.toHaveBeenCalled()
          expect(googleAuthMock.options).toEqual([
            expect.objectContaining({
              projectId: 'demo-project',
              credentials: {
                client_email: 'checker@demo-project.iam.gserviceaccount.com',
                private_key: 'private-key'
              }
            })
          ])
          expect(global.fetch).toHaveBeenCalledOnce()
          expect(global.fetch).toHaveBeenCalledWith(
            `${host}/v1/projects/demo-project/locations/${location}/publishers/google/models/deepchat-connection-check:generateContent`,
            expect.objectContaining({
              method: 'POST',
              headers: expect.objectContaining({ Authorization: 'Bearer sa-token' })
            })
          )
          expect(mockProviderSettings.setProviderModels).not.toHaveBeenCalled()
        }
      )

      it('accepts the short Vertex missing-model wording', async () => {
        vi.mocked(global.fetch).mockResolvedValueOnce(probeModelNotFound('us-central1', true))
        providerRuntime.setNativeModels({ completeDraft: vi.fn() } as never)

        await expect(
          providerRuntime.validateDraft(vertexDraft(), { loadModels: false })
        ).resolves.toEqual({ isOk: true, errorMsg: null, models: [] })
      })

      it('rejects a missing-model response from a different region', async () => {
        const body = JSON.stringify({
          error: {
            code: 404,
            message:
              'Publisher Model `projects/demo-project/locations/us-central1/publishers/google/models/deepchat-connection-check` was not found.',
            status: 'NOT_FOUND'
          }
        })
        vi.mocked(global.fetch).mockResolvedValueOnce(probeResponse(404, body))
        providerRuntime.setNativeModels({ completeDraft: vi.fn() } as never)

        await expect(
          providerRuntime.validateDraft(vertexDraft({ location: 'europe-west4' }), {
            loadModels: false
          })
        ).resolves.toEqual({
          isOk: false,
          errorMsg: `Vertex AI check failed (404): ${body}`,
          models: []
        })
      })

      it('sends the provider custom headers with the inference probe', async () => {
        vi.mocked(global.fetch).mockResolvedValueOnce(probeModelNotFound('europe-west4'))
        providerRuntime.setNativeModels({ completeDraft: vi.fn() } as never)
        const baseUrl =
          'https://europe-west4-aiplatform.googleapis.com/v1/projects/demo-project/locations/europe-west4/publishers/google'

        await expect(
          providerRuntime.validateDraft(
            vertexDraft({
              location: 'europe-west4',
              baseUrl,
              customHeaders: { 'X-Goog-User-Project': 'billing-project' }
            }),
            { loadModels: false }
          )
        ).resolves.toEqual({ isOk: true, errorMsg: null, models: [] })

        const [url, init] = vi.mocked(global.fetch).mock.calls[0]
        expect(url).toBe(`${baseUrl}/models/deepchat-connection-check:generateContent`)
        const headers = new Headers(init?.headers)
        expect(headers.get('authorization')).toBe('Bearer sa-token')
        expect(headers.get('x-goog-user-project')).toBe('billing-project')
      })

      it.each([
        ['a gateway route', 404, '404 Gateway: no matching route'],
        ['an HTML page', 404, '<html><body>Not Found</body></html>'],
        [
          'another Vertex resource',
          404,
          JSON.stringify({
            error: { code: 404, message: 'Project `other` was not found.', status: 'NOT_FOUND' }
          })
        ],
        [
          'a gateway echoing the probe URL',
          404,
          JSON.stringify({
            error: {
              code: 404,
              message:
                'No route for POST /vertex/v1/projects/demo-project/locations/europe-west4/publishers/google/models/deepchat-connection-check:generateContent',
              status: 'NOT_FOUND'
            }
          })
        ],
        ['a gateway landing page', 200, '<html><body>Welcome</body></html>'],
        ['a non-inference JSON body', 200, JSON.stringify({ status: 'ok' })]
      ])('rejects a %s response instead of treating it as Vertex', async (_, status, body) => {
        vi.mocked(global.fetch).mockResolvedValueOnce(probeResponse(status, body))
        providerRuntime.setNativeModels({ completeDraft: vi.fn() } as never)

        await expect(
          providerRuntime.validateDraft(
            vertexDraft({
              location: 'europe-west4',
              baseUrl:
                'https://gateway.example.com/vertex/v1/projects/demo-project/locations/europe-west4/publishers/google',
              customHeaders: { 'X-Gateway-Route': 'vertex' }
            }),
            { loadModels: false }
          )
        ).resolves.toEqual({
          isOk: false,
          errorMsg: `Vertex AI check failed (${status}): ${body}`,
          models: []
        })
      })

      it.each([401, 403])(
        'returns the Vertex error when inference is rejected with %s',
        async (status) => {
          vi.mocked(global.fetch).mockResolvedValueOnce(probeResponse(status, 'Permission denied'))
          providerRuntime.setNativeModels({ completeDraft: vi.fn() } as never)

          await expect(
            providerRuntime.validateDraft(vertexDraft({ location: 'europe-west4' }), {
              loadModels: false
            })
          ).resolves.toEqual({
            isOk: false,
            errorMsg: `Vertex AI check failed (${status}): Permission denied`,
            models: []
          })
        }
      )

      it('stops waiting for the access token when the check is aborted', async () => {
        googleAuthMock.getAccessToken.mockReturnValue(new Promise(() => undefined))
        const controller = new AbortController()
        const { checkVertexCredentials } = await import('@/provider/vertexCheck')
        const pending = checkVertexCredentials(
          vertexDraft() as never,
          'https://x',
          controller.signal
        )
        controller.abort(new Error('check timed out'))

        await expect(pending).rejects.toThrow('check timed out')
        expect(googleAuthMock.getAccessToken).not.toHaveBeenCalled()
        expect(global.fetch).not.toHaveBeenCalled()
      })
    })

    it('returns the upstream credential error without saving the rejected draft', async () => {
      const completeDraft = vi.fn().mockRejectedValue(new Error('Invalid API-key provided'))
      providerRuntime.setNativeModels({ completeDraft } as never)

      await expect(
        providerRuntime.validateDraft(
          {
            ...mockProvider,
            id: 'alibaba-token-plan-cn',
            apiType: 'openai-completions',
            apiKey: 'rejected-key'
          },
          { loadModels: false }
        )
      ).resolves.toEqual({
        isOk: false,
        errorMsg: 'Invalid API-key provided',
        models: []
      })
      expect(completeDraft).toHaveBeenCalledOnce()
      expect(global.fetch).not.toHaveBeenCalled()
      expect(mockProviderSettings.setProviderModels).not.toHaveBeenCalled()
      expect(mockProviderSettings.enableModel).not.toHaveBeenCalled()
      expect(providerRuntime.getProviders()).toEqual([mockProvider])
      expect(providerRuntime.getExistingProviderInstance('alibaba-token-plan-cn')).toBeUndefined()
    })
  })

  describe('Basic Provider Management', () => {
    it('cleans provider instances once and rejects new runtime work after shutdown', async () => {
      providerRuntime.getProviderInstance('mock-openai-api')

      await providerRuntime.shutdown()
      await providerRuntime.shutdown()

      expect(providerRuntime.getExistingProviderInstance('mock-openai-api')).toBeUndefined()
      expect(() => providerRuntime.getProviderInstance('mock-openai-api')).toThrow(
        '[Provider] Runtime is closed'
      )
    })
  })

  describe('Model Management', () => {
    beforeEach(async () => {
      await providerRuntime.setCurrentProvider('mock-openai-api')
    })

    it('should fetch model list from mock API', async () => {
      const models = await providerRuntime.getModelList('mock-openai-api')

      expect(models).toBeDefined()
      expect(Array.isArray(models)).toBe(true)

      const modelIds = models.map((m) => m.id)
      expect(modelIds).toContain('mock-gpt-thinking')
      expect(modelIds).toContain('gpt-4-mock')
      expect(modelIds).toContain('mock-gpt-markdown')

      const firstModel = models[0]
      expect(firstModel).toHaveProperty('id')
      expect(firstModel).toHaveProperty('name')
      expect(firstModel).toHaveProperty('providerId', 'mock-openai-api')
      expect(firstModel).toHaveProperty('isCustom', false)
    }, 15000)
  })

  describe('Non-stream Completion', () => {
    beforeEach(async () => {
      await providerRuntime.setCurrentProvider('mock-openai-api')
    })

    it('uses native streaming and model tests without invoking the desktop provider', async () => {
      const legacy = legacyInferenceTrap(
        providerRuntime.getProviderInstance('mock-openai-api'),
        'coreStream'
      )
      const completions = legacyInferenceTrap(
        providerRuntime.getProviderInstance('mock-openai-api'),
        'completions'
      )
      const complete = vi.fn().mockResolvedValue({ text: 'checked', stopReason: 'end_turn' })
      const stream = vi.fn(async function* () {
        yield { type: 'text' as const, content: 'native chunk' }
        yield { type: 'stop' as const, stop_reason: 'complete' as const }
      })
      providerRuntime.setNativeModels(
        new DimAuxiliaryModels({
          models: { admit: async () => ({ providerId: 'native', modelId: 'native-model' }) },
          bridge: { complete, stream }
        })
      )
      const events = []
      for await (const event of providerRuntime.streamChat(
        'mock-openai-api',
        [{ role: 'user', content: 'prompt' }],
        'mock-gpt-thinking',
        {
          ...mockProviderSettings.getModelConfig('mock-gpt-thinking', 'mock-openai-api'),
          forceInterleavedThinkingCompat: true,
          reasoningEffort: 'high',
          thinkingBudget: 2048
        },
        0.2,
        128,
        []
      ))
        events.push(event)
      expect(events).toEqual([
        { type: 'text', content: 'native chunk' },
        { type: 'stop', stop_reason: 'complete' }
      ])
      await expect(providerRuntime.check('mock-openai-api', 'mock-gpt-thinking')).resolves.toEqual({
        isOk: true,
        errorMsg: null
      })
      expect(stream).toHaveBeenCalledOnce()
      expect(stream).toHaveBeenCalledWith(expect.any(Object), expect.any(Object), undefined, {
        temperature: 0.2,
        maxTokens: 128,
        reasoning: { effort: 'high' }
      })
      expect(complete).toHaveBeenCalledOnce()
      expect(legacy).not.toHaveBeenCalled()
      expect(completions).not.toHaveBeenCalled()
    })

    it('resolves opted-in embedding presets without switching accounts', async () => {
      const assetFeed = {
        ...DEFAULT_PROVIDERS.find((provider) => provider.id === 'assetfeed')!,
        apiKey: 'fixture-key',
        enable: true
      }
      const providers = [mockProvider, { ...mockProvider, id: 'openai' }, assetFeed]
      const helper = new ProviderHelper({
        store: { store: {}, get: vi.fn(() => providers), set: vi.fn(), delete: vi.fn() },
        defaultProviders: [],
        setSetting: vi.fn(),
        publishEvent: vi.fn()
      })
      mockProviderSettings.getProviders = () => helper.getProviders()
      mockProviderSettings.getProviderById = (id) => helper.getProviderById(id)
      const models = new DimModelCatalog({
        settings: mockProviderSettings,
        models: { configure: async () => ({ providerId: 'native', modelId: 'm' }) },
        grants: { get: vi.fn(), put: vi.fn() },
        credential: async (provider) => provider.apiKey
      })
      const embed = vi.fn().mockResolvedValue({ vectors: [[1, 0]] })
      providerRuntime.setNativeEmbedding(new DimEmbeddingModels({ models, bridge: { embed } }))
      const definition = resolveAiSdkProviderDefinition({ ...mockProvider, id: 'openai' })!
      const original = definition.embeddingOptions
      const request = (id: string) =>
        providerRuntime.getEmbeddings(id, 'm', ['search'], undefined, {
          inputType: 'query',
          dimensions: 2
        })
      const checkAssetFeed = async () => {
        await expect(request('AssetFeed')).resolves.toEqual([[1, 0]])
        expect(embed.mock.lastCall?.[3]).toEqual({ inputType: 'query', dimensions: 2 })
        await expect(providerRuntime.getDimensions('AssetFeed', 'm')).resolves.toMatchObject({
          data: { dimensions: 2 }
        })
        expect(embed.mock.lastCall?.[3]).toBeUndefined()
      }
      await checkAssetFeed()
      const custom = { ...assetFeed, id: 'AssetFeed', enable: false }
      providers.push(custom)
      await expect(request('AssetFeed')).rejects.toThrow('Provider is unavailable')
      assetFeed.enable = false
      custom.enable = true
      await checkAssetFeed()
      embed.mockClear()

      try {
        definition.embeddingOptions = { inputType: true }
        await providerRuntime.executeWithRateLimit(' OpenAI ')
        expect(
          providerRuntime.getProviderRateLimitStatus('openai').lastRequestTime
        ).toBeGreaterThan(0)
        await request(' OpenAI ')
        definition.embeddingOptions = { dimensions: true }
        await request('openai')
        await request('mock-openai-api')
        await expect(request('Mock-OpenAI-API')).rejects.toThrow('Provider is unavailable')
        await expect(providerRuntime.getDimensions('OpenAI', 'm')).resolves.toMatchObject({
          data: { dimensions: 2 }
        })
        providers.push({ ...mockProvider, id: 'OpenAI', enable: false })
        await expect(request('OpenAI')).rejects.toThrow('Provider is unavailable')
        await expect(request(' OPENAI ')).rejects.toThrow('Provider is unavailable')
        expect(embed.mock.calls.map((call) => call[3])).toEqual([
          { inputType: 'query' },
          { dimensions: 2 },
          undefined,
          undefined
        ])
      } finally {
        if (original) definition.embeddingOptions = original
        else delete definition.embeddingOptions
      }
    })

    it('routes knowledge embeddings and dimension failures exclusively through dim', async () => {
      const legacy = legacyInferenceTrap(
        providerRuntime.getProviderInstance('mock-openai-api'),
        'getEmbeddings'
      )
      const embed = vi.fn().mockResolvedValue({ vectors: [[1, 0]] })
      providerRuntime.setNativeEmbedding(
        new DimEmbeddingModels({
          models: {
            admit: async () => ({ providerId: 'native-provider', modelId: 'native-model' })
          },
          bridge: { embed }
        })
      )
      await expect(
        providerRuntime.getEmbeddings('mock-openai-api', 'mock-gpt-thinking', ['sample'])
      ).resolves.toEqual([[1, 0]])
      await expect(
        providerRuntime.getDimensions('mock-openai-api', 'mock-gpt-thinking')
      ).resolves.toEqual({ data: { dimensions: 2, normalized: true } })
      embed.mockRejectedValue(new Error('native connection lost'))
      await expect(
        providerRuntime.getDimensions('mock-openai-api', 'mock-gpt-thinking')
      ).resolves.toEqual({
        data: { dimensions: 0, normalized: false },
        errorMsg: 'native connection lost'
      })
      const controller = new AbortController()
      controller.abort(new Error('cancel dimensions'))
      await expect(
        providerRuntime.getDimensions('mock-openai-api', 'mock-gpt-thinking', controller.signal)
      ).rejects.toThrow('cancel dimensions')
      expect(legacy).not.toHaveBeenCalled()
    })

    it('keeps desktop media admission limits and never retries an unknown native submission', async () => {
      const unknown = new DimMediaSubmissionError('native-task-id', new Error('connection lost'))
      const submit = vi.fn().mockRejectedValue(unknown)
      const legacy = legacyInferenceTrap(
        providerRuntime.getProviderInstance('mock-openai-api'),
        'coreStream'
      )
      const rateLimit = vi.spyOn(providerRuntime, 'executeWithRateLimit').mockResolvedValue()
      providerRuntime.setNativeMedia(
        new DimMediaModels({
          settings: mockProviderSettings,
          models: {
            admit: async () => ({ providerId: 'native-provider', modelId: 'native-model' })
          },
          media: { submit, wait: vi.fn(), readResult: vi.fn() }
        })
      )
      const calls = [
        () =>
          providerRuntime.generateImageStandalone('mock-openai-api', 'image', 'mock-gpt-thinking'),
        () =>
          providerRuntime.generateVideoStandalone('mock-openai-api', 'video', 'mock-gpt-thinking'),
        () =>
          providerRuntime.generateSpeechStandalone(
            'mock-openai-api',
            'speech',
            'mock-gpt-thinking'
          ),
        () =>
          providerRuntime.transcribeAudioStandalone(
            'mock-openai-api',
            'mock-gpt-thinking',
            'AQID',
            'audio/wav'
          )
      ]
      for (const call of calls) await expect(call()).rejects.toBe(unknown)
      expect(rateLimit).toHaveBeenCalledTimes(4)
      expect(submit).toHaveBeenCalledTimes(4)
      expect(legacy).not.toHaveBeenCalled()
    })

    it('requires native admission for judgments and never constructs a Node executor', async () => {
      const legacy = vi.spyOn(providerRuntime, 'getProviderInstance')
      const input = {
        state: { evidence: 'fixture' },
        questions: { accepted: { type: 'noul' as const, instructions: 'Accept?' } }
      }
      await expect(providerRuntime.runJudgment('mock-openai-api', 'jev', input)).rejects.toThrow(
        'Native dim decision service is unavailable'
      )
      const result = {
        model: 'jev-version',
        answers: { accepted: { type: 'noul' as const, noul: 0.9 } }
      }
      const decide = vi.fn().mockResolvedValue(result)
      const admit = vi.fn().mockResolvedValue({ providerId: 'native', modelId: 'jev' })
      providerRuntime.setNativeDecisions(
        new DimDecisions({ models: { admit }, bridge: { decide } })
      )
      await expect(providerRuntime.runJudgment('mock-openai-api', 'jev', input)).resolves.toEqual(
        result
      )
      expect(admit).toHaveBeenCalledWith('mock-openai-api', 'jev')
      expect(decide).toHaveBeenCalledWith(
        { providerId: 'native', modelId: 'jev' },
        input,
        undefined
      )
      expect(legacy).not.toHaveBeenCalled()
    })

    it('rejects missing native model and embedding owners instead of falling back', async () => {
      const provider = providerRuntime.getProviderInstance('mock-openai-api')
      const completion = legacyInferenceTrap(provider, 'completions')
      const embedding = legacyInferenceTrap(provider, 'getEmbeddings')
      await expect(
        providerRuntime.generateText('mock-openai-api', 'prompt', 'mock-gpt-thinking')
      ).rejects.toThrow('Native dim model service is unavailable')
      await expect(
        providerRuntime.generateCompletionStandalone(
          'mock-openai-api',
          [{ role: 'user', content: 'prompt' }],
          'mock-gpt-thinking'
        )
      ).rejects.toThrow('Native dim model service is unavailable')
      await expect(
        providerRuntime.getEmbeddings('mock-openai-api', 'mock-gpt-thinking', ['text'])
      ).rejects.toThrow('Native dim embedding service is unavailable')
      expect(completion).not.toHaveBeenCalled()
      expect(embedding).not.toHaveBeenCalled()
    })
  })

  describe('Error Handling', () => {
    it('should swallow ACP warmup shutdown errors', async () => {
      const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => {})
      const mockAcpProvider = {
        warmupProcess: vi
          .fn()
          .mockRejectedValue(new Error('[ACP] Process manager is shutting down, refusing to spawn'))
      }
      vi.spyOn(providerRuntime as any, 'getAcpProviderInstance').mockReturnValue(
        mockAcpProvider as any
      )

      await expect(providerRuntime.warmupAcpProcess('agent-test', '/tmp')).resolves.toBeUndefined()
      warnSpy.mockRestore()
    })
  })
})
