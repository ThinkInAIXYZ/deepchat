import { describe, expect, it, vi } from 'vitest'

import {
  buildLegacyMemoryProvenanceKey,
  buildMemoryProvenanceKey,
  buildScopedMemoryProvenanceKey
} from '@/memory/core/scoring'
import type { DeepChatAgentConfig } from '@shared/types/agent-interface'
import {
  FakeVectorStore,
  createFakeRepository,
  enabledConfig,
  makePresenter,
  textToVector
} from './support/memoryFakes'
import { deferred, makeLLMPresenter, routedLLM, seedEmbedded } from './serviceTestSupport'

import { MemoryService, embeddingDimensions, waitForMemoryCondition } from './serviceTestSupport'

describe('MemoryService write + two-phase embedding', () => {
  it('deduplicates only within one exact applicability scope', () => {
    const { presenter, repo } = makePresenter(enabledConfig)
    const content = 'user likes redis'
    const [globalId] = presenter.writeMemoriesSync([{ kind: 'semantic', content }], {
      agentId: 'a'
    })
    const [sessionOneId] = presenter.writeMemoriesSync([{ kind: 'semantic', content }], {
      agentId: 'a',
      scope: { type: 'session', id: 'session-1' }
    })
    const [sessionTwoId] = presenter.writeMemoriesSync([{ kind: 'semantic', content }], {
      agentId: 'a',
      scope: { type: 'session', id: 'session-2' }
    })

    expect(
      presenter.writeMemoriesSync([{ kind: 'semantic', content: ' user   likes redis ' }], {
        agentId: 'a',
        scope: { type: 'session', id: 'session-1' }
      })
    ).toEqual([])
    expect(repo.countByAgent('a')).toBe(3)
    expect(repo.getById(globalId)).toMatchObject({
      scope_type: 'agent',
      scope_id: null,
      provenance_key: buildMemoryProvenanceKey('a', 'semantic', content)
    })
    expect(repo.getById(sessionOneId)).toMatchObject({
      scope_type: 'session',
      scope_id: 'session-1',
      provenance_key: buildScopedMemoryProvenanceKey('a', 'semantic', content, {
        type: 'session',
        id: 'session-1'
      })
    })
    expect(repo.getById(sessionTwoId)?.provenance_key).not.toBe(
      repo.getById(sessionOneId)?.provenance_key
    )
  })

  it('enriches a migrated atemporal duplicate without replacing an established interval', () => {
    const { presenter, repo } = makePresenter(enabledConfig)
    const content = 'user works on the memory project'
    const initial = presenter.writeMemoriesSync([{ kind: 'semantic', content }], { agentId: 'a' })
    const temporal = {
      temporalKind: 'state' as const,
      validFrom: 100,
      validUntil: 200,
      temporalConfidence: 0.8,
      temporalPrecision: 'exact' as const,
      temporalTimeZone: 'UTC'
    }

    expect(
      presenter.writeMemoriesSync([{ kind: 'semantic', content, temporal }], { agentId: 'a' })
    ).toEqual([])
    expect(repo.getById(initial[0])).toMatchObject({
      temporal_kind: 'state',
      valid_from: 100,
      valid_until: 200,
      temporal_confidence: 0.8,
      confidence: null,
      decision_revision: 2
    })

    expect(
      presenter.writeMemoriesSync(
        [
          {
            kind: 'semantic',
            content,
            temporal: { ...temporal, validFrom: 120, temporalConfidence: 1 }
          }
        ],
        { agentId: 'a' }
      )
    ).toEqual([])
    expect(repo.getById(initial[0])).toMatchObject({
      valid_from: 100,
      temporal_confidence: 0.8,
      decision_revision: 2
    })
  })

  it('retains temporal metadata from duplicate extraction candidates', async () => {
    const content = 'The release is planned for tomorrow.'
    const { presenter, repo } = makeLLMPresenter(
      routedLLM({
        extraction: JSON.stringify({
          memories: [
            { content, importance: 0.8 },
            {
              content,
              importance: 0.8,
              temporal: {
                temporalKind: 'plan',
                validFrom: '2026-07-27T00:00:00Z',
                validUntil: '2026-07-28T00:00:00Z',
                temporalConfidence: 0.9,
                temporalPrecision: 'day',
                timeZone: 'UTC'
              }
            }
          ]
        })
      })
    )

    await expect(
      presenter.extractAndStore({
        agentId: 'a',
        spanText: 'User: the release is planned for tomorrow',
        model: { providerId: 'main', modelId: 'main' }
      })
    ).resolves.toMatchObject({ ok: true })
    expect(repo.listByAgent('a')).toEqual([
      expect.objectContaining({
        content,
        temporal_kind: 'plan',
        valid_from: Date.parse('2026-07-27T00:00:00Z'),
        valid_until: Date.parse('2026-07-28T00:00:00Z'),
        temporal_confidence: 0.9
      })
    ])
  })

  it('lazy re-keys a matching legacy provenance owner without bumping its decision revision', () => {
    const { presenter, repo } = makePresenter(enabledConfig)
    const content = 'User likes Redis'
    repo.insert({
      id: 'legacy',
      agentId: 'a',
      kind: 'semantic',
      content,
      provenanceKey: buildLegacyMemoryProvenanceKey('a', 'semantic', content)
    })

    const created = presenter.writeMemoriesSync([{ kind: 'semantic', content }], { agentId: 'a' })

    expect(created).toEqual([])
    expect(repo.getById('legacy')).toMatchObject({
      provenance_key: buildMemoryProvenanceKey('a', 'semantic', content),
      decision_revision: 1
    })
    const restarted = makePresenter(enabledConfig, repo).presenter
    expect(restarted.writeMemoriesSync([{ kind: 'semantic', content }], { agentId: 'a' })).toEqual(
      []
    )
  })
})

describe('MemoryService change events (onMemoryChanged)', () => {
  it('does not commit duplicate or tombstoned memory no-ops', async () => {
    const { presenter } = makePresenter(enabledConfig)
    const content = 'user prefers explicit recovery'
    const created = await presenter.rememberMemory(
      { kind: 'semantic', content },
      { agentId: 'a' },
      null
    )
    if (created.action !== 'created') throw new Error('expected memory creation')

    const duplicateCommit = vi.fn()
    await expect(
      presenter.rememberMemory(
        { kind: 'semantic', content },
        { agentId: 'a' },
        null,
        duplicateCommit
      )
    ).resolves.toMatchObject({ action: 'noop', reason: 'duplicate' })
    expect(duplicateCommit).not.toHaveBeenCalled()

    await presenter.deleteMemory('a', created.id)
    const tombstoneCommit = vi.fn()
    await expect(
      presenter.rememberMemory(
        { kind: 'semantic', content },
        { agentId: 'a' },
        { providerId: 'p', modelId: 'm' },
        tombstoneCommit
      )
    ).resolves.toEqual({ action: 'noop', reason: 'forgotten' })
    expect(tombstoneCommit).not.toHaveBeenCalled()
  })

  it('fails closed when the memory commit boundary cannot persist', async () => {
    const { presenter, repo } = makePresenter(enabledConfig)
    const journalError = new Error('journal unavailable')

    await expect(
      presenter.rememberMemory(
        { kind: 'semantic', content: 'do not write this memory' },
        { agentId: 'a' },
        null,
        () => {
          throw journalError
        }
      )
    ).rejects.toBe(journalError)

    expect(repo.countByAgent('a')).toBe(0)
  })

  it('finalizes the first committed candidate when a later candidate fails and retries idempotently', async () => {
    const repo = createFakeRepository()
    const onMemoryChanged = vi.fn()
    const generateText = vi.fn(async (_providerId: string, _modelId: string, prompt: string) => {
      if (prompt.includes('KEEP or SKIP')) return 'KEEP'
      return JSON.stringify([
        { kind: 'semantic', content: 'first durable fact', importance: 0.9 },
        { kind: 'semantic', content: 'second durable fact', importance: 0.8 }
      ])
    })
    const presenter = new MemoryService({
      repository: repo,
      resolveAgentConfig: () => ({ memoryEnabled: true }),
      getEmbeddings: async () => [],
      generateText,
      createVectorStore: async () => new FakeVectorStore(),
      resetVectorStore: async () => undefined,
      onMemoryChanged
    })
    const originalInsert = repo.insert.bind(repo)
    let failSecond = true
    vi.spyOn(repo, 'insert').mockImplementation((input) => {
      if (failSecond && input.content === 'second durable fact') {
        throw new Error('injected second-candidate failure')
      }
      return originalInsert(input)
    })

    await expect(
      presenter.extractAndStore({
        agentId: 'a',
        spanText: 'User: remember two facts',
        model: { providerId: 'p', modelId: 'm' },
        sourceSession: 'session-1'
      })
    ).resolves.toEqual({ ok: false })
    await waitForMemoryCondition(() =>
      repo.listByAgent('a').some((row) => row.content === 'first durable fact')
    )
    await presenter.buildInjection('a', '')
    expect([...repo.rows.values()].find((row) => row.kind === 'working')?.content).toContain(
      'first durable fact'
    )
    expect(onMemoryChanged).toHaveBeenCalledWith(
      'a',
      'extract',
      expect.objectContaining({ sessionId: 'session-1' })
    )

    failSecond = false
    onMemoryChanged.mockClear()
    const retry = await presenter.extractAndStore({
      agentId: 'a',
      spanText: 'User: remember two facts',
      model: { providerId: 'p', modelId: 'm' },
      sourceSession: 'session-1'
    })
    expect(retry.ok).toBe(true)
    expect(
      [...repo.rows.values()].filter(
        (row) => row.kind === 'semantic' && row.content === 'first durable fact'
      )
    ).toHaveLength(1)
    expect(
      [...repo.rows.values()].filter(
        (row) => row.kind === 'semantic' && row.content === 'second durable fact'
      )
    ).toHaveLength(1)
  })

  it('emits chip createdIds only for pure created rows in mixed extraction outcomes', async () => {
    const repo = createFakeRepository()
    const store = new FakeVectorStore()
    const onMemoryChanged = vi.fn()
    const generateText = routedLLM({
      extraction: JSON.stringify([
        { kind: 'semantic', content: 'new alpha', importance: 0.8 },
        { kind: 'semantic', content: 'redis', importance: 0.8 },
        { kind: 'semantic', content: 'postgres', importance: 0.8 }
      ]),
      decision: [
        '{"decision":"SUPERSEDE","targetIndex":0,"mergedContent":"redis replaced"}',
        '{"decision":"CHALLENGE","targetIndex":0,"mergedContent":null}'
      ]
    })
    const presenter = new MemoryService({
      repository: repo,
      resolveAgentConfig: () => ({
        memoryEnabled: true,
        memoryEmbedding: { providerId: 'p', modelId: 'm' },
        memoryExtractionModel: { providerId: 'cheap', modelId: 'cheap' }
      }),
      getEmbeddings: async (_providerId, _modelId, texts) =>
        texts.map((text) => textToVector(text)),
      getDimensions: embeddingDimensions,
      generateText,
      createVectorStore: async () => store,
      onMemoryChanged
    })
    await seedEmbedded(presenter, 'redis old')
    await seedEmbedded(presenter, 'postgres old')
    onMemoryChanged.mockClear()

    const result = await presenter.extractAndStore({
      agentId: 'a',
      spanText: 'User: new alpha, redis, postgres',
      model: { providerId: 'main', modelId: 'main' },
      sourceSession: 'session-1'
    })

    if (!result.ok) throw new Error('expected ok')
    expect(result.createdIds).toHaveLength(3)
    const chipCreatedIds = onMemoryChanged.mock.calls[0]?.[2]?.createdIds
    const supersedeCreatedIds = result.createdIds.filter((id) =>
      [...repo.rows.values()].some((row) => row.superseded_by === id)
    )
    const challengeCreatedIds = result.createdIds.filter(
      (id) => repo.getById(id)?.status === 'conflicted'
    )

    expect(chipCreatedIds).toHaveLength(1)
    expect(supersedeCreatedIds).toHaveLength(1)
    expect(challengeCreatedIds).toHaveLength(1)
    expect(result.createdIds).toContain(chipCreatedIds![0])
    expect(chipCreatedIds).not.toContain(supersedeCreatedIds[0])
    expect(chipCreatedIds).not.toContain(challengeCreatedIds[0])
    expect(onMemoryChanged).toHaveBeenCalledWith(
      'a',
      'extract',
      expect.objectContaining({
        sessionId: 'session-1',
        createdIds: chipCreatedIds
      })
    )
  })
})

describe('extraction batch recovery', () => {
  it.each(['disable', 'clear', 'dispose'] as const)(
    'keeps partial commits coherent without resuming a batch after %s',
    async (cancellation) => {
      vi.useFakeTimers()
      const repo = createFakeRepository()
      let config: DeepChatAgentConfig = { memoryEnabled: true }
      const decisionStarted = deferred<void>()
      const decision = deferred<string>()
      const onMemoryChanged = vi.fn()
      const getEmbeddings = vi.fn(async () => [])
      const presenter = new MemoryService({
        repository: repo,
        resolveAgentConfig: () => config,
        getEmbeddings,
        generateText: async (_p, _m, prompt) => {
          if (prompt.includes('KEEP or SKIP')) return 'KEEP'
          if (prompt.includes('JSON array')) {
            return JSON.stringify([
              { kind: 'semantic', content: 'restored redis preference', importance: 0.9 },
              { kind: 'semantic', content: 'new postgres preference', importance: 0.8 }
            ])
          }
          decisionStarted.resolve()
          return decision.promise
        },
        createVectorStore: async () => new FakeVectorStore(),
        resetVectorStore: async () => undefined,
        onMemoryChanged
      })
      try {
        repo.insert({
          id: 'restored',
          agentId: 'a',
          kind: 'semantic',
          content: 'restored redis preference',
          importance: 0.9,
          status: 'archived',
          provenanceKey: buildMemoryProvenanceKey('a', 'semantic', 'restored redis preference')
        })
        repo.insert({
          id: 'neighbor',
          agentId: 'a',
          kind: 'semantic',
          content: 'old postgres preference',
          importance: 0.8,
          status: 'fts_only'
        })
        presenter.captureExecutionToken('a')
        presenter.refreshWorkingMemory('a')
        const before = await presenter.buildInjection('a', '')
        expect(before?.payload.working).toContain('old postgres preference')
        expect(before?.payload.working).not.toContain('restored redis preference')
        const pending = presenter.extractAndStore({
          agentId: 'a',
          spanText: 'User: update my preferences',
          model: { providerId: 'p', modelId: 'm' }
        })
        await decisionStarted.promise
        expect(repo.getById('restored')?.lifecycle_state).toBe('active')

        if (cancellation === 'disable') {
          config = { memoryEnabled: false }
          presenter.onAgentMemoryMaintenanceConfigChanged('a')
        } else if (cancellation === 'clear') {
          await presenter.clearMemories('a')
        } else {
          await presenter.dispose()
        }
        onMemoryChanged.mockClear()
        decision.resolve(
          JSON.stringify([{ candidateIndex: 1, decision: 'ADD', targetIndex: null }])
        )
        await expect(pending).resolves.toEqual({ ok: false })
        expect(repo.listByAgent('a').some((row) => row.content === 'new postgres preference')).toBe(
          false
        )
        expect(onMemoryChanged).not.toHaveBeenCalled()
        expect(getEmbeddings).not.toHaveBeenCalled()
        if (cancellation === 'disable') {
          config = { memoryEnabled: true }
          presenter.onAgentMemoryMaintenanceConfigChanged('a')
          expect((await presenter.buildInjection('a', ''))?.payload.working).toContain(
            'restored redis preference'
          )
        } else if (cancellation === 'clear') {
          expect(repo.countByAgent('a')).toBe(0)
        }
      } finally {
        decision.resolve('[]')
        await presenter.dispose()
        vi.useRealTimers()
      }
    }
  )
})

describe('MemoryService async write guards', () => {
  it('invalidates a slow decision when the embedding identity changes', async () => {
    const repo = createFakeRepository()
    let config: DeepChatAgentConfig = enabledConfig
    let resolveDecision!: (value: string) => void
    let markDecisionStarted!: () => void
    const decisionStarted = new Promise<void>((resolve) => {
      markDecisionStarted = resolve
    })
    const presenter = new MemoryService({
      repository: repo,
      resolveAgentConfig: () => config,
      getEmbeddings: async (_providerId, _modelId, texts) => texts.map(textToVector),
      getDimensions: embeddingDimensions,
      generateText: async (_providerId, _modelId, prompt) => {
        if (prompt.includes('KEEP or SKIP')) return 'KEEP'
        if (prompt.includes('JSON array')) {
          return '[{"kind":"semantic","content":"redis preference","importance":0.9}]'
        }
        markDecisionStarted()
        return new Promise<string>((resolve) => {
          resolveDecision = resolve
        })
      },
      createVectorStore: async () => new FakeVectorStore(),
      resetVectorStore: async () => undefined
    })
    repo.insert({
      id: 'target',
      agentId: 'a',
      kind: 'semantic',
      content: 'redis fact',
      status: 'embedded'
    })
    presenter.onAgentMemoryMaintenanceConfigChanged('a')

    const pending = presenter.extractAndStore({
      agentId: 'a',
      spanText: 'User: redis preference',
      model: { providerId: 'p', modelId: 'm' }
    })
    await decisionStarted
    config = {
      ...enabledConfig,
      memoryEmbedding: { providerId: 'p', modelId: 'm2' }
    }
    presenter.onAgentMemoryMaintenanceConfigChanged('a')
    resolveDecision('{"decision":"UPDATE","targetIndex":0,"mergedContent":"late update"}')

    await expect(pending).resolves.toEqual({ ok: false })
    expect(repo.getById('target')?.content).toBe('redis fact')
    expect(repo.listByAgent('a')).toHaveLength(1)
  })
})

describe('writeMemoriesSync insert error classification (C2, AC-2.2)', () => {
  it('extractAndStore degrades to ok:false on a real insert error (cursor must not advance)', async () => {
    const repo = createFakeRepository()
    vi.spyOn(repo, 'insert').mockImplementation(() => {
      throw Object.assign(new Error('disk I/O error'), { code: 'SQLITE_IOERR' })
    })
    const presenter = new MemoryService({
      repository: repo,
      resolveAgentConfig: () => ({ memoryEnabled: true }),
      getEmbeddings: async () => [],
      generateText: async () => '[{"kind":"semantic","content":"likes redis","importance":0.9}]',
      createVectorStore: async () => new FakeVectorStore()
    })

    const result = await presenter.extractAndStore({
      agentId: 'a',
      spanText: 'User: I like redis',
      model: { providerId: 'p', modelId: 'm' }
    })
    expect(result.ok).toBe(false)
  })
})

describe('rememberMemory decision-ring contracts', () => {
  const model = { providerId: 'main', modelId: 'main' }
  const addDecision = '{"decision":"ADD","targetIndex":null,"mergedContent":null}'

  it('fails closed when the journal boundary throws on the decision ring', async () => {
    const generateText = routedLLM({ decision: addDecision })
    const { presenter, repo } = makeLLMPresenter(generateText)
    await seedEmbedded(presenter, 'user likes redis')
    const journalError = new Error('journal unavailable')

    await expect(
      presenter.rememberMemory(
        { kind: 'semantic', content: 'user prefers redis for caching' },
        { agentId: 'a' },
        model,
        () => {
          throw journalError
        }
      )
    ).rejects.toBe(journalError)

    expect(repo.countByAgent('a')).toBe(1)
  })
})
