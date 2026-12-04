import { describe, expect, it } from 'vitest'
import { buildTapeProviderAttemptEvent } from '@/tape/domain/providerAttempt'

const sqliteModule = await import('better-sqlite3-multiple-ciphers').catch(() => null)
const tableModule = sqliteModule
  ? await import('@/tape/infrastructure/sqlite/tapeEntryStore')
  : null
const lifecycleModule = sqliteModule
  ? await import('@/tape/infrastructure/sqlite/tapeLifecycleAdapter')
  : null

const Database = sqliteModule?.default
const DeepChatTapeEntriesTable = tableModule?.DeepChatTapeEntriesTable
const SqliteTapeLifecycleAdapter = lifecycleModule?.SqliteTapeLifecycleAdapter
const DatabaseCtor = Database!
const DeepChatTapeEntriesTableCtor = DeepChatTapeEntriesTable!
const SqliteTapeLifecycleAdapterCtor = SqliteTapeLifecycleAdapter!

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

const describeIfSqlite = sqliteAvailable ? describe : describe.skip

describeIfSqlite('DeepChatTapeEntriesTable', () => {
  function createTable() {
    const db = new DatabaseCtor(':memory:')
    const table = new DeepChatTapeEntriesTableCtor(db)
    table.createTable()
    const lifecycle = new SqliteTapeLifecycleAdapterCtor(db)
    return { db, table, lifecycle }
  }

  it('filters non-context history by exact name without truncating or crossing sessions', () => {
    const { db, table } = createTable()
    try {
      const expected = Array.from({ length: 25 }, (_, index) =>
        table.appendAnchor({
          sessionId: 's1',
          name: 'plugin/context-hook',
          state: { invocationId: `hook-${index}` }
        })
      )
      table.appendAnchor({ sessionId: 's1', name: 'plugin/context-hook-extra', state: {} })
      table.appendAnchor({ sessionId: 's2', name: 'plugin/context-hook', state: {} })
      db.prepare(
        `INSERT INTO deepchat_tape_entries
           (session_id, entry_id, kind, name, payload_json, meta_json, created_at)
         VALUES ('s1', 100, 'context', 'plugin/context-hook', '{}', '{}', 1)`
      ).run()

      expect(table.getBySessionExcludingContext('s1', 'plugin/context-hook')).toEqual(expected)
      expect(table.getBySessionExcludingContext('s1')).toHaveLength(26)
      expect(table.getBySessionExcludingContext('s1', 'plugin/%')).toEqual([])
      expect(table.getBySessionExcludingContext('missing', 'plugin/context-hook')).toEqual([])
    } finally {
      db.close()
    }
  })

  it('reads the latest matching provider pressure after a reconstruction anchor by index', () => {
    const { db, table } = createTable()
    const buildAttempt = (providerId: string, modelId: string) =>
      buildTapeProviderAttemptEvent({
        sessionId: 's1',
        messageId: `message-${providerId}-${modelId}`,
        logicalRound: 1,
        requestSeq: 1,
        physicalAttempt: 1,
        requestOrigin: 'chat',
        attemptOrigin: 'initial',
        providerId,
        modelId,
        status: 'completed',
        stopReason: 'complete',
        failureClassification: null,
        retryDecision: 'none',
        httpStatus: null,
        errorCode: null,
        retryDelayMs: null,
        usage: { inputTokens: 1_001, outputTokens: 1, totalTokens: 1_002 },
        contextPressure: {
          kind: 'successful_prompt_overflow',
          contextWindowTokens: 1_000,
          thresholdTokens: 1_000
        }
      })
    const appendAttempt = (data: object) =>
      table.appendProviderAttemptEvent({
        sessionId: 's1',
        name: 'provider/attempt_completed',
        data: { ...data }
      })

    const legacy = { ...buildAttempt('provider-1', 'model-1'), schemaVersion: 2 } as Record<
      string,
      unknown
    >
    delete legacy.contextPressure
    appendAttempt(legacy)
    const settled = appendAttempt(buildAttempt('provider-1', 'model-1'))
    table.appendAnchor({
      sessionId: 's1',
      name: 'compaction/auto',
      state: { summary: 'settled old pressure', cursorOrderSeq: 3 }
    })
    appendAttempt({ ...buildAttempt('provider-1', 'model-1'), contextPressure: null })
    appendAttempt({
      ...buildAttempt('provider-1', 'model-1'),
      contextPressure: { kind: 'invalid', contextWindowTokens: 1_000, thresholdTokens: 1_000 }
    })
    appendAttempt(buildAttempt('provider-2', 'model-1'))
    appendAttempt(buildAttempt('provider-1', 'model-2'))
    const latest = appendAttempt(buildAttempt('provider-1', 'model-1'))

    expect(
      table.getLatestProviderContextPressureEvent('s1', 'provider-1', 'model-1', settled.entry_id)
    ).toMatchObject({ entry_id: latest.entry_id })
    expect(
      table.getLatestProviderContextPressureEvent('s1', 'provider-1', 'model-1', latest.entry_id)
    ).toBeUndefined()
    expect(
      table.getLatestProviderContextPressureEvent('s1', 'provider-3', 'model-1', 0)
    ).toBeUndefined()

    const plan = db
      .prepare(
        `EXPLAIN QUERY PLAN SELECT *
         FROM deepchat_tape_entries
         WHERE session_id = ?
           AND kind = 'event'
           AND name = 'provider/attempt_completed'
           AND (CASE WHEN json_valid(payload_json)
             THEN json_extract(payload_json, '$.data.schemaVersion') END) = 3
           AND (CASE WHEN json_valid(payload_json)
             THEN json_extract(payload_json, '$.data.providerId') END) = ?
           AND (CASE WHEN json_valid(payload_json)
             THEN json_extract(payload_json, '$.data.modelId') END) = ?
           AND (CASE WHEN json_valid(payload_json)
             THEN json_extract(payload_json, '$.data.contextPressure.kind') END)
             IN ('successful_prompt_overflow', 'zero_output_length_at_limit')
           AND entry_id > ?
         ORDER BY entry_id DESC
         LIMIT 1`
      )
      .all('s1', 'provider-1', 'model-1', settled.entry_id) as Array<{ detail: string }>
    expect(
      plan.some((row) => /idx_deepchat_tape_entries_provider_context_pressure/i.test(row.detail))
    ).toBe(true)

    db.close()
  })

  it('reports an unreadable bootstrap anchor as a missing incarnation instead of throwing', () => {
    const { db, table } = createTable()
    table.ensureBootstrapAnchor('s1')
    expect(table.getBootstrapIncarnation('s1')).toEqual(expect.any(String))

    db.prepare(
      "UPDATE deepchat_tape_entries SET meta_json = '{not json' WHERE session_id = 's1' AND entry_id = 1"
    ).run()

    expect(table.getBootstrapIncarnation('s1')).toBeUndefined()

    db.close()
  })
})
