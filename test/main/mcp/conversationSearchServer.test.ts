import { Client, InMemoryTransport } from '@modelcontextprotocol/client'
import { afterEach, beforeEach, expect, it } from 'vitest'
import { ConversationSearchServer } from '@/mcp/inMemoryServers/conversationSearchServer'
import { DeepChatMessagesTable } from '@/session/data/tables/deepchatMessages'
import { NewSessionsTable } from '@/session/data/tables/newSessions'
import { Database, nativeSqliteDescribeIf } from '../nativeSqliteHarness'

const DatabaseCtor = Database!
const describeIfNativeSqlite = nativeSqliteDescribeIf()

describeIfNativeSqlite('conversation search LIKE wildcards', () => {
  let db: InstanceType<typeof DatabaseCtor>
  let client: Client

  beforeEach(async () => {
    db = new DatabaseCtor(':memory:')
    new NewSessionsTable(db).createTable()
    new DeepChatMessagesTable(db).createTable()
    const server = new ConversationSearchServer(
      { getDatabase: () => db } as never,
      { get: () => null } as never,
      { getMessages: () => [] } as never,
      { get: () => null } as never
    )
    const [clientTransport, serverTransport] = InMemoryTransport.createLinkedPair()
    server.startServer(serverTransport)
    client = new Client({ name: 'test', version: '1' })
    await client.connect(clientTransport)
  })

  afterEach(async () => {
    await client.close()
    db.close()
  })

  function insertSession(id: string, title: string, updatedAt: number): void {
    db.prepare(
      `INSERT INTO new_sessions
       (id, agent_id, title, project_dir, is_draft, session_kind, created_at, updated_at)
       VALUES (?, 'agent', ?, NULL, 0, 'regular', ?, ?)`
    ).run(id, title, updatedAt, updatedAt)
  }

  function insertMessage(id: string, sessionId: string, content: string, createdAt: number): void {
    db.prepare(
      `INSERT INTO deepchat_messages
       (id, session_id, order_seq, role, content, status, created_at, updated_at)
       VALUES (?, ?, ?, 'user', ?, 'sent', ?, ?)`
    ).run(id, sessionId, createdAt, content, createdAt, createdAt)
  }

  async function callSearch(name: string, args: Record<string, unknown>) {
    const result = await client.callTool({ name, arguments: args })
    const content = result.content as Array<{ type: string; text?: string }>
    const text = content.find((block) => block.type === 'text')?.text
    if (!text) throw new Error(`no text from ${name}`)
    return JSON.parse(text) as {
      conversations?: Array<{ id: string }>
      messages?: Array<{ id: string }>
      total: number
    }
  }

  it.each([
    ['%', 'rate is 50% today', 'rate is 50 today'],
    ['_', 'call my_func now', 'call myXfunc now'],
    ['\\', 'open C:\\temp now', 'open C:/temp now']
  ])('search_messages matches %s literally', async (query, matching, other) => {
    insertSession('session', 'Notes', 1)
    insertMessage('matching', 'session', JSON.stringify({ text: matching }), 2)
    insertMessage('other', 'session', JSON.stringify({ text: other }), 1)

    const found = await callSearch('search_messages', { query, limit: 10 })

    expect(found.messages?.map((row) => row.id)).toEqual(['matching'])
    expect(found.total).toBe(1)
  })

  it.each([
    ['a quote', 'the "red" button', 'Press the "red" button now'],
    ['a path', 'C:\\Users\\me', 'Open C:\\Users\\me\\notes'],
    ['a line break', 'first\nsecond', 'first\nsecond\nthird']
  ])('finds text with %s in message content', async (_what, query, text) => {
    insertSession('session', 'Notes', 1)
    insertMessage('message', 'session', JSON.stringify({ text }), 1)

    const messages = await callSearch('search_messages', { query })
    const conversations = await callSearch('search_conversations', { query })

    expect(messages.messages?.map((row) => row.id)).toEqual(['message'])
    expect(messages.total).toBe(1)
    expect(conversations.conversations?.map((row) => row.id)).toEqual(['session'])
  })

  it('does not take an escaped line break for a backslash and an "n"', async () => {
    insertSession('session', 'Notes', 1)
    insertMessage('literal', 'session', JSON.stringify({ text: 'split on \\n' }), 1)
    insertMessage('line-break', 'session', JSON.stringify({ text: 'first\nsecond' }), 2)

    const found = await callSearch('search_messages', { query: '\\n' })

    expect(found.messages?.map((row) => row.id)).toEqual(['literal'])
    expect(found.total).toBe(1)
  })

  it('does not let wildcard matches crowd out an older literal message', async () => {
    insertSession('session', 'Notes', 1)
    insertMessage('literal', 'session', JSON.stringify({ text: '50%' }), 1)
    for (let index = 2; index <= 5; index += 1) {
      insertMessage(`other-${index}`, 'session', JSON.stringify({ text: '500' }), index)
    }

    const found = await callSearch('search_messages', { query: '50%', limit: 1 })

    expect(found.messages?.map((row) => row.id)).toEqual(['literal'])
    expect(found.total).toBe(1)
  })

  it('matches % literally in conversation titles and message content', async () => {
    insertSession('title-hit', 'Q3 grew 50%', 1)
    insertMessage('title-message', 'title-hit', JSON.stringify({ text: 'hello' }), 1)
    insertSession('content-hit', 'Notes', 2)
    insertMessage('content-message', 'content-hit', JSON.stringify({ text: 'save 50%' }), 2)
    insertSession('miss', 'Notes', 3)
    insertMessage('miss-message', 'miss', JSON.stringify({ text: 'plain 50' }), 3)

    const found = await callSearch('search_conversations', { query: '%', limit: 10 })

    expect(found.conversations?.map((row) => row.id)).toEqual(['content-hit', 'title-hit'])
  })
})
