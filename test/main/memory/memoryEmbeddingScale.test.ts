import { afterEach, describe, expect, it, vi } from 'vitest'

import { MemoryService as BaseMemoryService } from '@/memory'
import type { IMemoryVectorStore } from '@/memory/types'
import { VECTOR_STORE_SOFT_CAP } from '@/memory/runtimeConstants'
import {
  createFakeRepository,
  enabledConfig,
  FakeDirectiveRepository,
  FakeVectorStore,
  textToVector,
  type FakeRepository
} from './support/memoryFakes'

class MemoryService extends BaseMemoryService {
  constructor(deps: ConstructorParameters<typeof BaseMemoryService>[0]) {
    super({
      directiveRepository: new FakeDirectiveRepository(),
      executeWithRateLimit: vi.fn(async () => undefined),
      ...deps
    })
  }
}

interface EmbeddingScaleTestSeams {
  embedding: {
    warmEmbeddingConnection(
      agentId: string,
      embedding: { providerId: string; modelId: string }
    ): void
  }
  vectorStore: {
    noteEmbeddingConfig(
      agentId: string,
      embedding: { providerId: string; modelId: string } | null
    ): void
    withStoreLease<T>(
      agentId: string,
      embedding: { providerId: string; modelId: string },
      dimensions: number,
      task: (store: IMemoryVectorStore, generation: number) => Promise<T>
    ): Promise<T>
    markReady(
      agentId: string,
      embedding: { providerId: string; modelId: string },
      dimensions: number
    ): void
    hasReadyCertificate(
      agentId: string,
      embedding: { providerId: string; modelId: string }
    ): boolean
  }
}

function internals(presenter: MemoryService): EmbeddingScaleTestSeams {
  return presenter as unknown as EmbeddingScaleTestSeams
}

function makeScalePresenter(options: {
  repository?: FakeRepository
  getEmbeddings?: (providerId: string, modelId: string, texts: string[]) => Promise<number[][]>
  createVectorStore?: (
    agentId: string,
    embedding: { providerId: string; modelId: string },
    dimensions: number
  ) => Promise<IMemoryVectorStore>
}) {
  const repository = options.repository ?? createFakeRepository()
  const store = new FakeVectorStore()
  const presenter = new MemoryService({
    repository,
    resolveAgentConfig: () => enabledConfig,
    getEmbeddings:
      options.getEmbeddings ??
      (async (_providerId, _modelId, texts) => texts.map((text) => textToVector(text))),
    createVectorStore: options.createVectorStore ?? (async () => store),
    resetVectorStore: async () => undefined
  })
  return { presenter, repository, store }
}

afterEach(() => {
  vi.useRealTimers()
  vi.restoreAllMocks()
})

describe('embedding persistence scale contract', () => {
  it('shares one dirty drain promise and batches malformed vector failures', async () => {
    const repository = createFakeRepository()
    for (const id of ['valid', 'invalid']) {
      repository.insert({
        id,
        agentId: 'a',
        kind: 'semantic',
        content: id,
        status: 'pending_embedding'
      })
    }
    let release!: () => void
    let resolveStarted!: () => void
    const providerStarted = new Promise<void>((resolve) => {
      resolveStarted = resolve
    })
    const getEmbeddings = vi.fn(
      async () =>
        new Promise<number[][]>((resolve) => {
          release = () =>
            resolve([
              [1, 2],
              [Number.NaN, 2]
            ])
          resolveStarted()
        })
    )
    const { presenter, store } = makeScalePresenter({ repository, getEmbeddings })
    const markReady = vi.spyOn(repository, 'markPendingEmbeddingsReady')
    const markError = vi.spyOn(repository, 'markPendingEmbeddingsError')
    const upsert = vi.spyOn(store, 'upsert')

    const first = presenter.processPendingEmbeddings('a')
    await providerStarted
    const second = presenter.processPendingEmbeddings('a')
    expect(second).toBe(first)
    release()
    await Promise.all([first, second])

    expect(getEmbeddings).toHaveBeenCalledTimes(1)
    expect(upsert).toHaveBeenCalledTimes(1)
    expect(markReady).toHaveBeenCalledTimes(1)
    expect(markReady.mock.calls[0][1].map((update) => update.id)).toEqual(['valid'])
    expect(markError).toHaveBeenCalledTimes(1)
    expect(markError.mock.calls[0][1]).toEqual([{ id: 'invalid', expectedRevision: 1 }])
    await presenter.dispose()
  })
})

describe('embedding warm and vector resource bounds', () => {
  it('evicts the least recently used store while retaining its ready certificate', async () => {
    vi.useFakeTimers()
    const repository = createFakeRepository()
    const stores = new Map<string, FakeVectorStore[]>()
    const { presenter } = makeScalePresenter({
      repository,
      createVectorStore: async (agentId) => {
        const store = new FakeVectorStore()
        const versions = stores.get(agentId) ?? []
        versions.push(store)
        stores.set(agentId, versions)
        return store
      }
    })
    const vectorStore = internals(presenter).vectorStore
    const baseTime = 1_000_000

    for (let index = 0; index <= VECTOR_STORE_SOFT_CAP; index += 1) {
      vi.setSystemTime(baseTime + index)
      const agentId = `agent-${index}`
      repository.insert({
        id: `memory-${index}`,
        agentId,
        kind: 'semantic',
        content: `memory ${index}`,
        status: 'pending_embedding'
      })
      await presenter.processPendingEmbeddings(agentId)
    }
    await vi.advanceTimersByTimeAsync(0)

    expect(presenter.getHealth('agent-0').runtime.process.vector.openStores).toBe(
      VECTOR_STORE_SOFT_CAP
    )
    expect(stores.get('agent-0')?.[0].closeCount).toBe(1)

    vi.setSystemTime(baseTime + VECTOR_STORE_SOFT_CAP + 1)
    await presenter.recall('agent-0', 'memory 0')
    expect(stores.get('agent-0')).toHaveLength(2)
    expect(vectorStore.hasReadyCertificate('agent-0', enabledConfig.memoryEmbedding!)).toBe(true)
    await presenter.dispose()
  })

  it('skips an active lease and evicts the next idle store when over capacity', async () => {
    vi.useFakeTimers()
    const repository = createFakeRepository()
    const stores = new Map<string, FakeVectorStore>()
    let blockOldestQuery = false
    let releaseOldestQuery!: () => void
    let resolveQueryStarted!: () => void
    const queryStarted = new Promise<void>((resolve) => {
      resolveQueryStarted = resolve
    })
    const { presenter } = makeScalePresenter({
      repository,
      createVectorStore: async (agentId) => {
        const store = new FakeVectorStore()
        if (agentId === 'agent-0') {
          vi.spyOn(store, 'query').mockImplementation(async (embedding, options) => {
            if (!blockOldestQuery) {
              return FakeVectorStore.prototype.query.call(store, embedding, options)
            }
            resolveQueryStarted()
            return new Promise((resolve) => {
              releaseOldestQuery = () => resolve([])
            })
          })
        }
        stores.set(agentId, store)
        return store
      }
    })
    const vectorStore = internals(presenter).vectorStore
    const baseTime = 2_000_000

    for (let index = 0; index <= VECTOR_STORE_SOFT_CAP; index += 1) {
      vi.setSystemTime(baseTime + index)
      const agentId = `agent-${index}`
      repository.insert({
        id: `memory-${index}`,
        agentId,
        kind: 'semantic',
        content: `memory ${index}`,
        status: 'pending_embedding'
      })
      await presenter.processPendingEmbeddings(agentId)
    }

    vi.setSystemTime(baseTime)
    blockOldestQuery = true
    const recall = presenter.recall('agent-0', 'memory 0')
    await queryStarted

    await vi.advanceTimersByTimeAsync(0)

    expect(presenter.getHealth('agent-0').runtime.process.vector.openStores).toBe(
      VECTOR_STORE_SOFT_CAP
    )
    expect(stores.get('agent-0')?.closeCount).toBe(0)
    expect(stores.get('agent-1')?.closeCount).toBe(1)

    releaseOldestQuery()
    await recall
    await presenter.dispose()
  })
})
