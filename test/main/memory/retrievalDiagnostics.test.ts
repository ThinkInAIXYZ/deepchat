import { describe, expect, it, vi } from 'vitest'
import { ATEMPORAL_MEMORY_METADATA } from '@/memory/core/temporal'

import { MemoryService } from '@/memory'
import { MemoryRuntimeContext } from '@/memory/context'
import { VectorStoreQueryTimeoutError } from '@/memory/domain/types'
import { RetrievalService } from '@/memory/services/retrievalService'
import type { DeepChatAgentConfig } from '@shared/types/agent-interface'
import {
  createFakeRepository,
  FakeDirectiveRepository,
  FakeVectorStore
} from './support/memoryFakes'

function createPresenter(options: { enabled?: boolean; embedding?: boolean } = {}) {
  const repository = createFakeRepository()
  const store = new FakeVectorStore()
  const generateText = vi.fn(async () => '[]')
  let embedding = options.embedding === false ? undefined : { providerId: 'p', modelId: 'm' }
  const presenter = new MemoryService({
    repository,
    directiveRepository: new FakeDirectiveRepository(),
    executeWithRateLimit: vi.fn(async () => undefined),
    resolveAgentConfig: () => ({
      memoryEnabled: options.enabled !== false,
      memoryEmbedding: embedding
    }),
    getEmbeddings: async (_provider, _model, texts) => texts.map(() => [1, 2, 3, 4]),
    getDimensions: async () => ({ data: { dimensions: 4, normalized: false } }),
    generateText,
    createVectorStore: async () => store,
    resetVectorStore: async () => undefined
  })
  return {
    presenter,
    repository,
    store,
    generateText,
    setEmbedding(next: { providerId: string; modelId: string } | undefined) {
      embedding = next
    }
  }
}

describe('RetrievalService diagnostics', () => {
  it('records multiple degradations once without mixing retrieval purposes', async () => {
    const { presenter, repository } = createPresenter()
    vi.spyOn(repository, 'searchWithStrategy').mockReturnValue({
      rows: [],
      strategy: 'like-fallback'
    })

    await presenter.recall('agent', 'redis')
    await presenter.searchMemories('agent', 'redis')
    await presenter.buildInjection('agent', '')

    const retrieval = presenter.getHealth('agent').runtime.agent.retrieval
    expect(retrieval.recall.outcomeCounts.completed).toBe(1)
    expect(retrieval.recall.degradationCounts.ftsUnavailable).toBe(1)
    expect(retrieval.recall.degradationCounts.vectorCold).toBe(1)
    expect(retrieval.search.outcomeCounts.completed).toBe(1)
    expect(retrieval.injection.outcomeCounts.emptyQuery).toBe(1)
    expect(retrieval.decision.outcomeCounts.completed).toBe(0)
    await presenter.dispose()
  })

  it('records disabled and repository failures as terminal outcomes', async () => {
    const disabled = createPresenter({ enabled: false })
    await expect(disabled.presenter.recall('agent', 'redis')).resolves.toEqual([])
    expect(
      disabled.presenter.getHealth('agent').runtime.agent.retrieval.recall.outcomeCounts.disabled
    ).toBe(1)
    await disabled.presenter.dispose()

    const failing = createPresenter({ embedding: false })
    vi.spyOn(failing.repository, 'searchWithStrategy').mockImplementation(() => {
      throw new Error('storage failure')
    })
    await expect(failing.presenter.recall('agent', 'redis')).rejects.toThrow('storage failure')
    const recall = failing.presenter.getHealth('agent').runtime.agent.retrieval.recall
    expect(recall.outcomeCounts.failed).toBe(1)
    expect(recall.degradationCounts.storeError).toBe(1)
    await failing.presenter.dispose()
  })

  it('records a vector query timeout while returning FTS results for the turn', async () => {
    vi.useFakeTimers()
    try {
      const { presenter, store } = createPresenter()
      const [memoryId] = presenter.writeMemoriesSync(
        [{ kind: 'semantic', content: 'redis setup' }],
        { agentId: 'agent' }
      )
      await presenter.processPendingEmbeddings('agent')
      const query = vi.spyOn(store, 'query').mockImplementation(() => new Promise(() => undefined))

      const recall = presenter.recall('agent', 'redis')
      await vi.advanceTimersByTimeAsync(2_000)

      await expect(recall).resolves.toEqual([expect.objectContaining({ id: memoryId })])
      expect(
        presenter.getHealth('agent').runtime.agent.retrieval.recall.degradationCounts.storeTimeout
      ).toBe(1)
      await expect(presenter.recall('agent', 'redis')).resolves.toEqual([
        expect.objectContaining({ id: memoryId })
      ])
      expect(query).toHaveBeenCalledTimes(1)
      expect(presenter.getHealth('agent').runtime.process.vector.warmupFailed).toBe(0)
      await presenter.dispose()
    } finally {
      vi.useRealTimers()
    }
  })

  it('records batch vector timeouts as storeTimeout degradation', async () => {
    const repository = createFakeRepository()
    repository.insert({
      id: 'existing',
      agentId: 'agent',
      kind: 'semantic',
      content: 'redis setup',
      status: 'fts_only'
    })
    const embedding = { providerId: 'p', modelId: 'm' }
    const policy = {
      resolveAgentConfig: () =>
        ({ memoryEnabled: true, memoryEmbedding: embedding }) as DeepChatAgentConfig
    }
    const ctx = new MemoryRuntimeContext({
      policy,
      providerControl: { abortAgent: vi.fn(), abortAll: vi.fn() }
    })
    const recordRecall = vi.fn()
    const getEmbeddings = vi.fn(async () => [[1, 2, 3, 4]])
    const clearReady = vi.fn()
    const service = new RetrievalService({
      ctx,
      repository,
      policy,
      embeddingGateway: {
        getEmbeddings,
        getDimensions: async () => ({ data: { dimensions: 4, normalized: false } })
      },
      vectorStore: {
        getRecallHealth: () => 'available',
        hasReadyCertificate: () => true,
        query: async () => [],
        queryBatch: async () => {
          throw new VectorStoreQueryTimeoutError('agent', 2_000)
        },
        markReady: () => undefined,
        clearReady
      },
      workingMemory: {
        readWorkingMemory: () => null,
        flushWorkingMemoryIfDirty: () => undefined,
        scheduleWorkingRefresh: () => undefined
      },
      warmVectorStore: async () => undefined,
      warmEmbeddingConnection: () => undefined,
      reindexEmbeddings: async () => undefined,
      backfillEmbeddings: async () => undefined,
      isReindexing: () => false,
      deletePrunableVectorsForMemoryIds: async () => [],
      getActiveSuppressionTopics: () => [],
      diagnostics: { recordRecall }
    })

    const candidates = [
      {
        kind: 'semantic' as const,
        category: null,
        content: 'redis',
        importance: 0.5,
        temporal: ATEMPORAL_MEMORY_METADATA
      }
    ]
    await expect(
      service.retrieveForDecisions('agent', candidates, Date.now())
    ).resolves.toHaveLength(1)
    expect(getEmbeddings).toHaveBeenCalledOnce()
    expect(clearReady).toHaveBeenCalledExactlyOnceWith('agent')
    expect(recordRecall).toHaveBeenCalledWith(
      'agent',
      expect.objectContaining({ degradations: expect.arrayContaining(['storeTimeout']) })
    )

    getEmbeddings.mockClear()
    recordRecall.mockClear()
    await expect(
      service.retrieveForDecisions('agent', candidates, Date.now(), [
        {
          vector: [1, 2, 3, 4],
          providerId: 'p',
          modelId: 'm',
          dimensions: 4
        }
      ])
    ).resolves.toHaveLength(1)
    expect(getEmbeddings).not.toHaveBeenCalled()
    expect(recordRecall).toHaveBeenCalledWith(
      'agent',
      expect.objectContaining({ degradations: expect.arrayContaining(['storeTimeout']) })
    )
  })
})
