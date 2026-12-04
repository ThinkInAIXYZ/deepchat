import { describe, expect, it, vi } from 'vitest'

import { MemoryService } from '@/memory'
import {
  createFakeRepository,
  FakeDirectiveRepository,
  FakeVectorStore
} from './support/memoryFakes'

describe('EmbeddingPipeline diagnostics', () => {
  it('records recoverable vector warmup outcomes as deferred', async () => {
    const repository = createFakeRepository()
    const presenter = new MemoryService({
      repository,
      directiveRepository: new FakeDirectiveRepository(),
      executeWithRateLimit: vi.fn(async () => undefined),
      resolveAgentConfig: () => ({
        memoryEnabled: true,
        memoryEmbedding: { providerId: 'p', modelId: 'm' }
      }),
      getEmbeddings: async () => [[1, 2, 3, 4]],
      getDimensions: async () => ({ data: { dimensions: 4, normalized: false } }),
      createVectorStore: async () => {
        const store = new FakeVectorStore()
        store.isUsable = () => false
        return store
      },
      resetVectorStore: async () => undefined
    })

    await presenter.recall('agent', 'cold vector')
    await vi.waitFor(() => {
      expect(presenter.getHealth('agent').runtime.process.vector.warmupDeferred).toBeGreaterThan(0)
    })
    expect(presenter.getHealth('agent').runtime.process.vector.warmupFailed).toBe(0)
    await presenter.dispose()
  })
})
