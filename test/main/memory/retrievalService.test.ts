import { describe, expect, it, vi } from 'vitest'

import { appendMemorySection } from '@/memory'
import { fuse, parseSourceEntryIds, resolveRetrieval, retrievalScore } from '@/memory/core/scoring'
import {
  ATEMPORAL_MEMORY_METADATA,
  MEMORY_TEMPORAL_UNCERTAIN_STATE_FACTOR
} from '@/memory/core/temporal'
import { MemoryRuntimeContext, type MemoryModelRef } from '@/memory/context'
import { RetrievalService } from '@/memory/services/retrievalService'
import { MEMORY_RETRIEVAL_MAX_CANDIDATES } from '@/memory/core/retrievalBudget'
import type { DeepChatAgentConfig } from '@shared/types/agent-interface'
import {
  createFakeRepository,
  FakeVectorStore,
  enabledConfig,
  makePresenter,
  textToVector
} from './support/memoryFakes'
import { DAY, makeRow } from './serviceTestSupport'

describe('memory scoring', () => {
  it('resolveRetrieval falls back to defaults and validates rrfK / similarityThreshold', () => {
    const defaults = resolveRetrieval(null)
    expect(defaults.topK).toBe(6)
    expect(defaults.rrfK).toBe(60)
    expect(defaults.similarityThreshold).toBe(0.2)
    expect(resolveRetrieval({ topK: 3, rrfK: 30, similarityThreshold: 0.5 })).toMatchObject({
      topK: 3,
      rrfK: 30,
      similarityThreshold: 0.5
    })
    // Illegal values fall back rather than corrupting recall.
    expect(resolveRetrieval({ rrfK: 0, similarityThreshold: 2 })).toMatchObject({
      rrfK: 60,
      similarityThreshold: 0.2
    })
    // Non-finite / out-of-range numbers fall back instead of producing a runaway LIMIT or NaN.
    expect(
      resolveRetrieval({ topK: Infinity, rrfK: Number.NaN, similarityThreshold: Number.NaN })
    ).toMatchObject({ topK: 6, rrfK: 60, similarityThreshold: 0.2 })
    expect(resolveRetrieval({ topK: 10_000 }).topK).toBe(100)
    expect(resolveRetrieval({ rrfK: 10_000 }).rrfK).toBe(1000)
    // A single bad weight discards the whole set so scores never go NaN.
    expect(
      resolveRetrieval({ weights: { similarity: Number.NaN, recency: 0.3, importance: 0.2 } })
        .weights
    ).toEqual({ similarity: 0.6, recency: 0.25, importance: 0.15 })
    expect(
      resolveRetrieval({ weights: { similarity: -1, recency: 0.3, importance: 0.2 } }).weights
    ).toEqual({ similarity: 0.6, recency: 0.25, importance: 0.15 })
    expect(
      resolveRetrieval({ weights: { similarity: 0.5, recency: 0.3, importance: 0.2 } }).weights
    ).toEqual({ similarity: 0.5, recency: 0.3, importance: 0.2 })
  })
})

describe('memory fuse (RRF)', () => {
  const weights = { similarity: 0.6, recency: 0.25, importance: 0.15 }
  const opts = { topK: 10, rrfK: 60, weights, now: 1000 }

  it('filters stale current-state claims and traces uncertain temporal penalties', () => {
    const current = makeRow('current', {
      temporal_kind: 'state',
      valid_from: 500,
      valid_until: 1_500,
      temporal_confidence: 0.9,
      temporal_precision: 'exact',
      temporal_timezone: 'UTC'
    })
    const uncertain = makeRow('uncertain', {
      temporal_kind: 'state',
      valid_from: 0,
      valid_until: 500,
      temporal_confidence: 0.6,
      temporal_precision: 'exact',
      temporal_timezone: 'UTC'
    })
    const expired = makeRow('expired', {
      temporal_kind: 'state',
      valid_from: 0,
      valid_until: 500,
      temporal_confidence: 0.9,
      temporal_precision: 'exact',
      temporal_timezone: 'UTC'
    })

    const result = fuse([uncertain, expired, current], [], {
      ...opts,
      temporalMode: 'current',
      trace: true
    })

    expect(result.map((item) => item.id)).toEqual(['current', 'uncertain'])
    expect(result[1].temporalAnnotation).toContain('possibly outdated state')
    expect(result[1].breakdown?.temporal).toEqual({
      status: 'expired',
      confidence: 0.6,
      factor: MEMORY_TEMPORAL_UNCERTAIN_STATE_FACTOR
    })
    expect(
      fuse([expired], [], { ...opts, temporalMode: 'evidence' }).map((item) => item.id)
    ).toEqual(['expired'])
  })

  it('parseSourceEntryIds tolerates malformed lineage', () => {
    expect(parseSourceEntryIds(null)).toBeNull()
    expect(parseSourceEntryIds('not json')).toBeNull()
    expect(parseSourceEntryIds('[]')).toBeNull()
    expect(parseSourceEntryIds('[3,1,-2,"x"]')).toEqual([3, 1])
  })
})

describe('buildMemorySection / appendMemorySection', () => {
  it('appends to existing prompt without overwriting', () => {
    const result = appendMemorySection('USER PROMPT', {
      selfModel: 'persona',
      memories: []
    })
    expect(result.startsWith('USER PROMPT')).toBe(true)
    expect(result).toContain('## Self-Model')
  })
})

describe('MemoryService recall + injection', () => {
  it('recalls only global and explicitly applicable narrow scopes', async () => {
    const { presenter, repo } = makePresenter({ memoryEnabled: true, memoryEmbedding: null })
    const insert = (
      id: string,
      scope:
        | { type: 'agent' }
        | { type: 'user'; id: string }
        | { type: 'project'; id: string }
        | { type: 'session'; id: string }
    ) =>
      repo.insert({
        id,
        agentId: 'a',
        kind: 'semantic',
        content: `redis scoped fact ${id}`,
        scope
      })
    insert('global', { type: 'agent' })
    insert('user-1', { type: 'user', id: 'user-1' })
    insert('project-1', { type: 'project', id: 'project-1' })
    insert('session-1', { type: 'session', id: 'session-1' })
    insert('session-2', { type: 'session', id: 'session-2' })

    expect((await presenter.recall('a', 'redis')).map((item) => item.id)).toEqual(['global'])
    expect(
      (await presenter.recall('a', 'redis', undefined, { sessionId: 'session-1' }))
        .map((item) => item.id)
        .sort()
    ).toEqual(['global', 'session-1'])
    expect(
      (
        await presenter.searchMemories('a', 'redis', {
          scopeContext: {
            userId: 'user-1',
            projectId: 'project-1',
            sessionId: 'session-1'
          }
        })
      )
        .map((hit) => hit.row.id)
        .sort()
    ).toEqual(['global', 'project-1', 'session-1', 'user-1'])
  })

  it('adaptively refills vector candidates when other scopes fill the first page', async () => {
    const { presenter, store } = makePresenter({
      ...enabledConfig,
      memoryRetrieval: { topK: 1 }
    })
    for (let index = 0; index < 20; index += 1) {
      presenter.writeMemoriesSync(
        [{ kind: 'semantic', content: `unrelated other scope ${index}` }],
        { agentId: 'a', scope: { type: 'session', id: 'session-2' } }
      )
    }
    const [applicableId] = presenter.writeMemoriesSync(
      [{ kind: 'semantic', content: 'applicable vector-only fact' }],
      { agentId: 'a', scope: { type: 'session', id: 'session-1' } }
    )
    await presenter.processPendingEmbeddings('a')
    for (const memoryId of store.vectors.keys()) {
      store.vectors.set(memoryId, textToVector('redis'))
    }
    const querySpy = vi.spyOn(store, 'query')

    const recalled = await presenter.recall('a', 'redis', undefined, {
      sessionId: 'session-1'
    })

    expect(recalled.map((item) => item.id)).toEqual([applicableId])
    // One exact scan fetches the whole candidate budget; refills widen the page locally.
    expect(querySpy.mock.calls.map(([, options]) => options.topK)).toEqual([
      MEMORY_RETRIEVAL_MAX_CANDIDATES
    ])
  })

  it('adaptively refills recall candidates after filtering expired states', async () => {
    const config: DeepChatAgentConfig = {
      memoryEnabled: true,
      memoryEmbedding: null,
      memoryRetrieval: { topK: 2 }
    }
    const { presenter, repo } = makePresenter(config)
    for (let index = 0; index < 50; index += 1) {
      repo.insert({
        id: `expired-${index}`,
        agentId: 'a',
        kind: 'semantic',
        content: `redis expired state ${index}`,
        temporal: {
          temporalKind: 'state',
          validFrom: 0,
          validUntil: 1,
          temporalConfidence: 0.95,
          temporalPrecision: 'exact',
          temporalTimeZone: 'UTC'
        }
      })
    }
    repo.insert({
      id: 'current-a',
      agentId: 'a',
      kind: 'semantic',
      content: 'redis current fact a'
    })
    repo.insert({
      id: 'current-b',
      agentId: 'a',
      kind: 'semantic',
      content: 'redis current fact b'
    })
    const recordAccess = vi.spyOn(repo, 'recordAccessBatch')
    const search = vi.spyOn(repo, 'searchWithStrategy')

    const recalled = await presenter.recall('a', 'redis')

    expect(recalled.map((item) => item.id)).toEqual(['current-a', 'current-b'])
    expect(recordAccess).toHaveBeenCalledWith(['current-a', 'current-b'], expect.any(Number))
    expect(search.mock.calls.map(([, , limit]) => limit)).toEqual([8, 32, 128])
  })

  it('keeps draft suppressions inert and revalidates runtime access against active directives', async () => {
    const { presenter, repo } = makePresenter({
      memoryEnabled: true,
      memoryEmbedding: null,
      memoryRetrieval: { topK: 4 }
    })
    repo.insert({
      id: 'saffron',
      agentId: 'a',
      kind: 'semantic',
      content: 'redis Project Saffron detail'
    })
    repo.insert({
      id: 'safe',
      agentId: 'a',
      kind: 'semantic',
      content: 'redis public detail'
    })
    const draft = presenter.suggestDirective('a', {
      kind: 'suppress_topic',
      content: 'Do not surface Project Saffron.',
      topic: 'Project Saffron'
    })

    expect((await presenter.recall('a', 'redis')).map((item) => item.id)).toContain('saffron')
    const suppressedAccessBeforeApproval = repo.getById('saffron')?.access_count
    expect(presenter.approveDirective('a', draft!.id)).toMatchObject({ status: 'active' })
    expect((await presenter.searchMemories('a', 'redis')).map((item) => item.row.id)).toEqual(
      expect.arrayContaining(['saffron', 'safe'])
    )
    const injection = await presenter.buildInjection('a', 'redis')
    expect(injection?.payload.memories.map((memory) => memory.id)).toEqual(['safe'])

    presenter.recordInjectionAccess('a', ['saffron', 'safe'], 1_234)
    expect(repo.getById('saffron')?.access_count).toBe(suppressedAccessBeforeApproval)
    expect(repo.getById('safe')?.access_count).toBe(2)
    expect(repo.getById('safe')?.last_accessed).toBe(1_234)
  })
})

describe('scope-aware decision retrieval', () => {
  const scope = [{ type: 'session' as const, id: 'target-session' }]
  const candidates = ['redis preference', 'vue preference'].map((content) => ({
    kind: 'semantic' as const,
    category: null,
    content,
    importance: 0.5,
    temporal: ATEMPORAL_MEMORY_METADATA
  }))

  function setup(foreignCount: number) {
    const repository = createFakeRepository()
    const store = new FakeVectorStore()
    const config = { ...enabledConfig }
    const policy = { resolveAgentConfig: () => config }
    const ctx = new MemoryRuntimeContext({
      policy,
      providerControl: { abortAgent: vi.fn(), abortAll: vi.fn() }
    })
    for (let index = 0; index < foreignCount; index += 1) {
      const id = `foreign-${index}`
      repository.rows.set(id, makeRow(id, { scope_type: 'session', scope_id: 'foreign-session' }))
      store.vectors.set(id, [1, 0, 0, 0])
    }
    for (const [id, vector] of [
      ['target-redis', [0.9, 0.1, 0, 0]],
      ['target-vue', [0.1, 0.9, 0, 0]]
    ] as const) {
      repository.rows.set(id, makeRow(id, { scope_type: 'session', scope_id: 'target-session' }))
      store.vectors.set(id, [...vector])
    }
    vi.spyOn(repository, 'searchWithStrategy').mockReturnValue({ rows: [], strategy: 'fts-only' })
    const getEmbeddings = vi.fn(
      async (_agent: string, _provider: string, _model: string, texts: string[]) =>
        texts.map(textToVector)
    )
    const queryBatch = vi.fn(
      async (
        _agent: string,
        _embedding: MemoryModelRef,
        _dimensions: number,
        vectors: number[][],
        topK: number
      ) => Promise.all(vectors.map((vector) => store.query(vector, { topK })))
    )
    const recordRecall = vi.fn()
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
        queryBatch,
        markReady: () => undefined,
        clearReady: vi.fn()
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
    return { service, repository, store, config, getEmbeddings, queryBatch, recordRecall }
  }

  it('bounds an exhausted pool at 800 and keeps retry snapshots and pinned order', async () => {
    const { service, repository, getEmbeddings, queryBatch, recordRecall } = setup(800)
    for (const id of ['head-a', 'head-b']) {
      repository.rows.set(id, makeRow(id, { scope_type: 'session', scope_id: 'target-session' }))
    }
    const snapshot = { vector: textToVector('redis'), providerId: 'p', modelId: 'm', dimensions: 4 }
    const results = await service.retrieveForDecisions(
      'a',
      candidates,
      3000,
      [snapshot, undefined],
      [['head-b', 'head-a']],
      scope
    )

    expect(results[0].neighbors.map((neighbor) => neighbor.id)).toEqual(['head-b', 'head-a'])
    expect(results[0].queryVector).toEqual(snapshot)
    expect(results[1]).toEqual({ neighbors: [], queryVector: undefined })
    expect(getEmbeddings).not.toHaveBeenCalled()
    expect(queryBatch).toHaveBeenCalledTimes(1)
    expect(queryBatch.mock.calls[0][3]).toEqual([snapshot.vector])
    expect(queryBatch.mock.calls[0][4]).toBe(800)
    expect(recordRecall).toHaveBeenCalledWith(
      'a',
      expect.objectContaining({
        degradations: ['candidateBudgetExhausted']
      })
    )
  })
})

describe('MemoryService forgetting score (T-B1..T-B2)', () => {
  it('confidence lifts the score and high importance never sinks below the floor (T-B2)', () => {
    const now = 1_000 * DAY
    const weights = { similarity: 0.6, recency: 0.25, importance: 0.15 }
    const neutral = retrievalScore(
      { importance: 0.5, created_at: now, confidence: null },
      0.5,
      now,
      weights
    )
    const confident = retrievalScore(
      { importance: 0.5, created_at: now, confidence: 1 },
      0.5,
      now,
      weights
    )
    expect(confident).toBeGreaterThan(neutral)

    // Heavily decayed, low confidence, but high importance: floored at coef * importance.
    const floored = retrievalScore(
      { importance: 1, created_at: now - 5_000 * DAY, confidence: 0 },
      0,
      now,
      weights
    )
    expect(floored).toBeCloseTo(0.15)
  })
})
