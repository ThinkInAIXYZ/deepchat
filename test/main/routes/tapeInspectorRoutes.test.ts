import { describe, expect, it } from 'vitest'
import { sessionsListTapeInspectorPageRoute } from '@shared/contracts/routes'

describe('Tape Inspector route contracts', () => {
  it('enforces directional entry cursors and bounded page sizes', () => {
    expect(
      sessionsListTapeInspectorPageRoute.input.safeParse({
        sessionId: 'session-1',
        mode: 'tail',
        cursor: { sort: 'entryId', entryId: 10 }
      }).success
    ).toBe(false)
    expect(
      sessionsListTapeInspectorPageRoute.input.safeParse({
        sessionId: 'session-1',
        mode: 'older',
        cursor: { sort: 'entryId', entryId: 10 }
      }).success
    ).toBe(false)
    expect(
      sessionsListTapeInspectorPageRoute.input.safeParse({
        sessionId: 'session-1',
        mode: 'newer',
        cursor: { sort: 'entryId', entryId: 10 },
        limit: 201
      }).success
    ).toBe(false)
    expect(
      sessionsListTapeInspectorPageRoute.input.safeParse({
        sessionId: 'session-1',
        expectedTapeIncarnationId: 'incarnation-1',
        mode: 'newer',
        cursor: { sort: 'entryId', entryId: 10 },
        limit: 200
      }).success
    ).toBe(true)
    expect(
      sessionsListTapeInspectorPageRoute.input.safeParse({
        sessionId: 'session-1',
        expectedTapeIncarnationId: 'incarnation-1',
        mode: 'older',
        sort: { column: 'name', direction: 'desc' },
        cursor: {
          sort: 'name',
          direction: 'desc',
          nameHash: '0'.repeat(64),
          entryId: 10,
          snapshotMaxEntryId: 20
        }
      }).success
    ).toBe(true)
    expect(
      sessionsListTapeInspectorPageRoute.input.safeParse({
        sessionId: 'session-1',
        expectedTapeIncarnationId: 'incarnation-1',
        mode: 'older',
        sort: { column: 'createdAt', direction: 'asc' },
        cursor: { sort: 'createdAt', createdAt: 100, entryId: 10 }
      }).success
    ).toBe(false)
  })
})
