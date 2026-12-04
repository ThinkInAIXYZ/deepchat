import { describe, it, expect, vi } from 'vitest'
import { reactive } from 'vue'
import type { RENDERER_MODEL_META } from '../../../src/shared/types/provider'
import type { ProviderCatalogSnapshot } from '../../../src/shared/types/providerCatalog'
import { ModelType } from '../../../src/shared/model'

const catalogModel = (
  id: string,
  overrides: Partial<RENDERER_MODEL_META> = {}
): RENDERER_MODEL_META => ({
  id,
  name: id,
  group: 'default',
  providerId: 'openai',
  enabled: false,
  isCustom: false,
  contextLength: 16_000,
  maxTokens: 4_096,
  vision: false,
  functionCall: true,
  reasoning: false,
  enableSearch: false,
  type: ModelType.Chat,
  ...overrides
})

const catalogSnapshot = (
  providerId: string,
  models: RENDERER_MODEL_META[],
  overrides: Partial<ProviderCatalogSnapshot> = {}
): ProviderCatalogSnapshot => ({
  providerId,
  revision: 1,
  status: 'fresh',
  fetchedAt: 1_000,
  source: 'remote',
  lastErrorCode: null,
  models,
  ...overrides
})

const setupStore = async (overrides?: {
  providerStore?: Record<string, any>
  catalogs?: Record<string, RENDERER_MODEL_META[]>
  modelClient?: Record<string, any>
}) => {
  vi.resetModules()

  const catalogs = overrides?.catalogs ?? {}
  const agentModelStore = {
    refreshAgentModels: vi.fn(async () => ({ rendererModels: [], modelMetas: [] }))
  }
  const modelClient = {
    updateModelStatus: vi.fn(async () => undefined),
    setBatchModelStatus: vi.fn(async () => undefined),
    addCustomModel: vi.fn(async () => undefined),
    saveCustomModel: vi.fn(async () => undefined),
    removeCustomModel: vi.fn(async () => true),
    updateCustomModel: vi.fn(async () => true),
    onModelsChanged: vi.fn(() => vi.fn()),
    onModelStatusChanged: vi.fn(() => vi.fn()),
    onModelBatchStatusChanged: vi.fn(() => vi.fn()),
    ...overrides?.modelClient
  }
  const catalogClient = {
    getCatalog: vi.fn(async (providerId: string) =>
      catalogSnapshot(providerId, catalogs[providerId] ?? [])
    ),
    listCatalogs: vi.fn(async (providerIds: string[]) =>
      providerIds.map((providerId) => catalogSnapshot(providerId, catalogs[providerId] ?? []))
    ),
    refreshCatalog: vi.fn(),
    ensureFresh: vi.fn(async () => false),
    onCatalogChanged: vi.fn(() => vi.fn())
  }
  const providerRecords = overrides?.providerStore?.providers ?? [
    { id: 'openai', enable: true, name: 'OpenAI' },
    { id: 'acp', enable: true, name: 'ACP' }
  ]
  const providerStore = reactive({
    providers: providerRecords,
    sortedProviders:
      overrides?.providerStore?.sortedProviders ??
      providerRecords.map((provider) => ({
        ...provider,
        apiType: provider.apiType ?? 'openai'
      })),
    ensureInitialized: vi.fn(async () => undefined),
    ...overrides?.providerStore
  })

  vi.doMock('pinia', async () => {
    const actual = await vi.importActual<typeof import('pinia')>('pinia')
    return {
      ...actual,
      defineStore: (_id: string, setup: any) => setup
    }
  })

  vi.doMock('@/stores/agentModelStore', () => ({
    useAgentModelStore: () => agentModelStore
  }))

  vi.doMock('@/stores/providerStore', () => ({
    useProviderStore: () => providerStore
  }))

  vi.doMock('@/stores/uiSettingsStore', () => ({
    useUiSettingsStore: () => ({ traceDebugEnabled: false })
  }))

  vi.doMock('../../../src/renderer/api/ModelClient', () => ({
    createModelClient: vi.fn(() => modelClient)
  }))

  vi.doMock('../../../src/renderer/api/ProviderCatalogClient', () => ({
    createProviderCatalogClient: vi.fn(() => catalogClient)
  }))

  const { useModelStore } = await import('@/stores/modelStore')
  const store = useModelStore()

  return {
    store,
    agentModelStore,
    modelClient,
    catalogClient,
    providerStore
  }
}

const flushMicrotasks = async (times: number = 6) => {
  for (let index = 0; index < times; index += 1) {
    await Promise.resolve()
  }
}

const createDeferred = <T>() => {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((res) => {
    resolve = res
  })
  return { promise, resolve }
}

describe('modelStore.refreshProviderModels', () => {
  it('exposes only enabled provider groups through activeEnabledModels', async () => {
    const { store } = await setupStore({
      providerStore: {
        providers: [
          { id: 'openai', enable: true },
          { id: 'deepseek', enable: false }
        ]
      }
    })

    store.enabledModels.value = [
      {
        providerId: 'openai',
        models: [catalogModel('gpt-5')]
      },
      {
        providerId: 'deepseek',
        models: [catalogModel('deepseek-chat', { providerId: 'deepseek' })]
      }
    ]

    expect(store.activeEnabledModels.value).toEqual([
      {
        providerId: 'openai',
        models: [expect.objectContaining({ id: 'gpt-5' })]
      }
    ])
  })

  it('bumps the chat selectable revision for provider and in-place model changes', async () => {
    const { store, providerStore } = await setupStore({
      providerStore: {
        providers: [
          { id: 'openai', enable: true, name: 'OpenAI' },
          { id: 'anthropic', enable: true, name: 'Anthropic' }
        ],
        sortedProviders: [
          { id: 'openai', enable: true, name: 'OpenAI' },
          { id: 'anthropic', enable: true, name: 'Anthropic' }
        ]
      }
    })
    await flushMicrotasks()

    const initialRevision = store.chatSelectableModelGroupsRevision.value
    store.enabledModels.value = [
      { providerId: 'openai', models: [catalogModel('gpt-5', { enabled: true })] }
    ]
    await flushMicrotasks()
    expect(store.chatSelectableModelGroupsRevision.value).toBeGreaterThan(initialRevision)
    expect(store.chatSelectableModelGroups.value).toEqual([
      expect.objectContaining({
        providerId: 'openai',
        providerName: 'OpenAI',
        models: [expect.objectContaining({ id: 'gpt-5' })]
      })
    ])

    const afterModelsRevision = store.chatSelectableModelGroupsRevision.value
    store.enabledModels.value[0].models.push(
      catalogModel('gpt-5-embed', { type: ModelType.Embedding, enabled: true })
    )
    await flushMicrotasks()
    expect(store.chatSelectableModelGroupsRevision.value).toBeGreaterThan(afterModelsRevision)
    expect(store.chatSelectableModelGroups.value[0].models.map((model) => model.id)).toEqual([
      'gpt-5'
    ])

    const afterTypeRevision = store.chatSelectableModelGroupsRevision.value
    store.enabledModels.value[0].models[1].type = ModelType.Chat
    await flushMicrotasks()
    expect(store.chatSelectableModelGroupsRevision.value).toBeGreaterThan(afterTypeRevision)

    const afterRenameRevision = store.chatSelectableModelGroupsRevision.value
    providerStore.sortedProviders[0].name = 'OpenAI Renamed'
    await flushMicrotasks()
    expect(store.chatSelectableModelGroupsRevision.value).toBeGreaterThan(afterRenameRevision)
    expect(store.chatSelectableModelGroups.value[0].providerName).toBe('OpenAI Renamed')
  })

  it('purges deleted providers from local model state', async () => {
    const { store, providerStore } = await setupStore({
      providerStore: {
        providers: [
          { id: 'openai', enable: true },
          { id: 'deepseek', enable: true }
        ]
      }
    })

    store.allProviderModels.value = [
      { providerId: 'openai', models: [catalogModel('gpt-5')] },
      { providerId: 'deepseek', models: [catalogModel('deepseek-chat')] }
    ]
    store.enabledModels.value = [...store.allProviderModels.value]
    store.customModels.value = [
      { providerId: 'deepseek', models: [catalogModel('deepseek-custom', { isCustom: true })] }
    ]

    providerStore.providers = [{ id: 'openai', enable: true }]
    await flushMicrotasks()

    expect(store.allProviderModels.value).toEqual([
      { providerId: 'openai', models: [expect.objectContaining({ id: 'gpt-5' })] }
    ])
    expect(store.enabledModels.value).toEqual([
      { providerId: 'openai', models: [expect.objectContaining({ id: 'gpt-5' })] }
    ])
    expect(store.customModels.value).toEqual([])
  })
})

describe('modelStore listeners', () => {
  it('rereads the catalog after an older in-flight read settles', async () => {
    let catalogChangedListener: ((payload: { providerId: string }) => void) | undefined
    const deferred = createDeferred<ProviderCatalogSnapshot>()
    const { store, catalogClient } = await setupStore()
    catalogClient.onCatalogChanged.mockImplementation((listener) => {
      catalogChangedListener = listener
      return vi.fn()
    })
    catalogClient.getCatalog
      .mockImplementationOnce(() => deferred.promise)
      .mockResolvedValueOnce(catalogSnapshot('openai', [catalogModel('gpt-6')], { revision: 2 }))

    store.setupModelListeners()
    const initialRead = store.refreshProviderModels('openai', false)
    catalogChangedListener?.({ providerId: 'openai' })
    expect(catalogClient.getCatalog).toHaveBeenCalledTimes(1)

    deferred.resolve(catalogSnapshot('openai', [catalogModel('gpt-5')], { revision: 1 }))
    await initialRead
    await vi.waitFor(() => expect(store.allProviderModels.value[0]?.models[0]?.id).toBe('gpt-6'))
  })
})

describe('modelStore model status', () => {
  it('rolls back batch enablement when persistence fails', async () => {
    const { store } = await setupStore({
      catalogs: { openai: [catalogModel('gpt-5'), catalogModel('gpt-5-mini')] },
      modelClient: { setBatchModelStatus: vi.fn().mockRejectedValue(new Error('ipc failed')) }
    })
    await store.refreshProviderModels('openai', false)

    await expect(store.enableAllModels('openai')).rejects.toThrow('ipc failed')
    expect(store.enabledModels.value).toEqual([])
  })
})

describe('modelStore.initialize', () => {
  it('loads every enabled catalog once and schedules revalidation', async () => {
    const { store, catalogClient, agentModelStore } = await setupStore({
      providerStore: {
        providers: [
          { id: 'openai', enable: true },
          { id: 'anthropic', enable: true },
          { id: 'acp', enable: true },
          { id: 'disabled', enable: false }
        ]
      },
      catalogs: {
        openai: [catalogModel('gpt-5', { enabled: true })],
        anthropic: [catalogModel('claude', { providerId: 'anthropic', enabled: true })]
      }
    })

    await store.initialize()

    expect(store.initialized.value).toBe(true)
    expect(store.initializationError.value).toBeNull()
    expect(catalogClient.listCatalogs).toHaveBeenCalledExactlyOnceWith([
      'openai',
      'anthropic',
      'acp'
    ])
    expect(catalogClient.ensureFresh).toHaveBeenCalledWith('openai')
    expect(catalogClient.ensureFresh).toHaveBeenCalledWith('anthropic')
    expect(catalogClient.ensureFresh).not.toHaveBeenCalledWith('acp')
    expect(agentModelStore.refreshAgentModels).toHaveBeenCalledWith('acp')
    expect(store.enabledModels.value.map((group) => group.providerId).sort()).toEqual([
      'anthropic',
      'openai'
    ])
  })
})

describe('modelStore.applyInitialModelRecommendations', () => {
  const createProviderModels = () => [
    catalogModel('chat-1'),
    catalogModel('embed-1', { type: ModelType.Embedding }),
    catalogModel('chat-2'),
    catalogModel('chat-3'),
    catalogModel('chat-4')
  ]

  it('counts only models whose activation actually succeeds', async () => {
    const { store } = await setupStore({
      catalogs: { openai: createProviderModels() },
      modelClient: {
        updateModelStatus: vi.fn(async (_providerId: string, modelId: string) => {
          if (modelId === 'chat-2') {
            throw new Error('ipc failed')
          }
        })
      }
    })

    const applied = await store.applyInitialModelRecommendations('openai')

    expect(applied).toBe(2)
  })
})
