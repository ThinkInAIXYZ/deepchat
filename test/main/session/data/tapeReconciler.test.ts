import { beforeEach, vi } from 'vitest'
import {
  describe,
  expect,
  it,
  toAppSessionId,
  SessionTape,
  appendMessageRecordToTape,
  appendMessageRetractionToTape,
  createTapeTableMock,
  createRecord,
  createTapeService,
  createTranscriptProjectionMock
} from './tapeTestHarness'
import {
  TAPE_TOOL_RESULT_PAYLOAD_HASH_VERSION,
  buildTapeToolResultPayloadHash
} from '@/tape/domain/toolSurfaceFacts'
import { TOOL_SEARCH_AGENT_TOOL_NAME } from '@shared/agentTools'

describe('SessionTape reconciliation and facts', () => {
  describe('sent message fact re-append', () => {
    beforeEach(() => {
      vi.spyOn(console, 'warn')
        .mockImplementation(() => {})
        .mockClear()
    })

    it('warns once and names the field when the existing entry holds a different record', () => {
      const { table, entries } = createTapeTableMock()
      const record = createRecord({ id: 'u1', orderSeq: 1 })

      appendMessageRecordToTape(table as any, record, 'live')
      appendMessageRecordToTape(
        table as any,
        {
          ...record,
          content: JSON.stringify({
            text: 'edited without a replacement fact',
            files: [],
            links: [],
            search: false,
            think: false
          }),
          updatedAt: 200
        },
        'live'
      )

      expect(entries.filter((entry) => entry.kind === 'message')).toHaveLength(1)
      expect(console.warn).toHaveBeenCalledTimes(1)
      expect(console.warn).toHaveBeenCalledWith(
        expect.stringContaining('different record'),
        expect.objectContaining({
          sessionId: 's1',
          messageId: 'u1',
          entryId: entries.find((entry) => entry.kind === 'message')?.entry_id,
          fields: ['content']
        })
      )
      expect(vi.mocked(console.warn).mock.calls[0]?.[1]).not.toHaveProperty('content')
    })
  })

  describe('transcript projection cursor', () => {
    function createReconcileHarness(initialRecords: any[]) {
      const { table, entries } = createTapeTableMock()
      const transcript = createTranscriptProjectionMock(initialRecords)
      const service = new SessionTape({
        deepchatTapeEntriesTable: table,
        deepchatSessionsTable: { getSummaryState: vi.fn().mockReturnValue(null) }
      } as any)
      const backfillAttempts = () => table.append.mock.calls.length
      return { table, entries, service, transcript, backfillAttempts }
    }

    it('replays only the message rows appended past the cursor', () => {
      const { service, transcript, table, entries } = createReconcileHarness([])
      service.ensureSessionTapeReady('s1', transcript as any)
      const cursorAfterBootstrap = transcript.cursor!

      // A manifest-like event moves the head without adding a message.
      table.appendEvent({
        sessionId: 's1',
        name: 'view/assembled',
        source: { type: 'runtime_event', id: 'r1', seq: 1 },
        payload: {},
        data: {},
        idempotent: false
      })
      service.ensureSessionTapeReady('s1', transcript as any)
      expect(transcript.applied).toEqual([])
      expect(transcript.cursor!.maxEntryId).toBe(table.getMaxEntryId('s1'))

      // A message fact appended directly to Tape reaches the transcript on the next readiness.
      appendMessageRecordToTape(table as any, createRecord({ id: 'u9', orderSeq: 9 }), 'live')
      appendMessageRetractionToTape(
        table as any,
        createRecord({ id: 'u8', orderSeq: 8 }),
        'message_deleted'
      )
      const result = service.ensureSessionTapeReady('s1', transcript as any)

      expect(transcript.applied.map((row) => [row.kind, row.name])).toEqual([
        ['message', 'message/user'],
        ['event', 'message/retracted']
      ])
      expect(
        transcript.applied.every((row) => row.entry_id > cursorAfterBootstrap.maxEntryId)
      ).toBe(true)
      expect(transcript.cursor!.maxEntryId).toBe(entries[entries.length - 1].entry_id)
      expect(result.historyRecords.map((record) => record.id)).toEqual(['u9'])
      expect(transcript.getMessages).toHaveBeenCalledTimes(1)
    })
  })

  it('keeps A to B to A tool result revisions effective during backfill', () => {
    const { table, entries } = createTapeTableMock()
    let response = 'response-a'
    let updatedAt = 100
    // Three backfills of a changing transcript, as a Session whose Tape keeps being reset would
    // see: the cursor stays absent so each readiness call backfills again.
    const messageStore = createTranscriptProjectionMock()
    messageStore.readProjectionCursor.mockReturnValue(null)
    messageStore.getMessages.mockImplementation(() => [
      createRecord({
        id: 'a1',
        orderSeq: 2,
        role: 'assistant',
        status: 'error',
        content: JSON.stringify([
          {
            type: 'tool_call',
            status: 'error',
            timestamp: 90,
            tool_call: {
              id: 'tc1',
              name: 'search',
              params: '{"q":"x"}',
              response
            }
          }
        ]),
        updatedAt
      })
    ])
    const service = new SessionTape({
      deepchatTapeEntriesTable: table,
      deepchatSessionsTable: { getSummaryState: vi.fn().mockReturnValue(null) }
    } as any)

    service.ensureSessionTapeReady('s1', messageStore as any)
    response = 'response-b'
    updatedAt = 200
    service.ensureSessionTapeReady('s1', messageStore as any)
    response = 'response-a'
    updatedAt = 300
    service.ensureSessionTapeReady('s1', messageStore as any)

    const resultRows = entries.filter((entry) => entry.kind === 'tool_result')
    expect(resultRows.map((row) => JSON.parse(row.payload_json).response)).toEqual([
      'response-a',
      'response-b',
      'response-a'
    ])
    expect(resultRows.slice(1).every((row) => row.provenance_key.includes(':after_entry:'))).toBe(
      true
    )
    expect(entries.filter((entry) => entry.kind === 'tool_call')).toHaveLength(1)
    expect(service.search('s1', 'response-a', { kinds: ['tool_result'] })).toHaveLength(1)
    expect(service.search('s1', 'response-b', { kinds: ['tool_result'] })).toEqual([])
  })

  it('returns physical result provenance only for a canonical Tape incarnation', async () => {
    const { table, entries } = createTapeTableMock()
    const service = createTapeService(table)
    const input = {
      sessionId: toAppSessionId('s1'),
      messageId: 'a1',
      orderSeq: 2,
      blockIndex: 0,
      block: {
        type: 'tool_call' as const,
        status: 'success' as const,
        timestamp: 120,
        tool_call: {
          id: 'tc1',
          name: TOOL_SEARCH_AGENT_TOOL_NAME,
          params: '{}',
          response: '{"results":[]}'
        }
      },
      provenance: { source: 'tool_result' as const, sourceId: 'a1:tc1', sequence: 0 }
    }

    const receipt = await service.appendToolFact(input)
    const row = entries.find((entry) => entry.entry_id === receipt.entryId)!

    expect(receipt.toolResult).toEqual({
      sessionId: 's1',
      tapeIncarnationId: '00000000-0000-4000-8000-000000000001',
      entryId: row.entry_id,
      payloadHashVersion: TAPE_TOOL_RESULT_PAYLOAD_HASH_VERSION,
      payloadHash: buildTapeToolResultPayloadHash(JSON.parse(row.payload_json))
    })

    const failedInput = {
      ...input,
      block: {
        ...input.block,
        status: 'error' as const,
        tool_call: { ...input.block.tool_call, id: 'tc-failed' }
      },
      provenance: { source: 'tool_result' as const, sourceId: 'a1:tc-failed', sequence: 1 }
    }
    const failedReceipt = await service.appendToolFact(failedInput)
    const idempotentSuccessReceipt = await service.appendToolFact({
      ...failedInput,
      block: { ...failedInput.block, status: 'success' }
    })
    expect(failedReceipt.toolResult).toBeNull()
    expect(idempotentSuccessReceipt.toolResult).toBeNull()
    expect(
      entries.filter(
        (entry) =>
          entry.kind === 'tool_result' && entry.source_id === failedInput.provenance.sourceId
      )
    ).toHaveLength(1)

    const ordinaryResult = await service.appendToolFact({
      ...input,
      block: {
        ...input.block,
        tool_call: { ...input.block.tool_call, id: 'tc2', name: 'ordinary_tool' }
      },
      provenance: { source: 'tool_result', sourceId: 'a1:tc2', sequence: 1 }
    })
    expect(ordinaryResult.toolResult).toBeNull()

    const legacy = createTapeTableMock()
    legacy.table.appendAnchor({
      sessionId: 'legacy',
      name: 'session/start',
      source: { type: 'session', id: 'legacy', seq: 0 },
      state: { owner: 'human' },
      meta: {},
      idempotent: true
    })
    const legacyService = createTapeService(legacy.table)
    const legacyReceipt = await legacyService.appendToolFact({
      ...input,
      sessionId: toAppSessionId('legacy')
    })
    expect(legacyReceipt.toolResult).toBeNull()
    expect(legacy.entries.some((entry) => entry.kind === 'tool_result')).toBe(true)

    const noncanonical = createTapeTableMock()
    noncanonical.table.appendAnchor({
      sessionId: 'noncanonical',
      name: 'legacy/start',
      source: { type: 'session', id: 'noncanonical', seq: 0 },
      state: { owner: 'human' },
      meta: { tapeIncarnationId: '00000000-0000-4000-8000-000000000099' },
      idempotent: true
    })
    const noncanonicalReceipt = await createTapeService(noncanonical.table).appendToolFact({
      ...input,
      sessionId: toAppSessionId('noncanonical')
    })
    expect(noncanonicalReceipt.toolResult).toBeNull()

    const malformed = createTapeTableMock()
    const append = malformed.table.append.getMockImplementation()!
    malformed.table.append.mockImplementation((appendInput: any) => {
      const appended = append(appendInput)
      if (appended.kind === 'tool_result') appended.payload_json = '[]'
      return appended
    })
    const malformedReceipt = await createTapeService(malformed.table).appendToolFact({
      ...input,
      sessionId: toAppSessionId('malformed')
    })
    expect(malformedReceipt.toolResult).toBeNull()

    const malformedMeta = createTapeTableMock()
    const appendWithMalformedMeta = malformedMeta.table.append.getMockImplementation()!
    malformedMeta.table.append.mockImplementation((appendInput: any) => {
      const appended = appendWithMalformedMeta(appendInput)
      if (appended.kind === 'tool_result') appended.meta_json = '[]'
      return appended
    })
    const malformedMetaReceipt = await createTapeService(malformedMeta.table).appendToolFact({
      ...input,
      sessionId: toAppSessionId('malformed-meta')
    })
    expect(malformedMetaReceipt.toolResult).toBeNull()
  })

  it('migrates legacy session summary into a tape anchor during backfill', () => {
    const { table, entries } = createTapeTableMock()
    const messageStore = createTranscriptProjectionMock([
      createRecord({ id: 'u1', orderSeq: 1 }),
      createRecord({
        id: 'a1',
        orderSeq: 2,
        role: 'assistant',
        content: JSON.stringify([{ type: 'content', content: 'answer', status: 'success' }])
      })
    ])
    const service = new SessionTape({
      deepchatTapeEntriesTable: table,
      deepchatSessionsTable: {
        getSummaryState: vi.fn().mockReturnValue({
          summary_text: 'legacy compacted state',
          summary_cursor_order_seq: 3,
          summary_updated_at: 200
        })
      }
    } as any)

    service.ensureSessionTapeReady('s1', messageStore as any)

    const summaryAnchor = entries.find((entry) => entry.name === 'compaction/migrated_summary')
    expect(summaryAnchor).toMatchObject({
      kind: 'anchor',
      source_type: 'summary',
      source_id: 'legacy-summary',
      created_at: 200
    })
    expect(JSON.parse(summaryAnchor.payload_json).state).toMatchObject({
      summary: 'legacy compacted state',
      cursorOrderSeq: 3,
      sourceMessageIds: ['u1', 'a1']
    })
  })

  it('lets final assistant facts supersede earlier pending tape facts', () => {
    const { table, entries } = createTapeTableMock()
    const pendingBlocks = [
      {
        type: 'tool_call',
        status: 'pending',
        timestamp: 100,
        tool_call: {
          id: 'tc1',
          name: 'search',
          params: '{"q":"x"}',
          response: 'pending result'
        }
      }
    ]
    const finalBlocks = [
      {
        type: 'tool_call',
        status: 'success',
        timestamp: 200,
        tool_call: {
          id: 'tc1',
          name: 'search',
          params: '{"q":"x"}',
          response: 'final result'
        }
      }
    ]
    // Two backfills of the same message, pending then final: the cursor is kept absent so the
    // second readiness call backfills the terminal record over the pending fact.
    const messageStore = createTranscriptProjectionMock()
    messageStore.readProjectionCursor.mockReturnValue(null)
    messageStore.getMessages
      .mockReturnValueOnce([
        createRecord({
          id: 'a1',
          orderSeq: 1,
          role: 'assistant',
          status: 'pending',
          content: JSON.stringify(pendingBlocks),
          metadata: JSON.stringify({ totalTokens: 1 }),
          updatedAt: 100
        })
      ])
      .mockReturnValue([
        createRecord({
          id: 'a1',
          orderSeq: 1,
          role: 'assistant',
          status: 'sent',
          content: JSON.stringify(finalBlocks),
          metadata: JSON.stringify({ totalTokens: 7 }),
          updatedAt: 200
        })
      ])
    const service = new SessionTape({
      deepchatTapeEntriesTable: table,
      deepchatSessionsTable: { getSummaryState: vi.fn().mockReturnValue(null) }
    } as any)

    service.ensureSessionTapeReady('s1', messageStore as any)
    service.ensureSessionTapeReady('s1', messageStore as any)

    expect(service.getMessageRecords('s1')).toMatchObject([
      {
        id: 'a1',
        status: 'sent'
      }
    ])
    const effectiveRecord = service.getMessageRecords('s1')[0]!
    expect(JSON.parse(effectiveRecord.content)[0].tool_call.response).toBe('final result')
    expect(
      entries.filter((entry) => entry.kind === 'message' && entry.name === 'message/assistant')
    ).toHaveLength(2)
    expect(entries.filter((entry) => entry.kind === 'tool_result')).toHaveLength(1)
    const finalToolResult = entries.filter((entry) => entry.kind === 'tool_result').at(-1)!
    expect(JSON.parse(finalToolResult.payload_json).response).toBe('final result')
    expect(service.info('s1').lastTokenUsage).toBe(7)
    expect(service.search('s1', 'pending result', { kinds: ['tool_result'] })).toEqual([])
    expect(service.search('s1', 'final result', { kinds: ['tool_result'] })).toHaveLength(1)
  })
})
