import { describe, expect, it, vi } from 'vitest'

import { MemoryService } from '@/memory'
import type { DeepChatAgentConfig } from '@shared/types/agent-interface'
import {
  createFakeRepository,
  FakeAuditRepository,
  FakeVectorStore,
  enabledConfig,
  makePresenter,
  textToVector
} from './support/memoryFakes'

const extractionConfig: DeepChatAgentConfig = {
  memoryEnabled: true,
  memoryEmbedding: { providerId: 'p', modelId: 'm' },
  memoryExtractionModel: { providerId: 'cheap', modelId: 'cheap' }
}

function makeLLM(decision: string, config = extractionConfig) {
  const repo = createFakeRepository()
  const auditRepo = new FakeAuditRepository()
  const store = new FakeVectorStore()
  const generateText = vi.fn(async (_p: string, _m: string, prompt: string) => {
    if (prompt.includes('Choose exactly ONE decision')) return decision
    return ''
  })
  const presenter = new MemoryService({
    executeWithRateLimit: vi.fn(async () => undefined),
    repository: repo,
    auditRepository: auditRepo,
    resolveAgentConfig: () => config,
    getEmbeddings: vi.fn(async (_p: string, _m: string, texts: string[]) =>
      texts.map((text) => textToVector(text))
    ),
    getDimensions: vi.fn(async () => ({
      data: { dimensions: textToVector('').length, normalized: false }
    })),
    generateText,
    createVectorStore: async () => store,
    resetVectorStore: async () => {
      store.vectors.clear()
    }
  })
  return { presenter, repo, auditRepo, generateText }
}

describe('MemoryService.addUserMemory (manual user write)', () => {
  it('keeps background replay suppressed until an explicit user add reauthorizes the claim', async () => {
    const { presenter, repo, auditRepo } = makePresenter(enabledConfig)
    const created = await presenter.addUserMemory('deepchat', {
      content: 'Project Saffron uses Rust.'
    })
    if (created.action !== 'created') throw new Error('expected initial memory creation')

    await expect(presenter.deleteMemory('deepchat', created.id)).resolves.toEqual({
      action: 'applied'
    })
    expect(
      presenter.writeMemoriesSync(
        [{ kind: 'semantic', content: '  Project   Saffron uses Rust.  ' }],
        { agentId: 'deepchat' }
      )
    ).toEqual([])
    expect(repo.listByAgent('deepchat')).toEqual([])
    expect(repo.tombstones.size).toBe(2)

    const relearned = await presenter.addUserMemory('deepchat', {
      content: '  Project   Saffron uses Rust.  '
    })
    expect(relearned).toMatchObject({ action: 'created', reauthorized: true })
    expect(repo.listByAgent('deepchat')).toHaveLength(1)
    expect(repo.tombstones.size).toBe(0)

    await expect(
      presenter.addUserMemory('deepchat', {
        content: 'Project Saffron uses Rust 2024 edition.'
      })
    ).resolves.toMatchObject({ action: 'created' })

    const relearnAudit = auditRepo
      .listByAgent('deepchat', { eventType: 'memory/add' })
      .find((row) => JSON.parse(row.output_refs_json).reauthorized === true)
    expect(relearnAudit).toMatchObject({ status: 'completed', reason: null })
    expect(relearnAudit?.input_refs_json).not.toContain('Project Saffron')
    expect(relearnAudit?.output_refs_json).not.toContain('Project Saffron')
  })

  it('keeps an exact forgotten claim suppressed through the runtime remember entry point', async () => {
    const { presenter, repo } = makePresenter(enabledConfig)
    const created = await presenter.addUserMemory('deepchat', {
      content: 'The user prefers dark mode.'
    })
    if (created.action !== 'created') throw new Error('expected initial memory creation')
    await presenter.deleteMemory('deepchat', created.id)

    await expect(
      presenter.rememberMemory(
        { kind: 'semantic', content: ' The user   prefers dark mode. ' },
        { agentId: 'deepchat' },
        null
      )
    ).resolves.toEqual({ action: 'noop', reason: 'forgotten' })
    expect(repo.listByAgent('deepchat')).toEqual([])
    expect(repo.tombstones.size).toBe(2)
  })

  it('audits an exact duplicate as a skipped no-op without creating a second row', async () => {
    const { presenter, repo, auditRepo } = makePresenter(enabledConfig)

    await presenter.addUserMemory('deepchat', { content: 'redis listens on 6379' })
    const afterFirst = repo.listByAgent('deepchat').length

    const outcome = await presenter.addUserMemory('deepchat', { content: 'redis listens on 6379' })

    expect(outcome.action).toBe('noop')
    expect(repo.listByAgent('deepchat').length).toBe(afterFirst)
    const events = auditRepo.listByAgent('deepchat', { eventType: 'memory/add' })
    expect(events).toHaveLength(2)
    const skipped = events.find((event) => event.status === 'skipped')
    expect(skipped).toBeDefined()
    expect(JSON.parse(skipped!.output_refs_json).action).toBe('noop')
  })

  it.each([
    {
      decisionKind: 'UPDATE',
      decision: '{"decision":"UPDATE","targetIndex":0,"mergedContent":"redis forgotten claim"}',
      candidate: 'redis update candidate'
    },
    {
      decisionKind: 'SUPERSEDE',
      decision: '{"decision":"SUPERSEDE","targetIndex":0,"mergedContent":"redis forgotten claim"}',
      candidate: 'redis supersede candidate'
    }
  ])(
    'keeps $decisionKind rewrites atomic when they would recreate a forgotten claim',
    async ({ decision, candidate }) => {
      const { presenter, repo } = makeLLM(decision)
      const forgotten = repo.insert({
        id: 'forgotten',
        agentId: 'deepchat',
        kind: 'semantic',
        content: 'redis forgotten claim',
        provenanceKey: 'forgotten-source'
      })
      repo.tombstoneAndDelete({
        agentId: 'deepchat',
        id: forgotten.id,
        expectedRevision: forgotten.decision_revision,
        createdAt: 1_000
      })
      const target = repo.insert({
        id: 'target',
        agentId: 'deepchat',
        kind: 'semantic',
        content: 'redis current target',
        status: 'embedded'
      })
      const targetRevision = target.decision_revision

      await expect(presenter.addUserMemory('deepchat', { content: candidate })).resolves.toEqual({
        action: 'noop',
        reason: 'forgotten'
      })
      expect(repo.getById(target.id)).toMatchObject({
        content: 'redis current target',
        superseded_by: null,
        conflict_state: null,
        decision_revision: targetRevision
      })
      expect(repo.listByAgent('deepchat', { includeSuperseded: true })).toHaveLength(1)
    }
  )

  it('carries candidate category into SUPERSEDE and CHALLENGE rows', async () => {
    const supersede = makeLLM(
      '{"decision":"SUPERSEDE","targetIndex":0,"mergedContent":"redis is an anti-pattern here"}'
    )
    supersede.repo.insert({
      id: 'old',
      agentId: 'deepchat',
      kind: 'semantic',
      content: 'redis target',
      status: 'embedded'
    })

    const supersedeOutcome = await supersede.presenter.addUserMemory('deepchat', {
      content: 'redis',
      category: 'anti_pattern'
    })

    expect(supersedeOutcome.action).toBe('superseded')
    const supersedeId = supersedeOutcome.action === 'superseded' ? supersedeOutcome.id : ''
    expect(supersede.repo.getById(supersedeId)).toMatchObject({
      kind: 'semantic',
      category: 'anti_pattern'
    })

    const challenge = makeLLM('{"decision":"CHALLENGE","targetIndex":0,"mergedContent":null}')
    challenge.repo.insert({
      id: 'target',
      agentId: 'deepchat',
      kind: 'semantic',
      content: 'redis target',
      status: 'embedded'
    })

    const challengeOutcome = await challenge.presenter.addUserMemory('deepchat', {
      content: 'redis',
      category: 'anti_pattern'
    })

    expect(challengeOutcome.action).toBe('challenged')
    const challengerId =
      challengeOutcome.action === 'challenged' ? challengeOutcome.challengerId : ''
    expect(challenge.repo.getById(challengerId)).toMatchObject({
      status: 'conflicted',
      category: 'anti_pattern'
    })
  })

  it('normalizes writeMemoriesSync before provenance key generation', () => {
    const { presenter, repo } = makePresenter(enabledConfig)

    const first = presenter.writeMemoriesSync(
      [{ content: 'invalid category should use semantic key', kind: 'episodic', category: 'bad' }],
      { agentId: 'deepchat' }
    )
    const second = presenter.writeMemoriesSync(
      [{ content: 'invalid category should use semantic key', kind: 'semantic' }],
      { agentId: 'deepchat' }
    )

    expect(first).toHaveLength(1)
    expect(second).toHaveLength(0)
    expect(repo.listByAgent('deepchat')).toHaveLength(1)
    expect(repo.listByAgent('deepchat')[0]).toMatchObject({ kind: 'semantic', category: null })
  })
})
