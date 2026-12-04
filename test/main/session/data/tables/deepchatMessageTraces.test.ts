import { describe, expect, it } from 'vitest'

const sqliteModule = await import('better-sqlite3-multiple-ciphers').catch(() => null)
const tableModule = sqliteModule
  ? await import('@/session/data/tables/deepchatMessageTraces')
  : null

const Database = sqliteModule?.default
const DeepChatMessageTracesTable = tableModule?.DeepChatMessageTracesTable
const TRACE_EVIDENCE_APPEND_INDEX_SCHEMA_VERSION =
  tableModule?.TRACE_EVIDENCE_APPEND_INDEX_SCHEMA_VERSION
const DatabaseCtor = Database!
const DeepChatMessageTracesTableCtor = DeepChatMessageTracesTable!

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

describeIfSqlite('DeepChatMessageTracesTable', () => {
  it('defines additive nullable attempt identity migration v45', () => {
    const db = new DatabaseCtor(':memory:')
    const table = new DeepChatMessageTracesTableCtor(db)
    db.exec(table.getMigrationSQL(13)!)
    db.prepare(
      `INSERT INTO deepchat_message_traces (
         id,
         message_id,
         session_id,
         provider_id,
         model_id,
         request_seq,
         endpoint,
         headers_json,
         body_json,
         truncated,
         created_at
       )
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`
    ).run('legacy', 'a1', 's1', 'openai', 'gpt-4o', 1, '/responses', '{}', '{}', 0, 100)

    expect(table.getMigrationSQL(45)).toContain(
      'ALTER TABLE deepchat_message_traces ADD COLUMN logical_round INTEGER'
    )
    expect(table.getMigrationSQL(45)).toContain(
      'ALTER TABLE deepchat_message_traces ADD COLUMN physical_attempt INTEGER'
    )

    db.exec(table.getMigrationSQL(45)!)

    expect(table.listByMessageId('a1')).toEqual([
      expect.objectContaining({
        id: 'legacy',
        request_seq: 1,
        logical_round: null,
        physical_attempt: null
      })
    ])
  })

  it('adds the session append index migration', () => {
    const db = new DatabaseCtor(':memory:')
    const table = new DeepChatMessageTracesTableCtor(db)
    table.createTable()
    db.exec('DROP INDEX idx_trace_session_append')

    expect(table.getLatestVersion()).toBe(TRACE_EVIDENCE_APPEND_INDEX_SCHEMA_VERSION)
    db.exec(table.getMigrationSQL(TRACE_EVIDENCE_APPEND_INDEX_SCHEMA_VERSION!)!)
    expect(
      db
        .prepare(
          `SELECT name FROM sqlite_master
           WHERE type = 'index' AND name = 'idx_trace_session_append'`
        )
        .get()
    ).toEqual({ name: 'idx_trace_session_append' })
  })
})
