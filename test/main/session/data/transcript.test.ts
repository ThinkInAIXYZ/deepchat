import { describe, it, expect, vi, beforeEach } from 'vitest'
import { SessionTranscript } from '@/session/data/transcript'
import { createSessionRoutes, recoverPendingSessionBeforeRestore } from '@/session/routes'
import { SessionTape } from '@/tape/application/sessionTape'
import { cloneBlocksForRenderer } from '@/session/clientMessageProjection'
import type { UserMessageContent } from '@shared/types/agent-interface'
import { sessionsRestoreRoute } from '@shared/contracts/routes'

vi.mock('nanoid', () => ({ nanoid: vi.fn(() => 'mock-msg-id') }))

function createMockSqlitePresenter() {
  return {
    getDatabase: vi.fn(() => ({ transaction: (operation: () => unknown) => operation })),
    newSessionsTable: {
      get: vi.fn().mockReturnValue({ title: 'Session Title' })
    },
    deepchatMessagesTable: {
      insert: vi.fn(),
      upsert: vi.fn(),
      updateContent: vi.fn(),
      updateStatus: vi.fn(),
      updateMetadata: vi.fn(),
      updateContentAndStatus: vi.fn(),
      getBySession: vi.fn().mockReturnValue([]),
      getBySessionUpToOrderSeq: vi.fn().mockReturnValue([]),
      getPendingAssistantBySession: vi.fn().mockReturnValue([]),
      hasBySession: vi.fn().mockReturnValue(false),
      listPageBySession: vi.fn().mockReturnValue([]),
      getByStatus: vi.fn().mockReturnValue([]),
      getCompactionRecoveryCandidates: vi.fn().mockReturnValue([]),
      getIdsBySession: vi.fn().mockReturnValue([]),
      getIdsFromOrderSeq: vi.fn().mockReturnValue([]),
      get: vi.fn(),
      getMaxOrderSeq: vi.fn().mockReturnValue(0),
      deleteBySession: vi.fn(),
      delete: vi.fn(),
      deleteByIds: vi.fn(),
      deleteFromOrderSeq: vi.fn(),
      recoverPendingMessages: vi.fn().mockReturnValue(0)
    },
    deepchatSessionsTable: {
      get: vi.fn(),
      getMemoryCursorOrderSeq: vi.fn(() => null)
    },
    deepchatUserMessagesTable: {
      upsert: vi.fn(),
      get: vi.fn(),
      listByMessageIds: vi.fn().mockReturnValue([]),
      delete: vi.fn(),
      deleteByMessageIds: vi.fn(),
      deleteBySession: vi.fn()
    },
    deepchatUserMessageFilesTable: {
      replaceForMessage: vi.fn(),
      listByMessageIds: vi.fn().mockReturnValue([]),
      delete: vi.fn(),
      deleteByMessageIds: vi.fn(),
      deleteBySession: vi.fn()
    },
    deepchatUserMessageLinksTable: {
      replaceForMessage: vi.fn(),
      listByMessageIds: vi.fn().mockReturnValue([]),
      delete: vi.fn(),
      deleteByMessageIds: vi.fn(),
      deleteBySession: vi.fn()
    },
    deepchatAssistantBlocksTable: {
      replaceForMessage: vi.fn(),
      listByMessageId: vi.fn().mockReturnValue([]),
      listByMessageIds: vi.fn().mockReturnValue([]),
      delete: vi.fn(),
      deleteByMessageIds: vi.fn(),
      deleteBySession: vi.fn()
    },
    deepchatSearchDocumentsTable: {
      upsert: vi.fn(),
      delete: vi.fn(),
      deleteByMessageIds: vi.fn(),
      deleteBySession: vi.fn()
    },
    deepchatMessageTracesTable: {
      insert: vi.fn().mockReturnValue(1),
      listByMessageId: vi.fn().mockReturnValue([]),
      countByMessageId: vi.fn().mockReturnValue(0),
      maxRequestSeqByMessageId: vi.fn().mockReturnValue(0),
      deleteByMessageIds: vi.fn(),
      deleteBySessionId: vi.fn()
    },
    deepchatMessageSearchResultsTable: {
      add: vi.fn(),
      listByMessageId: vi.fn().mockReturnValue([]),
      deleteByMessageIds: vi.fn(),
      deleteBySessionId: vi.fn()
    },
    deepchatUsageStatsTable: {
      upsert: vi.fn()
    },
    deepchatTranscriptProjectionMetaTable: {
      get: vi.fn(() => null),
      upsert: vi.fn(),
      delete: vi.fn()
    },
    deepchatTapeEntriesTable: {
      ensureBootstrapAnchor: vi.fn(),
      getBootstrapIncarnation: vi.fn(() => undefined),
      getMaxEntryId: vi.fn(() => 0),
      append: vi.fn((input: { sessionId: string; kind: string; payload?: unknown }) => ({
        session_id: input.sessionId,
        entry_id: 1,
        kind: input.kind,
        name: null,
        source_type: null,
        source_id: null,
        source_seq: null,
        provenance_key: null,
        payload_json: JSON.stringify(input.payload ?? {}),
        meta_json: '{}',
        created_at: 0
      })),
      appendEvent: vi.fn()
    }
  } as any
}

function createAssistantBlockRow(overrides: Record<string, unknown> = {}) {
  return {
    message_id: 'm1',
    block_index: 0,
    block_type: 'content',
    status: 'success',
    text_content: null,
    tool_call_id: null,
    tool_name: null,
    tool_params: null,
    tool_response: null,
    action_type: null,
    image_mime_type: null,
    reasoning_start_at: null,
    reasoning_end_at: null,
    extra_json: '{}',
    updated_at: 1000,
    ...overrides
  }
}

function createMessageRow(overrides: Record<string, unknown> = {}) {
  return {
    id: 'm1',
    session_id: 's1',
    order_seq: 1,
    role: 'user',
    content: '{"text":"hello"}',
    status: 'sent',
    is_context_edge: 0,
    metadata: '{}',
    trace_count: 0,
    created_at: 1000,
    updated_at: 1000,
    ...overrides
  }
}

describe('SessionTranscript', () => {
  let sqlitePresenter: ReturnType<typeof createMockSqlitePresenter>
  let store: SessionTranscript

  beforeEach(() => {
    vi.spyOn(console, 'warn')
      .mockReset()
      .mockImplementation(() => {})
    vi.spyOn(console, 'error')
      .mockReset()
      .mockImplementation(() => {})
    sqlitePresenter = createMockSqlitePresenter()
    store = new SessionTranscript(sqlitePresenter, new SessionTape(sqlitePresenter))
  })

  describe('createUserMessage', () => {
    it('persists and materializes the exact attachment representation snapshot', () => {
      const content: UserMessageContent = {
        text: 'read this scan',
        files: [
          {
            name: 'scan.png',
            path: '/tmp/scan.png',
            mimeType: 'image/png',
            requestedRepresentation: 'ocr_text',
            resolvedRepresentation: {
              kind: 'ocr_text',
              text: 'invoice total 42',
              tokenCount: 4,
              truncated: false
            }
          }
        ],
        links: [],
        search: false,
        think: false
      }
      store.createUserMessage('s1', 1, content)
      const persistedFiles =
        sqlitePresenter.deepchatUserMessageFilesTable.replaceForMessage.mock.calls[0][1]
      const metadataJson = persistedFiles[0].metadataJson

      expect(JSON.parse(metadataJson)).toMatchObject({
        requestedRepresentation: 'ocr_text',
        resolvedRepresentation: {
          kind: 'ocr_text',
          text: 'invoice total 42',
          tokenCount: 4,
          truncated: false
        }
      })

      sqlitePresenter.deepchatMessagesTable.getBySession.mockReturnValue([createMessageRow()])
      sqlitePresenter.deepchatUserMessagesTable.listByMessageIds.mockReturnValue([
        { message_id: 'm1', text: content.text, search_enabled: 0, think_enabled: 0 }
      ])
      sqlitePresenter.deepchatUserMessageFilesTable.listByMessageIds.mockReturnValue([
        {
          message_id: 'm1',
          ordinal: 0,
          name: 'scan.png',
          path: '/tmp/scan.png',
          mime_type: 'image/png',
          size: null,
          metadata_json: metadataJson
        }
      ])

      const [message] = store.getMessages('s1')
      expect(JSON.parse(message.content).files[0]).toMatchObject({
        requestedRepresentation: 'ocr_text',
        resolvedRepresentation: { kind: 'ocr_text', text: 'invoice total 42' }
      })
    })
  })

  describe('listMessagesPage', () => {
    it('keeps message pagination available when the optional audit projection fails', () => {
      sqlitePresenter.deepchatMessagesTable.listPageBySession.mockReturnValue([createMessageRow()])
      const executionAudit = {
        listMessageIdsWithNestedExecutionAudit: vi.fn(() => {
          throw new Error('audit unavailable')
        })
      }
      store = new SessionTranscript(
        sqlitePresenter,
        new SessionTape(sqlitePresenter),
        executionAudit
      )

      expect(store.listMessagesPage('s1', { limit: 10 }).messages).toEqual([
        expect.objectContaining({ id: 'm1', hasNestedExecutionAudit: false })
      ])
      expect(console.warn).toHaveBeenCalledWith(
        'Failed to project nested execution audit availability',
        { sessionId: 's1' },
        expect.any(Error)
      )
    })
  })

  describe('createAssistantMessage', () => {
    it('inserts a pending assistant message with empty blocks', () => {
      const id = store.createAssistantMessage('s1', 2)

      expect(id).toBe('mock-msg-id')
      expect(sqlitePresenter.deepchatMessagesTable.insert).toHaveBeenCalledWith({
        id: 'mock-msg-id',
        sessionId: 's1',
        orderSeq: 2,
        role: 'assistant',
        content: '[]',
        status: 'pending'
      })
    })
  })

  describe('updateAssistantContent', () => {
    it('persists run metadata while keeping an interaction-paused message pending', () => {
      sqlitePresenter.deepchatMessagesTable.get.mockReturnValue({
        id: 'm1',
        session_id: 's1',
        role: 'assistant',
        created_at: 1000,
        updated_at: 2000
      })
      sqlitePresenter.deepchatSessionsTable.get.mockReturnValue({
        provider_id: 'openai',
        model_id: 'gpt-4o'
      })
      const blocks = [
        {
          type: 'content' as const,
          content: 'partial',
          status: 'success' as const,
          timestamp: 1000
        }
      ]
      const metadata = '{"runOutcome":"paused","inputTokens":10,"outputTokens":2,"totalTokens":12}'

      store.updateAssistantContent('m1', blocks, metadata)

      expect(sqlitePresenter.deepchatMessagesTable.updateMetadata).toHaveBeenCalledWith(
        'm1',
        metadata
      )
      expect(sqlitePresenter.deepchatMessagesTable.updateStatus).toHaveBeenCalledWith(
        'm1',
        'pending'
      )
      expect(sqlitePresenter.deepchatUsageStatsTable.upsert).toHaveBeenCalledWith(
        expect.objectContaining({
          messageId: 'm1',
          inputTokens: 10,
          outputTokens: 2,
          totalTokens: 12,
          source: 'live'
        })
      )
    })
  })

  describe('updateAssistantMetadata', () => {
    it('persists accounting without rewriting assistant blocks or status', () => {
      const metadata = '{"runOutcome":"paused","toolCalls":4}'

      store.updateAssistantMetadata('m1', metadata)

      expect(sqlitePresenter.deepchatMessagesTable.updateMetadata).toHaveBeenCalledWith(
        'm1',
        metadata
      )
      expect(sqlitePresenter.deepchatAssistantBlocksTable.replaceForMessage).not.toHaveBeenCalled()
      expect(sqlitePresenter.deepchatMessagesTable.updateStatus).not.toHaveBeenCalled()
    })
  })

  describe('finalizeAssistantMessage', () => {
    it('swallows usage stats persistence failures and logs them', () => {
      sqlitePresenter.deepchatMessagesTable.get.mockReturnValue({
        id: 'm1',
        session_id: 's1',
        role: 'assistant',
        created_at: 1000,
        updated_at: 2000
      })
      sqlitePresenter.deepchatSessionsTable.get.mockReturnValue({
        provider_id: 'openai',
        model_id: 'gpt-4o'
      })
      sqlitePresenter.deepchatUsageStatsTable.upsert.mockImplementation(() => {
        throw new Error('boom')
      })

      expect(() =>
        store.finalizeAssistantMessage(
          'm1',
          [],
          JSON.stringify({
            inputTokens: 120,
            outputTokens: 30,
            totalTokens: 150,
            cachedInputTokens: 20,
            cacheWriteInputTokens: 12
          })
        )
      ).not.toThrow()
      expect(console.error).toHaveBeenCalledWith(
        'Failed to persist deepchat usage stats',
        { messageId: 'm1', source: 'live' },
        expect.any(Error)
      )
    })
  })

  describe('setMessageError', () => {
    it('persists metadata when provided', () => {
      const blocks = [
        { type: 'error' as const, content: 'failed', status: 'error' as const, timestamp: 1000 }
      ]
      const metadata = '{"provider":"openai","model":"gpt-4"}'
      sqlitePresenter.deepchatMessagesTable.get.mockReturnValue(
        createMessageRow({ role: 'assistant', status: 'pending', content: '[]' })
      )
      store.setMessageError('m1', blocks, metadata)

      expect(sqlitePresenter.deepchatAssistantBlocksTable.replaceForMessage).toHaveBeenCalledWith(
        'm1',
        blocks,
        expect.any(Number)
      )
      expect(sqlitePresenter.deepchatMessagesTable.upsert).toHaveBeenCalledWith(
        expect.objectContaining({
          id: 'm1',
          content: JSON.stringify(blocks),
          status: 'error',
          metadata
        })
      )
    })
  })

  describe('restoreUserMessage', () => {
    it('re-sends a failed prompt through a replacement fact and the same record', () => {
      sqlitePresenter.deepchatMessagesTable.get.mockReturnValue(
        createMessageRow({ status: 'error', updated_at: 2000 })
      )
      sqlitePresenter.deepchatUserMessagesTable.get.mockReturnValue({
        message_id: 'm1',
        text: 'hello',
        search_enabled: 0,
        think_enabled: 0
      })
      const now = vi.spyOn(Date, 'now').mockReturnValue(5000)
      try {
        store.restoreUserMessage('m1')
      } finally {
        now.mockRestore()
      }

      const replacement = sqlitePresenter.deepchatTapeEntriesTable.append.mock.calls.find(
        ([input]: any[]) => input.kind === 'message'
      )?.[0]
      expect(replacement).toMatchObject({
        provenanceKey: 'message:m1:revision:5000',
        meta: expect.objectContaining({ correction: true, reason: 'retry_restored_prompt' })
      })
      expect(replacement.payload.record).toMatchObject({
        id: 'm1',
        status: 'sent',
        updatedAt: 5000
      })
      expect(sqlitePresenter.deepchatMessagesTable.upsert).toHaveBeenCalledWith(
        expect.objectContaining({ id: 'm1', status: 'sent', updatedAt: 5000 })
      )
    })
  })

  describe('ACP history import', () => {
    it('imports target anchors without billing and rejects merging into existing history', () => {
      const history = {
        digest: 'ordered-snapshot',
        verifiedComplete: true,
        readAt: 1000,
        entries: [
          {
            id: 'ordered-snapshot:0',
            role: 'user' as const,
            turnId: 'target-user',
            text: 'same text',
            blocks: []
          },
          {
            id: 'ordered-snapshot:1',
            role: 'assistant' as const,
            turnId: 'target-assistant',
            text: '',
            blocks: [{ type: 'content' as const, content: 'same text', status: 'success' as const }]
          }
        ]
      }
      store.importAcpHistory('s1', 'agent', 'remote-target', history)
      expect(sqlitePresenter.deepchatMessagesTable.upsert).toHaveBeenCalledTimes(2)
      const imported = sqlitePresenter.deepchatMessagesTable.upsert.mock.calls.map(([row]) => row)
      expect(imported.map((row) => JSON.parse(row.metadata).acp.turnId)).toEqual([
        'target-user',
        'target-assistant'
      ])
      expect(sqlitePresenter.deepchatUsageStatsTable.upsert).not.toHaveBeenCalled()
      vi.spyOn(store, 'getMessages').mockReturnValue(
        imported.map((row) => ({ id: row.id })) as never
      )
      store.importAcpHistory('s1', 'agent', 'remote-target', history)
      expect(sqlitePresenter.deepchatMessagesTable.upsert).toHaveBeenCalledTimes(2)
      expect(() =>
        store.importAcpHistory('s1', 'agent', 'remote-target', {
          ...history,
          entries: [...history.entries, history.entries[0]]
        })
      ).toThrow('empty conversation')
      expect(() =>
        store.importAcpHistory('empty', 'agent', 'remote', { ...history, verifiedComplete: false })
      ).toThrow('completeness')
    })
  })

  describe('importMessageRow', () => {
    it('turns a legacy row into a message fact and its projection with the row times', () => {
      store.importMessageRow(
        createMessageRow({
          id: 'legacy-1',
          content: '{"text":"old chat"}',
          created_at: 111,
          updated_at: 222
        })
      )

      const fact = sqlitePresenter.deepchatTapeEntriesTable.append.mock.calls.find(
        ([input]: any[]) => input.kind === 'message'
      )?.[0]
      expect(fact.payload.record).toMatchObject({
        id: 'legacy-1',
        role: 'user',
        status: 'sent',
        createdAt: 111,
        updatedAt: 222
      })
      expect(JSON.parse(fact.payload.record.content)).toMatchObject({ text: 'old chat' })
      expect(sqlitePresenter.deepchatMessagesTable.upsert).toHaveBeenCalledWith(
        expect.objectContaining({ id: 'legacy-1', createdAt: 111, updatedAt: 222 })
      )
      expect(sqlitePresenter.deepchatUserMessagesTable.upsert).toHaveBeenCalledWith(
        expect.objectContaining({ messageId: 'legacy-1', text: 'old chat' })
      )
    })
  })

  describe('getMessages', () => {
    it('treats empty bulk buckets as authoritative while keeping legacy header fallbacks', () => {
      const assistantContent = JSON.stringify([
        { type: 'content', content: 'legacy answer', status: 'success', timestamp: 1000 }
      ])
      sqlitePresenter.deepchatMessagesTable.getBySession.mockReturnValue([
        createMessageRow(),
        createMessageRow({
          id: 'm2',
          order_seq: 2,
          role: 'assistant',
          content: assistantContent
        })
      ])
      sqlitePresenter.deepchatUserMessagesTable.listByMessageIds.mockReturnValue([
        {
          message_id: 'm1',
          text: 'normalized text',
          search_enabled: 0,
          think_enabled: 0
        }
      ])

      const messages = store.getMessages('s1')

      expect(JSON.parse(messages[0].content)).toEqual({
        text: 'normalized text',
        files: [],
        links: [],
        search: false,
        think: false
      })
      expect(messages[1].content).toBe(assistantContent)
      expect(sqlitePresenter.deepchatUserMessageFilesTable.listByMessageIds).toHaveBeenCalledOnce()
      expect(sqlitePresenter.deepchatUserMessageLinksTable.listByMessageIds).toHaveBeenCalledOnce()
      expect(sqlitePresenter.deepchatAssistantBlocksTable.listByMessageIds).toHaveBeenCalledOnce()
      expect(sqlitePresenter.deepchatAssistantBlocksTable.listByMessageId).not.toHaveBeenCalled()
    })
  })

  describe('getPendingAssistantMessages', () => {
    it('materializes only the pending assistant rows selected by the table', () => {
      sqlitePresenter.deepchatMessagesTable.getPendingAssistantBySession.mockReturnValue([
        createMessageRow({ role: 'assistant', status: 'pending', content: '[]' })
      ])

      expect(store.getPendingAssistantMessages('s1')).toEqual([
        expect.objectContaining({
          id: 'm1',
          sessionId: 's1',
          role: 'assistant',
          status: 'pending',
          content: '[]'
        })
      ])
      expect(
        sqlitePresenter.deepchatMessagesTable.getPendingAssistantBySession
      ).toHaveBeenCalledWith('s1')
    })
  })

  describe('hasMessages', () => {
    it('uses the table existence query without loading message rows', () => {
      sqlitePresenter.deepchatMessagesTable.hasBySession.mockReturnValue(true)

      expect(store.hasMessages('s1')).toBe(true)
      expect(sqlitePresenter.deepchatMessagesTable.hasBySession).toHaveBeenCalledWith('s1')
      expect(sqlitePresenter.deepchatMessagesTable.getBySession).not.toHaveBeenCalled()
      expect(sqlitePresenter.deepchatMessagesTable.getIdsBySession).not.toHaveBeenCalled()
    })
  })

  describe('getMessageIds', () => {
    it('delegates to table', () => {
      sqlitePresenter.deepchatMessagesTable.getIdsBySession.mockReturnValue(['m1', 'm2'])
      expect(store.getMessageIds('s1')).toEqual(['m1', 'm2'])
    })
  })

  describe('getMessage', () => {
    it('keeps only valid persisted action_type values on assistant blocks', () => {
      sqlitePresenter.deepchatMessagesTable.get.mockReturnValue({
        id: 'm1',
        session_id: 's1',
        order_seq: 1,
        role: 'assistant',
        content: '[]',
        status: 'sent',
        is_context_edge: 0,
        metadata: '{}',
        created_at: 1000,
        updated_at: 1000
      })
      sqlitePresenter.deepchatAssistantBlocksTable.listByMessageIds.mockReturnValue([
        createAssistantBlockRow({
          block_index: 0,
          block_type: 'content',
          text_content: 'before action',
          action_type: 'legacy_bad_value'
        }),
        createAssistantBlockRow({
          block_index: 1,
          block_type: 'action',
          status: 'pending',
          text_content: 'Need permission',
          tool_call_id: 'tc1',
          tool_name: 'write_file',
          action_type: 'tool_call_permission'
        })
      ])

      const msg = store.getMessage('m1')
      const blocks = JSON.parse(msg!.content)

      expect(blocks[0]).not.toHaveProperty('action_type')
      expect(blocks[1].action_type).toBe('tool_call_permission')
      expect(() => cloneBlocksForRenderer(blocks)).not.toThrow()
    })
  })

  describe('getNextOrderSeq', () => {
    it('returns 1 when no messages exist', () => {
      sqlitePresenter.deepchatMessagesTable.getMaxOrderSeq.mockReturnValue(0)
      expect(store.getNextOrderSeq('s1')).toBe(1)
    })
  })

  describe('cloneSentMessagesToSession', () => {
    it.each([
      [null, 0],
      [4, 1],
      [7, 2],
      [99, 3]
    ])('maps source cursor %s to cloned cursor %s', (sourceCursor, clonedCursor) => {
      sqlitePresenter.deepchatSessionsTable.getMemoryCursorOrderSeq.mockReturnValue(sourceCursor)
      sqlitePresenter.deepchatMessagesTable.getBySessionUpToOrderSeq.mockReturnValue([
        createMessageRow({ id: 'first', order_seq: 1 }),
        createMessageRow({ id: 'failed', order_seq: 2, status: 'error' }),
        createMessageRow({
          id: 'compaction',
          order_seq: 4,
          metadata: JSON.stringify({ messageType: 'compaction' })
        }),
        createMessageRow({ id: 'second', order_seq: 7 }),
        createMessageRow({ id: 'third', order_seq: 9 })
      ])

      expect(store.cloneSentMessagesToSession('source', 'fork', 9)).toBe(clonedCursor)
      expect(sqlitePresenter.deepchatMessagesTable.upsert.mock.calls).toEqual([
        [expect.objectContaining({ sessionId: 'fork', orderSeq: 1 })],
        [expect.objectContaining({ sessionId: 'fork', orderSeq: 2 })],
        [expect.objectContaining({ sessionId: 'fork', orderSeq: 3 })]
      ])
    })
  })

  describe('deleteBySession', () => {
    it('delegates to table', () => {
      store.deleteBySession('s1')
      expect(sqlitePresenter.deepchatSearchDocumentsTable.deleteBySession).toHaveBeenCalledWith(
        's1'
      )
      expect(sqlitePresenter.deepchatAssistantBlocksTable.deleteBySession).toHaveBeenCalledWith(
        's1'
      )
      expect(sqlitePresenter.deepchatUserMessageLinksTable.deleteBySession).toHaveBeenCalledWith(
        's1'
      )
      expect(sqlitePresenter.deepchatUserMessageFilesTable.deleteBySession).toHaveBeenCalledWith(
        's1'
      )
      expect(sqlitePresenter.deepchatUserMessagesTable.deleteBySession).toHaveBeenCalledWith('s1')
      expect(sqlitePresenter.deepchatMessageTracesTable.deleteBySessionId).toHaveBeenCalledWith(
        's1'
      )
      expect(
        sqlitePresenter.deepchatMessageSearchResultsTable.deleteBySessionId
      ).toHaveBeenCalledWith('s1')
      expect(sqlitePresenter.deepchatMessagesTable.deleteBySession).toHaveBeenCalledWith('s1')
    })
  })

  describe('deleteMessage', () => {
    it('does not delete rows when tape retraction append fails inside transaction', () => {
      const transaction = vi.fn((operation: () => unknown) => () => operation())
      sqlitePresenter.getDatabase = vi.fn().mockReturnValue({ transaction })
      sqlitePresenter.deepchatTapeEntriesTable = {
        ensureBootstrapAnchor: vi.fn(),
        getBootstrapIncarnation: vi.fn(() => undefined),
        getMaxEntryId: vi.fn(() => 0),
        appendEvent: vi.fn(() => {
          throw new Error('append failed')
        })
      }
      sqlitePresenter.deepchatMessagesTable.get.mockReturnValue(createMessageRow())

      expect(() => store.deleteMessage('m1')).toThrow('append failed')

      expect(transaction).toHaveBeenCalled()
      expect(sqlitePresenter.deepchatMessagesTable.deleteByIds).not.toHaveBeenCalled()
      expect(sqlitePresenter.deepchatSearchDocumentsTable.deleteByMessageIds).not.toHaveBeenCalled()
    })
  })

  describe('updateCompactionMessage', () => {
    it('persists a failed compaction and its error in the transcript and tape indicator', () => {
      sqlitePresenter.deepchatMessagesTable.get.mockReturnValue(
        createMessageRow({ id: 'compaction-message', role: 'assistant', content: '[]' })
      )

      store.updateCompactionMessage('compaction-message', 'failed', null, {
        compactionAttemptId: 'failed-attempt',
        error: 'Summary provider unavailable'
      })

      const record = sqlitePresenter.deepchatMessagesTable.upsert.mock.calls[0][0]
      expect(record.status).toBe('error')
      expect(JSON.parse(record.content)).toMatchObject([
        { type: 'error', status: 'error', content: 'Summary provider unavailable' }
      ])
      expect(JSON.parse(record.metadata)).toMatchObject({
        messageType: 'compaction',
        compactionStatus: 'failed',
        compactionError: 'Summary provider unavailable'
      })
      expect(sqlitePresenter.deepchatTapeEntriesTable.appendEvent).toHaveBeenCalledWith(
        expect.objectContaining({
          name: 'message/compaction_indicator',
          data: expect.objectContaining({ status: 'failed', metadata: record.metadata })
        })
      )
    })
  })

  describe('deleteFromOrderSeq', () => {
    it('defers projection deletion until every tape retraction has been appended', () => {
      const appendEvent = vi
        .fn()
        .mockImplementationOnce(() => undefined)
        .mockImplementationOnce(() => {
          throw new Error('second retraction failed')
        })
      const transaction = vi.fn((operation: () => unknown) => () => operation())
      sqlitePresenter.getDatabase = vi.fn().mockReturnValue({ transaction })
      sqlitePresenter.deepchatTapeEntriesTable = {
        ensureBootstrapAnchor: vi.fn(),
        getBootstrapIncarnation: vi.fn(() => undefined),
        getMaxEntryId: vi.fn(() => 0),
        appendEvent
      }
      sqlitePresenter.deepchatMessagesTable.getBySession.mockReturnValue([
        createMessageRow({ id: 'm1', order_seq: 1 }),
        createMessageRow({ id: 'm2', order_seq: 2 }),
        createMessageRow({ id: 'm3', order_seq: 3 })
      ])

      expect(() => store.deleteFromOrderSeq('s1', 2)).toThrow('second retraction failed')

      expect(transaction).toHaveBeenCalledOnce()
      expect(appendEvent).toHaveBeenCalledTimes(2)
      expect(sqlitePresenter.deepchatMessagesTable.deleteByIds).not.toHaveBeenCalled()
      expect(sqlitePresenter.deepchatMessagesTable.deleteFromOrderSeq).not.toHaveBeenCalled()
      expect(sqlitePresenter.deepchatSearchDocumentsTable.deleteByMessageIds).not.toHaveBeenCalled()
      expect(sqlitePresenter.deepchatMessageTracesTable.deleteByMessageIds).not.toHaveBeenCalled()
    })
  })

  describe('trace operations', () => {
    it('inserts trace and returns request sequence', () => {
      const seq = store.insertMessageTrace({
        id: 't1',
        messageId: 'm1',
        sessionId: 's1',
        providerId: 'openai',
        modelId: 'gpt-4o',
        endpoint: 'https://api.openai.com/v1/responses',
        headersJson: '{"authorization":"Bearer ****1234"}',
        bodyJson: '{"model":"gpt-4o"}',
        truncated: false
      })

      expect(seq).toBe(1)
      expect(sqlitePresenter.deepchatMessageTracesTable.insert).toHaveBeenCalledWith({
        id: 't1',
        messageId: 'm1',
        sessionId: 's1',
        providerId: 'openai',
        modelId: 'gpt-4o',
        endpoint: 'https://api.openai.com/v1/responses',
        headersJson: '{"authorization":"Bearer ****1234"}',
        bodyJson: '{"model":"gpt-4o"}',
        truncated: false
      })
    })
  })

  describe('recoverPendingMessages', () => {
    it('marks non-interaction pending messages as error with terminal content', () => {
      sqlitePresenter.deepchatMessagesTable.getByStatus.mockReturnValue([
        {
          id: 'm1',
          session_id: 's1',
          role: 'assistant',
          content: JSON.stringify([
            {
              type: 'action',
              action_type: 'question_request',
              status: 'pending',
              timestamp: 1,
              tool_call: { id: 'tc1' },
              extra: { needsUserAction: true }
            }
          ])
        },
        {
          id: 'm2',
          session_id: 's1',
          role: 'assistant',
          content: JSON.stringify([
            {
              type: 'content',
              status: 'pending',
              timestamp: 1,
              content: 'streaming'
            }
          ])
        }
      ])

      expect(store.recoverPendingMessages()).toBe(1)
      expect(sqlitePresenter.deepchatMessagesTable.upsert).not.toHaveBeenCalledWith(
        expect.objectContaining({ id: 'm1' })
      )
      expect(sqlitePresenter.deepchatAssistantBlocksTable.replaceForMessage).toHaveBeenCalledWith(
        'm2',
        expect.any(Array),
        expect.any(Number)
      )
      const {
        id: messageId,
        content: contentJson,
        status
      } = sqlitePresenter.deepchatMessagesTable.upsert.mock.calls[0][0]
      expect(messageId).toBe('m2')
      expect(status).toBe('error')
      expect(JSON.parse(contentJson)).toEqual([
        {
          type: 'content',
          status: 'error',
          timestamp: 1,
          content: 'streaming'
        },
        {
          type: 'error',
          content: 'common.error.sessionInterrupted',
          status: 'error',
          timestamp: expect.any(Number)
        }
      ])
    })

    it('does not apply Journal recovery evidence across sessions', () => {
      sqlitePresenter.deepchatMessagesTable.getByStatus.mockReturnValue([
        {
          id: 'm1',
          session_id: 's2',
          role: 'assistant',
          content: JSON.stringify([
            {
              type: 'action',
              action_type: 'tool_call_permission',
              status: 'pending',
              timestamp: 1,
              tool_call: { id: 'tc1' },
              extra: { needsUserAction: true }
            }
          ])
        }
      ])

      expect(
        store.recoverPendingMessages({
          forceRecoverMessagesBySession: new Map([['s1', new Set(['m1'])]])
        })
      ).toBe(0)
      expect(sqlitePresenter.deepchatMessagesTable.upsert).not.toHaveBeenCalled()
    })

    it('recovers only the targeted session when scoped via forceRecoverMessagesBySession without touching another session stream', () => {
      sqlitePresenter.deepchatMessagesTable.getByStatus.mockReturnValue(
        ['A', 'B'].map((id) => ({
          id: `m${id}`,
          session_id: id,
          role: 'assistant',
          status: 'pending',
          content: JSON.stringify([
            { type: 'content', status: 'pending', timestamp: 1, content: 'streaming' }
          ])
        }))
      )

      const recovered = store.recoverPendingMessages({
        forceRecoverMessagesBySession: new Map([['A', new Set(['mA'])]])
      })

      expect(recovered).toBe(1)
      expect(sqlitePresenter.deepchatMessagesTable.upsert).toHaveBeenCalledTimes(1)
      const [written] = sqlitePresenter.deepchatMessagesTable.upsert.mock.calls[0]
      expect(written.id).toBe('mA')
      expect(written.sessionId).toBe('A')
      expect(written.status).toBe('error')
      expect(JSON.parse(written.content)).toEqual([
        {
          type: 'content',
          status: 'error',
          timestamp: 1,
          content: 'streaming'
        },
        {
          type: 'error',
          content: 'common.error.sessionInterrupted',
          status: 'error',
          timestamp: expect.any(Number)
        }
      ])
    })

    it('scopes recovery by sessionId and sessionIds while preserving waiting interactions and completed rows', () => {
      sqlitePresenter.deepchatMessagesTable.getByStatus.mockReturnValue([
        {
          id: 'mA-stream',
          session_id: 'A',
          role: 'assistant',
          status: 'pending',
          content: JSON.stringify([
            { type: 'content', status: 'pending', timestamp: 1, content: 'partial A' }
          ])
        },
        {
          id: 'mA-permission',
          session_id: 'A',
          role: 'assistant',
          status: 'pending',
          content: JSON.stringify([
            {
              type: 'action',
              action_type: 'tool_call_permission',
              status: 'pending',
              timestamp: 1,
              tool_call: { id: 'tc-perm' },
              extra: { needsUserAction: true }
            }
          ])
        },
        {
          id: 'mA-question',
          session_id: 'A',
          role: 'assistant',
          status: 'pending',
          content: JSON.stringify([
            {
              type: 'action',
              action_type: 'question_request',
              status: 'pending',
              timestamp: 1,
              tool_call: { id: 'tc-question' },
              extra: { needsUserAction: true }
            }
          ])
        },
        {
          id: 'mA-sent',
          session_id: 'A',
          role: 'assistant',
          status: 'sent',
          content: JSON.stringify([
            { type: 'content', status: 'success', timestamp: 1, content: 'done' }
          ])
        },
        {
          id: 'mB-stream',
          session_id: 'B',
          role: 'assistant',
          status: 'pending',
          content: JSON.stringify([
            { type: 'content', status: 'pending', timestamp: 1, content: 'streaming B' }
          ])
        },
        {
          id: 'mC-stream',
          session_id: 'C',
          role: 'assistant',
          status: 'pending',
          content: JSON.stringify([
            { type: 'content', status: 'pending', timestamp: 1, content: 'streaming C' }
          ])
        }
      ])

      expect(store.recoverPendingMessages({ sessionId: 'A' })).toBe(1)
      expect(
        sqlitePresenter.deepchatMessagesTable.upsert.mock.calls.map(([row]) => row.id)
      ).toEqual(['mA-stream'])

      sqlitePresenter.deepchatMessagesTable.upsert.mockClear()
      expect(store.recoverPendingMessages({ sessionIds: new Set(['A', 'C']) })).toBe(2)
      expect(
        sqlitePresenter.deepchatMessagesTable.upsert.mock.calls.map(([row]) => row.id)
      ).toEqual(['mA-stream', 'mC-stream'])
    })

    it('recovers ordinary streaming messages across all sessions during unscoped startup cleanup', () => {
      sqlitePresenter.deepchatMessagesTable.getByStatus.mockReturnValue([
        {
          id: 'mA',
          session_id: 'A',
          role: 'assistant',
          status: 'pending',
          content: JSON.stringify([
            { type: 'content', status: 'pending', timestamp: 1, content: 'streaming A' }
          ])
        },
        {
          id: 'mB',
          session_id: 'B',
          role: 'assistant',
          status: 'pending',
          content: JSON.stringify([
            { type: 'content', status: 'pending', timestamp: 1, content: 'streaming B' }
          ])
        },
        {
          id: 'mC-perm',
          session_id: 'C',
          role: 'assistant',
          status: 'pending',
          content: JSON.stringify([
            {
              type: 'action',
              action_type: 'tool_call_permission',
              status: 'pending',
              timestamp: 1,
              tool_call: { id: 'tc1' },
              extra: { needsUserAction: true }
            }
          ])
        },
        {
          id: 'mD-sent',
          session_id: 'D',
          role: 'assistant',
          status: 'sent',
          content: JSON.stringify([
            { type: 'content', status: 'success', timestamp: 1, content: 'already finished' }
          ])
        }
      ])

      expect(store.recoverPendingMessages()).toBe(2)
      expect(
        sqlitePresenter.deepchatMessagesTable.upsert.mock.calls.map(([row]) => [
          row.id,
          row.sessionId,
          row.status
        ])
      ).toEqual([
        ['mA', 'A', 'error'],
        ['mB', 'B', 'error']
      ])
    })
  })

  describe('recoverPendingSessionBeforeRestore', () => {
    it('does not interrupt a pending row when the session has a live in-flight generation', async () => {
      const pendingRows = [
        {
          id: 'm-acp-live',
          session_id: 'acp-session',
          role: 'assistant',
          status: 'pending',
          content: JSON.stringify([])
        }
      ]
      sqlitePresenter.deepchatMessagesTable.getByStatus.mockReturnValue(pendingRows)
      const openDimSession = vi.fn().mockResolvedValue(undefined)

      const recovered = await recoverPendingSessionBeforeRestore('acp-session', {
        getDimBinding: () => null,
        openDimSession,
        listPendingRows: (id) => pendingRows.filter((row) => row.session_id === id),
        hasLiveInFlightGeneration: async () => true,
        recoverPendingMessages: (options) => store.recoverPendingMessages(options)
      })

      expect(recovered).toBe(false)
      expect(openDimSession).not.toHaveBeenCalled()
      expect(sqlitePresenter.deepchatMessagesTable.upsert).not.toHaveBeenCalled()
    })

    it('recovers orphaned pending rows after restart when no live run exists without touching other sessions', async () => {
      const pendingRows = [
        {
          id: 'm-acp-orphaned',
          session_id: 'acp-orphaned',
          role: 'assistant',
          status: 'pending',
          content: JSON.stringify([
            {
              type: 'action',
              action_type: 'tool_call_permission',
              status: 'pending',
              timestamp: 1,
              tool_call: { id: 'tc-orphan' },
              extra: { needsUserAction: true }
            }
          ])
        },
        {
          id: 'm-other-live',
          session_id: 'acp-live-other',
          role: 'assistant',
          status: 'pending',
          content: JSON.stringify([
            { type: 'content', status: 'pending', timestamp: 1, content: 'still streaming' }
          ])
        }
      ]
      sqlitePresenter.deepchatMessagesTable.getByStatus.mockReturnValue(pendingRows)

      const recovered = await recoverPendingSessionBeforeRestore('acp-orphaned', {
        getDimBinding: () => null,
        openDimSession: vi.fn(),
        listPendingRows: (id) => pendingRows.filter((row) => row.session_id === id),
        hasLiveInFlightGeneration: async () => false,
        recoverPendingMessages: (options) => store.recoverPendingMessages(options)
      })

      expect(recovered).toBe(true)
      expect(sqlitePresenter.deepchatMessagesTable.upsert).toHaveBeenCalledTimes(1)
      const [written] = sqlitePresenter.deepchatMessagesTable.upsert.mock.calls[0]
      expect(written.id).toBe('m-acp-orphaned')
      expect(written.sessionId).toBe('acp-orphaned')
      expect(written.status).toBe('error')
      expect(JSON.parse(written.content)).toEqual(
        expect.arrayContaining([
          expect.objectContaining({
            type: 'error',
            content: 'common.error.sessionInterrupted',
            status: 'error'
          })
        ])
      )
    })

    it('skips recovery if the pending row finishes while checking live generation state', async () => {
      let pendingRows = [
        {
          id: 'm-finishing',
          session_id: 'acp-session',
          role: 'assistant',
          status: 'pending',
          content: JSON.stringify([])
        }
      ]
      sqlitePresenter.deepchatMessagesTable.getByStatus.mockImplementation(() => pendingRows)

      const recovered = await recoverPendingSessionBeforeRestore('acp-session', {
        getDimBinding: () => null,
        openDimSession: vi.fn(),
        listPendingRows: (id) => pendingRows.filter((row) => row.session_id === id),
        hasLiveInFlightGeneration: async () => {
          pendingRows = []
          return false
        },
        recoverPendingMessages: (options) => store.recoverPendingMessages(options)
      })

      expect(recovered).toBe(false)
      expect(sqlitePresenter.deepchatMessagesTable.upsert).not.toHaveBeenCalled()
    })

    it('delegates dim-bound sessions to openDimSession without force-recovering transcript rows', async () => {
      const pendingRows = [
        {
          id: 'm-dim',
          session_id: 'dim-session',
          role: 'assistant',
          status: 'pending',
          content: JSON.stringify([])
        }
      ]
      sqlitePresenter.deepchatMessagesTable.getByStatus.mockReturnValue(pendingRows)
      const openDimSession = vi.fn().mockResolvedValue(undefined)
      const hasLiveInFlightGeneration = vi.fn().mockResolvedValue(false)

      const recovered = await recoverPendingSessionBeforeRestore('dim-session', {
        getDimBinding: () => ({ status: 'generating' }),
        openDimSession,
        listPendingRows: (id) => pendingRows.filter((row) => row.session_id === id),
        hasLiveInFlightGeneration,
        recoverPendingMessages: (options) => store.recoverPendingMessages(options)
      })

      expect(recovered).toBe(false)
      expect(openDimSession).toHaveBeenCalledWith('dim-session')
      expect(hasLiveInFlightGeneration).not.toHaveBeenCalled()
      expect(sqlitePresenter.deepchatMessagesTable.upsert).not.toHaveBeenCalled()
    })

    it('keeps sessions.restore pending while live and recovers orphaned pending rows after restart', async () => {
      let live = true
      const persistedMessages: Array<{
        id: string
        session_id: string
        order_seq: number
        role: 'assistant'
        content: string
        status: 'pending' | 'sent' | 'error'
        is_context_edge: number
        metadata: string
        created_at: number
        updated_at: number
      }> = [
        {
          id: 'm-acp',
          session_id: 's-acp',
          order_seq: 1,
          role: 'assistant',
          content: JSON.stringify([]),
          status: 'pending',
          is_context_edge: 0,
          metadata: '{}',
          created_at: 1,
          updated_at: 1
        }
      ]
      sqlitePresenter.deepchatMessagesTable.getByStatus.mockImplementation((status: string) =>
        persistedMessages.filter((row) => row.status === status)
      )
      sqlitePresenter.deepchatMessagesTable.upsert.mockImplementation(
        (record: { id: string; content: string; status: 'pending' | 'sent' | 'error' }) => {
          const target = persistedMessages.find((row) => row.id === record.id)
          if (target) {
            target.content = record.content
            target.status = record.status
          }
        }
      )

      const routes = createSessionRoutes({
        lifecycle: {} as never,
        projection: {
          getSession: vi.fn(async (sessionId: string) => ({
            id: sessionId,
            agentId: 'delay-acp',
            title: 'Slow ACP',
            projectDir: '/tmp',
            isPinned: false,
            isDraft: false,
            sessionKind: 'regular' as const,
            parentSessionId: null,
            subagentEnabled: false,
            subagentMeta: null,
            orchestrationPolicy: 'explicit' as const,
            createdAt: 1,
            updatedAt: 1,
            status: live ? ('generating' as const) : ('idle' as const),
            providerId: 'acp',
            modelId: 'delay-acp'
          })),
          listSessions: vi.fn(),
          listMessagesPage: vi.fn(async () => ({
            messages: persistedMessages.map((row) => ({
              id: row.id,
              sessionId: row.session_id,
              orderSeq: row.order_seq,
              role: row.role,
              content: row.content,
              status: row.status,
              isContextEdge: row.is_context_edge,
              metadata: row.metadata,
              traceCount: 0,
              createdAt: row.created_at,
              updatedAt: row.updated_at
            })),
            nextCursor: null,
            hasMore: false
          }))
        } as never,
        desktop: {} as never,
        turn: {} as never,
        assignment: {} as never,
        permission: {} as never,
        agentSettings: {} as never,
        scheduler: {
          sleep: vi.fn(),
          timeout: vi.fn(async ({ task }: { task: Promise<unknown> }) => await task),
          retry: vi.fn(async ({ task }: { task: () => Promise<unknown> }) => await task())
        },
        historySearch: {} as never,
        exportService: {} as never,
        translation: {} as never,
        usageStats: {} as never,
        tapeInspectorHeadWatcher: {} as never,
        sessionReferences: {} as never,
        onBeforeRestoreSession: async (sessionId) => {
          await recoverPendingSessionBeforeRestore(sessionId, {
            getDimBinding: () => null,
            openDimSession: vi.fn(),
            listPendingRows: (id) =>
              persistedMessages.filter((row) => row.session_id === id && row.status === 'pending'),
            hasLiveInFlightGeneration: async () => live,
            recoverPendingMessages: (options) => store.recoverPendingMessages(options)
          })
        }
      })

      const restoreHandler = routes.get(sessionsRestoreRoute.name)!
      const liveRestore = (await restoreHandler({ sessionId: 's-acp' }, {} as never)) as {
        session: { status: string } | null
        messages: Array<{ id: string; status: string; content: string }>
      }
      expect(liveRestore.session?.status).toBe('generating')
      expect(liveRestore.messages).toHaveLength(1)
      expect(liveRestore.messages[0].status).toBe('pending')
      expect(liveRestore.messages[0].content).toBe('[]')

      live = false
      const restartRestore = (await restoreHandler({ sessionId: 's-acp' }, {} as never)) as {
        session: { status: string } | null
        messages: Array<{ id: string; status: string; content: string }>
      }
      expect(restartRestore.session?.status).toBe('idle')
      expect(restartRestore.messages).toHaveLength(1)
      expect(restartRestore.messages[0].status).toBe('error')
      expect(JSON.parse(restartRestore.messages[0].content)).toEqual([
        expect.objectContaining({
          type: 'error',
          content: 'common.error.sessionInterrupted',
          status: 'error'
        })
      ])
    })
  })
})
