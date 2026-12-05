import { describe, expect, it, vi } from 'vitest'

import { deriveLifecycle } from '@/memory/core/lifecycle'
import { ARCHIVE_AGE_MS } from '@/memory/core/lifecycle'
import { decayScore } from '@/memory/core/scoring'
import type { AgentMemoryRow } from '@/memory/domain/types'
import {
  MEMORY_ARCHIVE_CANDIDATE_LIFECYCLE_PREVIEW_LIMIT,
  MEMORY_ARCHIVE_CANDIDATE_LIFECYCLE_SCAN_LIMIT
} from '@shared/contracts/routes'
import { createFakeRepository, enabledConfig, makePresenter } from './support/memoryFakes'
import { deriveCanonicalStateFromLegacy } from '@/memory/domain/stateModel'

const DAY_MS = 24 * 60 * 60 * 1000
const NOW = 220 * DAY_MS

function makeRow(overrides: Partial<AgentMemoryRow> = {}): AgentMemoryRow {
  const status = overrides.status ?? 'embedded'
  const kind = overrides.kind ?? 'semantic'
  const state = deriveCanonicalStateFromLegacy({ status, kind })
  return {
    id: 'm1',
    agent_id: 'a',
    user_scope: null,
    scope_type: 'agent',
    scope_id: null,
    kind,
    category: null,
    content: 'redis memory',
    importance: 0.5,
    status,
    lifecycle_state: state.lifecycleState,
    embedding_state: state.embeddingState,
    embedding_id: null,
    embedding_dim: null,
    embedding_model: null,
    source_session: null,
    provenance_key: null,
    is_anchor: 0,
    superseded_by: null,
    created_at: NOW - 10 * DAY_MS,
    last_accessed: null,
    access_count: 1,
    decay_score: null,
    source_entry_ids: null,
    confidence: null,
    temporal_kind: 'atemporal',
    valid_from: null,
    valid_until: null,
    temporal_confidence: null,
    temporal_precision: null,
    temporal_timezone: null,
    last_consolidated_at: null,
    conflict_state: null,
    conflict_with: null,
    persona_state: null,
    decision_revision: 1,
    ...overrides
  }
}

describe('deriveLifecycle', () => {
  it('derives fresh, aging, stale, and archive candidate tiers from current decay state', () => {
    expect(
      deriveLifecycle(makeRow({ created_at: NOW - 30 * DAY_MS, access_count: 1 }), NOW).decayTier
    ).toBe('fresh')
    expect(
      deriveLifecycle(makeRow({ created_at: NOW - 90 * DAY_MS, access_count: 1 }), NOW).decayTier
    ).toBe('aging')

    const stale = deriveLifecycle(
      makeRow({ created_at: NOW - 220 * DAY_MS, access_count: 1, is_anchor: 1 }),
      NOW
    )
    expect(stale.decayTier).toBe('stale')
    expect(stale.archiveEligibility.eligible).toBe(false)

    const archiveCandidate = deriveLifecycle(
      makeRow({ created_at: NOW - 220 * DAY_MS, access_count: 1 }),
      NOW
    )
    expect(archiveCandidate.decayTier).toBe('archive_candidate')
    expect(archiveCandidate.archiveEligibility.eligible).toBe(true)
  })
})

describe('MemoryService.getLifecycle', () => {
  it('predicts archive candidates from a narrow prefilter and current decay state', () => {
    const repo = createFakeRepository()
    const nowSpy = vi.spyOn(Date, 'now').mockReturnValue(NOW)
    try {
      repo.insert({
        id: 'eligible-null',
        agentId: 'a',
        kind: 'semantic',
        content: 'eligible null',
        createdAt: NOW - 220 * DAY_MS
      })
      const eligibleStaleMaterialized = repo.insert({
        id: 'eligible-stale-materialized',
        agentId: 'a',
        kind: 'semantic',
        content: 'eligible stale materialized',
        createdAt: NOW - 220 * DAY_MS
      })
      eligibleStaleMaterialized.decay_score = 0.9
      const materializedOnly = repo.insert({
        id: 'materialized-only',
        agentId: 'a',
        kind: 'semantic',
        content: 'materialized only',
        importance: 1,
        createdAt: NOW - ARCHIVE_AGE_MS - DAY_MS
      })
      materializedOnly.decay_score = 0.01
      const accessed = repo.insert({
        id: 'accessed',
        agentId: 'a',
        kind: 'semantic',
        content: 'accessed',
        createdAt: NOW - 220 * DAY_MS
      })
      accessed.access_count = 1
      repo.insert({
        id: 'persona',
        agentId: 'a',
        kind: 'persona',
        content: 'persona',
        createdAt: NOW - 220 * DAY_MS
      })
      repo.insert({
        id: 'working',
        agentId: 'a',
        kind: 'working',
        content: 'working',
        createdAt: NOW - 220 * DAY_MS
      })
      const archived = repo.insert({
        id: 'archived',
        agentId: 'a',
        kind: 'semantic',
        content: 'archived',
        createdAt: NOW - 220 * DAY_MS
      })
      repo.seedArchived(archived.id)
      const superseded = repo.insert({
        id: 'superseded',
        agentId: 'a',
        kind: 'semantic',
        content: 'superseded',
        createdAt: NOW - 220 * DAY_MS
      })
      superseded.superseded_by = 'eligible-null'
      const anchored = repo.insert({
        id: 'anchored',
        agentId: 'a',
        kind: 'semantic',
        content: 'anchored',
        createdAt: NOW - 220 * DAY_MS
      })
      anchored.is_anchor = 1
      repo.insert({
        id: 'other-agent',
        agentId: 'b',
        kind: 'semantic',
        content: 'other',
        createdAt: NOW - 220 * DAY_MS
      })
      const { presenter } = makePresenter(enabledConfig, repo)
      const listSpy = vi.spyOn(repo, 'listArchiveCandidateLifecycleRows')

      const preview = presenter.getArchiveCandidateLifecyclePreview('a')
      const lifecycles = preview.lifecycles
      const ids = lifecycles.map((lifecycle) => lifecycle.memoryId)

      expect(listSpy).toHaveBeenCalledWith(
        'a',
        NOW - ARCHIVE_AGE_MS,
        MEMORY_ARCHIVE_CANDIDATE_LIFECYCLE_SCAN_LIMIT + 1
      )
      expect(preview.previewLimit).toBe(MEMORY_ARCHIVE_CANDIDATE_LIFECYCLE_PREVIEW_LIMIT)
      expect(preview.scanLimit).toBe(MEMORY_ARCHIVE_CANDIDATE_LIFECYCLE_SCAN_LIMIT)
      expect(preview.scanned).toBe(4)
      expect(preview.previewTruncated).toBe(false)
      expect(preview.scanTruncated).toBe(false)
      expect(ids).toEqual(['accessed', 'eligible-null', 'eligible-stale-materialized'])
      expect(lifecycles.every((lifecycle) => lifecycle.archiveEligibility.eligible)).toBe(true)
      expect(lifecycles[0].forget.decayScore).toBeLessThanOrEqual(lifecycles[1].forget.decayScore)
      expect(
        repo
          .listArchiveCandidateLifecycleRows('a', NOW - ARCHIVE_AGE_MS, 10)
          .every((row) => !Object.prototype.hasOwnProperty.call(row, 'content'))
      ).toBe(true)
    } finally {
      nowSpy.mockRestore()
    }
  })

  it('rejects wrong-agent and working single-memory reads', () => {
    const repo = createFakeRepository()
    repo.insert({ id: 'm1', agentId: 'a', kind: 'semantic', content: 'single' })
    repo.insert({ id: 'w1', agentId: 'a', kind: 'working', content: 'working' })
    const { presenter } = makePresenter(enabledConfig, repo)

    expect(presenter.getLifecycle('b', 'm1')).toBeNull()
    expect(presenter.getLifecycle('a', 'w1')).toBeNull()
  })

  it('matches archiveStale decisions after the existing decay refresh step', () => {
    const repo = createFakeRepository()
    const rows = [
      repo.insert({
        id: 'eligible',
        agentId: 'a',
        kind: 'semantic',
        content: 'eligible',
        createdAt: NOW - 220 * DAY_MS
      }),
      repo.insert({
        id: 'too-new',
        agentId: 'a',
        kind: 'semantic',
        content: 'too new',
        createdAt: NOW - 10 * DAY_MS
      }),
      repo.insert({
        id: 'accessed',
        agentId: 'a',
        kind: 'semantic',
        content: 'accessed',
        createdAt: NOW - 220 * DAY_MS
      }),
      repo.insert({
        id: 'recent-decay',
        agentId: 'a',
        kind: 'semantic',
        content: 'recent decay',
        createdAt: NOW - 220 * DAY_MS
      }),
      repo.insert({
        id: 'inactive',
        agentId: 'a',
        kind: 'semantic',
        content: 'inactive',
        createdAt: NOW - 220 * DAY_MS
      }),
      repo.insert({
        id: 'anchor',
        agentId: 'a',
        kind: 'semantic',
        content: 'anchor',
        isAnchor: true,
        createdAt: NOW - 220 * DAY_MS
      }),
      repo.insert({
        id: 'persona',
        agentId: 'a',
        kind: 'persona',
        content: 'persona',
        createdAt: NOW - 220 * DAY_MS
      })
    ]
    repo.insert({
      id: 'working',
      agentId: 'a',
      kind: 'working',
      content: 'working',
      createdAt: NOW - 220 * DAY_MS
    })
    rows[2].access_count = 1
    rows[3].last_accessed = NOW - DAY_MS
    rows[4].superseded_by = 'eligible'
    for (const row of repo.rows.values()) {
      repo.updateDecayScore(row.id, decayScore(row, NOW), null)
    }
    const { presenter } = makePresenter(enabledConfig, repo)
    const expectedArchived = rows
      .filter((row) => deriveLifecycle(row, NOW).archiveEligibility.eligible)
      .map((row) => row.id)
      .sort()

    expect(expectedArchived).toEqual(['accessed', 'eligible'])
    expect(presenter.archiveStale('a', NOW)).toBe(expectedArchived.length)
    expect(
      [...repo.rows.values()]
        .filter((row) => row.status === 'archived')
        .map((row) => row.id)
        .sort()
    ).toEqual(expectedArchived)
  })
})
