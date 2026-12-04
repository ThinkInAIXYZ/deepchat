import { describe, expect, it, vi } from 'vitest'

import { WORKING_REFRESH_DEBOUNCE_MS } from '@/memory/runtimeConstants'
import { createControlledPromise } from './serviceHarness'
import {
  FakeAuditRepository,
  FakeVectorStore,
  createFakeRepository,
  enabledConfig,
  textToVector
} from './support/memoryFakes'
import {
  DAY,
  MemoryService,
  decisionCalls,
  embeddingDimensions,
  flushMicrotasks,
  makeLLMPresenter,
  makeRow,
  memoryRuntimeForTests,
  routedLLM,
  seedEmbedded
} from './serviceTestSupport'

describe('MemoryService archiving (T-B3)', () => {
  function makeArchivePresenter() {
    return makeLLMPresenter(routedLLM({}))
  }

  it('archived memories drop out of recall but are never hard-deleted, and can be restored', async () => {
    const { presenter, repo } = makeArchivePresenter()
    const deleteSpy = vi.spyOn(repo, 'delete')
    const now = 1_000 * DAY
    const id = await seedEmbedded(presenter, 'user likes redis')
    repo.rows.get(id)!.created_at = now - 200 * DAY
    repo.updateDecayScore(id, 0.01)

    expect(presenter.archiveStale('a', now)).toBe(1)
    expect(deleteSpy).not.toHaveBeenCalled()
    const recalled = await presenter.recall('a', 'redis')
    expect(recalled.some((item) => item.id === id)).toBe(false)

    expect(presenter.restoreMemory('a', id)).toEqual({ action: 'applied' })
    expect(repo.getById(id)?.status).toBe('pending_embedding')
  })
})

describe('MemoryService offline consolidation (T-B4..T-B6)', () => {
  it('oversamples bounded vector neighbors before exact-scope consolidation', async () => {
    const generateText = routedLLM({
      decision:
        '{"decision":"SUPERSEDE","targetIndex":0,"mergedContent":"merged scoped redis fact"}'
    })
    const { presenter, repo, store } = makeLLMPresenter(generateText)
    const now = 1_000 * DAY
    const rows = [
      repo.insert({
        id: '00-source',
        agentId: 'a',
        kind: 'semantic',
        content: 'scoped redis source',
        status: 'embedded',
        createdAt: now - 5_000,
        scope: { type: 'session', id: 'session-1' }
      }),
      ...Array.from({ length: 3 }, (_, index) =>
        repo.insert({
          id: `10-other-${index}`,
          agentId: 'a',
          kind: 'semantic',
          content: `other scoped redis ${index}`,
          status: 'embedded',
          createdAt: now - 4_000 + index,
          scope: { type: 'session', id: `other-${index}` }
        })
      ),
      repo.insert({
        id: '99-neighbor',
        agentId: 'a',
        kind: 'semantic',
        content: 'scoped redis neighbor',
        status: 'embedded',
        createdAt: now - 1_000,
        scope: { type: 'session', id: 'session-1' }
      })
    ]
    for (const row of rows) {
      repo.seedLegacyStatus(row.id, 'embedded', {
        embeddingId: row.id,
        embeddingDim: 4,
        embeddingModel: 'p:m'
      })
      store.vectors.set(row.id, textToVector('redis'))
    }
    const querySpy = vi.spyOn(store, 'queryByMemoryId')

    await presenter.runConsolidationPass('a', now)

    expect(querySpy).toHaveBeenCalledWith('00-source', { topK: 6 })
    expect(decisionCalls(generateText)).toBeGreaterThan(0)
    const source = repo.getById('00-source')
    const neighbor = repo.getById('99-neighbor')
    expect(source).toBeDefined()
    expect(neighbor).toBeDefined()
    expect(
      [source!.superseded_by, neighbor!.superseded_by].filter((id) => id === null)
    ).toHaveLength(1)
  })

  it.each(['edit', 'archive', 'delete'] as const)(
    'does not apply a stale maintenance merge after a user %s',
    async (mutation) => {
      let resolveDecision!: (value: string) => void
      let markDecisionStarted!: () => void
      const decisionStarted = new Promise<void>((resolve) => {
        markDecisionStarted = resolve
      })
      const generateText = vi.fn(async (_p: string, _m: string, prompt: string) => {
        if (!prompt.includes('Choose exactly ONE decision')) return ''
        markDecisionStarted()
        return new Promise<string>((resolve) => {
          resolveDecision = resolve
        })
      })
      const { presenter, repo } = makeLLMPresenter(generateText)
      const now = 1_000 * DAY
      const oldId = await seedEmbedded(presenter, 'user likes redis a')
      const currentId = await seedEmbedded(presenter, 'user likes redis b')
      repo.rows.get(oldId)!.created_at = now - 2_000
      repo.rows.get(currentId)!.created_at = now - 1_000

      const pass = presenter.runConsolidationPass('a', now)
      await decisionStarted
      let editedId = currentId
      if (mutation === 'edit') {
        const edit = presenter.updateMemory('a', currentId, { content: 'user edited truth' })
        expect(edit.action).not.toBe('noop')
        editedId = edit.memoryId
      } else if (mutation === 'archive') {
        expect(await presenter.archiveUserMemory('a', currentId)).toEqual({ action: 'applied' })
      } else {
        expect(await presenter.deleteMemory('a', currentId)).toEqual({ action: 'applied' })
      }
      resolveDecision(
        '{"decision":"SUPERSEDE","targetIndex":0,"mergedContent":"stale maintenance truth"}'
      )
      await pass

      expect(repo.getById(oldId)?.superseded_by).toBeNull()
      if (mutation === 'edit') {
        expect(repo.getById(editedId)?.content).toBe('user edited truth')
      } else if (mutation === 'archive') {
        expect(repo.getById(currentId)?.status).toBe('archived')
      } else {
        expect(repo.getById(currentId)).toBeUndefined()
      }
      const expectedDirtyId = mutation === 'edit' ? editedId : currentId
      expect(repo.listDirtySeeds('a', 256).some((seed) => seed.memoryId === expectedDirtyId)).toBe(
        true
      )
    }
  )

  it('does not advance the LLM cooldown when no consolidation model is available', async () => {
    const repo = createFakeRepository()
    const auditRepo = new FakeAuditRepository()
    const store = new FakeVectorStore()
    const generateText = routedLLM({
      decision: '{"decision":"NOOP","targetIndex":0,"mergedContent":null}'
    })
    let agentDefaultModel: { providerId: string; modelId: string } | null = null
    const presenter = new MemoryService({
      repository: repo,
      auditRepository: auditRepo,
      resolveAgentConfig: () => ({
        memoryEnabled: true,
        memoryEmbedding: { providerId: 'p', modelId: 'm' },
        memoryExtractionModel: null
      }),
      resolveAgentDefaultModel: () => agentDefaultModel,
      getEmbeddings: async (_p, _m, texts) => texts.map((t) => textToVector(t)),
      generateText,
      createVectorStore: async () => store,
      resetVectorStore: async () => undefined
    })
    const now = 1_000 * DAY
    const firstId = await seedEmbedded(presenter, 'user likes redis a')
    const secondId = await seedEmbedded(presenter, 'user likes redis b')
    repo.rows.get(firstId)!.created_at = now
    repo.rows.get(secondId)!.created_at = now + 1
    repo.insert({
      id: 'deleted-before-model',
      agentId: 'a',
      kind: 'semantic',
      content: 'stale queue entry',
      createdAt: now + 2
    })
    repo.delete('deleted-before-model')
    expect(repo.countDirtySeeds('a')).toBe(3)

    await presenter.runConsolidationPass('a', now)
    expect(decisionCalls(generateText)).toBe(0)
    expect(repo.countDirtySeeds('a')).toBe(2)
    expect(auditRepo.getLatestCompletedEventAt('a', 'memory/maintenance_llm')).toBeNull()
    expect(auditRepo.listByAgent('a')[0]).toMatchObject({
      event_type: 'memory/maintenance_llm',
      status: 'skipped',
      reason: 'missing-model'
    })

    agentDefaultModel = { providerId: 'default', modelId: 'default' }
    await presenter.runConsolidationPass('a', now + 1)
    expect(decisionCalls(generateText)).toBeGreaterThan(0)
    expect(auditRepo.getLatestCompletedEventAt('a', 'memory/maintenance_llm')).toBe(now + 1)
  })

  it('retries invalid reflections after the failure cooldown without a tight retry loop', async () => {
    const generateText = vi
      .fn()
      .mockResolvedValueOnce('invalid response')
      .mockResolvedValue('[{"content":"Supported pattern","evidenceIds":["e1"]}]')
    const { presenter, repo, auditRepo } = makeLLMPresenter(generateText)
    const now = Date.now()
    for (let index = 0; index < 6; index += 1) {
      repo.insert({
        id: `reflection-source-${index}`,
        agentId: 'a',
        kind: 'semantic',
        content: `durable fact ${index}`,
        importance: 0.9,
        createdAt: now,
        status: 'fts_only'
      })
    }

    await presenter.runConsolidationPass('a', now)
    expect(generateText).toHaveBeenCalledTimes(1)
    expect(auditRepo.listByAgent('a')[0]).toMatchObject({
      event_type: 'memory/maintenance_llm',
      status: 'failed',
      reason: 'all-llm-steps-failed'
    })
    expect(repo.listByAgent('a', { kinds: ['reflection'] })).toHaveLength(0)

    await presenter.runConsolidationPass('a', now + 5 * 60 * 1000)
    expect(generateText).toHaveBeenCalledTimes(1)
    await presenter.runConsolidationPass('a', now + 31 * 60 * 1000)
    expect(generateText).toHaveBeenCalledTimes(2)
    expect(repo.listByAgent('a', { kinds: ['reflection'] })).toEqual([
      expect.objectContaining({ content: 'Supported pattern' })
    ])
    expect(auditRepo.getLatestCompletedEventAt('a', 'memory/maintenance_llm')).toBe(
      now + 31 * 60 * 1000
    )
  })

  it('a pass re-run after the cooldown does not merge an already-merged pair again (T-B5)', async () => {
    const generateText = routedLLM({
      decision: '{"decision":"SUPERSEDE","targetIndex":0,"mergedContent":"user prefers redis"}'
    })
    const { presenter, repo, auditRepo } = makeLLMPresenter(generateText)
    const now = 1_000 * DAY
    const oldId = await seedEmbedded(presenter, 'user likes redis a')
    const newId = await seedEmbedded(presenter, 'user likes redis b')
    repo.rows.get(oldId)!.created_at = now - 2000
    repo.rows.get(newId)!.created_at = now - 1000

    await presenter.runConsolidationPass('a', now)
    expect(repo.listByAgent('a')).toHaveLength(1)
    expect(repo.getById(oldId)?.superseded_by).toBe(newId)

    const callsAfterFirst = decisionCalls(generateText)
    const derivationsAfterFirst = repo.listDerivationsByChild('a', newId)
    const maintenanceAudits = () =>
      auditRepo.rows.filter((row) => row.event_type === 'memory/maintenance_llm')
    const touchedMaintenanceAudits = () =>
      maintenanceAudits().filter((row) => JSON.parse(row.output_refs_json).touched === true)
    expect(touchedMaintenanceAudits()).toHaveLength(1)
    await presenter.runConsolidationPass('a', now + 6 * 60 * 60 * 1000 + 1)
    expect(repo.listByAgent('a')).toHaveLength(1)
    expect(repo.getById(oldId)?.superseded_by).toBe(newId)
    expect(repo.getById(newId)?.superseded_by).toBeNull()
    expect(decisionCalls(generateText)).toBe(callsAfterFirst)
    expect(repo.listDerivationsByChild('a', newId)).toEqual(derivationsAfterFirst)
    expect(touchedMaintenanceAudits()).toHaveLength(1)
    expect(JSON.parse(maintenanceAudits().at(-1)!.output_refs_json)).toMatchObject({
      touched: false,
      budget: { calls: 0 }
    })
  })

  it('debounces a burst of extractions into one pass; dispose cancels the armed timer (AC-4.2)', async () => {
    vi.useFakeTimers()
    try {
      let extracted = 0
      const generateText = vi.fn(async (_p: string, _m: string, prompt: string) => {
        if (prompt.includes('KEEP or SKIP')) return 'KEEP'
        if (prompt.includes('JSON array')) {
          extracted += 1
          return `[{"kind":"semantic","content":"fact ${extracted}","importance":0.5}]`
        }
        if (prompt.includes('Choose exactly ONE decision')) {
          return '{"decision":"ADD","targetIndex":null,"mergedContent":null}'
        }
        return ''
      })
      const { presenter } = makeLLMPresenter(generateText)
      const passSpy = vi
        .spyOn(memoryRuntimeForTests(presenter).maintenanceService, 'runConsolidationPass')
        .mockResolvedValue()

      const span = (text: string) => ({
        agentId: 'a',
        spanText: text,
        model: { providerId: 'main', modelId: 'main' }
      })
      await presenter.extractAndStore(span('User: one'))
      await presenter.extractAndStore(span('User: two'))
      expect(passSpy).not.toHaveBeenCalled()

      await vi.advanceTimersByTimeAsync(5 * 60 * 1000)
      expect(passSpy).toHaveBeenCalledTimes(1)

      passSpy.mockClear()
      await presenter.extractAndStore(span('User: three'))
      await presenter.dispose()
      await vi.advanceTimersByTimeAsync(5 * 60 * 1000)
      expect(passSpy).not.toHaveBeenCalled()
    } finally {
      vi.useRealTimers()
    }
  })

  it('arms startup maintenance once with deterministic stagger and no periodic sweep (SDD-13)', async () => {
    vi.useFakeTimers()
    try {
      const repo = createFakeRepository()
      repo.rows.set('a1', makeRow('a1', { agent_id: 'agent-a' }))
      repo.rows.set('b1', makeRow('b1', { agent_id: 'agent-b' }))
      repo.rows.set('disabled1', makeRow('disabled1', { agent_id: 'disabled' }))
      repo.rows.set('orphan1', makeRow('orphan1', { agent_id: 'orphan' }))
      repo.rows.set('archived1', makeRow('archived1', { agent_id: 'archived', status: 'archived' }))

      const presenter = new MemoryService({
        repository: repo,
        resolveAgentConfig: (agentId) =>
          agentId === 'disabled' ? { memoryEnabled: false } : enabledConfig,
        isManagedAgent: (agentId) => agentId !== 'orphan',
        getEmbeddings: async (_p, _m, texts) => texts.map((text) => textToVector(text)),
        generateText: async () => '',
        createVectorStore: async () => new FakeVectorStore(),
        resetVectorStore: async () => undefined
      })
      const passSpy = vi
        .spyOn(memoryRuntimeForTests(presenter).maintenanceService, 'runConsolidationPass')
        .mockResolvedValue()

      presenter.startBackgroundMaintenance()
      presenter.startBackgroundMaintenance()

      await vi.advanceTimersByTimeAsync(60 * 1000 + 5 * 60 * 1000 - 1)
      expect(passSpy).not.toHaveBeenCalled()

      await vi.advanceTimersByTimeAsync(1)
      expect(passSpy.mock.calls.map(([agentId]) => agentId)).toEqual(['agent-a'])

      await vi.advanceTimersByTimeAsync(5 * 1000)
      expect(passSpy.mock.calls.map(([agentId]) => agentId)).toEqual(['agent-a', 'agent-b'])

      await vi.advanceTimersByTimeAsync(30 * 60 * 1000)
      expect(passSpy).toHaveBeenCalledTimes(2)
    } finally {
      vi.useRealTimers()
    }
  })

  it('clears armed consolidation on stop and refuses new arming until start', async () => {
    vi.useFakeTimers()
    try {
      const repo = createFakeRepository()
      repo.rows.set('a1', makeRow('a1', { agent_id: 'agent-a' }))
      const presenter = new MemoryService({
        repository: repo,
        resolveAgentConfig: () => enabledConfig,
        getEmbeddings: async (_p, _m, texts) => texts.map((text) => textToVector(text)),
        generateText: async () => '',
        createVectorStore: async () => new FakeVectorStore(),
        resetVectorStore: async () => undefined
      })
      const passSpy = vi
        .spyOn(memoryRuntimeForTests(presenter).maintenanceService, 'runConsolidationPass')
        .mockResolvedValue()

      presenter.startBackgroundMaintenance()
      presenter.onAgentMemoryMaintenanceConfigChanged('agent-a')
      presenter.stopBackgroundMaintenance()
      presenter.onAgentMemoryMaintenanceConfigChanged('agent-a')
      await vi.advanceTimersByTimeAsync(60 * 1000 + 5 * 60 * 1000)
      expect(passSpy).not.toHaveBeenCalled()

      presenter.startBackgroundMaintenance()
      presenter.onAgentMemoryMaintenanceConfigChanged('agent-a')
      await vi.advanceTimersByTimeAsync(5 * 60 * 1000)
      expect(passSpy.mock.calls.map(([agentId]) => agentId)).toEqual(['agent-a'])
    } finally {
      vi.useRealTimers()
    }
  })

  it('aborts an in-flight pass on stop so the maintenance window drains promptly', async () => {
    // The decision request never settles on its own; only the provider abort can free the pass.
    const decision = createControlledPromise<string>()
    const generateText = vi.fn(async (_p: string, _m: string, prompt: string) =>
      prompt.includes('Choose exactly ONE decision') ? decision.promise : ''
    )
    const { presenter, repo, auditRepo } = makeLLMPresenter(generateText)
    const now = 1_000 * DAY
    const firstId = await seedEmbedded(presenter, 'user likes redis a')
    const secondId = await seedEmbedded(presenter, 'user likes redis b')
    repo.rows.get(firstId)!.created_at = now
    repo.rows.get(secondId)!.created_at = now + 1

    const pass = presenter.runConsolidationPass('a', now)
    await vi.waitFor(() => expect(decisionCalls(generateText)).toBe(1))

    presenter.stopBackgroundMaintenance()
    await expect(presenter.drainBackgroundMaintenance(500)).resolves.toEqual([])
    await pass
    // The fenced pass neither merged nor issued another decision after the abort,
    // and a late provider settlement changes nothing.
    decision.resolve(
      '{"decision":"SUPERSEDE","targetIndex":0,"mergedContent":"user prefers redis"}'
    )
    await flushMicrotasks()
    expect(decisionCalls(generateText)).toBe(1)
    expect(repo.getById(firstId)?.superseded_by).toBeNull()
    expect(repo.getById(secondId)?.superseded_by).toBeNull()
    expect(auditRepo.getLatestCompletedEventAt('a', 'memory/maintenance_llm')).toBeNull()

    // Stopped maintenance admits no new pass, even when requested directly.
    await presenter.runConsolidationPass('a', now + 60 * 1000)
    expect(decisionCalls(generateText)).toBe(1)

    presenter.startBackgroundMaintenance()
    await presenter.runConsolidationPass('a', now + 60 * 1000)
    expect(decisionCalls(generateText)).toBe(2)
  })

  it.each([false, true])(
    'pauses clear between batches (replace database: %s)',
    async (replaceDatabase) => {
      const { presenter, repo } = makeLLMPresenter(routedLLM({}))
      for (let index = 0; index < 257; index++) {
        repo.rows.set(`m${index}`, makeRow(`m${index}`))
      }
      const clear = presenter.clearMemories('a')
      const interrupted = expect(clear).rejects.toThrow('paused for database maintenance')
      presenter.stopBackgroundMaintenance()
      await expect(presenter.drainBackgroundMaintenance()).resolves.toEqual([])
      await interrupted
      expect(repo.countByAgent('a')).toBe(1)
      expect(repo.listPendingMemoryClearJobs()).toMatchObject([{ agentId: 'a', removed: 256 }])
      await expect(presenter.clearMemories('a')).rejects.toThrow('paused for database maintenance')

      if (replaceDatabase) {
        repo.retireAgentMemoryNamespace('a')
        repo.rows.set('restored', makeRow('restored'))
      }
      presenter.startBackgroundMaintenance()
      await vi.waitFor(() => expect(repo.listPendingMemoryClearJobs()).toEqual([]))
      expect(repo.countByAgent('a')).toBe(replaceDatabase ? 1 : 0)
      expect(presenter.isEnabled('a')).toBe(true)
      await presenter.dispose()
    }
  )

  it.each([false, true])(
    'waits for vector clear across pause (resume early: %s)',
    async (resumeEarly) => {
      const repo = createFakeRepository()
      repo.rows.set('m1', makeRow('m1'))
      const reset = createControlledPromise<void>()
      const resetVectorStore = vi.fn(() => reset.promise)
      const presenter = new MemoryService({
        repository: repo,
        resolveAgentConfig: () => enabledConfig,
        getEmbeddings: async (_p, _m, texts) => texts.map(textToVector),
        getDimensions: embeddingDimensions,
        generateText: async () => '',
        createVectorStore: async () => new FakeVectorStore(),
        resetVectorStore
      })
      const clear = presenter.clearMemories('a')
      const outcome = clear.then(
        (removed) => ({ removed }),
        (error: Error) => ({ error: error.message })
      )
      await vi.waitFor(() => expect(resetVectorStore).toHaveBeenCalledTimes(1))
      presenter.stopBackgroundMaintenance()
      await expect(presenter.drainBackgroundMaintenance(20)).resolves.toEqual(['a'])
      const complete = vi.spyOn(repo, 'completeMemoryClear')
      // A failed drain prevents database replacement. Resuming that unchanged database can
      // finish the accepted clear; it must not be tied to a model/config execution fence.
      if (resumeEarly) presenter.startBackgroundMaintenance()
      reset.resolve()
      await expect(presenter.drainBackgroundMaintenance()).resolves.toEqual([])
      if (resumeEarly) {
        await expect(outcome).resolves.toEqual({ removed: 1 })
      } else {
        await expect(outcome).resolves.toEqual({
          error: '[Memory] clear paused for database maintenance'
        })
        expect(complete).not.toHaveBeenCalled()
        expect(repo.listPendingMemoryClearJobs()).toMatchObject([
          { agentId: 'a', phase: 'vectors' }
        ])
        presenter.startBackgroundMaintenance()
      }
      await vi.waitFor(() => expect(repo.listPendingMemoryClearJobs()).toEqual([]))
      expect(complete).toHaveBeenCalledWith('a')
      await presenter.dispose()
    }
  )

  it('retains a dirty working projection without database access while paused', async () => {
    vi.useFakeTimers()
    const { presenter, repo } = makeLLMPresenter(routedLLM({}), { memoryEnabled: true })
    try {
      await presenter.rememberMemory({ kind: 'semantic', content: 'first fact' }, { agentId: 'a' })
      await vi.advanceTimersByTimeAsync(WORKING_REFRESH_DEBOUNCE_MS)
      const working = [...repo.rows.values()].find((row) => row.kind === 'working')!
      expect(working.content).toContain('first fact')
      await presenter.rememberMemory({ kind: 'semantic', content: 'second fact' }, { agentId: 'a' })
      presenter.stopBackgroundMaintenance()
      await expect(presenter.drainBackgroundMaintenance()).resolves.toEqual([])
      const read = vi.spyOn(repo, 'getByProvenanceKey')
      const remove = vi.spyOn(repo, 'deleteInternalMemory')
      await vi.advanceTimersByTimeAsync(WORKING_REFRESH_DEBOUNCE_MS)
      expect(read).not.toHaveBeenCalled()
      expect(remove).not.toHaveBeenCalled()
      expect(repo.rows.get(working.id)?.content).not.toContain('second fact')

      presenter.startBackgroundMaintenance()
      await vi.advanceTimersByTimeAsync(WORKING_REFRESH_DEBOUNCE_MS)
      expect(repo.rows.get(working.id)?.content).toContain('second fact')
    } finally {
      await presenter.dispose()
      vi.useRealTimers()
    }
  })

  it('cancels pending prewarm timers when an agent is deleted', async () => {
    vi.useFakeTimers()
    try {
      const repo = createFakeRepository()
      for (const [agentId, content] of [
        ['agent-a', 'redis fact'],
        ['agent-b', 'vue fact']
      ] as const) {
        repo.insert({
          id: `${agentId}-memory`,
          agentId,
          kind: 'semantic',
          content,
          status: 'fts_only'
        })
      }
      const createVectorStore = vi.fn(
        async (
          _agentId: string,
          _embedding: { providerId: string; modelId: string },
          _dimensions: number
        ) => new FakeVectorStore()
      )
      const resetVectorStore = vi.fn(async () => undefined)
      const presenter = new MemoryService({
        repository: repo,
        resolveAgentConfig: () => enabledConfig,
        getEmbeddings: async (_p, _m, texts) => texts.map((text) => textToVector(text)),
        getDimensions: embeddingDimensions,
        generateText: async () => '',
        createVectorStore,
        resetVectorStore
      })

      presenter.warmActiveAgents()
      await vi.advanceTimersByTimeAsync(0)
      await flushMicrotasks()
      expect(createVectorStore.mock.calls.map(([agentId]) => agentId)).toEqual(['agent-a'])

      await presenter.cleanupDeletedAgentResources('agent-b')
      await vi.advanceTimersByTimeAsync(1500)
      await flushMicrotasks()

      expect(resetVectorStore).toHaveBeenCalledWith('agent-b')
      expect(createVectorStore.mock.calls.map(([agentId]) => agentId)).toEqual(['agent-a'])
    } finally {
      vi.useRealTimers()
    }
  })
})
