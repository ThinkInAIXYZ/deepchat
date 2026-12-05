import { describe, expect, it } from 'vitest'

import {
  ATEMPORAL_MEMORY_METADATA,
  MEMORY_TEMPORAL_PREVIOUS_PLAN_FACTOR,
  evaluateMemoryTemporalPolicy,
  normalizeMemoryTemporalMetadata,
  reconcileEquivalentClaimTemporalMetadata,
  resolveMergedClaimTemporalMetadata
} from '@/memory/core/temporal'
import { parseMemoryCandidates } from '@/memory/core/extraction'

describe('memory temporal metadata', () => {
  it('degrades invalid timestamps and inverted intervals to atemporal', () => {
    expect(
      normalizeMemoryTemporalMetadata({
        temporalKind: 'plan',
        validFrom: '2026-07-01',
        temporalConfidence: 1,
        temporalPrecision: 'day',
        timeZone: 'UTC'
      })
    ).toEqual(ATEMPORAL_MEMORY_METADATA)
    expect(
      normalizeMemoryTemporalMetadata({
        temporalKind: 'event',
        validFrom: '2026-02-31T00:00:00Z',
        temporalConfidence: 1,
        temporalPrecision: 'day',
        timeZone: 'UTC'
      })
    ).toEqual(ATEMPORAL_MEMORY_METADATA)
    expect(
      normalizeMemoryTemporalMetadata({
        temporalKind: 'event',
        validFrom: '2026-01-01T00:00:00+14:30',
        temporalConfidence: 1,
        temporalPrecision: 'day',
        timeZone: 'UTC'
      })
    ).toEqual(ATEMPORAL_MEMORY_METADATA)
    expect(
      normalizeMemoryTemporalMetadata({
        temporalKind: 'state',
        validFrom: 20,
        validUntil: 10,
        temporalConfidence: 1,
        temporalPrecision: 'exact',
        timeZone: 'UTC'
      })
    ).toEqual(ATEMPORAL_MEMORY_METADATA)
  })

  it('preserves one-sided metadata and degrades only conflicting temporal interpretations', () => {
    const currentState = normalizeMemoryTemporalMetadata({
      temporalKind: 'state',
      validFrom: 100,
      validUntil: 200,
      temporalConfidence: 0.7,
      temporalPrecision: 'exact',
      timeZone: 'UTC'
    })
    const strongerState = { ...currentState, temporalConfidence: 0.9 }
    const differentState = { ...strongerState, validFrom: 120 }

    expect(
      reconcileEquivalentClaimTemporalMetadata(ATEMPORAL_MEMORY_METADATA, currentState)
    ).toEqual(currentState)
    expect(reconcileEquivalentClaimTemporalMetadata(currentState, strongerState)).toEqual(
      strongerState
    )
    expect(reconcileEquivalentClaimTemporalMetadata(currentState, differentState)).toEqual(
      currentState
    )
    expect(
      resolveMergedClaimTemporalMetadata(currentState, differentState, {
        existing: false,
        incoming: false
      })
    ).toEqual(ATEMPORAL_MEMORY_METADATA)
    expect(
      resolveMergedClaimTemporalMetadata(currentState, ATEMPORAL_MEMORY_METADATA, {
        existing: false,
        incoming: false
      })
    ).toEqual(currentState)
    expect(
      resolveMergedClaimTemporalMetadata(ATEMPORAL_MEMORY_METADATA, differentState, {
        existing: false,
        incoming: false
      })
    ).toEqual(differentState)
    expect(
      resolveMergedClaimTemporalMetadata(currentState, differentState, {
        existing: false,
        incoming: true
      })
    ).toEqual(differentState)
  })

  it('keeps events, plans, and recurrences semantically distinct after their intervals', () => {
    const base = {
      validFrom: Date.parse('2026-07-01T00:00:00+08:00'),
      validUntil: Date.parse('2026-08-01T00:00:00+08:00'),
      temporalConfidence: 0.95,
      temporalPrecision: 'month' as const,
      temporalTimeZone: 'Asia/Shanghai'
    }
    const now = Date.parse('2026-08-02T00:00:00+08:00')

    const event = evaluateMemoryTemporalPolicy({ ...base, temporalKind: 'event' }, now)
    expect(event).toMatchObject({ eligible: true, status: 'historical', scoreFactor: 1 })
    expect(event.annotation).toContain('2026-07')
    expect(event.annotation).toContain('until 2026-08')

    const plan = evaluateMemoryTemporalPolicy({ ...base, temporalKind: 'plan' }, now)
    expect(plan).toMatchObject({
      eligible: true,
      status: 'previously_planned',
      scoreFactor: MEMORY_TEMPORAL_PREVIOUS_PLAN_FACTOR
    })
    expect(plan.annotation).toContain('previously planned')
    expect(plan.annotation).not.toContain('completed')

    const recurring = evaluateMemoryTemporalPolicy({ ...base, temporalKind: 'recurring' }, now)
    expect(recurring).toMatchObject({ eligible: true, status: 'ended_recurrence' })
    expect(recurring.annotation).toContain('known window ended')

    const futureRecurrence = evaluateMemoryTemporalPolicy(
      {
        ...base,
        temporalKind: 'recurring',
        validFrom: Date.parse('2026-09-01T00:00:00+08:00'),
        validUntil: Date.parse('2026-10-01T00:00:00+08:00')
      },
      now
    )
    expect(futureRecurrence).toMatchObject({ eligible: true, status: 'future_recurrence' })
    expect(futureRecurrence.annotation).toContain('starts in the future')
  })

  it('formats week, quarter, and year precision without inventing exact times', () => {
    const validFrom = Date.parse('2026-07-06T00:00:00Z')
    const base = {
      temporalKind: 'event' as const,
      validFrom,
      validUntil: null,
      temporalConfidence: 0.9,
      temporalTimeZone: 'UTC'
    }
    expect(
      evaluateMemoryTemporalPolicy({ ...base, temporalPrecision: 'week' }, validFrom).annotation
    ).toContain('from 2026-07-06')
    expect(
      evaluateMemoryTemporalPolicy({ ...base, temporalPrecision: 'quarter' }, validFrom).annotation
    ).toContain('from 2026-Q3')
    expect(
      evaluateMemoryTemporalPolicy({ ...base, temporalPrecision: 'year' }, validFrom).annotation
    ).toContain('from 2026')
  })
})

describe('temporal extraction contract', () => {
  it('accepts the structured payload and retains legacy arrays', () => {
    const structured = parseMemoryCandidates(
      JSON.stringify({
        memories: [
          {
            category: 'task_outcome',
            content: 'The release is planned for tomorrow.',
            importance: 0.8,
            temporal: {
              temporalKind: 'plan',
              validFrom: '2026-07-27T00:00:00+08:00',
              validUntil: '2026-07-28T00:00:00+08:00',
              temporalConfidence: 0.95,
              temporalPrecision: 'day',
              timeZone: 'Asia/Shanghai'
            }
          }
        ]
      })
    )
    expect(structured.ok).toBe(true)
    if (!structured.ok) throw new Error('expected structured extraction to parse')
    expect(structured.candidates[0].temporal).toMatchObject({
      temporalKind: 'plan',
      validFrom: Date.parse('2026-07-27T00:00:00+08:00'),
      temporalPrecision: 'day'
    })

    const legacy = parseMemoryCandidates('[{"content":"The repository uses pnpm."}]')
    expect(legacy).toMatchObject({
      ok: true,
      candidates: [{ content: 'The repository uses pnpm.' }]
    })
  })

  it('rejects malformed temporal candidates independently', () => {
    const parsed = parseMemoryCandidates(
      JSON.stringify({
        memories: [
          {
            category: 'task_outcome',
            content: 'Malformed outcome must not become permanent.',
            temporal: {
              temporalKind: 'event',
              validFrom: '2026-02-31T00:00:00Z',
              temporalConfidence: 0.9,
              temporalPrecision: 'day',
              timeZone: 'UTC'
            }
          },
          {
            category: 'task_outcome',
            content: 'The valid outcome remains.',
            temporal: {
              temporalKind: 'event',
              validFrom: '2026-07-27T00:00:00Z',
              temporalConfidence: 0.9,
              temporalPrecision: 'day',
              timeZone: 'UTC'
            }
          },
          {
            category: 'project_fact',
            content: 'A malformed temporal container is rejected.',
            temporal: 'tomorrow'
          },
          {
            category: 'project_fact',
            content: 'Legacy atemporal candidates remain compatible.'
          }
        ]
      })
    )

    expect(parsed).toMatchObject({
      ok: true,
      candidates: [
        {
          content: 'The valid outcome remains.',
          temporal: { temporalKind: 'event' }
        },
        {
          content: 'Legacy atemporal candidates remain compatible.'
        }
      ]
    })
  })
})
