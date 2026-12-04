import { describe, expect, it, vi } from 'vitest'

import { buildMemoryProvenanceKey } from '@/memory/core/scoring'
import { createFakeRepository } from './support/memoryFakes'
import {
  embeddingConfig,
  makeLLMPresenter,
  memoryRuntimeForTests,
  routedLLM,
  seedConflicted,
  seedEmbedded
} from './serviceTestSupport'

describe('MemoryService decision ring (T-A1..T-A5)', () => {
  it('schedules follow-up maintenance only after an applied user resolution', async () => {
    vi.useFakeTimers()
    const { presenter, repo } = makeLLMPresenter(routedLLM({}))
    try {
      repo.insert({ id: 'target', agentId: 'a', kind: 'semantic', content: 'redis' })
      seedConflicted(repo, 'challenger', 'target', 'valkey')
      const pass = vi
        .spyOn(memoryRuntimeForTests(presenter).maintenanceService, 'runConsolidationPass')
        .mockResolvedValue()

      await expect(
        presenter.resolveConflict('other', 'challenger', 'keep_target')
      ).resolves.toEqual({
        action: 'rejected',
        reason: 'not-found'
      })
      await vi.advanceTimersByTimeAsync(5 * 60 * 1000)
      expect(pass).not.toHaveBeenCalled()
      await expect(presenter.resolveConflict('a', 'challenger', 'keep_target')).resolves.toEqual({
        action: 'applied'
      })
      await vi.advanceTimersByTimeAsync(5 * 60 * 1000 - 1)
      expect(pass).not.toHaveBeenCalled()
      await vi.advanceTimersByTimeAsync(1)
      expect(pass).toHaveBeenCalledExactlyOnceWith('a')
    } finally {
      await presenter.dispose()
      vi.useRealTimers()
    }
  })

  it('keeps the scheduled follow-up when a later challenge fails', async () => {
    vi.useFakeTimers()
    const { presenter, repo } = makeLLMPresenter(
      routedLLM({ decision: '{"decision":"NOOP","targetIndex":0}' })
    )
    try {
      repo.insert({ id: 'target', agentId: 'a', kind: 'semantic', content: 'redis' })
      seedConflicted(repo, 'c1', 'target', 'valkey')
      seedConflicted(repo, 'c2', 'target', 'keydb')
      const setLastConsolidatedAt = repo.setLastConsolidatedAt.bind(repo)
      vi.spyOn(repo, 'setLastConsolidatedAt').mockImplementation((id, now) => {
        if (id === 'c2') throw new Error('storage unavailable')
        return setLastConsolidatedAt(id, now)
      })

      await presenter.runConsolidationPass('a')
      expect(repo.getById('c1')?.lifecycle_state).toBe('archived')
      expect(repo.getById('c2')?.lifecycle_state).toBe('conflicted')
      const pass = vi
        .spyOn(memoryRuntimeForTests(presenter).maintenanceService, 'runConsolidationPass')
        .mockResolvedValue()
      await vi.advanceTimersByTimeAsync(5 * 60 * 1000)
      expect(pass).toHaveBeenCalledExactlyOnceWith('a')
    } finally {
      await presenter.dispose()
      vi.useRealTimers()
    }
  })

  it('rejects and repairs conflict links that cross applicability scopes', async () => {
    const { presenter, repo } = makeLLMPresenter(routedLLM({}))
    repo.insert({
      id: 'project-target',
      agentId: 'a',
      kind: 'semantic',
      content: 'project target',
      status: 'embedded',
      scope: { type: 'project', id: 'project-1' }
    })
    repo.seedConflictState('project-target', 'challenged')
    repo.insert({
      id: 'session-challenger',
      agentId: 'a',
      kind: 'semantic',
      content: 'session challenger',
      status: 'conflicted',
      conflictWith: 'project-target',
      scope: { type: 'session', id: 'session-1' }
    })

    expect(presenter.listConflicts('a')).toEqual([])
    await expect(
      presenter.resolveConflict('a', 'session-challenger', 'keep_challenger')
    ).resolves.toEqual({ action: 'rejected', reason: 'invalid-state' })
    expect(memoryRuntimeForTests(presenter).conflictService.repairConflictIntegrity('a')).toEqual({
      repairedTargets: 0,
      archivedChallengers: 1,
      clearedTargets: 1,
      clearedLinks: 0
    })
    expect(repo.getById('session-challenger')).toMatchObject({
      status: 'archived',
      conflict_with: null
    })
    expect(repo.getById('project-target')?.conflict_state).toBeNull()
  })

  it('folds sibling challengers into the winning challenger', async () => {
    const { presenter, repo } = makeLLMPresenter(routedLLM({}))
    const targetId = await seedEmbedded(presenter, 'user likes redis')
    seedConflicted(repo, 'c1', targetId, 'user dislikes redis')
    seedConflicted(repo, 'c2', targetId, 'user avoids redis')

    expect(await presenter.resolveConflict('a', 'c1', 'keep_challenger')).toEqual({
      action: 'applied'
    })
    expect(repo.getById('c1')?.status).toBe('pending_embedding')
    expect(repo.getById('c1')?.conflict_with).toBeNull()
    expect(repo.getById(targetId)?.status).toBe('archived')
    expect(repo.getById(targetId)?.superseded_by).toBe('c1')
    expect(repo.getById('c2')?.status).toBe('archived')
    expect(repo.getById('c2')?.superseded_by).toBe('c1')
    expect(repo.getById('c2')?.conflict_with).toBeNull()
    const derivations = repo.listDerivationsByChild('a', 'c1')
    expect(new Set(derivations.map((edge) => edge.parent_memory_id))).toEqual(
      new Set([targetId, 'c2'])
    )
    expect(derivations.every((edge) => edge.derivation_kind === 'supersede')).toBe(true)
    expect(presenter.listConflicts('a')).toHaveLength(0)
  })

  it('continues challenge resolution after a merged challenger hits provenance uniqueness', async () => {
    const mergedContent = 'occupied merged memory'
    const generateText = routedLLM({
      decision: [
        `{"decision":"UPDATE","targetIndex":0,"mergedContent":"${mergedContent}"}`,
        '{"decision":"NOOP","targetIndex":0,"mergedContent":null}'
      ]
    })
    const { presenter, repo, auditRepo } = makeLLMPresenter(generateText)
    const firstTargetId = await seedEmbedded(presenter, 'first target memory')
    const secondTargetId = await seedEmbedded(presenter, 'second target memory')
    seedConflicted(repo, 'c1', firstTargetId, 'first challenger memory')
    seedConflicted(repo, 'c2', secondTargetId, 'second challenger memory')
    repo.insert({
      id: 'provenance-owner',
      agentId: 'a',
      kind: 'semantic',
      content: mergedContent,
      provenanceKey: buildMemoryProvenanceKey('a', 'semantic', mergedContent)
    })
    const activateResolvedChallenger = repo.activateResolvedChallenger.bind(repo)
    vi.spyOn(repo, 'activateResolvedChallenger').mockImplementation((input) => {
      if (input.id === 'c1' && input.provenanceKey) {
        throw new Error('UNIQUE constraint failed: agent_memory.agent_id, provenance_key')
      }
      return activateResolvedChallenger(input)
    })

    const result = await memoryRuntimeForTests(
      presenter
    ).conflictService.runChallengeResolutionPass('a', {
      providerId: 'main',
      modelId: 'main'
    })

    expect(result).toEqual({ touched: true, calls: 2, failures: 0 })
    expect(repo.getById('c1')).toMatchObject({
      lifecycle_state: 'conflicted',
      conflict_with: firstTargetId,
      decision_revision: 1
    })
    expect(repo.getById(firstTargetId)?.conflict_state).toBe('challenged')
    expect(repo.getById('c2')).toMatchObject({
      lifecycle_state: 'archived',
      conflict_with: null,
      superseded_by: secondTargetId
    })
    expect(repo.getById(secondTargetId)?.conflict_state).toBeNull()
    expect(auditRepo.listByAgent('a', { eventType: 'memory/challenge_resolved' })).toHaveLength(1)
  })

  it.each([
    {
      decision: 'UPDATE',
      response:
        '{"decision":"UPDATE","targetIndex":0,"mergedContent":"user strongly prefers redis"}'
    },
    {
      decision: 'SUPERSEDE',
      response: '{"decision":"SUPERSEDE","targetIndex":0,"mergedContent":"user dislikes redis now"}'
    },
    {
      decision: 'CHALLENGE',
      response: '{"decision":"CHALLENGE","targetIndex":0,"mergedContent":null}'
    }
  ])('re-recalls and retries one stale $decision decision', async ({ decision, response }) => {
    const repo = createFakeRepository()
    let targetId = ''
    let decisionCallCount = 0
    const generateText = vi.fn(async (_providerId: string, _modelId: string, prompt: string) => {
      if (prompt.includes('KEEP or SKIP')) return 'KEEP'
      if (prompt.includes('JSON array')) {
        return '[{"kind":"semantic","content":"user changed redis preference","importance":0.8,"evidenceIds":["e2"]}]'
      }
      if (prompt.includes('Choose exactly ONE decision')) {
        decisionCallCount += 1
        if (decisionCallCount === 1) {
          repo.updateUserMetadataIfRevision({
            agentId: 'a',
            id: targetId,
            expectedRevision: repo.getById(targetId)!.decision_revision,
            importance: 0.7
          })
        }
        return response
      }
      return ''
    })
    const { presenter } = makeLLMPresenter(generateText, embeddingConfig, repo)
    targetId = await seedEmbedded(presenter, 'user likes redis')

    const result = await presenter.extractAndStore({
      agentId: 'a',
      spanText: 'User: my redis preference changed',
      sourceSession: 's1',
      sourceEntryIds: [11, 27],
      evidence: [
        { sourceEntryId: 11, text: 'Assistant: What changed?' },
        { sourceEntryId: 27, text: 'User: my redis preference changed' }
      ],
      model: { providerId: 'main', modelId: 'main' }
    })

    if (!result.ok) throw new Error('expected ok')
    expect(decisionCallCount).toBe(2)
    if (decision === 'UPDATE') {
      expect(repo.getById(targetId)?.content).toBe('user strongly prefers redis')
      expect(repo.getById(targetId)?.source_session).toBeNull()
    } else if (decision === 'SUPERSEDE') {
      expect(repo.getById(targetId)?.superseded_by).not.toBeNull()
    } else {
      expect(repo.getById(targetId)?.conflict_state).toBe('challenged')
    }
    if (decision !== 'UPDATE') {
      const created = repo
        .listByAgent('a', { statuses: ['pending_embedding', 'conflicted'] })
        .filter((row) => row.id !== targetId)
      expect(created).toHaveLength(1)
      expect(created[0].source_session).toBe('s1')
      expect(JSON.parse(created[0].source_entry_ids!)).toEqual([27])
    }
  })

  it('returns concurrent-update after a second stale decision without mutating the target', async () => {
    const repo = createFakeRepository()
    let targetId = ''
    let decisionCallCount = 0
    const generateText = vi.fn(async (_providerId: string, _modelId: string, prompt: string) => {
      if (prompt.includes('KEEP or SKIP')) return 'KEEP'
      if (prompt.includes('JSON array')) {
        return '[{"kind":"semantic","content":"user changed redis preference","importance":0.8}]'
      }
      if (prompt.includes('Choose exactly ONE decision')) {
        decisionCallCount += 1
        repo.updateUserMetadataIfRevision({
          agentId: 'a',
          id: targetId,
          expectedRevision: repo.getById(targetId)!.decision_revision,
          importance: 0.7 + decisionCallCount * 0.01
        })
        return '{"decision":"UPDATE","targetIndex":0,"mergedContent":"stale overwrite"}'
      }
      return ''
    })
    const { presenter } = makeLLMPresenter(generateText, embeddingConfig, repo)
    targetId = await seedEmbedded(presenter, 'user likes redis')

    const result = await presenter.extractAndStore({
      agentId: 'a',
      spanText: 'User: my redis preference changed',
      model: { providerId: 'main', modelId: 'main' }
    })

    if (!result.ok) throw new Error('expected ok')
    expect(decisionCallCount).toBe(2)
    expect(result.createdIds).toEqual([])
    expect(repo.getById(targetId)?.content).toBe('user likes redis')
    expect(repo.countByAgent('a')).toBe(1)
  })

  it('retries only the first four conflicts in original order with one provider batch', async () => {
    const repo = createFakeRepository()
    const candidates = Array.from({ length: 5 }, (_, index) => ({
      kind: 'semantic' as const,
      content: `candidate ${index} updated`,
      importance: 0.8
    }))
    const targetIds = candidates.map((_, index) => {
      const id = `target-${index}`
      repo.insert({
        id,
        agentId: 'a',
        kind: 'semantic',
        content: `target ${index} original`,
        status: 'embedded'
      })
      repo.seedLegacyStatus(id, 'embedded', {
        embeddingId: id,
        embeddingDim: 4,
        embeddingModel: 'p:m'
      })
      return id
    })
    let searchCall = 0
    vi.spyOn(repo, 'search').mockImplementation(() => {
      const targetIndex = searchCall < 5 ? searchCall : searchCall - 5
      searchCall += 1
      return [repo.getById(targetIds[targetIndex])!]
    })
    let decisionBatch = 0
    const generateText = vi.fn(async (_providerId: string, _modelId: string, prompt: string) => {
      if (prompt.includes('KEEP or SKIP')) return 'KEEP'
      if (prompt.includes('JSON array')) return JSON.stringify(candidates)
      if (!prompt.includes('Choose exactly ONE decision')) return ''
      decisionBatch += 1
      const indexes = [...prompt.matchAll(/^Candidate (\d+) \(/gm)].map((match) => Number(match[1]))
      if (decisionBatch <= 2) {
        indexes.forEach((candidateIndex) => {
          const targetId = targetIds[candidateIndex]
          repo.updateUserMetadataIfRevision({
            agentId: 'a',
            id: targetId,
            expectedRevision: repo.getById(targetId)!.decision_revision,
            importance: 0.7
          })
        })
      }
      return JSON.stringify(
        indexes.map((candidateIndex) => ({
          candidateIndex,
          decision: 'UPDATE',
          targetIndex: 0,
          mergedContent: `target ${candidateIndex} merged`
        }))
      )
    })
    const { presenter } = makeLLMPresenter(
      generateText,
      { memoryEnabled: true, memoryExtractionModel: { providerId: 'cheap', modelId: 'cheap' } },
      repo
    )

    const result = await presenter.extractAndStore({
      agentId: 'a',
      spanText: 'User updated five candidates',
      model: { providerId: 'main', modelId: 'main' }
    })

    expect(result).toEqual({ ok: true, createdIds: [] })
    expect(decisionBatch).toBe(3)
    expect(searchCall).toBe(9)
    targetIds.slice(0, 4).forEach((id, index) => {
      expect(repo.getById(id)?.content).toBe(`target ${index} merged`)
    })
    expect(repo.getById(targetIds[4])?.content).toBe('target 4 original')
    expect(repo.countByAgent('a')).toBe(5)
    expect(presenter.getHealth('a').runtime.agent.extraction.casRetries).toBe(4)
  })
})
