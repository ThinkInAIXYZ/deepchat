import { describe, expect, it, vi } from 'vitest'

import { VECTOR_STORE_OPERATION_TIMEOUT_MS } from '@/memory/runtimeConstants'
import { type IMemoryVectorStore } from '@/memory/types'
import logger from '@shared/logger'
import type { DeepChatAgentConfig } from '@shared/types/agent-interface'
import {
  FakeVectorStore,
  createFakeRepository,
  enabledConfig,
  makePresenter,
  textToVector
} from './support/memoryFakes'

import {
  MemoryService,
  embeddingDimensions,
  flushMicrotasks,
  memoryRuntimeForTests,
  waitForMemoryCondition
} from './serviceTestSupport'

describe('MemoryService.processPendingEmbeddings (batch + fairness)', () => {
  it('embeds only the queried agent rows so a backlog cannot starve another agent', async () => {
    const { presenter, repo, getEmbeddings } = makePresenter(enabledConfig)
    for (let i = 0; i < 100; i += 1) {
      repo.insert({
        id: `a-${i}`,
        agentId: 'agent-a',
        kind: 'semantic',
        content: `a${i} redis`,
        status: 'pending_embedding'
      })
    }
    repo.insert({
      id: 'b-1',
      agentId: 'agent-b',
      kind: 'semantic',
      content: 'b redis',
      status: 'pending_embedding'
    })

    await presenter.processPendingEmbeddings('agent-b')

    expect(repo.getById('b-1')?.status).toBe('embedded')
    expect(repo.getById('a-0')?.status).toBe('pending_embedding')
    expect(getEmbeddings.mock.calls[0][2]).toEqual(['b redis'])
  })
})

describe('MemoryService embedding reindex (T5, AC-3.x)', () => {
  it.each([102_399, 102_400, 102_401])(
    'verifies %i current IDs without a capacity-triggered rebuild',
    async (count) => {
      const { presenter, repo, store, resetVectorStore } = makePresenter(enabledConfig)
      const ids = Array.from(
        { length: count },
        (_, index) => `id-${String(index).padStart(6, '0')}`
      )
      // Above the former cap, place both a missing vector and an orphan in the last page.
      // Equal row counts alone must not establish coverage.
      const needsRepair = count === 102_401
      const vectorIds = needsRepair ? [...ids.slice(0, -1), 'z-orphan'] : ids
      vi.spyOn(repo, 'getCurrentEmbeddingDimension').mockReturnValue(4)
      const listRows = vi
        .spyOn(repo, 'listCurrentEmbeddedIds')
        .mockImplementation((_agent, _dimensions, _fingerprint, afterId, limit) => {
          const offset = afterId === null ? 0 : ids.indexOf(afterId) + 1
          return ids.slice(offset, offset + limit)
        })
      const listVectors = vi
        .spyOn(store, 'listMemoryIds')
        .mockImplementation(async (afterId, limit) => {
          const offset = afterId === null ? 0 : vectorIds.indexOf(afterId) + 1
          return vectorIds.slice(offset, offset + limit)
        })
      const requeue = vi
        .spyOn(repo, 'requeueReadyEmbeddingsByIds')
        .mockReturnValue(needsRepair ? 1 : 0)
      const remove = vi.spyOn(store, 'deleteByMemoryIds')
      const runtime = memoryRuntimeForTests(presenter)
      const reindex = vi.spyOn(runtime.embeddingService, 'reindexEmbeddings')
      try {
        await runtime.embeddingService.warmVectorStore('a', { providerId: 'p', modelId: 'm' })
        expect(runtime.isVectorReady('a')).toBe(true)
        expect(resetVectorStore).not.toHaveBeenCalled()
        expect(reindex).not.toHaveBeenCalled()
        expect(listRows.mock.calls.every((args) => args[4] === 512)).toBe(true)
        expect(listVectors.mock.calls.every((args) => args[1] === 512)).toBe(true)
        if (needsRepair) {
          expect(requeue).toHaveBeenCalledExactlyOnceWith('a', [ids[count - 1]])
          expect(remove).toHaveBeenCalledExactlyOnceWith(['z-orphan'])
        } else {
          expect(requeue).not.toHaveBeenCalled()
          expect(remove).not.toHaveBeenCalled()
        }
      } finally {
        await presenter.dispose()
      }
    }
  )

  it.each([false, true])(
    'bounds missing-vector repairs and observes cancellation=%s',
    async (cancel) => {
      const config = { ...enabledConfig }
      const { presenter, repo, resetVectorStore } = makePresenter(config)
      const ids = Array.from({ length: 513 }, (_, index) => `id-${String(index).padStart(4, '0')}`)
      vi.spyOn(repo, 'getCurrentEmbeddingDimension').mockReturnValue(4)
      vi.spyOn(repo, 'listCurrentEmbeddedIds').mockImplementation(
        (_agent, _dimensions, _fingerprint, afterId, limit) => {
          const offset = afterId === null ? 0 : ids.indexOf(afterId) + 1
          return ids.slice(offset, offset + limit)
        }
      )
      const requeue = vi
        .spyOn(repo, 'requeueReadyEmbeddingsByIds')
        .mockImplementation((_agent, batch) => {
          if (cancel) config.memoryEnabled = false
          return batch.length
        })
      const runtime = memoryRuntimeForTests(presenter)
      try {
        await runtime.embeddingService.warmVectorStore('a', { providerId: 'p', modelId: 'm' })
        expect(requeue.mock.calls.map(([, batch]) => batch.length)).toEqual(
          cancel ? [512] : [512, 1]
        )
        expect(requeue.mock.calls.flatMap(([, batch]) => batch)).toEqual(
          cancel ? ids.slice(0, 512) : ids
        )
        expect(runtime.isVectorReady('a')).toBe(!cancel)
        expect(resetVectorStore).not.toHaveBeenCalled()
      } finally {
        await presenter.dispose()
      }
    }
  )

  it('stops paginated coverage at the lease deadline without resetting the store', async () => {
    vi.useFakeTimers()
    const { presenter, repo, store, resetVectorStore } = makePresenter(enabledConfig)
    const runtime = memoryRuntimeForTests(presenter)
    vi.spyOn(repo, 'getCurrentEmbeddingDimension').mockReturnValue(4)
    let page = 0
    const listRows = vi.spyOn(repo, 'listCurrentEmbeddedIds').mockImplementation(() => {
      // Simulate a slow but progressing SQLite listing; each page uses part of the real lease budget.
      vi.advanceTimersByTime(10_000)
      return Array.from({ length: 512 }, (_, index) => `id-${page++}-${index}`)
    })
    const listVectors = vi.spyOn(store, 'listMemoryIds')
    const requeue = vi.spyOn(repo, 'requeueReadyEmbeddingsByIds')
    const remove = vi.spyOn(store, 'deleteByMemoryIds')
    try {
      const warm = runtime.embeddingService.warmVectorStore('a', { providerId: 'p', modelId: 'm' })
      await vi.advanceTimersByTimeAsync(VECTOR_STORE_OPERATION_TIMEOUT_MS + 10)
      await warm
      expect(listRows).toHaveBeenCalledTimes(3)
      expect(listVectors).not.toHaveBeenCalled()
      expect(requeue).not.toHaveBeenCalled()
      expect(remove).not.toHaveBeenCalled()
      expect(runtime.isVectorReady('a')).toBe(false)
      expect(resetVectorStore).not.toHaveBeenCalled()
      await vi.advanceTimersByTimeAsync(100)
      expect(listRows).toHaveBeenCalledTimes(3)
    } finally {
      await presenter.dispose()
      vi.useRealTimers()
    }
  })

  it('withholds readiness when coverage cleanup fails and retries on the next warm', async () => {
    const { presenter, store } = makePresenter(enabledConfig)
    store.vectors.set('orphan-0001', textToVector('orphan redis'))
    const deleteSpy = vi.spyOn(store, 'deleteByMemoryIds')
    deleteSpy.mockRejectedValueOnce(new Error('delete failed'))
    const internals = memoryRuntimeForTests(presenter)
    await presenter.recall('a', 'redis')
    await waitForMemoryCondition(() => deleteSpy.mock.calls.length === 1)
    expect(store.vectors.has('orphan-0001')).toBe(true)
    expect(internals.isVectorReady('a')).toBe(false)

    await presenter.recall('a', 'redis')
    await waitForMemoryCondition(
      () => deleteSpy.mock.calls.length >= 2 && !store.vectors.has('orphan-0001'),
      'coverage verification did not retry after failure'
    )
    await waitForMemoryCondition(() => internals.isVectorReady('a'))
  })

  it('invalidates readiness on the config hook and issues a new generation certificate', async () => {
    const repo = createFakeRepository()
    let config: DeepChatAgentConfig = {
      memoryEnabled: true,
      memoryEmbedding: { providerId: 'p', modelId: 'm1' }
    }
    const presenter = new MemoryService({
      repository: repo,
      resolveAgentConfig: () => config,
      getEmbeddings: async (_providerId, _modelId, texts) =>
        texts.map((text) => textToVector(text)),
      getDimensions: embeddingDimensions,
      createVectorStore: async () => new FakeVectorStore(),
      resetVectorStore: async () => undefined
    })
    const [id] = presenter.writeMemoriesSync([{ kind: 'semantic', content: 'redis fact' }], {
      agentId: 'a'
    })
    await presenter.processPendingEmbeddings('a')
    const internals = memoryRuntimeForTests(presenter)
    expect(internals.isVectorReady('a', { providerId: 'p', modelId: 'm1' })).toBe(true)

    config = { memoryEnabled: true, memoryEmbedding: { providerId: 'p', modelId: 'm2' } }
    presenter.onAgentMemoryMaintenanceConfigChanged('a')
    expect(internals.isVectorReady('a', { providerId: 'p', modelId: 'm1' })).toBe(false)

    await presenter.recall('a', 'redis')
    await waitForMemoryCondition(() => repo.getById(id)?.embedding_model === 'p:m2')
    await waitForMemoryCondition(() =>
      internals.isVectorReady('a', { providerId: 'p', modelId: 'm2' })
    )
  })

  it('recall backfills fts_only rows once an embedding model is configured (P1-A)', async () => {
    const repo = createFakeRepository()
    let config: DeepChatAgentConfig = { memoryEnabled: true }
    const presenter = new MemoryService({
      repository: repo,
      resolveAgentConfig: () => config,
      getEmbeddings: async (_p, _m, texts) => texts.map((text) => textToVector(text)),
      getDimensions: embeddingDimensions,
      createVectorStore: async () => new FakeVectorStore(),
      resetVectorStore: async () => undefined
    })
    presenter.writeMemoriesSync([{ kind: 'semantic', content: 'redis fact' }], { agentId: 'a' })
    // No embedding config yet: the row is deferred to fts_only.
    await presenter.processPendingEmbeddings('a')
    expect(repo.listByAgent('a')[0]?.status).toBe('fts_only')

    // Model configured later. recall reaches a healthy store and kicks the backfill.
    config = { memoryEnabled: true, memoryEmbedding: { providerId: 'p', modelId: 'm' } }
    const spy = vi.spyOn(memoryRuntimeForTests(presenter).embeddingService, 'backfillEmbeddings')
    await presenter.recall('a', 'redis')
    await waitForMemoryCondition(() => spy.mock.calls.length > 0)
    expect(spy).toHaveBeenCalledWith('a')
    await spy.mock.results[0]?.value

    expect(repo.listByAgent('a')[0]?.status).toBe('embedded')
    expect(repo.listByAgent('a')[0]?.embedding_model).toBe('p:m')
  })

  it('re-drains rows a failed reindex left pending on the next backfill (P1-B)', async () => {
    const repo = createFakeRepository()
    const config: DeepChatAgentConfig = {
      memoryEnabled: true,
      memoryEmbedding: { providerId: 'p', modelId: 'm' }
    }
    let serviceDown = false
    const getEmbeddings = vi.fn(async (_p: string, _m: string, texts: string[]) => {
      if (serviceDown) throw new Error('embedding service down')
      return texts.map((text) => textToVector(text))
    })
    const presenter = new MemoryService({
      repository: repo,
      resolveAgentConfig: () => config,
      getEmbeddings,
      createVectorStore: async () => new FakeVectorStore(),
      resetVectorStore: async () => undefined
    })
    presenter.writeMemoriesSync([{ kind: 'semantic', content: 'redis fact' }], { agentId: 'a' })
    await presenter.processPendingEmbeddings('a')
    expect(repo.listByAgent('a')[0]?.status).toBe('embedded')

    // A reindex during an outage re-queues then stalls: the row stays pending, never terminal.
    serviceDown = true
    await presenter.reindexEmbeddings('a')
    expect(repo.listByAgent('a')[0]?.status).toBe('pending_embedding')
    expect(presenter.getStatus('a').lastReindex).toMatchObject({
      outcome: 'blocked',
      lastError: {
        message: 'embedding service down',
        retryable: true
      }
    })

    // Service recovers; the next backfill (as recall would trigger) re-drains the leftover.
    serviceDown = false
    await presenter.backfillEmbeddings('a')
    expect(repo.listByAgent('a')[0]?.status).toBe('embedded')

    await presenter.reindexEmbeddings('a')
    expect(presenter.getStatus('a').lastReindex).toMatchObject({
      outcome: 'completed',
      lastError: null
    })
  })

  it('retries a batch whose rows all changed revision while embeddings were in flight', async () => {
    const repo = createFakeRepository()
    let releaseFirstEmbedding!: () => void
    let markFirstEmbeddingStarted!: () => void
    const firstEmbeddingStarted = new Promise<void>((resolve) => {
      markFirstEmbeddingStarted = resolve
    })
    let embeddingCalls = 0
    const getEmbeddings = vi.fn(async (_providerId: string, _modelId: string, texts: string[]) => {
      embeddingCalls += 1
      if (embeddingCalls === 1) {
        return new Promise<number[][]>((resolve) => {
          releaseFirstEmbedding = () => resolve(texts.map((text) => textToVector(text)))
          markFirstEmbeddingStarted()
        })
      }
      return texts.map((text) => textToVector(text))
    })
    const presenter = new MemoryService({
      repository: repo,
      resolveAgentConfig: () => enabledConfig,
      getEmbeddings,
      createVectorStore: async () => new FakeVectorStore(),
      resetVectorStore: async () => undefined
    })
    repo.insert({
      id: 'pending',
      agentId: 'a',
      kind: 'semantic',
      content: 'before edit',
      status: 'pending_embedding'
    })

    const reindex = presenter.reindexEmbeddings('a', true)
    await firstEmbeddingStarted
    const row = repo.getById('pending')!
    repo.rows.set('pending', {
      ...row,
      content: 'after edit',
      decision_revision: row.decision_revision + 1
    })
    releaseFirstEmbedding()
    await reindex

    expect(getEmbeddings).toHaveBeenCalledTimes(2)
    expect(getEmbeddings.mock.calls[1]?.[2]).toEqual(['after edit'])
    expect(repo.getById('pending')?.embedding_model).toBe('p:m')
    expect(presenter.getStatus('a').lastReindex).toMatchObject({
      outcome: 'completed',
      lastError: null
    })
  })

  it('starts a fresh rebuild when the embedding model changes during the drain', async () => {
    const repo = createFakeRepository()
    let config: DeepChatAgentConfig = {
      memoryEnabled: true,
      memoryEmbedding: { providerId: 'p', modelId: 'm1' }
    }
    let releaseEmbedding!: () => void
    let markStarted!: () => void
    const started = new Promise<void>((resolve) => {
      markStarted = resolve
    })
    let embeddingCalls = 0
    const getEmbeddings = vi.fn(async (_providerId: string, _modelId: string, texts: string[]) => {
      embeddingCalls += 1
      if (embeddingCalls === 1) {
        return new Promise<number[][]>((resolve) => {
          releaseEmbedding = () => resolve(texts.map((text) => textToVector(text)))
          markStarted()
        })
      }
      return texts.map((text) => textToVector(text))
    })
    const presenter = new MemoryService({
      repository: repo,
      resolveAgentConfig: () => config,
      getEmbeddings,
      createVectorStore: async () => new FakeVectorStore(),
      resetVectorStore: async () => undefined
    })
    repo.insert({
      id: 'pending',
      agentId: 'a',
      kind: 'semantic',
      content: 'model switch',
      status: 'pending_embedding'
    })

    const reindex = presenter.reindexEmbeddings('a', true)
    await started
    config = {
      memoryEnabled: true,
      memoryEmbedding: { providerId: 'p', modelId: 'm2' }
    }
    releaseEmbedding()
    await reindex

    await waitForMemoryCondition(
      () =>
        presenter.getStatus('a').reindexing !== true &&
        presenter.getStatus('a').lastReindex?.outcome === 'completed',
      'new-model rebuild did not complete'
    )
    expect(getEmbeddings.mock.calls.map((call) => call[1])).toEqual(['m1', 'm2'])
    expect(repo.getById('pending')?.embedding_model).toBe('p:m2')
    expect(presenter.getStatus('a').lastReindex).toMatchObject({
      outcome: 'completed',
      lastError: null
    })
  })

  it('redacts warm dimension errors while preserving the embedding-invalid code', async () => {
    const secret = 'sk-proj-secretvalue123456789'
    const warn = vi.mocked(logger.warn)
    warn.mockClear()
    const createVectorStore = vi.fn(async () => new FakeVectorStore())
    const presenter = new MemoryService({
      repository: createFakeRepository(),
      resolveAgentConfig: () => enabledConfig,
      getEmbeddings: async () => [],
      getDimensions: async () => ({
        data: { dimensions: 0, normalized: false },
        errorMsg: `Incorrect API key provided: ${secret}`
      }),
      createVectorStore,
      resetVectorStore: async () => undefined
    })

    await presenter.reindexEmbeddings('a', true)

    expect(createVectorStore).not.toHaveBeenCalled()
    expect(presenter.getStatus('a').lastReindex).toMatchObject({
      outcome: 'blocked',
      lastError: {
        message: 'Incorrect API key provided: [REDACTED]',
        code: 'embedding-invalid'
      }
    })
    const warmLog = warn.mock.calls
      .flatMap((call) => call.map(String))
      .find((message) => message.includes('vector store warm failed for a'))
    expect(warmLog).toContain('Incorrect API key provided: [REDACTED]')
    expect(warmLog).not.toContain(secret)
  })

  it('rebuilds an unusable sidecar so pending/fts_only rows recover (P1)', async () => {
    const repo = createFakeRepository()
    const config: DeepChatAgentConfig = {
      memoryEnabled: true,
      memoryEmbedding: { providerId: 'p', modelId: 'm' }
    }
    let didReset = false
    const unusable: IMemoryVectorStore = {
      upsert: async () => {},
      query: async () => [],
      queryByMemoryId: async () => [],
      deleteByMemoryIds: async () => {},
      listMemoryIds: async () => [],
      close: async () => {},
      isUsable: () => false
    }
    const usable = new FakeVectorStore()
    const createVectorStore = vi.fn(async () => (didReset ? usable : unusable))
    const resetVectorStore = vi.fn(async () => {
      didReset = true
    })
    const getEmbeddings = vi.fn(async (_p: string, _m: string, texts: string[]) =>
      texts.map((text) => textToVector(text))
    )
    const presenter = new MemoryService({
      repository: repo,
      resolveAgentConfig: () => config,
      getEmbeddings,
      getDimensions: embeddingDimensions,
      createVectorStore,
      resetVectorStore
    })
    // Only fts_only rows: no embedded row exists to flag the foreign sidecar as stale.
    repo.insert({
      id: 'fact1',
      agentId: 'a',
      kind: 'semantic',
      content: 'redis fact',
      status: 'fts_only'
    })

    const spy = vi.spyOn(memoryRuntimeForTests(presenter).embeddingService, 'reindexEmbeddings')
    await presenter.recall('a', 'redis')
    expect(getEmbeddings).not.toHaveBeenCalledWith('p', 'm', ['redis'], expect.any(AbortSignal))
    expect(getEmbeddings).toHaveBeenCalledWith('p', 'm', ['memory warmup'], expect.any(AbortSignal))
    await waitForMemoryCondition(() => spy.mock.calls.length > 0)
    expect(spy).toHaveBeenCalledWith('a', true)
    await spy.mock.results[0]?.value

    expect(resetVectorStore).toHaveBeenCalledWith('a')
    expect(repo.getById('fact1')?.status).toBe('embedded')
    getEmbeddings.mockClear()
    const querySpy = vi.spyOn(usable, 'query')
    await presenter.recall('a', 'redis')
    expect(getEmbeddings).toHaveBeenCalledWith('p', 'm', ['redis'], expect.any(AbortSignal))
    expect(querySpy).toHaveBeenCalled()
  })
})

describe('MemoryService embedding warmup lifecycle', () => {
  it('abandons only one agent membership from a shared warmup', async () => {
    let resolveWarmup!: () => void
    const getEmbeddings = vi.fn(
      async () =>
        new Promise<number[][]>((resolve) => {
          resolveWarmup = () => resolve([textToVector('memory warmup')])
        })
    )
    const presenter = new MemoryService({
      repository: createFakeRepository(),
      resolveAgentConfig: () => enabledConfig,
      getEmbeddings,
      getDimensions: embeddingDimensions,
      createVectorStore: async () => new FakeVectorStore(),
      resetVectorStore: async () => undefined
    })
    const embedding = memoryRuntimeForTests(presenter).embeddingService
    const model = { providerId: 'p', modelId: 'm' }

    embedding.warmEmbeddingConnection('agent-a', model)
    embedding.warmEmbeddingConnection('agent-b', model)
    await waitForMemoryCondition(() => getEmbeddings.mock.calls.length === 1)

    embedding.abandonAgent('agent-a')
    let agentACleaned = false
    let agentBCleaned = false
    const cleanupA = embedding.cleanupAgent('agent-a').then(() => {
      agentACleaned = true
    })
    const cleanupB = embedding.cleanupAgent('agent-b').then(() => {
      agentBCleaned = true
    })
    await flushMicrotasks()

    expect(agentACleaned).toBe(true)
    expect(agentBCleaned).toBe(false)

    resolveWarmup()
    await Promise.all([cleanupA, cleanupB])

    expect(agentBCleaned).toBe(true)
    expect(getEmbeddings).toHaveBeenCalledTimes(1)
  })
})
