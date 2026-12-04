import { describe, expect, it, vi } from 'vitest'

import { buildLegacyMemoryProvenanceKey, buildMemoryProvenanceKey } from '@/memory/core/scoring'
import { WORKING_PROVENANCE_SEED } from '@/memory/runtimeConstants'
import { enabledConfig, makePresenter } from './support/memoryFakes'

describe('working-memory L1 (T5)', () => {
  it('filters and qualifies temporal claims and refreshes at validity boundaries', async () => {
    let now = 150
    const { presenter, repo } = makePresenter(enabledConfig, undefined, {
      clock: {
        now: () => now,
        timeZone: () => 'UTC'
      }
    })
    repo.insert({
      id: 'stable',
      agentId: 'deepchat',
      kind: 'semantic',
      content: 'stable preference',
      importance: 0.7
    })
    repo.insert({
      id: 'expired',
      agentId: 'deepchat',
      kind: 'semantic',
      content: 'expired state',
      importance: 1,
      temporal: {
        temporalKind: 'state',
        validFrom: 0,
        validUntil: 100,
        temporalConfidence: 0.95,
        temporalPrecision: 'exact',
        temporalTimeZone: 'UTC'
      }
    })
    repo.insert({
      id: 'uncertain',
      agentId: 'deepchat',
      kind: 'semantic',
      content: 'uncertain old state',
      importance: 0.9,
      temporal: {
        temporalKind: 'state',
        validFrom: 0,
        validUntil: 100,
        temporalConfidence: 0.6,
        temporalPrecision: 'exact',
        temporalTimeZone: 'UTC'
      }
    })
    repo.insert({
      id: 'current',
      agentId: 'deepchat',
      kind: 'semantic',
      content: 'current state',
      importance: 0.8,
      temporal: {
        temporalKind: 'state',
        validFrom: 100,
        validUntil: 200,
        temporalConfidence: 0.95,
        temporalPrecision: 'exact',
        temporalTimeZone: 'UTC'
      }
    })
    presenter.refreshWorkingMemory('deepchat')

    const beforeBoundary = (await presenter.buildInjection('deepchat', ''))?.payload.working ?? ''
    expect(beforeBoundary).not.toContain('expired state')
    expect(beforeBoundary).toContain('[Current high-confidence states]')
    expect(beforeBoundary).toContain('[Qualified states]')
    expect(beforeBoundary).toContain('uncertain old state [Temporal: possibly outdated state')
    expect(beforeBoundary).toContain('current state [Temporal: current state')

    now = 200
    const afterBoundary = (await presenter.buildInjection('deepchat', ''))?.payload.working ?? ''
    expect(afterBoundary).toContain('stable preference')
    expect(afterBoundary).not.toContain('current state')
  })

  it('refreshes the working blob after soft forget and restore', async () => {
    const { presenter, repo } = makePresenter(enabledConfig)
    repo.insert({
      id: 's1',
      agentId: 'deepchat',
      kind: 'semantic',
      content: 'stale redis preference',
      importance: 0.9,
      status: 'embedded'
    })
    presenter.refreshWorkingMemory('deepchat')
    expect((await presenter.buildInjection('deepchat', ''))?.payload.working).toContain(
      'stale redis preference'
    )

    expect(await presenter.forgetMemory('deepchat', 's1')).toEqual({ action: 'applied' })
    expect((await presenter.buildInjection('deepchat', ''))?.payload.working ?? '').not.toContain(
      'stale redis preference'
    )

    expect(presenter.restoreMemory('deepchat', 's1')).toEqual({ action: 'applied' })
    expect((await presenter.buildInjection('deepchat', ''))?.payload.working).toContain(
      'stale redis preference'
    )
  })

  it('continues past the first oversized working candidate page', () => {
    const { presenter, repo } = makePresenter(enabledConfig)
    const listWorkingCandidatesSpy = vi.spyOn(repo, 'listWorkingCandidates')
    for (let index = 0; index < 64; index += 1) {
      repo.insert({
        id: `long-${String(index).padStart(3, '0')}`,
        agentId: 'deepchat',
        kind: 'semantic',
        content: `oversized ${index} ${'x'.repeat(2000)}`,
        importance: 1,
        createdAt: 10_000 - index
      })
    }
    repo.insert({
      id: 'short-after-page',
      agentId: 'deepchat',
      kind: 'semantic',
      content: 'short fact after long candidates',
      importance: 0.9,
      createdAt: 1
    })

    presenter.refreshWorkingMemory('deepchat')

    const working = [...repo.rows.values()].find((row) => row.kind === 'working')
    expect(working?.content).toContain('short fact after long candidates')
    expect(listWorkingCandidatesSpy.mock.calls.length).toBeGreaterThan(1)
    expect(listWorkingCandidatesSpy.mock.calls[1][2]).toMatchObject({ id: 'long-063' })
  })

  it('lazy re-keys a legacy working row without bumping its decision revision', async () => {
    const { presenter, repo } = makePresenter(enabledConfig)
    const legacyKey = buildLegacyMemoryProvenanceKey('deepchat', 'working', WORKING_PROVENANCE_SEED)
    const row = repo.insert({
      id: 'legacy-working',
      agentId: 'deepchat',
      kind: 'working',
      content: '- legacy working fact',
      status: 'fts_only',
      provenanceKey: legacyKey
    })

    const injection = await presenter.buildInjection('deepchat', '')

    expect(injection?.payload.working).toContain('legacy working fact')
    expect(repo.getById(row.id)?.provenance_key).toBe(
      buildMemoryProvenanceKey('deepchat', 'working', WORKING_PROVENANCE_SEED)
    )
    expect(repo.getById(row.id)?.decision_revision).toBe(row.decision_revision)
  })
})
