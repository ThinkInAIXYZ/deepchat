import { describe, expect, it, vi } from 'vitest'
import { SessionHistorySearch } from '@/session/sessionHistorySearch'

function createFixture() {
  const sessionRows: unknown[] = []
  const messageRows: unknown[] = []
  const searchFts = vi.fn(() => [] as any[])
  const searchLike = vi.fn(() => [] as any[])
  const sessionAll = vi.fn(() => sessionRows)
  const messageAll = vi.fn(() => messageRows)
  const prepare = vi.fn((sql: string) => ({
    all: sql.includes('FROM new_sessions') ? sessionAll : messageAll
  }))
  const getDatabase = vi.fn(() => ({ prepare }))
  const sessions = new Map<string, { id: string; projectDir: string | null; isDraft?: boolean }>()
  const service = new SessionHistorySearch(
    {
      getDatabase,
      deepchatSearchDocumentsTable: { searchFts, searchLike }
    } as never,
    { get: vi.fn((id: string) => sessions.get(id) ?? null) } as never
  )
  return {
    service,
    sessionRows,
    messageRows,
    searchFts,
    searchLike,
    getDatabase,
    sessionAll,
    messageAll,
    sessions
  }
}

describe('SessionHistorySearch', () => {
  it.each([{ text: 'Compare' }, { text: ' ', content: [{ text: ' Compare ' }] }])(
    'finds reference titles and message text in the unindexed fallback: %j',
    async (body) => {
      const fixture = createFixture()
      fixture.messageRows.push({
        id: 'message-1',
        sessionId: 'session-1',
        title: 'Other',
        role: 'user',
        updatedAt: 1,
        content: JSON.stringify({
          ...body,
          inlineItems: [
            {
              type: 'session',
              offset: 7,
              sessionId: 'source',
              title: 'Launch notes',
              projectDir: null,
              tapeIncarnationId: 'incarnation'
            }
          ]
        })
      })
      for (const query of ['Launch notes', 'Compare']) {
        await expect(fixture.service.search(query)).resolves.toEqual([
          expect.objectContaining({
            messageId: 'message-1',
            snippet: 'Compare\n[Session: Launch notes (source)]'
          })
        ])
      }
    }
  )

  it('prefers FTS rows, deduplicates, ranks, builds snippets, and clamps limits', async () => {
    const fixture = createFixture()
    fixture.sessions.set('session-1', { id: 'session-1', projectDir: '/repo' })
    fixture.searchFts.mockReturnValue([
      {
        document_kind: 'message',
        session_id: 'session-1',
        message_id: 'message-1',
        role: 'assistant',
        title: 'Release notes',
        content: `${'x'.repeat(60)} release ${'y'.repeat(60)}`,
        updated_at: 20,
        rank: 2
      },
      {
        document_kind: 'session',
        session_id: 'session-1',
        message_id: null,
        role: null,
        title: 'Release plan',
        content: '',
        updated_at: 10,
        rank: 1
      },
      {
        document_kind: 'message',
        session_id: 'session-1',
        message_id: 'message-1',
        role: 'assistant',
        title: 'duplicate',
        content: 'duplicate',
        updated_at: 30,
        rank: 3
      }
    ])

    const hits = await fixture.service.search(' Release ', { limit: 99 })

    expect(fixture.searchFts).toHaveBeenCalledWith('release', 200)
    expect(hits).toHaveLength(2)
    expect(hits[0]).toMatchObject({ kind: 'session', sessionId: 'session-1' })
    expect(hits[1]).toMatchObject({ kind: 'message', messageId: 'message-1' })
    expect((hits[1] as { snippet: string }).snippet).toMatch(/^….*release.*…$/)
  })

  it('adds substring matches after the whole-token FTS matches', async () => {
    const fixture = createFixture()
    const row = (id: string, content: string, updatedAt: number, rank: number) => ({
      document_kind: 'message',
      session_id: 'session-1',
      message_id: id,
      role: 'user',
      title: 'Chat',
      content,
      updated_at: updatedAt,
      rank
    })
    // FTS5 indexes a run of Chinese characters as one token, so it only finds the spaced text
    fixture.searchFts.mockReturnValue([row('token', '天气 怎么样', 1, -0.5)])
    fixture.searchLike.mockReturnValue([
      row('newer', '北京天气预报', 3, 0),
      row('older', '今天天气很好', 2, 0),
      row('token', '天气 怎么样', 1, 0)
    ])

    const hits = await fixture.service.search('天气')

    expect(hits.map((hit) => hit.kind === 'message' && hit.messageId)).toEqual([
      'token',
      'newer',
      'older'
    ])
  })

  it('uses the default limit and orders equal-score legacy hits by updatedAt descending', async () => {
    const fixture = createFixture()
    for (let index = 1; index <= 13; index += 1) {
      fixture.sessionRows.push({
        id: `session-${index}`,
        title: `release plan ${index}`,
        projectDir: '/repo',
        updatedAt: index
      })
    }
    fixture.messageRows.push({
      id: 'message-1',
      sessionId: 'session-1',
      title: 'Other',
      role: 'user',
      content: JSON.stringify({ text: 'release details' }),
      updatedAt: 20
    })

    const hits = await fixture.service.search('release')

    expect(fixture.sessionAll).toHaveBeenCalledWith('release', 'release', 12)
    expect(fixture.messageAll).toHaveBeenCalledWith('%release%', 48)
    expect(hits).toHaveLength(12)
    expect(hits[0]).toMatchObject({ kind: 'session', sessionId: 'session-13', updatedAt: 13 })
    expect(hits.at(-1)).toMatchObject({ kind: 'session', sessionId: 'session-2', updatedAt: 2 })
  })
})
