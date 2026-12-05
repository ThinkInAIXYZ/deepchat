import { describe, expect, it, vi } from 'vitest'
import type { LLM_PROVIDER, MODEL_META, RENDERER_MODEL_META } from '@shared/types/provider'
import type { ProviderCatalogState, ProviderCatalogStatePatch } from '@shared/types/providerCatalog'
import {
  ProviderCatalogService,
  type ProviderCatalogSettingsPort,
  type ProviderCatalogSourcePort
} from '@/provider/catalog/providerCatalogService'

type CatalogStateOptions = { bumpRevision?: boolean }

const createHarness = (options: {
  providers: LLM_PROVIDER[]
  providerModels?: Record<string, MODEL_META[]>
  customModels?: Record<string, MODEL_META[]>
  dbModels?: Record<string, RENDERER_MODEL_META[]>
  modelStatus?: Record<string, boolean>
  now?: () => number
}) => {
  const providerModels = structuredClone(options.providerModels ?? {})
  const customModels = structuredClone(options.customModels ?? {})
  const dbModels = structuredClone(options.dbModels ?? {})
  const catalogStates = new Map<string, ProviderCatalogState>()
  const now = options.now ?? (() => 1_000)

  const setProviderCatalogState = vi.fn(
    (
      providerId: string,
      patch: ProviderCatalogStatePatch,
      stateOptions: CatalogStateOptions = {}
    ) => {
      const existing = catalogStates.get(providerId)
      const next: ProviderCatalogState = {
        providerId,
        revision: (existing?.revision ?? 0) + (stateOptions.bumpRevision ? 1 : 0),
        fetchedAt: patch.fetchedAt !== undefined ? patch.fetchedAt : (existing?.fetchedAt ?? null),
        source: patch.source !== undefined ? patch.source : (existing?.source ?? null),
        lastRefreshReason:
          patch.lastRefreshReason !== undefined
            ? patch.lastRefreshReason
            : (existing?.lastRefreshReason ?? null),
        lastErrorCode:
          patch.lastErrorCode !== undefined
            ? patch.lastErrorCode
            : (existing?.lastErrorCode ?? null),
        lastErrorAt:
          patch.lastErrorAt !== undefined ? patch.lastErrorAt : (existing?.lastErrorAt ?? null)
      }
      catalogStates.set(providerId, next)
      return next
    }
  )

  const settings = {
    getProviders: vi.fn(() => options.providers),
    getProviderById: vi.fn(
      (providerId: string) =>
        options.providers.find((provider) => provider.id === providerId) ?? undefined
    ),
    getRawProviderModels: vi.fn((providerId: string) => providerModels[providerId] ?? []),
    getRawCustomModels: vi.fn((providerId: string) => customModels[providerId] ?? []),
    getDbProviderModels: vi.fn((providerId: string) => dbModels[providerId] ?? []),
    resolveEffectiveModels: vi.fn((models: MODEL_META[]) => models),
    getBatchModelStatus: vi.fn(
      (_providerId: string, modelIds: string[]) =>
        Object.fromEntries(
          modelIds.map((modelId) => [modelId, options.modelStatus?.[modelId] ?? false])
        ) as Record<string, boolean>
    ),
    applyProviderCatalogUpdate: vi.fn(
      (
        providerId: string,
        models: MODEL_META[] | null,
        patch: ProviderCatalogStatePatch,
        stateOptions: CatalogStateOptions = {}
      ) => {
        if (models) {
          providerModels[providerId] = structuredClone(models)
        }
        return setProviderCatalogState(providerId, patch, stateOptions)
      }
    ),
    getProviderCatalogState: vi.fn((providerId: string) => catalogStates.get(providerId)),
    setProviderCatalogState,
    deleteProviderCatalogState: vi.fn((providerId: string) => {
      catalogStates.delete(providerId)
    }),
    notifyModelsChanged: vi.fn(),
    refreshProviderDb: vi.fn().mockResolvedValue({ status: 'updated', providersCount: 1 })
  } as unknown as ProviderCatalogSettingsPort

  const source: ProviderCatalogSourcePort = {
    fetchCatalog: vi.fn(),
    reloadModels: vi.fn()
  }
  const publishEvent = vi.fn()
  const service = new ProviderCatalogService({
    settings,
    source,
    publishEvent: publishEvent as never,
    now
  })

  return {
    service,
    settings,
    source,
    publishEvent,
    providerModels,
    customModels,
    catalogStates,
    setProviderCatalogState,
    refreshProviderDb: vi.mocked(settings.refreshProviderDb)
  }
}

const provider = (id: string, overrides: Partial<LLM_PROVIDER> = {}): LLM_PROVIDER =>
  ({
    id,
    name: id,
    apiType: id,
    apiKey: `${id}-key`,
    baseUrl: `https://${id}.example.com`,
    enable: true,
    ...overrides
  }) as LLM_PROVIDER

const model = (id: string, overrides: Partial<MODEL_META> = {}): MODEL_META => ({
  id,
  name: id,
  group: 'default',
  providerId: 'new-api',
  isCustom: false,
  ...overrides
})

describe('ProviderCatalogService', () => {
  it('lists existing providers and skips ids that no longer exist', () => {
    const harness = createHarness({
      providers: [provider('new-api'), provider('mistral')]
    })

    expect(harness.service.listSnapshots().map((snapshot) => snapshot.providerId)).toEqual([
      'new-api',
      'mistral'
    ])
    expect(
      harness.service
        .listSnapshots(['mistral', 'removed-provider'])
        .map((snapshot) => snapshot.providerId)
    ).toEqual(['mistral'])
    expect(() => harness.service.getSnapshot('removed-provider')).toThrow('not found')
  })

  it('discards an error from a refresh that started before a configuration change', async () => {
    const harness = createHarness({ providers: [provider('new-api')] })
    let rejectStale: (error: Error) => void = () => undefined
    vi.mocked(harness.source.fetchCatalog)
      .mockImplementationOnce(() => new Promise((_, reject) => (rejectStale = reject)))
      .mockResolvedValueOnce([model('new-model')])

    const staleRefresh = harness.service.refresh('new-api', 'user')
    harness.service.onProviderConfigChanged('new-api')
    rejectStale(Object.assign(new Error('old endpoint rejected the request'), { status: 401 }))

    await expect(staleRefresh).resolves.toMatchObject({
      status: 'superseded',
      errorCode: null
    })
    await vi.waitFor(() => expect(harness.service.getSnapshot('new-api').status).toBe('fresh'))
    expect(harness.service.getSnapshot('new-api').lastErrorCode).toBeNull()
  })

  it('keeps the last known catalog and records a sanitized error when refresh fails', async () => {
    const harness = createHarness({
      providers: [provider('new-api')],
      providerModels: { 'new-api': [model('last-known')] }
    })
    vi.mocked(harness.source.fetchCatalog).mockRejectedValue(
      Object.assign(new Error('upstream rejected the request'), { status: 401 })
    )

    const result = await harness.service.refresh('new-api', 'user')

    expect(result).toMatchObject({
      status: 'failed',
      revision: 1,
      errorCode: 'auth',
      added: [],
      removed: []
    })
    expect(harness.providerModels['new-api'].map((item) => item.id)).toEqual(['last-known'])
    expect(harness.settings.applyProviderCatalogUpdate).not.toHaveBeenCalled()
    expect(harness.publishEvent).toHaveBeenCalledWith(
      'providers.catalog.changed',
      expect.objectContaining({ status: 'error', changed: false, errorCode: 'auth' })
    )

    const snapshot = harness.service.getSnapshot('new-api')
    expect(snapshot).toMatchObject({ status: 'error', lastErrorCode: 'auth' })
    expect(snapshot.models.map((item) => item.id)).toEqual(['last-known'])
  })

  it('refreshes stale remote catalogs at most once and skips fresh or disabled providers', async () => {
    let now = 10_000
    const harness = createHarness({ providers: [provider('new-api')], now: () => now })
    vi.mocked(harness.source.fetchCatalog).mockResolvedValue([model('gpt-6.1-sol')])

    expect(harness.service.ensureFresh('new-api')).toBe(true)
    await vi.waitFor(() => expect(harness.service.getSnapshot('new-api').status).toBe('fresh'))
    expect(harness.service.ensureFresh('new-api')).toBe(false)
    expect(harness.source.fetchCatalog).toHaveBeenCalledTimes(1)

    now += 6 * 60 * 60 * 1000 + 1
    expect(harness.service.ensureFresh('new-api')).toBe(true)
    await vi.waitFor(() => expect(harness.source.fetchCatalog).toHaveBeenCalledTimes(2))

    const disabled = createHarness({
      providers: [provider('new-api', { enable: false })],
      now: () => now
    })
    expect(disabled.service.ensureFresh('new-api')).toBe(false)
    expect(disabled.source.fetchCatalog).not.toHaveBeenCalled()
  })

  it('runs a user refresh after a background revalidation and syncs the provider DB', async () => {
    const harness = createHarness({ providers: [provider('mistral')] })
    let resolveBackground: (models: MODEL_META[]) => void = () => undefined
    vi.mocked(harness.source.fetchCatalog)
      .mockImplementationOnce(() => new Promise((resolve) => (resolveBackground = resolve)))
      .mockResolvedValueOnce([model('mistral-large', { providerId: 'mistral' })])

    expect(harness.service.ensureFresh('mistral')).toBe(true)
    const userRefresh = harness.service.refresh('mistral', 'user')
    resolveBackground([model('mistral-small', { providerId: 'mistral' })])

    await expect(userRefresh).resolves.toMatchObject({ status: 'ok' })
    expect(harness.source.fetchCatalog).toHaveBeenCalledTimes(2)
    expect(harness.refreshProviderDb).toHaveBeenCalledExactlyOnceWith(true)
    expect(harness.providerModels.mistral.map((item) => item.id)).toEqual(['mistral-large'])
  })

  it('bumps the revision without fetching for remote providers on a provider DB update', async () => {
    const harness = createHarness({
      providers: [provider('new-api'), provider('mistral')]
    })
    vi.mocked(harness.source.fetchCatalog).mockResolvedValue([])

    harness.service.onProviderDbUpdated()
    await vi.waitFor(() => expect(harness.source.fetchCatalog).toHaveBeenCalledTimes(1))

    expect(harness.source.fetchCatalog).toHaveBeenCalledWith('mistral')
    expect(harness.service.getSnapshot('new-api').revision).toBe(1)
    expect(harness.publishEvent).toHaveBeenCalledWith(
      'providers.catalog.changed',
      expect.objectContaining({ providerId: 'new-api', revision: 1, reason: 'provider-db' })
    )
  })
})
