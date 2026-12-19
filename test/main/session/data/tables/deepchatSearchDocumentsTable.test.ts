import { afterEach, beforeEach, expect, it } from 'vitest'
import { DeepChatMessagesTable } from '@/session/data/tables/deepchatMessages'
import { DeepChatSearchDocumentsTable } from '@/session/data/tables/deepchatSearchDocuments'
import { NewSessionsTable } from '@/session/data/tables/newSessions'
import { SessionHistorySearch } from '@/session/sessionHistorySearch'
import { Database, nativeSqliteDescribeIf } from '../../../nativeSqliteHarness'

const DatabaseCtor = Database!
const describeIfNativeSqlite = nativeSqliteDescribeIf()

describeIfNativeSqlite('session history LIKE search', () => {
  let db: InstanceType<typeof DatabaseCtor>
  let search: DeepChatSearchDocumentsTable

  beforeEach(() => {
    db = new DatabaseCtor(':memory:')
    new NewSessionsTable(db).createTable()
    new DeepChatMessagesTable(db).createTable()
    search = new DeepChatSearchDocumentsTable(db)
    search.createTable()
  })

  afterEach(() => db.close())

  it.each([
    ['%', 'rate is 50% today', 'rate is 50 today'],
    ['_', 'call my_func now', 'call myXfunc now'],
    ['\\', 'open C:\\temp now', 'open C:/temp now']
  ])('matches %s literally in indexed documents', (query, matching, other) => {
    for (const [documentKey, content] of [
      ['matching', matching],
      ['other', other]
    ]) {
      search.upsert({
        documentKey,
        sessionId: 'session',
        documentKind: 'message',
        title: 'Notes',
        content
      })
    }

    expect(search.searchLike(query, 10).map((row) => row.document_key)).toEqual(['matching'])
  })

  it.each(['50%', 'my_func'])(
    'does not let wildcard matches of %s crowd out the unindexed message fallback',
    async (query) => {
      db.prepare(
        `INSERT INTO new_sessions
         (id, agent_id, title, project_dir, is_draft, session_kind, created_at, updated_at)
         VALUES ('session', 'agent', 'Notes', NULL, 0, 'regular', 1, 1)`
      ).run()
      const insert = db.prepare(
        `INSERT INTO deepchat_messages
         (id, session_id, order_seq, role, content, status, created_at, updated_at)
         VALUES (?, 'session', ?, 'user', ?, 'sent', ?, ?)`
      )
      insert.run('literal', 1, JSON.stringify({ text: query }), 1, 1)
      for (let index = 2; index <= 5; index += 1) {
        const text = JSON.stringify({ text: '500 myXfunc' })
        insert.run(`other-${index}`, index, text, index, index)
      }
      const service = new SessionHistorySearch(
        { getDatabase: () => db, deepchatSearchDocumentsTable: search } as never,
        { get: () => null } as never
      )

      await expect(service.search(query, { limit: 1 })).resolves.toEqual([
        expect.objectContaining({ messageId: 'literal' })
      ])
    }
  )
})
