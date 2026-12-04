import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { describe, expect, it, vi } from 'vitest'

vi.unmock('fs')
vi.unmock('node:fs')

const sqliteModule = await import('better-sqlite3-multiple-ciphers').catch(() => null)
const sqlitePresenterModule = sqliteModule
  ? await import('../../../../src/main/data/mainDatabase')
  : null
const sessionStoreModule = sqliteModule
  ? await import('../../../../src/main/session/data/settings')
  : null
const sessionDatabaseModule = sqliteModule
  ? await import('../../../../src/main/session/data/database')
  : null
const sessionTapeModule = sqliteModule
  ? await import('../../../../src/main/tape/application/sessionTape')
  : null
const sessionTranscriptModule = sqliteModule
  ? await import('../../../../src/main/session/data/transcript')
  : null
const effectiveTapeViewModule = sqliteModule
  ? await import('../../../../src/main/tape/domain/effectiveView')
  : null

const Database = sqliteModule?.default
const MainDatabase = sqlitePresenterModule?.MainDatabase
const SessionSettingsStore = sessionStoreModule?.SessionSettingsStore
const SessionDatabase = sessionDatabaseModule?.SessionDatabase
const SessionTape = sessionTapeModule?.SessionTape
const SessionTranscript = sessionTranscriptModule?.SessionTranscript
const buildEffectiveTapeView = effectiveTapeViewModule?.buildEffectiveTapeView
const MainDatabaseCtor = MainDatabase!
const SessionSettingsStoreCtor = SessionSettingsStore!
const SessionDatabaseCtor = SessionDatabase!
const SessionTapeCtor = SessionTape!
const SessionTranscriptCtor = SessionTranscript!
const buildEffectiveTapeViewFn = buildEffectiveTapeView!

let sqliteAvailable = false
if (Database) {
  try {
    const smokeDb = new Database(':memory:')
    smokeDb.close()
    sqliteAvailable = true
  } catch {
    sqliteAvailable = false
  }
}

const describeIfSqlite =
  sqliteAvailable || process.env.DEEPCHAT_REQUIRE_NATIVE_SQLITE === '1' ? describe : describe.skip

describeIfSqlite('SessionSettingsStore tape summary state', () => {
  function createStore() {
    const connection = new MainDatabaseCtor(':memory:')
    const database = new SessionDatabaseCtor(connection)
    const tape = new SessionTapeCtor(database)
    const store = new SessionSettingsStoreCtor(database, tape)
    return { connection, database, store }
  }

  it('reads identity, tool policy and memory cursors from the current connection after reopen', () => {
    const directory = mkdtempSync(join(tmpdir(), 'deepchat-session-resources-'))
    const connection = new MainDatabaseCtor(join(directory, 'agent.db'))
    const database = new SessionDatabaseCtor(connection)
    const store = new SessionSettingsStoreCtor(database, new SessionTapeCtor(database))
    try {
      database.newSessionsTable.create('parent', 'parent-agent', 'Parent', '/parent')
      database.newSessionsTable.create('child', 'child-agent', 'Child', '/child', {
        sessionKind: 'subagent',
        parentSessionId: 'parent',
        disabledAgentTools: ['exec'],
        orchestrationPolicy: 'proactive',
        toolModeOverride: 'minimal'
      })
      store.create('child', 'openai', 'fixture', 'default')
      store.updateMemoryCursorOrderSeq('child', 8)
      expect(store.getIdentity('missing')).toBeNull()
      expect(store.getIdentity('child')).toEqual({
        agentId: 'child-agent',
        parentSessionId: 'parent',
        kind: 'subagent',
        projectDir: '/child'
      })
      connection.reopen()
      expect(store.getIdentity('parent')?.agentId).toBe('parent-agent')
      expect(store.getOrchestrationPolicy('child')).toBe('proactive')
      expect(store.getToolModeOverride('child')).toBe('minimal')
      expect(store.getDisabledAgentTools('child')).toEqual(['exec'])
      expect(store.getMemoryCursorOrderSeq('child')).toBe(8)
      database.newSessionsTable.updateAgentId('child', 'transferred-agent')
      store.rewindMemoryCursorOrderSeq('child', 3)
      connection.reopen()
      expect(store.getIdentity('child')?.agentId).toBe('transferred-agent')
      expect(store.getMemoryCursorOrderSeq('child')).toBe(3)
    } finally {
      connection.close()
      rmSync(directory, { recursive: true, force: true })
    }
  })

  it('normalizes summaries and prior summary hints read from reconstruction anchors', () => {
    const { connection, database, store } = createStore()

    store.create('s1', 'openai', 'gpt-4o', 'full_access')
    store.create('s2', 'openai', 'gpt-4o', 'full_access')
    store.create('s3', 'openai', 'gpt-4o', 'full_access')
    database.deepchatTapeEntriesTable.appendAnchor({
      sessionId: 's1',
      name: 'auto_handoff/context_overflow',
      state: {
        summary: '   ',
        priorSummary: '  last valid summary  ',
        cursorOrderSeq: 8,
        reason: 'summary_unavailable'
      },
      createdAt: 120
    })
    database.deepchatTapeEntriesTable.appendAnchor({
      sessionId: 's2',
      name: 'compaction/auto',
      state: {
        summary: '  generated summary  ',
        cursorOrderSeq: 5
      },
      createdAt: 130
    })
    database.deepchatTapeEntriesTable.appendAnchor({
      sessionId: 's3',
      name: 'compaction/auto',
      state: {
        summary: '   ',
        summaryText: '  legacy summary  ',
        cursorOrderSeq: 6
      },
      createdAt: 140
    })

    expect(store.getSummaryState('s1')).toEqual({
      summaryText: 'last valid summary',
      summaryCursorOrderSeq: 8,
      summaryUpdatedAt: null
    })
    expect(store.getSummaryState('s2')).toEqual({
      summaryText: 'generated summary',
      summaryCursorOrderSeq: 5,
      summaryUpdatedAt: 130
    })
    expect(store.getSummaryState('s3')).toEqual({
      summaryText: 'legacy summary',
      summaryCursorOrderSeq: 6,
      summaryUpdatedAt: 140
    })

    connection.close()
  })

  it('uses reset anchors to invalidate older compaction anchors', () => {
    const { connection, database, store } = createStore()

    store.create('s1', 'openai', 'gpt-4o', 'full_access')
    store.compareAndSetSummaryState(
      's1',
      {
        summaryText: null,
        summaryCursorOrderSeq: 1,
        summaryUpdatedAt: null
      },
      {
        summaryText: 'summary before edit',
        summaryCursorOrderSeq: 4,
        summaryUpdatedAt: 100
      },
      {
        name: 'compaction/auto',
        state: {
          summary: 'summary before edit',
          cursorOrderSeq: 4
        }
      }
    )

    store.resetSummaryState('s1')

    expect(store.getSummaryState('s1')).toEqual({
      summaryText: null,
      summaryCursorOrderSeq: 1,
      summaryUpdatedAt: null
    })
    expect(database.deepchatTapeEntriesTable.getLatestSummaryAnchor('s1')).toMatchObject({
      name: 'summary/reset'
    })

    connection.close()
  })
})

describeIfSqlite('Session transcript and Tape order consistency', () => {
  it('reconciles committed and stale compaction markers from Tape attempt identity', () => {
    const connection = new MainDatabaseCtor(':memory:')
    try {
      const database = new SessionDatabaseCtor(connection)
      const tape = new SessionTapeCtor(database)
      const transcript = new SessionTranscriptCtor(database, tape, undefined, tape)
      const summarizedMarkerId = transcript.createCompactionMessage('s1', 1, 'compacting', null, {
        compactionAttemptId: 'summarized-attempt'
      })
      tape.appendAnchor({
        sessionId: 's1',
        name: 'compaction/auto',
        state: {
          compactionAttemptId: 'summarized-attempt',
          summary: 'durable summary',
          cursorOrderSeq: 2
        },
        createdAt: 100
      })
      const boundaryMarkerId = transcript.createCompactionMessage('s1', 2, 'compacting', null, {
        compactionAttemptId: 'boundary-attempt'
      })
      tape.appendAnchor({
        sessionId: 's1',
        name: 'compaction/auto',
        state: {
          compactionAttemptId: 'boundary-attempt',
          cursorOrderSeq: 3,
          reason: 'summary_unavailable'
        },
        createdAt: 101
      })
      tape.appendAnchor({
        sessionId: 's1',
        name: 'handoff/later',
        state: { summary: 'later handoff', cursorOrderSeq: 4 },
        createdAt: 102
      })
      const staleMarkerId = transcript.createCompactionMessage('s1', 3, 'compacting', null, {
        compactionAttemptId: 'stale-attempt'
      })
      database.deepchatMessagesTable.insert({
        id: 'legacy-marker',
        sessionId: 's1',
        orderSeq: 4,
        role: 'assistant',
        content: '[]',
        status: 'sent',
        metadata: JSON.stringify({
          messageType: 'compaction',
          compactionStatus: 'compacting',
          summaryUpdatedAt: null
        })
      })

      expect(transcript.reconcileCompactionMessages()).toEqual({
        compacted: 2,
        retracted: 2,
        failed: 0
      })
      expect(JSON.parse(transcript.getMessage(summarizedMarkerId)?.metadata ?? '{}')).toMatchObject(
        {
          compactionStatus: 'compacted',
          compactionAttemptId: 'summarized-attempt',
          summaryUpdatedAt: 100
        }
      )
      expect(JSON.parse(transcript.getMessage(boundaryMarkerId)?.metadata ?? '{}')).toMatchObject({
        compactionStatus: 'compacted',
        compactionAttemptId: 'boundary-attempt',
        compactionBoundaryReason: 'summary_unavailable',
        summaryUpdatedAt: null
      })
      expect(transcript.getMessage(staleMarkerId)).toBeNull()
      expect(transcript.getMessage('legacy-marker')).toBeNull()

      const retractions = database.deepchatTapeEntriesTable
        .getBySession('s1')
        .filter((row) => row.name === 'message/retracted')
        .map((row) => JSON.parse(row.payload_json) as { data: Record<string, unknown> })
      expect(retractions.map((payload) => payload.data)).toEqual(
        expect.arrayContaining([
          expect.objectContaining({
            messageId: staleMarkerId,
            reason: 'stale_compaction_marker_recovered'
          }),
          expect.objectContaining({
            messageId: 'legacy-marker',
            reason: 'stale_compaction_marker_recovered'
          })
        ])
      )
      expect(transcript.reconcileCompactionMessages()).toEqual({
        compacted: 0,
        retracted: 0,
        failed: 0
      })
    } finally {
      connection.close()
    }
  })

  it('does not rewrite tool facts for repeated shifts or the following backfill', () => {
    const connection = new MainDatabaseCtor(':memory:')
    try {
      const database = new SessionDatabaseCtor(connection)
      const tape = new SessionTapeCtor(database)
      const transcript = new SessionTranscriptCtor(database, tape)
      const assistantMessageId = transcript.createAssistantMessage('s1', 1)
      transcript.finalizeAssistantMessage(
        assistantMessageId,
        [
          {
            type: 'tool_call',
            status: 'success',
            timestamp: 100,
            tool_call: {
              id: 'tool-1',
              name: 'search',
              params: '{"q":"stable"}',
              response: 'stable tool response'
            }
          }
        ],
        '{}'
      )
      const readToolRows = () =>
        database.deepchatTapeEntriesTable
          .getBySession('s1')
          .filter((row) => row.kind === 'tool_call' || row.kind === 'tool_result')

      expect(readToolRows()).toHaveLength(2)
      transcript.createCompactionMessageAtOrderSeq('s1', 1, 'compacting', null, {
        compactionAttemptId: 'compaction-attempt-1',
        shiftExistingMessages: true
      })
      transcript.createCompactionMessageAtOrderSeq('s1', 1, 'compacting', null, {
        compactionAttemptId: 'compaction-attempt-2',
        shiftExistingMessages: true
      })
      expect(readToolRows()).toHaveLength(2)

      tape.ensureSessionTapeReady('s1', transcript)

      const persistedToolRows = readToolRows()
      expect(persistedToolRows).toHaveLength(2)
      expect(persistedToolRows.map((row) => JSON.parse(row.payload_json).orderSeq)).toEqual([1, 1])
      const effectiveToolRows = buildEffectiveTapeViewFn(
        database.deepchatTapeEntriesTable.getBySession('s1'),
        { includePending: false }
      ).rows.filter((row) => row.kind === 'tool_call' || row.kind === 'tool_result')
      expect(effectiveToolRows.map((row) => JSON.parse(row.payload_json).orderSeq)).toEqual([3, 3])
      expect(
        tape.search('s1', 'stable tool response', { kinds: ['tool_result'] })[0]?.refs?.orderSeq
      ).toBe(3)
    } finally {
      connection.close()
    }
  })

  it('records replacements for messages shifted by compaction insertion', () => {
    const connection = new MainDatabaseCtor(':memory:')
    try {
      const database = new SessionDatabaseCtor(connection)
      const tape = new SessionTapeCtor(database)
      const transcript = new SessionTranscriptCtor(database, tape)
      const firstMessageId = transcript.createUserMessage('s1', 1, {
        text: 'first',
        files: [],
        links: [],
        search: false,
        think: false
      })
      const shiftedMessageId = transcript.createUserMessage('s1', 2, {
        text: 'second',
        files: [],
        links: [],
        search: false,
        think: false
      })

      const shiftedCompactionMessageId = transcript.createCompactionMessageAtOrderSeq(
        's1',
        2,
        'compacting',
        null,
        { compactionAttemptId: 'compaction-attempt-1', shiftExistingMessages: true }
      )
      const latestCompactionMessageId = transcript.createCompactionMessageAtOrderSeq(
        's1',
        2,
        'compacting',
        null,
        { compactionAttemptId: 'compaction-attempt-2', shiftExistingMessages: true }
      )

      expect(
        transcript.getMessages('s1').map((record) => ({ id: record.id, orderSeq: record.orderSeq }))
      ).toEqual([
        { id: firstMessageId, orderSeq: 1 },
        { id: latestCompactionMessageId, orderSeq: 2 },
        { id: shiftedCompactionMessageId, orderSeq: 3 },
        { id: shiftedMessageId, orderSeq: 4 }
      ])
      const tapeRows = database.deepchatTapeEntriesTable.getBySession('s1')
      expect(
        buildEffectiveTapeViewFn(tapeRows, {
          includePending: true
        }).messageRecords.map((record) => ({ id: record.id, orderSeq: record.orderSeq }))
      ).toEqual([
        { id: firstMessageId, orderSeq: 1 },
        { id: shiftedMessageId, orderSeq: 4 }
      ])

      const shiftedCompactionFacts = tapeRows.filter(
        (row) => row.source_id === shiftedCompactionMessageId
      )
      expect(shiftedCompactionFacts.map((row) => row.name)).toEqual([
        'message/compaction_indicator',
        'message/compaction_indicator'
      ])
      expect(
        shiftedCompactionFacts.map(
          (row) => (JSON.parse(row.payload_json) as { data: { orderSeq: number } }).data.orderSeq
        )
      ).toEqual([2, 3])
      expect(JSON.parse(shiftedCompactionFacts[1].meta_json)).toMatchObject({
        correction: true,
        reason: 'compaction_order_shifted',
        orderSeq: 3
      })
      expect(shiftedCompactionFacts[1].provenance_key).toContain(':order_seq:3')
      expect(
        tapeRows.some(
          (row) =>
            row.source_id === shiftedCompactionMessageId &&
            row.kind === 'message' &&
            row.name === 'message/assistant'
        )
      ).toBe(false)
    } finally {
      connection.close()
    }
  })
})
