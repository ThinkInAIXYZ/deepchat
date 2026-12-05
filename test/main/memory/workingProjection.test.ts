import { describe, expect, it } from 'vitest'

import {
  WORKING_PROJECTION_SECTION_LABELS,
  buildStructuredWorkingProjection
} from '@/memory/core/workingProjection'
import type { AgentMemoryRow } from '@/memory/domain/types'

function row(id: string, content: string, overrides: Partial<AgentMemoryRow> = {}): AgentMemoryRow {
  return {
    id,
    agent_id: 'agent-a',
    user_scope: null,
    scope_type: 'agent',
    scope_id: null,
    kind: 'semantic',
    category: null,
    content,
    importance: 0.8,
    status: 'fts_only',
    lifecycle_state: 'active',
    embedding_state: 'not_applicable',
    embedding_id: null,
    embedding_dim: null,
    embedding_model: null,
    source_session: null,
    provenance_key: null,
    is_anchor: 0,
    superseded_by: null,
    created_at: 1,
    last_accessed: null,
    access_count: 0,
    decay_score: null,
    source_entry_ids: null,
    confidence: 0.8,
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

describe('structured working projection', () => {
  it('classifies claims without turning plans or uncertain states into current facts', () => {
    const now = 200
    const rows = [
      row('current', 'The user currently works on Atlas.', {
        temporal_kind: 'state',
        valid_from: 100,
        valid_until: 300,
        temporal_confidence: 0.95,
        temporal_precision: 'exact',
        temporal_timezone: 'UTC'
      }),
      row('uncertain', 'The user may still use Redis.', {
        temporal_kind: 'state',
        valid_from: 0,
        valid_until: 100,
        temporal_confidence: 0.6,
        temporal_precision: 'exact',
        temporal_timezone: 'UTC'
      }),
      row('expired', 'The user definitely uses MongoDB.', {
        temporal_kind: 'state',
        valid_from: 0,
        valid_until: 100,
        temporal_confidence: 0.95,
        temporal_precision: 'exact',
        temporal_timezone: 'UTC'
      }),
      row('stable', 'The user prefers concise answers.', {
        category: 'user_preference'
      }),
      row('event', 'The Atlas migration review happened.', {
        temporal_kind: 'event',
        valid_from: 50,
        valid_until: 60,
        temporal_confidence: 0.9,
        temporal_precision: 'exact',
        temporal_timezone: 'UTC'
      }),
      row('future-event', 'The release review is scheduled.', {
        temporal_kind: 'event',
        valid_from: 300,
        valid_until: 320,
        temporal_confidence: 0.9,
        temporal_precision: 'exact',
        temporal_timezone: 'UTC'
      }),
      row('past-plan', 'The team planned to ship v2.', {
        temporal_kind: 'plan',
        valid_from: 0,
        valid_until: 100,
        temporal_confidence: 0.9,
        temporal_precision: 'exact',
        temporal_timezone: 'UTC'
      }),
      row('recurring', 'The user reviews metrics weekly.', {
        temporal_kind: 'recurring',
        valid_from: 100,
        valid_until: 300,
        temporal_confidence: 0.9,
        temporal_precision: 'week',
        temporal_timezone: 'UTC'
      }),
      row('reflection', 'The user values reversible migrations.', {
        kind: 'reflection'
      })
    ]
    const originalContent = rows.map((candidate) => candidate.content)

    const projection = buildStructuredWorkingProjection(rows, now, 2_000)

    expect(rows.map((candidate) => candidate.content)).toEqual(originalContent)
    expect(projection.content).toContain(WORKING_PROJECTION_SECTION_LABELS.currentState)
    expect(projection.content).toContain(WORKING_PROJECTION_SECTION_LABELS.qualifiedState)
    expect(projection.content).toContain(WORKING_PROJECTION_SECTION_LABELS.stableFact)
    expect(projection.content).toContain(WORKING_PROJECTION_SECTION_LABELS.recentEvent)
    expect(projection.content).toContain(WORKING_PROJECTION_SECTION_LABELS.plan)
    expect(projection.content).toContain(WORKING_PROJECTION_SECTION_LABELS.reflection)
    expect(projection.content).toContain(
      'The user currently works on Atlas. [Temporal: current state'
    )
    expect(projection.content).toContain(
      'The user may still use Redis. [Temporal: possibly outdated state'
    )
    expect(projection.content).not.toContain('The user definitely uses MongoDB.')
    expect(projection.content).toContain(
      'The team planned to ship v2. [Temporal: previously planned'
    )
    expect(projection.content).toContain('The user reviews metrics weekly. [Temporal: recurring')
    expect(projection.nextRefreshAt).toBe(300)
    expect(projection.droppedIds).toContain('expired')
  })

  it('is deterministic across input order and uses explicit stable tie-breakers', () => {
    const rows = [
      row('z-fact', 'Fact Z', { importance: 0.8, access_count: 2, created_at: 10 }),
      row('a-fact', 'Fact A', { importance: 0.8, access_count: 2, created_at: 10 }),
      row('older-event', 'Older event', {
        temporal_kind: 'event',
        valid_from: 10,
        temporal_confidence: 0.9,
        temporal_precision: 'day',
        temporal_timezone: 'UTC'
      }),
      row('newer-event', 'Newer event', {
        temporal_kind: 'event',
        valid_from: 20,
        temporal_confidence: 0.9,
        temporal_precision: 'day',
        temporal_timezone: 'UTC'
      }),
      row('later-plan', 'Later plan', {
        temporal_kind: 'plan',
        valid_from: 400,
        temporal_confidence: 0.9,
        temporal_precision: 'day',
        temporal_timezone: 'UTC'
      }),
      row('earlier-plan', 'Earlier plan', {
        temporal_kind: 'plan',
        valid_from: 300,
        temporal_confidence: 0.9,
        temporal_precision: 'day',
        temporal_timezone: 'UTC'
      })
    ]

    const first = buildStructuredWorkingProjection(rows, 100, 2_000)
    const second = buildStructuredWorkingProjection([...rows].reverse(), 100, 2_000)

    expect(second).toEqual(first)
    expect(first.content.indexOf('Fact A')).toBeLessThan(first.content.indexOf('Fact Z'))
    expect(first.content.indexOf('Newer event')).toBeLessThan(first.content.indexOf('Older event'))
    expect(first.content.indexOf('Earlier plan')).toBeLessThan(first.content.indexOf('Later plan'))
  })
})
