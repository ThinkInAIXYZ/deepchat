import { describe, expect, it, vi } from 'vitest'

import { isSafeAgentId } from '@/memory'
import { buildMemoryProvenanceKey } from '@/memory/core/scoring'
import {
  RECALL_QUERY_EMBEDDING_BREAKER_COOLDOWN_MS,
  RECALL_QUERY_EMBEDDING_TIMEOUT_MAX_MS,
  RECALL_QUERY_EMBEDDING_TIMEOUT_MS,
  WARM_DIMENSION_FAILURE_COOLDOWN_MS
} from '@/memory/runtimeConstants'
import { createEmptyMemoryHealth } from '@shared/contracts/routes'
import {
  FakeVectorStore,
  createFakeRepository,
  enabledConfig,
  makePresenter,
  textToVector
} from './support/memoryFakes'
import { DAY } from './serviceTestSupport'

import {
  MemoryService,
  embeddingDimensions,
  flushMicrotasks,
  memoryRuntimeForTests,
  waitForMemoryCondition
} from './serviceTestSupport'

describe('MemoryService management', () => {
  it('keeps claims fenced when durable clear progress disappears prematurely', async () => {
    const repo = createFakeRepository()
    repo.insert({
      id: 'guarded-claim',
      agentId: 'a',
      kind: 'semantic',
      content: 'must remain fenced'
    })
    const processBatch = vi.spyOn(repo, 'processMemoryClearBatch').mockReturnValueOnce(null)
    const { presenter } = makePresenter(enabledConfig, repo)

    await expect(presenter.clearMemories('a')).rejects.toThrow(
      'clear job disappeared with 1 authoritative rows remaining'
    )
    expect(presenter.getStatus('a').total).toBe(0)
    expect(
      presenter.writeMemoriesSync([{ kind: 'semantic', content: 'must stay blocked' }], {
        agentId: 'a'
      })
    ).toEqual([])

    processBatch.mockRestore()
    await expect(presenter.clearMemories('a')).resolves.toBe(1)
    expect(repo.countByAgent('a')).toBe(0)
  })

  it('rejects a stale sidecar hit when the authoritative row is pending embedding', async () => {
    const { presenter, repo, store } = makePresenter(enabledConfig)
    const [memoryId] = presenter.writeMemoriesSync(
      [{ kind: 'semantic', content: 'redis obsolete wording' }],
      { agentId: 'a' }
    )
    await presenter.processPendingEmbeddings('a')
    expect(store.vectors.has(memoryId)).toBe(true)

    const current = repo.getById(memoryId)!
    expect(
      repo.updateUserContentAndInvalidateEmbedding({
        agentId: 'a',
        id: memoryId,
        expectedRevision: current.decision_revision,
        content: 'completely unrelated replacement',
        provenanceKey: buildMemoryProvenanceKey(
          'a',
          'semantic',
          'completely unrelated replacement'
        ),
        at: Date.now()
      })
    ).toEqual({ action: 'updated' })
    expect(repo.getById(memoryId)?.status).toBe('pending_embedding')

    const recalled = await presenter.recall('a', 'redis obsolete wording')
    expect(recalled.map((item) => item.id)).not.toContain(memoryId)
  })

  it('opens after repeated query deadlines and recovers through one half-open probe', async () => {
    vi.useFakeTimers()
    try {
      const repo = createFakeRepository()
      const store = new FakeVectorStore()
      let queryMode: 'healthy' | 'timeout' | 'probe' = 'healthy'
      let queryEmbeddingCalls = 0
      let resolveProbe: ((vectors: number[][]) => void) | null = null
      const getEmbeddings = vi.fn(
        (_p: string, _m: string, texts: string[], signal?: AbortSignal) => {
          if (queryMode !== 'healthy' && texts[0] !== 'memory warmup') {
            queryEmbeddingCalls += 1
            if (queryMode === 'probe') {
              return new Promise<number[][]>((resolve) => {
                resolveProbe = resolve
              })
            }
            return new Promise<number[][]>((_resolve, reject) => {
              signal?.addEventListener(
                'abort',
                () => reject(Object.assign(new Error('cancelled'), { name: 'AbortError' })),
                { once: true }
              )
            })
          }
          return Promise.resolve(texts.map((text) => textToVector(text)))
        }
      )
      const presenter = new MemoryService({
        repository: repo,
        resolveAgentConfig: () => enabledConfig,
        getEmbeddings,
        getDimensions: embeddingDimensions,
        createVectorStore: async () => store,
        resetVectorStore: async () => undefined
      })
      const [memoryId] = presenter.writeMemoriesSync(
        [{ kind: 'semantic', content: 'redis setup' }],
        { agentId: 'a' }
      )
      await presenter.processPendingEmbeddings('a')

      queryMode = 'timeout'
      const first = presenter.recall('a', 'redis setup')
      await vi.advanceTimersByTimeAsync(RECALL_QUERY_EMBEDDING_TIMEOUT_MS + 1)
      expect((await first).map((item) => item.id)).toEqual([memoryId])
      expect(queryEmbeddingCalls).toBe(1)

      // A deadline miss relaxes the next attempt to the ceiling once, so the second recall is
      // still waiting on the provider after the floor has passed.
      let secondSettled = false
      const second = presenter.recall('a', 'redis setup').then((items) => {
        secondSettled = true
        return items
      })
      await vi.advanceTimersByTimeAsync(RECALL_QUERY_EMBEDDING_TIMEOUT_MS + 1)
      expect(secondSettled).toBe(false)
      await vi.advanceTimersByTimeAsync(
        RECALL_QUERY_EMBEDDING_TIMEOUT_MAX_MS - RECALL_QUERY_EMBEDDING_TIMEOUT_MS
      )

      expect((await second).map((item) => item.id)).toEqual([memoryId])
      expect(queryEmbeddingCalls).toBe(2)

      await expect(presenter.recall('a', 'redis setup')).resolves.toEqual([
        expect.objectContaining({ id: memoryId, sources: { fts: true } })
      ])
      expect(queryEmbeddingCalls).toBe(2)
      expect(presenter.getHealth('a').runtime.agent.queryEmbeddingCircuit).toEqual({
        state: 'open',
        failures: 2,
        openCount: 1,
        skipped: 1
      })
      const degradationCounts =
        presenter.getHealth('a').runtime.agent.retrieval.recall.degradationCounts
      expect(degradationCounts.embeddingCircuitOpen).toBe(1)
      expect(degradationCounts.embeddingTimeout).toBe(2)
      expect(degradationCounts.embeddingError).toBe(0)

      await vi.advanceTimersByTimeAsync(RECALL_QUERY_EMBEDDING_BREAKER_COOLDOWN_MS)
      const failedProbe = presenter.recall('a', 'redis setup')
      expect(presenter.getHealth('a').runtime.agent.queryEmbeddingCircuit.state).toBe('halfOpen')
      await expect(presenter.recall('a', 'redis setup')).resolves.toEqual([
        expect.objectContaining({ id: memoryId, sources: { fts: true } })
      ])
      await vi.advanceTimersByTimeAsync(RECALL_QUERY_EMBEDDING_TIMEOUT_MAX_MS + 1)
      await expect(failedProbe).resolves.toEqual([
        expect.objectContaining({ id: memoryId, sources: { fts: true } })
      ])
      expect(queryEmbeddingCalls).toBe(3)
      expect(presenter.getHealth('a').runtime.agent.queryEmbeddingCircuit).toEqual({
        state: 'open',
        failures: 3,
        openCount: 2,
        skipped: 2
      })

      await vi.advanceTimersByTimeAsync(RECALL_QUERY_EMBEDDING_BREAKER_COOLDOWN_MS - 100)
      await expect(presenter.recall('a', 'redis setup')).resolves.toEqual([
        expect.objectContaining({ id: memoryId, sources: { fts: true } })
      ])
      expect(queryEmbeddingCalls).toBe(3)
      await vi.advanceTimersByTimeAsync(100)

      queryMode = 'probe'
      resolveProbe = null
      const probeController = new AbortController()
      const cancelledProbe = presenter.buildInjection('a', 'redis setup', {
        signal: probeController.signal
      })
      await flushMicrotasks(10)
      expect(resolveProbe).not.toBeNull()
      expect(presenter.getHealth('a').runtime.agent.queryEmbeddingCircuit.state).toBe('halfOpen')
      probeController.abort()
      resolveProbe?.([textToVector('redis setup')])
      await expect(cancelledProbe).rejects.toMatchObject({ name: 'AbortError' })
      expect(presenter.getHealth('a').runtime.agent.queryEmbeddingCircuit).toEqual({
        state: 'open',
        failures: 3,
        openCount: 2,
        skipped: 3
      })

      resolveProbe = null
      const recovery = presenter.recall('a', 'redis setup')
      await flushMicrotasks(10)
      expect(resolveProbe).not.toBeNull()
      expect(presenter.getHealth('a').runtime.agent.queryEmbeddingCircuit.state).toBe('halfOpen')
      expect(queryEmbeddingCalls).toBe(5)
      await expect(presenter.recall('a', 'redis setup')).resolves.toEqual([
        expect.objectContaining({ id: memoryId, sources: { fts: true } })
      ])

      resolveProbe?.([textToVector('redis setup')])
      await expect(recovery).resolves.toEqual([
        expect.objectContaining({ id: memoryId, sources: { vec: true, fts: true } })
      ])
      expect(presenter.getHealth('a').runtime.agent.queryEmbeddingCircuit).toEqual({
        state: 'closed',
        failures: 3,
        openCount: 2,
        skipped: 4
      })

      queryMode = 'healthy'
      await expect(presenter.recall('a', 'redis setup')).resolves.toEqual([
        expect.objectContaining({ id: memoryId, sources: { vec: true, fts: true } })
      ])
    } finally {
      vi.useRealTimers()
    }
  })

  it('isolates circuits by Agent and clears stale state on model changes and cleanup', async () => {
    const repo = createFakeRepository()
    const modelByAgent = new Map([
      ['a', 'm'],
      ['b', 'm']
    ])
    let failQueries = false
    const getEmbeddings = vi.fn(async (_p: string, _m: string, texts: string[]) => {
      if (failQueries) throw new Error('transport unavailable')
      return texts.map((text) => textToVector(text))
    })
    const presenter = new MemoryService({
      repository: repo,
      resolveAgentConfig: (agentId) => ({
        memoryEnabled: true,
        memoryEmbedding: { providerId: 'p', modelId: modelByAgent.get(agentId) ?? 'm' }
      }),
      getEmbeddings,
      getDimensions: embeddingDimensions,
      createVectorStore: async () => new FakeVectorStore(),
      resetVectorStore: async () => undefined
    })
    const [memoryA] = presenter.writeMemoriesSync([{ kind: 'semantic', content: 'redis alpha' }], {
      agentId: 'a'
    })
    const [memoryB] = presenter.writeMemoriesSync([{ kind: 'semantic', content: 'redis beta' }], {
      agentId: 'b'
    })
    await presenter.processPendingEmbeddings('a')
    await presenter.processPendingEmbeddings('b')

    failQueries = true
    await presenter.recall('a', 'redis alpha')
    await presenter.recall('a', 'redis alpha')
    expect(presenter.getHealth('a').runtime.agent.queryEmbeddingCircuit.state).toBe('open')

    const diagnostics = memoryRuntimeForTests(presenter).diagnosticsCollector
    for (let index = 0; index < 64; index += 1) {
      diagnostics.recordRecall(`diagnostic-${index}`, {
        purpose: 'recall',
        latencyMs: { total: 1 },
        ftsCandidates: 0,
        vectorCandidates: 0,
        selected: 0,
        outcome: 'completed',
        degradations: []
      })
    }
    expect(presenter.getHealth('a').runtime.agent.queryEmbeddingCircuit).toEqual({
      state: 'open',
      failures: 0,
      openCount: 0,
      skipped: 0
    })
    await presenter.recall('a', 'redis alpha')
    expect(presenter.getHealth('a').runtime.agent.queryEmbeddingCircuit).toEqual({
      state: 'open',
      failures: 0,
      openCount: 0,
      skipped: 1
    })

    failQueries = false
    await expect(presenter.recall('b', 'redis beta')).resolves.toEqual([
      expect.objectContaining({ id: memoryB, sources: { vec: true, fts: true } })
    ])
    expect(presenter.getHealth('b').runtime.agent.queryEmbeddingCircuit.state).toBe('closed')

    modelByAgent.set('a', 'm2')
    presenter.onAgentMemoryMaintenanceConfigChanged('a')
    expect(presenter.getHealth('a').runtime.agent.queryEmbeddingCircuit).toEqual({
      state: 'closed',
      failures: 0,
      openCount: 0,
      skipped: 0
    })

    failQueries = true
    await presenter.recall('b', 'redis beta')
    await presenter.recall('b', 'redis beta')
    expect(presenter.getHealth('b').runtime.agent.queryEmbeddingCircuit.state).toBe('open')
    await presenter.cleanupDeletedAgentResources('b')
    expect(presenter.getHealth('b').runtime.agent.queryEmbeddingCircuit).toEqual({
      state: 'closed',
      failures: 0,
      openCount: 0,
      skipped: 0
    })
    expect(repo.getById(memoryA)).toBeDefined()
    await presenter.dispose()
  })

  it('settles shared query health from the live consumer when another consumer cancels', async () => {
    const repo = createFakeRepository()
    const store = new FakeVectorStore()
    let resolveQuery: ((vectors: number[][]) => void) | null = null
    const getEmbeddings = vi.fn((_p: string, _m: string, texts: string[]) => {
      if (texts[0] === 'redis') {
        return new Promise<number[][]>((resolve) => {
          resolveQuery = resolve
        })
      }
      return Promise.resolve(texts.map((text) => textToVector(text)))
    })
    const presenter = new MemoryService({
      repository: repo,
      resolveAgentConfig: () => enabledConfig,
      getEmbeddings,
      getDimensions: embeddingDimensions,
      createVectorStore: async () => store,
      resetVectorStore: async () => undefined
    })
    presenter.writeMemoriesSync([{ kind: 'semantic', content: 'redis setup' }], { agentId: 'a' })
    await presenter.processPendingEmbeddings('a')
    getEmbeddings.mockClear()

    const controller = new AbortController()
    const cancelled = presenter.buildInjection('a', 'redis', { signal: controller.signal })
    const live = presenter.buildInjection('a', 'redis')
    await flushMicrotasks(10)
    expect(getEmbeddings).toHaveBeenCalledTimes(1)
    controller.abort()
    resolveQuery?.([textToVector('redis')])

    await expect(cancelled).rejects.toMatchObject({ name: 'AbortError' })
    await expect(live).resolves.toMatchObject({
      payload: { memories: [expect.objectContaining({ content: 'redis setup' })] }
    })
    expect(presenter.getHealth('a').runtime.agent.queryEmbeddingCircuit).toEqual({
      state: 'closed',
      failures: 0,
      openCount: 0,
      skipped: 0
    })
    await presenter.dispose()
  })

  it('allows two distinct query embeddings and skips only the third fresh query', async () => {
    const repo = createFakeRepository()
    const store = new FakeVectorStore()
    const pendingQueryEmbeddings: Array<(vectors: number[][]) => void> = []
    let blockQueryEmbedding = false
    let queryEmbeddingCalls = 0
    const getEmbeddings = vi.fn((_p: string, _m: string, texts: string[]) => {
      if (blockQueryEmbedding && texts[0] !== 'memory warmup') {
        queryEmbeddingCalls += 1
        return new Promise<number[][]>((resolve) => pendingQueryEmbeddings.push(resolve))
      }
      return Promise.resolve(texts.map((text) => textToVector(text)))
    })
    const presenter = new MemoryService({
      repository: repo,
      resolveAgentConfig: () => enabledConfig,
      getEmbeddings,
      getDimensions: embeddingDimensions,
      createVectorStore: async () => store,
      resetVectorStore: async () => undefined
    })
    const [memoryId] = presenter.writeMemoriesSync(
      [{ kind: 'semantic', content: 'redis vue setup' }],
      { agentId: 'a' }
    )
    await presenter.processPendingEmbeddings('a')

    blockQueryEmbedding = true
    const first = presenter.recall('a', 'redis setup')
    const second = presenter.recall('a', 'vue setup')
    await waitForMemoryCondition(() => pendingQueryEmbeddings.length === 2)
    const third = await presenter.recall('a', 'setup')
    pendingQueryEmbeddings[0]([textToVector('redis setup')])
    pendingQueryEmbeddings[1]([textToVector('vue setup')])

    const [firstHits, secondHits] = await Promise.all([first, second])
    expect(firstHits.find((item) => item.id === memoryId)?.sources?.vec).toBe(true)
    expect(secondHits.find((item) => item.id === memoryId)?.sources?.vec).toBe(true)
    expect(third.find((item) => item.id === memoryId)?.sources?.vec).not.toBe(true)
    expect(third.map((item) => item.id)).toEqual([memoryId])
    expect(queryEmbeddingCalls).toBe(2)
  })

  it('replaces stale query embedding in-flight entries without late-settle deletion', async () => {
    vi.useFakeTimers()
    try {
      const repo = createFakeRepository()
      const store = new FakeVectorStore()
      let blockQueryEmbedding = false
      let queryEmbeddingCalls = 0
      const pendingQueryEmbeddings: Array<(vectors: number[][]) => void> = []
      const getEmbeddings = vi.fn((_p: string, _m: string, texts: string[]) => {
        if (blockQueryEmbedding && texts[0] !== 'memory warmup') {
          queryEmbeddingCalls += 1
          return new Promise<number[][]>((resolve) => pendingQueryEmbeddings.push(resolve))
        }
        return Promise.resolve(texts.map((text) => textToVector(text)))
      })
      const presenter = new MemoryService({
        repository: repo,
        resolveAgentConfig: () => enabledConfig,
        getEmbeddings,
        getDimensions: embeddingDimensions,
        createVectorStore: async () => store,
        resetVectorStore: async () => undefined
      })
      const [memoryId] = presenter.writeMemoriesSync(
        [{ kind: 'semantic', content: 'redis setup' }],
        { agentId: 'a' }
      )
      await presenter.processPendingEmbeddings('a')

      blockQueryEmbedding = true
      const first = presenter.recall('a', 'redis setup')
      await vi.advanceTimersByTimeAsync(RECALL_QUERY_EMBEDDING_TIMEOUT_MS + 1)
      expect((await first).map((item) => item.id)).toEqual([memoryId])
      expect(queryEmbeddingCalls).toBe(1)

      // Every attempt after a miss runs at the ceiling until one succeeds inside its deadline.
      await vi.advanceTimersByTimeAsync(30_001)
      const second = presenter.recall('a', 'redis setup')
      await vi.advanceTimersByTimeAsync(RECALL_QUERY_EMBEDDING_TIMEOUT_MAX_MS + 1)
      expect((await second).map((item) => item.id)).toEqual([memoryId])
      expect(queryEmbeddingCalls).toBe(2)

      pendingQueryEmbeddings[0]?.([textToVector('redis setup')])
      await flushMicrotasks()
      const third = presenter.recall('a', 'redis setup')
      await vi.advanceTimersByTimeAsync(RECALL_QUERY_EMBEDDING_TIMEOUT_MAX_MS + 1)
      expect((await third).map((item) => item.id)).toEqual([memoryId])
      expect(queryEmbeddingCalls).toBe(3)
    } finally {
      vi.useRealTimers()
    }
  })

  it('cools down repeated getDimensions failures while keeping cold recall on FTS', async () => {
    const repo = createFakeRepository()
    const getDimensions = vi.fn(async () => {
      throw new Error('dimensions down')
    })
    const createVectorStore = vi.fn(async () => new FakeVectorStore())
    const presenter = new MemoryService({
      repository: repo,
      resolveAgentConfig: () => enabledConfig,
      getEmbeddings: async (_p, _m, texts) => texts.map((text) => textToVector(text)),
      getDimensions,
      generateText: async () => '',
      createVectorStore,
      resetVectorStore: async () => undefined
    })
    repo.insert({
      id: 'm1',
      agentId: 'a',
      kind: 'semantic',
      content: 'redis fact',
      status: 'fts_only'
    })

    expect((await presenter.recall('a', 'redis')).map((item) => item.id)).toContain('m1')
    await waitForMemoryCondition(
      () => getDimensions.mock.calls.length === 1,
      'first dimension failure did not settle'
    )
    await new Promise((resolve) => setTimeout(resolve, 0))

    expect((await presenter.recall('a', 'redis')).map((item) => item.id)).toContain('m1')
    await flushMicrotasks()
    expect(getDimensions).toHaveBeenCalledTimes(1)
    expect(createVectorStore).not.toHaveBeenCalled()

    await new Promise((resolve) => setTimeout(resolve, 0))
    const retryAt = Date.now() + WARM_DIMENSION_FAILURE_COOLDOWN_MS + 1
    vi.spyOn(Date, 'now').mockReturnValue(retryAt)
    await presenter.recall('a', 'redis')
    await waitForMemoryCondition(
      () => getDimensions.mock.calls.length === 2,
      'dimension retry did not run after cooldown'
    )
  })

  it('deleteMemory only deletes owned memory', async () => {
    const { presenter, repo } = makePresenter(enabledConfig)
    const ids = presenter.writeMemoriesSync([{ kind: 'semantic', content: 'redis' }], {
      agentId: 'a'
    })
    expect(await presenter.deleteMemory('other-agent', ids[0])).toEqual({
      action: 'rejected',
      reason: 'not-found'
    })
    expect(await presenter.deleteMemory('a', ids[0])).toEqual({ action: 'applied' })
    expect(repo.countByAgent('a')).toBe(0)
  })

  it('forgetMemory archives owned memory and restore re-enables recall', async () => {
    const { presenter, repo, store } = makePresenter(enabledConfig)
    const ids = presenter.writeMemoriesSync([{ kind: 'semantic', content: 'redis cache' }], {
      agentId: 'a'
    })
    await presenter.processPendingEmbeddings('a')
    expect((await presenter.recall('a', 'redis')).map((item) => item.id)).toContain(ids[0])

    expect(await presenter.forgetMemory('other-agent', ids[0])).toEqual({
      action: 'rejected',
      reason: 'not-found'
    })
    expect(repo.getById(ids[0])?.status).toBe('embedded')
    expect(await presenter.forgetMemory('a', ids[0])).toEqual({ action: 'applied' })
    expect(repo.tombstones.size).toBe(0)
    expect(repo.getById(ids[0])?.status).toBe('archived')
    expect(repo.rows.has(ids[0])).toBe(true)
    expect(store.vectors.has(ids[0])).toBe(true)
    expect((await presenter.recall('a', 'redis')).map((item) => item.id)).not.toContain(ids[0])

    expect(presenter.restoreMemory('a', ids[0])).toEqual({ action: 'applied' })
    await presenter.processPendingEmbeddings('a')
    expect(repo.getById(ids[0])?.status).toBe('embedded')
    expect((await presenter.recall('a', 'redis')).map((item) => item.id)).toContain(ids[0])
  })

  it('keeps source-span lookups inside management visibility', () => {
    const { presenter, repo } = makePresenter(enabledConfig)
    const ids = presenter.writeMemoriesSync(
      [
        { kind: 'semantic', content: 'active source' },
        { kind: 'semantic', content: 'archived source' },
        { kind: 'semantic', content: 'superseded source' },
        { kind: 'semantic', content: 'conflicted source' }
      ],
      { agentId: 'a' }
    )
    repo.seedArchived(ids[1])
    repo.seedSupersededBy(ids[2], ids[0])
    repo.seedLegacyStatus(ids[3], 'conflicted')
    repo.insert({
      id: 'persona-source',
      agentId: 'a',
      kind: 'persona',
      content: 'hidden persona',
      status: 'fts_only'
    })

    expect(
      presenter
        .getManagementVisibleByIds('a', [ids[2], ids[1], ids[3], 'persona-source', ids[0]])
        .map((row) => row.id)
    ).toEqual([ids[1], ids[0]])
  })

  it('archiveUserMemory soft-archives owned memory and writes content-free user audit', async () => {
    const { presenter, repo, auditRepo } = makePresenter(enabledConfig)
    const [id] = presenter.writeMemoriesSync([{ kind: 'semantic', content: 'redis cache' }], {
      agentId: 'a'
    })

    await expect(presenter.archiveUserMemory('other-agent', id)).resolves.toEqual({
      action: 'rejected',
      reason: 'not-found'
    })
    await expect(presenter.archiveUserMemory('a', id)).resolves.toEqual({ action: 'applied' })

    expect(repo.getById(id)?.status).toBe('archived')
    const [firstAudit] = auditRepo.listByAgent('a', {
      eventType: 'memory/archive',
      actorType: 'user'
    })
    expect(firstAudit).toMatchObject({
      event_type: 'memory/archive',
      actor_type: 'user',
      status: 'completed',
      reason: null
    })
    expect(JSON.parse(firstAudit.input_refs_json)).toEqual({ memoryId: id })
    expect(JSON.parse(firstAudit.output_refs_json)).toEqual({ action: 'archived', memoryId: id })
    expect(firstAudit.input_refs_json).not.toContain('redis cache')
    expect(firstAudit.output_refs_json).not.toContain('redis cache')

    await expect(presenter.archiveUserMemory('a', id)).resolves.toEqual({ action: 'applied' })
    const archiveAudits = auditRepo.listByAgent('a', {
      eventType: 'memory/archive',
      actorType: 'user'
    })
    expect(archiveAudits).toHaveLength(2)
    expect(archiveAudits.some((audit) => audit.reason === 'already_archived')).toBe(true)
    expect(presenter.restoreMemory('a', id)).toEqual({ action: 'applied' })
    expect(repo.getById(id)?.status).toBe('pending_embedding')
  })

  it('archives only eligible direct reflection impact at the preview revision', () => {
    const { presenter, repo } = makePresenter(enabledConfig)
    for (const [id, agentId] of [
      ['source', 'a'],
      ['target', 'a'],
      ['merge-target', 'a'],
      ['indirect', 'a'],
      ['foreign', 'other']
    ] as const) {
      repo.insert({
        id,
        agentId,
        kind: id === 'source' ? 'semantic' : 'reflection',
        content: id,
        status: 'embedded'
      })
    }
    repo.insertDerivations([
      {
        agentId: 'a',
        parentMemoryId: 'source',
        childMemoryId: 'target',
        derivationKind: 'reflection',
        createdAt: 10
      },
      {
        agentId: 'a',
        parentMemoryId: 'source',
        childMemoryId: 'merge-target',
        derivationKind: 'merge',
        createdAt: 20
      },
      {
        agentId: 'a',
        parentMemoryId: 'target',
        childMemoryId: 'indirect',
        derivationKind: 'reflection',
        createdAt: 30
      }
    ])

    const previewRevision = repo.getById('target')!.decision_revision
    expect(presenter.archiveImpact('a', 'source', 'merge-target', 1)).toEqual({
      action: 'rejected',
      reason: 'not-found'
    })
    expect(presenter.archiveImpact('a', 'source', 'indirect', 1)).toEqual({
      action: 'rejected',
      reason: 'not-found'
    })
    expect(presenter.archiveImpact('a', 'source', 'foreign', 1)).toEqual({
      action: 'rejected',
      reason: 'not-found'
    })

    repo.getById('target')!.decision_revision += 1
    expect(presenter.archiveImpact('a', 'source', 'target', previewRevision)).toEqual({
      action: 'rejected',
      reason: 'stale'
    })
    expect(repo.getById('target')?.lifecycle_state).toBe('active')

    let targetReads = 0
    const originalGetById = repo.getById.bind(repo)
    const getById = vi.spyOn(repo, 'getById').mockImplementation((id) => {
      const row = originalGetById(id)
      if (id === 'target' && ++targetReads === 2 && row) row.decision_revision += 1
      return row
    })
    const racingRevision = repo.getById('target')!.decision_revision
    targetReads = 0
    expect(presenter.archiveImpact('a', 'source', 'target', racingRevision)).toEqual({
      action: 'rejected',
      reason: 'stale'
    })
    getById.mockRestore()
    expect(repo.getById('target')?.lifecycle_state).toBe('active')

    const currentRevision = repo.getById('target')!.decision_revision
    expect(presenter.archiveImpact('a', 'source', 'target', currentRevision)).toEqual({
      action: 'applied'
    })
    expect(repo.getById('target')?.lifecycle_state).toBe('archived')
    expect(repo.getById('source')?.lifecycle_state).toBe('active')
  })

  it('refuses generic lifecycle and delete operations for persona and working rows', async () => {
    const { presenter, repo, auditRepo } = makePresenter(enabledConfig)
    repo.insert({
      id: 'persona-active',
      agentId: 'a',
      kind: 'persona',
      content: 'active self model',
      status: 'archived',
      personaState: 'active'
    })
    repo.insert({
      id: 'persona-draft',
      agentId: 'a',
      kind: 'persona',
      content: 'draft self model',
      status: 'fts_only',
      personaState: 'draft'
    })
    repo.insert({
      id: 'persona-superseded',
      agentId: 'a',
      kind: 'persona',
      content: 'superseded self model',
      status: 'fts_only',
      personaState: 'superseded'
    })
    repo.insert({
      id: 'working',
      agentId: 'a',
      kind: 'working',
      content: 'working blob',
      status: 'fts_only'
    })

    const internalIds = ['persona-active', 'persona-draft', 'persona-superseded', 'working']
    const visibleIds = presenter.pageMemories('a', null, 100).rows.map((row) => row.id)
    for (const id of internalIds) {
      expect(visibleIds).not.toContain(id)
    }
    expect(presenter.getByIds('a', internalIds).map((row) => row.id)).toEqual(internalIds)
    await expect(presenter.forgetMemory('a', 'persona-active')).resolves.toEqual({
      action: 'rejected',
      reason: 'invalid-state'
    })
    await expect(presenter.archiveUserMemory('a', 'persona-active')).resolves.toEqual({
      action: 'rejected',
      reason: 'invalid-state'
    })
    expect(presenter.restoreMemory('a', 'persona-active')).toEqual({
      action: 'rejected',
      reason: 'invalid-state'
    })
    await expect(presenter.forgetMemory('a', 'working')).resolves.toEqual({
      action: 'rejected',
      reason: 'invalid-state'
    })
    for (const id of internalIds) {
      await expect(presenter.deleteMemory('a', id)).resolves.toEqual({
        action: 'rejected',
        reason: 'invalid-state'
      })
    }

    expect(repo.getById('persona-active')).toMatchObject({
      status: 'archived',
      persona_state: 'active'
    })
    expect(repo.getById('persona-draft')?.persona_state).toBe('draft')
    expect(repo.getById('persona-superseded')?.persona_state).toBe('superseded')
    expect(repo.getById('working')?.status).toBe('fts_only')
    expect(repo.tombstones.size).toBe(0)
    expect(auditRepo.listByAgent('a', { eventType: 'memory/archive' })).toHaveLength(0)
  })
})

describe('MemoryService agentId safety guards', () => {
  it('isSafeAgentId accepts well-formed ids and rejects traversal/garbage', () => {
    expect(isSafeAgentId('deepchat')).toBe(true)
    expect(isSafeAgentId('deepchat-Ab12_xy')).toBe(true)
    expect(isSafeAgentId('../../etc/passwd')).toBe(false)
    expect(isSafeAgentId('a/b')).toBe(false)
    expect(isSafeAgentId('a\\b')).toBe(false)
    expect(isSafeAgentId('a.b')).toBe(false)
    expect(isSafeAgentId('')).toBe(false)
    expect(isSafeAgentId('x'.repeat(129))).toBe(false)
  })

  it('management methods reject malformed agentId', async () => {
    const { presenter } = makePresenter(enabledConfig)
    expect(() => presenter.pageMemories('../escape', null, 100)).toThrow(/invalid agentId/)
    expect(() => presenter.getStatus('bad/id')).toThrow(/invalid agentId/)
    expect(() => presenter.getHealth('bad/id')).toThrow(/invalid agentId/)
    expect(() => presenter.listPersonaVersions('bad.id')).toThrow(/invalid agentId/)
    expect(() => presenter.listPersonaDrafts('bad.id')).toThrow(/invalid agentId/)
    await expect(presenter.rollbackPersona('bad id', 'v')).rejects.toThrow(/invalid agentId/)
    await expect(presenter.approvePersonaDraft('bad/id', 'd')).rejects.toThrow(/invalid agentId/)
    await expect(presenter.rejectPersonaDraft('bad/id', 'd')).rejects.toThrow(/invalid agentId/)
    await expect(presenter.setPersonaAnchor('bad/id', 'v', true)).rejects.toThrow(/invalid agentId/)
    await expect(presenter.deleteMemory('bad/id', 'm')).rejects.toThrow(/invalid agentId/)
    await expect(presenter.clearMemories('bad/id')).rejects.toThrow(/invalid agentId/)
  })

  it('management methods no-op for unmanaged (nonexistent) agents', async () => {
    const repo = createFakeRepository()
    const store = new FakeVectorStore()
    const presenter = new MemoryService({
      repository: repo,
      resolveAgentConfig: () => enabledConfig,
      isManagedAgent: (id) => id === 'real',
      getEmbeddings: async () => [],
      generateText: async () => '[]',
      createVectorStore: async () => store
    })
    // The internal write path (extraction) bypasses the management guard with a trusted agentId.
    presenter.writeMemoriesSync([{ kind: 'semantic', content: 'redis' }], { agentId: 'real' })

    // Well-formed but not a real agent: reads come back empty and mutations are no-ops.
    expect(presenter.pageMemories('ghost', null, 100)).toEqual({ rows: [], nextCursor: null })
    expect(presenter.getStatus('ghost')).toEqual({
      total: 0,
      pendingEmbedding: 0,
      hasPersona: false,
      activeMemoryCount: 0,
      archivedMemoryCount: 0,
      conflictCount: 0,
      personaDraftCount: 0,
      personaVersionCount: 0,
      directiveDraftCount: 0,
      activeDirectiveCount: 0
    })
    expect(presenter.getHealth('ghost')).toEqual(createEmptyMemoryHealth())
    expect(await presenter.clearMemories('ghost')).toBe(0)
    expect(await presenter.rollbackPersona('ghost', 'v')).toEqual({
      action: 'rejected',
      reason: 'unavailable'
    })

    // A real agent works normally.
    expect(presenter.pageMemories('real', null, 100).rows).toHaveLength(1)
    expect(repo.countByAgent('real')).toBe(1)
  })
})

describe('MemoryService health read model', () => {
  it('assembles health from read-only repository and audit stats', () => {
    const { presenter, repo, auditRepo } = makePresenter(enabledConfig)
    const now = Date.now()
    repo.insert({
      id: 'current',
      agentId: 'a',
      kind: 'semantic',
      category: 'project_fact',
      content: 'repo uses pnpm',
      createdAt: now - DAY
    })
    repo.seedLegacyStatus('current', 'embedded', {
      embeddingId: 'current',
      embeddingDim: 4,
      embeddingModel: 'p:m'
    })
    repo.insert({
      id: 'legacy',
      agentId: 'a',
      kind: 'semantic',
      content: 'legacy vector',
      createdAt: now - 2 * DAY
    })
    repo.seedLegacyStatus('legacy', 'embedded', {
      embeddingId: 'legacy',
      embeddingDim: 8,
      embeddingModel: 'p:m'
    })
    repo.insert({
      id: 'archive',
      agentId: 'a',
      kind: 'semantic',
      category: 'heuristic',
      content: 'old unused',
      createdAt: now - 400 * DAY
    })
    repo.updateDecayScore('archive', 0.01)
    repo.recordAccess('current', now)
    auditRepo.insert({
      id: 'audit-1',
      agentId: 'a',
      eventType: 'memory/maintenance_llm',
      actorType: 'scheduler',
      status: 'failed',
      reason: 'model unavailable',
      createdAt: 4000
    })

    const archiveSpy = vi.spyOn(repo, 'seedArchived')
    const deleteSpy = vi.spyOn(repo, 'delete')
    const insertSpy = vi.spyOn(repo, 'insert')
    const updateStatusSpy = vi.spyOn(repo, 'seedLegacyStatus')

    const health = presenter.getHealth('a')

    expect(health.totalRows).toBe(3)
    expect(health.byCategory.project_fact).toBe(1)
    expect(health.embeddings.stale).toBe(1)
    expect(health.lifecycle.archiveCandidates).toBe(1)
    expect(health.access.topAccessed).toEqual([
      expect.objectContaining({
        id: 'current',
        category: 'project_fact',
        accessCount: 1
      })
    ])
    expect(health.maintenance.failed).toBe(1)
    expect(health.maintenance.recentFailures[0]).toEqual({
      eventType: 'memory/maintenance_llm',
      status: 'failed',
      reason: 'model unavailable',
      createdAt: 4000
    })
    expect(archiveSpy).not.toHaveBeenCalled()
    expect(deleteSpy).not.toHaveBeenCalled()
    expect(insertSpy).not.toHaveBeenCalled()
    expect(updateStatusSpy).not.toHaveBeenCalled()
  })
})

describe('MemoryService dispose lifecycle (C4, AC-4.1)', () => {
  it('dispose waits for in-flight embedding warmups before clearing tracking', async () => {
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
    const internals = memoryRuntimeForTests(presenter)

    internals.warmEmbeddingConnection('a', { providerId: 'p', modelId: 'm' })
    await waitForMemoryCondition(() => getEmbeddings.mock.calls.length === 1)
    expect(getEmbeddings).toHaveBeenCalledTimes(1)

    let disposed = false
    const dispose = presenter.dispose().then(() => {
      disposed = true
    })
    await Promise.resolve()
    expect(disposed).toBe(false)

    resolveWarmup()
    await dispose

    expect(disposed).toBe(true)
  })
})
