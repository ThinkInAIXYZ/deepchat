import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { SessionReferences } from '@/session/data/sessionReferences'
import { SessionDatabase } from '@/session/data/database'
import { DimSessionBindingsTable } from '@/session/data/tables/dimSessionBindings'
import { DimSessionScopesTable } from '@/session/data/tables/dimSessionScopes'
import { createSessionDataFromDatabase } from '@/session/data'
import { DeepChatMessagesTable } from '@/session/data/tables/deepchatMessages'
import { DeepChatSearchDocumentsTable } from '@/session/data/tables/deepchatSearchDocuments'
import { DeepChatSessionsTable } from '@/session/data/tables/deepchatSessions'
import { NewSessionsTable } from '@/session/data/tables/newSessions'
import { DeepChatTapeEntriesTable } from '@/tape/infrastructure/sqlite/tapeEntryStore'
import { Database, nativeSqliteDescribeIf } from '../../nativeSqliteHarness'

const DatabaseCtor = Database!
const describeIfNativeSqlite = nativeSqliteDescribeIf()

type PageItem = {
  messageId: string
  orderSeq: number
  role: string
  createdAt: number
  preview: string
  truncated: boolean
}

type Page = {
  source: { sessionId: string; tapeIncarnationId: string }
  items: PageItem[]
  hasMore: boolean
  nextCursor: string | null
  previewFormat: string
  previewMaxCharacters: number
}

describeIfNativeSqlite('SessionReferences', () => {
  let db: InstanceType<typeof DatabaseCtor>
  let database: SessionDatabase
  let messages: DeepChatMessagesTable
  let search: DeepChatSearchDocumentsTable
  let incarnations: Map<string, string>
  let reader: SessionReferences
  let grantSequence: number

  beforeEach(() => {
    db = new DatabaseCtor(':memory:')
    new NewSessionsTable(db).createTable()
    new DeepChatSessionsTable(db).createTable()
    new DeepChatTapeEntriesTable(db).createTable()
    new DimSessionBindingsTable(db).createTable()
    new DimSessionScopesTable(db).createTable()
    messages = new DeepChatMessagesTable(db)
    messages.createTable()
    search = new DeepChatSearchDocumentsTable(db)
    search.createTable()
    database = new SessionDatabase({ getDatabase: () => db } as never)
    incarnations = new Map()
    grantSequence = 0
    reader = makeReader()
  })

  afterEach(() => db.close())

  function makeReader() {
    return new SessionReferences(
      database,
      {
        getSessionReferenceIdentity(sessionId: string) {
          return incarnations.get(sessionId) ?? null
        },
        getProjectedMessageRevision(sessionId: string, messageId: string) {
          return database.deepchatTapeEntriesTable.getProjectedMessageRevision(sessionId, messageId)
        }
      },
      async (sessionId) => {
        incarnations.set(sessionId, `initialized-${sessionId}`)
      }
    )
  }

  function addSession(
    id: string,
    options: { title?: string; projectDir?: string | null; updatedAt?: number } = {}
  ) {
    const now = options.updatedAt ?? 1
    db.prepare(
      `INSERT INTO new_sessions
       (id, agent_id, title, project_dir, is_draft, session_kind, created_at, updated_at)
       VALUES (?, 'agent', ?, ?, 0, 'regular', ?, ?)`
    ).run(
      id,
      options.title ?? id,
      options.projectDir === undefined ? '/workspace' : options.projectDir,
      now,
      now
    )
    db.prepare(
      `INSERT INTO deepchat_sessions (id, provider_id, model_id, permission_mode)
       VALUES (?, 'provider', 'model', 'default')`
    ).run(id)
    incarnations.set(id, `inc-${id}`)
  }

  function addMessage(options: {
    id: string
    sessionId?: string
    orderSeq: number
    role?: 'user' | 'assistant'
    content?: unknown
    status?: 'pending' | 'sent' | 'error'
    metadata?: unknown
    searchText?: string
  }) {
    const role = options.role ?? 'user'
    const content =
      typeof options.content === 'string'
        ? options.content
        : JSON.stringify(options.content ?? { text: options.id })
    messages.insert({
      id: options.id,
      sessionId: options.sessionId ?? 'source',
      orderSeq: options.orderSeq,
      role,
      content,
      status: options.status ?? 'sent',
      metadata: JSON.stringify(options.metadata ?? {}),
      createdAt: options.orderSeq,
      updatedAt: options.orderSeq
    })
    recordRevision(options.id)
    if (options.searchText !== undefined) {
      search.upsert({
        documentKey: `message:${options.id}`,
        sessionId: options.sessionId ?? 'source',
        messageId: options.id,
        documentKind: 'message',
        role,
        title: '',
        content: options.searchText,
        updatedAt: options.orderSeq
      })
    }
  }

  function recordRevision(messageId: string) {
    db.prepare(`INSERT INTO deepchat_tape_entries
      (session_id, entry_id, kind, source_type, source_id, payload_json, created_at)
      SELECT m.session_id,
        (SELECT coalesce(max(entry_id), 0) + 1 FROM deepchat_tape_entries WHERE session_id = m.session_id),
        'message', 'message', m.id, json_object('record', json_object('content', m.content)), m.updated_at
      FROM deepchat_messages m WHERE m.id = ?`).run(messageId)
  }

  function grant(source = 'source', incarnation = `inc-${source}`, caller = 'caller') {
    addMessage({
      id: `grant-${source}-${caller}-${grantSequence++}`,
      sessionId: caller,
      orderSeq: 1,
      content: {
        text: 'explicit reference',
        inlineItems: [{ type: 'session', sessionId: source, tapeIncarnationId: incarnation }]
      }
    })
  }

  beforeEach(() => {
    addSession('caller')
    addSession('source')
  })

  it('never initializes Tape for passive trace and nested audit inspection', async () => {
    database.dimSessionBindingsTable.bind('source', 'native-source')
    const data = createSessionDataFromDatabase(database, {
      publishMessagesChanged() {},
      publishPendingInputsChanged() {}
    })
    await expect(data.tape.listMessageViewManifests('source', 'native-message')).resolves.toEqual(
      []
    )
    await expect(
      data.tape.listNestedExecutionAuditForMessage('source', 'native-message')
    ).resolves.toMatchObject({ state: 'available', operations: [] })
    expect(database.deepchatTapeEntriesTable.getBySession('source')).toEqual([])
  })

  it('initializes an absent Tape only during explicit selection, never during model reads', async () => {
    database.deepchatTranscriptProjectionMetaTable.createTable()
    const table = database.deepchatTapeEntriesTable
    const data = createSessionDataFromDatabase(database, {
      publishMessagesChanged() {},
      publishPendingInputsChanged() {}
    })
    await expect(
      data.sessionReferences.read('source', { sessionId: 'source', action: 'messages' })
    ).rejects.toThrow('The referenced session history is unavailable.')
    expect(table.getBySession('source')).toEqual([])

    const reference = await data.sessionReferences.resolve('source')
    expect(reference.tapeIncarnationId).toBe(data.tapeStore.getTapeIncarnationId('source'))
    const initialized = table.getBySession('source')
    expect(initialized[0]).toMatchObject({ entry_id: 1, name: 'session/start' })
    await expect(data.sessionReferences.resolve('source')).resolves.toEqual(reference)
    expect(table.getBySession('source')).toEqual(initialized)
  })

  it('reads unmarked legacy Tape sources without mutation and revokes their grants on reset', async () => {
    database.deepchatTranscriptProjectionMetaTable.createTable()
    database.deepchatTapeSearchProjectionTable.createTable()
    const table = database.deepchatTapeEntriesTable
    const bootstrap = table.appendAnchor({
      sessionId: 'source',
      name: 'session/start',
      source: { type: 'session', id: 'source', seq: 0 },
      state: { owner: 'human' },
      meta: {},
      createdAt: 1,
      idempotent: true
    })
    const data = createSessionDataFromDatabase(database, {
      publishMessagesChanged() {},
      publishPendingInputsChanged() {}
    })
    const liveReader = data.sessionReferences
    const reference = await liveReader.resolve('source')
    expect(reference.tapeIncarnationId).toMatch(/^legacy:[0-9a-f]{64}$/)
    // Historical sources must not be silently promoted to UUID-only runtime authority.
    expect(() => data.tapeStore.getTapeIncarnationId('source')).toThrow(/bootstrap/i)
    grant('source', reference.tapeIncarnationId)
    addMessage({ id: 'old', orderSeq: 1, content: 'old evidence', searchText: 'old evidence' })
    addMessage({ id: 'new', orderSeq: 2, content: 'new evidence', searchText: 'new evidence' })
    const before = table.getBySession('source')
    const first = (await liveReader.read('caller', {
      sessionId: 'source',
      action: 'messages',
      limit: 1
    })) as Page
    expect(first.items.map((item) => item.messageId)).toEqual(['old'])
    await expect(
      liveReader.read('caller', {
        sessionId: 'source',
        action: 'message',
        messageId: 'old'
      })
    ).resolves.toMatchObject({ message: { content: 'old evidence' } })
    await expect(liveReader.resolve('source')).resolves.toEqual(reference)
    expect(table.getBySession('source')).toEqual(before)
    expect(table.getFirstEntriesBySessions(['source'])).toEqual([bootstrap])

    data.tapeStore.resetSessionTape('source')
    const reset = await liveReader.resolve('source')
    expect(reset.tapeIncarnationId).toBe(data.tapeStore.getTapeIncarnationId('source'))
    expect(reset.tapeIncarnationId).not.toBe(reference.tapeIncarnationId)
    await expect(liveReader.resolve('source', reference.tapeIncarnationId)).rejects.toThrow(
      /stale/i
    )
    await expect(
      liveReader.read('caller', {
        sessionId: 'source',
        action: 'messages'
      })
    ).rejects.toThrow(/not authorized/i)
    grant('source', reset.tapeIncarnationId)
    await expect(
      liveReader.read('caller', {
        sessionId: 'source',
        action: 'messages',
        cursor: first.nextCursor!
      })
    ).rejects.toThrow(/cursor/i)
  })

  it.each([
    ['{bad json', 0],
    ['null', 0],
    ['[]', 0],
    ['{"tapeIncarnationId":null}', 0],
    ['{"tapeIncarnationId":""}', 0],
    ['{"tapeIncarnationId":"legacy:forged"}', 0],
    ['{}', 9]
  ])('does not treat invalid bootstrap metadata %s / sequence %s as legacy', async (meta, seq) => {
    database.deepchatTranscriptProjectionMetaTable.createTable()
    const table = database.deepchatTapeEntriesTable
    table.ensureBootstrapAnchor('source')
    db.prepare(
      'UPDATE deepchat_tape_entries SET meta_json = ?, source_seq = ? WHERE session_id = ?'
    ).run(meta, seq, 'source')
    const data = createSessionDataFromDatabase(database, {
      publishMessagesChanged() {},
      publishPendingInputsChanged() {}
    })
    await expect(
      data.sessionReferences.read('caller', {
        sessionId: 'source',
        action: 'messages'
      })
    ).rejects.toThrow(/bootstrap.*invalid/i)
    const before = table.getBySession('source')
    await expect(data.sessionReferences.resolve('source')).rejects.toThrow(/bootstrap.*invalid/i)
    expect(table.getBySession('source')).toEqual(before)
    expect(database.deepchatTranscriptProjectionMetaTable.get('source')).toBeNull()
  })

  it('authorizes only a structured persisted user grant and revokes it on reset or deletion', async () => {
    addSession('other')
    addMessage({ id: 'source-message', orderSeq: 1, searchText: 'source projection' })
    addMessage({
      id: 'text-only',
      sessionId: 'caller',
      orderSeq: 1,
      content: { text: 'source inc-source' }
    })
    addMessage({
      id: 'assistant-grant',
      sessionId: 'caller',
      orderSeq: 2,
      role: 'assistant',
      content: JSON.stringify({
        inlineItems: [{ type: 'session', sessionId: 'source', tapeIncarnationId: 'inc-source' }]
      })
    })
    addMessage({
      id: 'transitive',
      sessionId: 'caller',
      orderSeq: 3,
      content: {
        inlineItems: [{ type: 'session', sessionId: 'other', tapeIncarnationId: 'inc-other' }]
      }
    })
    addMessage({
      id: 'malformed',
      sessionId: 'caller',
      orderSeq: 4,
      content: {
        inlineItems: ['not JSON', null, { type: 'session', sessionId: 'source' }]
      }
    })
    grant('source', 'inc-source', 'other')

    await expect(
      reader.read('caller', { sessionId: 'source', action: 'messages' })
    ).rejects.toThrow(/not authorized/i)
    grant()
    await expect(
      reader.read('caller', { sessionId: 'source', action: 'messages' })
    ).resolves.toMatchObject({ source: { sessionId: 'source' } })

    incarnations.set('source', 'inc-source-reset')
    await expect(
      reader.read('caller', { sessionId: 'source', action: 'messages' })
    ).rejects.toThrow(/not authorized|reset|stale/i)
    db.prepare('DELETE FROM new_sessions WHERE id = ?').run('source')
    await expect(
      reader.read('caller', { sessionId: 'source', action: 'messages' })
    ).rejects.toThrow(/not found/i)
  })

  it('binds cursors to source, incarnation, action, role and query and preserves append high-water', async () => {
    addSession('other')
    grant()
    grant('other')
    for (let index = 1; index <= 4; index++) {
      addMessage({ id: `m${index}`, orderSeq: index, searchText: `needle ${index}` })
    }
    addMessage({ id: 'other-1', sessionId: 'other', orderSeq: 1, searchText: 'needle other' })
    const first = (await reader.read('caller', {
      sessionId: 'source',
      action: 'search',
      query: 'needle',
      role: 'user',
      limit: 2
    })) as Page
    expect(first.nextCursor).toEqual(expect.any(String))

    const mismatches = [
      { sessionId: 'other', action: 'search', query: 'needle', role: 'user' },
      { sessionId: 'source', action: 'messages', role: 'user' },
      { sessionId: 'source', action: 'search', query: 'changed', role: 'user' },
      { sessionId: 'source', action: 'search', query: 'needle', role: 'assistant' }
    ] as const
    for (const mismatch of mismatches) {
      await expect(
        reader.read('caller', { ...mismatch, cursor: first.nextCursor! })
      ).rejects.toThrow(/cursor/i)
    }
    incarnations.set('source', 'new-incarnation')
    grant('source', 'new-incarnation')
    await expect(
      reader.read('caller', {
        sessionId: 'source',
        action: 'search',
        query: 'needle',
        role: 'user',
        cursor: first.nextCursor!
      })
    ).rejects.toThrow(/cursor|reset|stale/i)

    incarnations.set('source', 'inc-source')
    addMessage({ id: 'appended', orderSeq: 5, searchText: 'needle appended' })
    const resumed = (await makeReader().read('caller', {
      sessionId: 'source',
      action: 'search',
      query: 'needle',
      role: 'user',
      cursor: first.nextCursor!
    })) as Page
    expect(resumed.items.map((item) => item.messageId)).toEqual(['m3', 'm4'])
    expect(resumed.items.map((item) => item.messageId)).not.toContain('appended')
  })

  it.each([
    ['messages', 1],
    ['messages', 3],
    ['search', 1],
    ['search', 3]
  ] as const)('rejects %s continuation after compaction shifts from %i', async (action, from) => {
    grant()
    for (let index = 1; index <= 4; index++) {
      addMessage({ id: `m${index}`, orderSeq: index, searchText: `needle ${index}` })
    }
    const input = {
      sessionId: 'source',
      action,
      ...(action === 'search' ? { query: 'needle' } : {}),
      limit: 2
    }
    const first = (await reader.read('caller', input)) as Page
    expect(first.items.map((item) => item.messageId)).toEqual(['m1', 'm2'])
    expect(first.nextCursor).toEqual(expect.any(String))

    // Use the same mutation as SessionTranscript.shiftMessagesFrom. Shifting only unread
    // messages also invalidates the high-water, even if the last returned message stays put.
    messages.incrementOrderSeqFrom('source', from, 100)
    await expect(
      makeReader().read('caller', { ...input, cursor: first.nextCursor! })
    ).rejects.toThrow(/order changed.*without a cursor/i)
    const restarted = (await reader.read('caller', { ...input, limit: 20 })) as Page
    expect(restarted.items.map((item) => item.messageId)).toEqual(['m1', 'm2', 'm3', 'm4'])
  })

  it('matches Unicode casing in the literal search fallback without ignoring accents', async () => {
    grant()
    addMessage({ id: 'accented', orderSeq: 1, searchText: 'RÉUNION du projet' })
    addMessage({ id: 'plain', orderSeq: 2, searchText: 'REUNION du projet' })

    const result = (await reader.read('caller', {
      sessionId: 'source',
      action: 'search',
      query: 'éunion'
    })) as Page
    expect(result.items.map((item) => item.messageId)).toEqual(['accented'])
    expect(result.items[0]?.preview).toContain('RÉUNION du projet')
  })

  it('reports an unavailable search index instead of an empty match after projection removal', async () => {
    grant()
    const raw = JSON.stringify({ text: 'needle evidence' })
    addMessage({ id: 'evidence', orderSeq: 1, content: raw, searchText: 'needle evidence' })
    const input = { sessionId: 'source', action: 'search', query: 'needle' } as const
    await expect(reader.read('caller', input)).resolves.toMatchObject({
      items: [{ messageId: 'evidence' }]
    })

    // Sync replaces transcript/Tape rows, then removes the rebuildable search documents.
    search.deleteBySession('source')
    await expect(reader.read('caller', input)).rejects.toThrow(/index is incomplete.*messages/i)
    // Missing user previews must not make an empty assistant-only search fail.
    await expect(reader.read('caller', { ...input, role: 'assistant' })).resolves.toMatchObject({
      items: [],
      hasMore: false
    })
    await expect(
      reader.read('caller', { sessionId: 'source', action: 'messages' })
    ).resolves.toMatchObject({ items: [{ messageId: 'evidence', previewUnavailable: true }] })
    await expect(
      reader.read('caller', { sessionId: 'source', action: 'message', messageId: 'evidence' })
    ).resolves.toMatchObject({ message: { content: raw } })
    expect(
      db.prepare('SELECT 1 FROM deepchat_search_documents WHERE session_id = ?').get('source')
    ).toBeUndefined()
  })

  it.each([0, 8192])(
    'rejects raw NUL at offset %i instead of returning incomplete detail',
    async (offset) => {
      grant()
      const raw = `${'x'.repeat(offset)}\0hidden evidence`
      addMessage({ id: 'raw-nul', orderSeq: 1, content: raw })
      await expect(
        reader.read('caller', { sessionId: 'source', action: 'message', messageId: 'raw-nul' })
      ).rejects.toThrow(/NUL.*cannot be read safely/)
      expect(
        db.prepare('SELECT content FROM deepchat_messages WHERE id = ?').get('raw-nul')
      ).toEqual({
        content: raw
      })
    }
  )

  it('returns search projections for lists/context without leaking raw assistant JSON or roles', async () => {
    grant()
    addMessage({
      id: 'u1',
      orderSeq: 1,
      content: { text: 'raw user' },
      searchText: 'user projection'
    })
    addMessage({
      id: 'a1',
      orderSeq: 2,
      role: 'assistant',
      content: JSON.stringify([{ type: 'text', content: 'SECRET RAW JSON' }]),
      searchText: 'assistant projection'
    })
    addMessage({
      id: 'u2',
      orderSeq: 3,
      content: { text: 'raw user 2' },
      searchText: 'second projection'
    })

    const page = (await reader.read('caller', {
      sessionId: 'source',
      action: 'messages',
      role: 'assistant'
    })) as Page
    expect(page.items).toEqual([
      expect.objectContaining({
        messageId: 'a1',
        role: 'assistant',
        preview: 'assistant projection'
      })
    ])
    expect(JSON.stringify(page)).not.toContain('SECRET RAW JSON')

    const context = (await reader.read('caller', {
      sessionId: 'source',
      action: 'context',
      messageId: 'u2',
      role: 'user',
      before: 5,
      after: 5
    })) as { items: PageItem[]; previewFormat: string }
    expect(
      context.items.map(({ messageId, role, preview }) => ({ messageId, role, preview }))
    ).toEqual([
      { messageId: 'u1', role: 'user', preview: 'user projection' },
      { messageId: 'u2', role: 'user', preview: 'second projection' }
    ])
    expect(context.previewFormat).toBe('search_text')
  })

  it('binds detail continuation to a Tape revision, not a timestamp or session head', async () => {
    grant()
    addMessage({ id: 'long', orderSeq: 1, content: 'A'.repeat(9000) })
    const input = { sessionId: 'source', action: 'message', messageId: 'long' } as const
    const first = (await reader.read('caller', input)) as {
      message: { nextOffset: number; revision: string }
    }
    expect(first.message.revision).toEqual(expect.any(String))
    const continuation = { ...input, offset: 8192, revision: first.message.revision }
    await expect(reader.read('caller', { ...input, offset: 8192 })).rejects.toThrow(/revision/i)

    addMessage({ id: 'unrelated', orderSeq: 2 })
    await expect(makeReader().read('caller', continuation)).resolves.toMatchObject({
      message: { content: 'A'.repeat(808) },
      hasMore: false
    })
    // A replacement within the same millisecond and with the same length must still invalidate.
    db.prepare('UPDATE deepchat_messages SET content = ? WHERE id = ?').run(
      'B'.repeat(9000),
      'long'
    )
    await expect(reader.read('caller', continuation)).rejects.toThrow(/current Tape revision/i)
    recordRevision('long')
    await expect(reader.read('caller', continuation)).rejects.toThrow(/changed.*offset 0/i)
    await expect(reader.read('caller', input)).resolves.toMatchObject({
      message: { content: 'B'.repeat(8192) }
    })
    // A match with an older fact must not hide disagreement with the latest revision.
    db.prepare('UPDATE deepchat_messages SET content = ? WHERE id = ?').run(
      'A'.repeat(9000),
      'long'
    )
    await expect(reader.read('caller', input)).rejects.toThrow(/current Tape revision/i)
  })

  it('bounds huge-message materialization and rejects invalid action arguments', async () => {
    grant()
    const long = `${'irrelevant '.repeat(100_000)}needle at end`
    addMessage({ id: 'huge', orderSeq: 1, role: 'assistant', content: long, searchText: long })
    const result = (await reader.read('caller', {
      sessionId: 'source',
      action: 'search',
      query: 'needle'
    })) as Page
    expect(result.items[0].preview).toContain('needle')
    expect(JSON.stringify(result).length).toBeLessThan(2500)
    for (const input of [
      { action: 'messages', limit: 21 },
      { action: 'context', messageId: 'huge', before: 100 },
      { action: 'message', messageId: 'huge', offset: -1 },
      { action: 'messages', offset: 1 },
      { action: 'messages', cursor: 'not-a-cursor' }
    ] as const) {
      await expect(reader.read('caller', { sessionId: 'source', ...input })).rejects.toThrow()
    }
    const detail = await reader.read('caller', {
      sessionId: 'source',
      action: 'message',
      messageId: 'huge'
    })
    expect(JSON.stringify(detail).length).toBeLessThan(9000)
  })

  function nativeReferenceReader() {
    database.sessionReferenceEpochsTable.createTable()
    database.sessionReferenceEpochsTable.ensure('source', 'inc-source')
    const tape = {
      getSessionReferenceIdentity: vi.fn(() => {
        throw new Error('Native source must not read Tape')
      }),
      getProjectedMessageRevision: vi.fn(() => {
        throw new Error('Native source must not read Tape')
      })
    }
    const canonical = {
      id: 'canonical',
      sessionId: 'source',
      orderSeq: 1,
      role: 'user' as const,
      status: 'sent' as const,
      isContextEdge: 0,
      metadata: '{}',
      createdAt: 1,
      updatedAt: 1,
      content: 'Native canonical detail'
    }
    const message = vi.fn(async () => ({ ...canonical }))
    const prepared = { assertCurrent: vi.fn(), message }
    const prepare = vi.fn(async () => prepared)
    const nativeReader = new SessionReferences(database, tape, vi.fn())
    nativeReader.setNativeSource({ has: (id) => id === 'source', prepare })
    return { nativeReader, canonical, prepare, prepared, tape }
  }

  it('reads Native canonical detail without Tape and rejects stale chunk revisions', async () => {
    const { nativeReader, canonical, tape } = nativeReferenceReader()
    addMessage({ id: 'canonical', content: 'stale SQL display copy', orderSeq: 1 })
    canonical.content = '🙂'.repeat(8200)
    const first = (await nativeReader.read('source', {
      sessionId: 'source',
      action: 'message',
      messageId: 'canonical'
    })) as {
      message: { content: string; revision: string; nextOffset: number; totalCharacters: number }
    }
    expect([...first.message.content]).toHaveLength(8192)
    expect(first.message.totalCharacters).toBe(8200)
    const second = (await nativeReader.read('source', {
      sessionId: 'source',
      action: 'message',
      messageId: 'canonical',
      offset: first.message.nextOffset,
      revision: first.message.revision
    })) as { message: { content: string } }
    expect(second.message.content).toBe('🙂'.repeat(8))
    canonical.content = 'Changed native owner content'
    await expect(
      nativeReader.read('source', {
        sessionId: 'source',
        action: 'message',
        messageId: 'canonical',
        offset: first.message.nextOffset,
        revision: first.message.revision
      })
    ).rejects.toThrow('Referenced message changed')
    expect(tape.getSessionReferenceIdentity).not.toHaveBeenCalled()
    expect(tape.getProjectedMessageRevision).not.toHaveBeenCalled()
  })

  it('checks a persisted grant before Native I/O and rechecks it after asynchronous preparation', async () => {
    const { nativeReader, prepare, prepared } = nativeReferenceReader()
    const input = { sessionId: 'source', action: 'message' as const, messageId: 'canonical' }
    await expect(nativeReader.read('caller', input)).rejects.toThrow('not authorized')
    expect(prepare).not.toHaveBeenCalled()
    grant()
    let release!: () => void
    prepare.mockImplementationOnce(async () => {
      await new Promise<void>((resolve) => {
        release = resolve
      })
      return prepared
    })
    const pending = nativeReader.read('caller', input)
    const rejected = expect(pending).rejects.toThrow('not authorized')
    await vi.waitFor(() => expect(prepare).toHaveBeenCalledOnce())
    db.prepare('DELETE FROM deepchat_messages WHERE session_id=?').run('caller')
    release()
    await rejected
    expect(prepared.message).not.toHaveBeenCalled()
  })
})
