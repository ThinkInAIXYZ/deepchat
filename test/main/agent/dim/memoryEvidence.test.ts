import { expect, it, vi } from 'vitest'
import type { DimContent } from '@/agent/dim/content'
import type { ChatMessageRecord } from '@shared/types/agent-interface'
import { DimMemoryEvidence } from '@/agent/dim/memoryEvidence'
import { DimMemorySource } from '@/agent/dim/memorySource'
import { dimDatabase } from './fixtures/database'

it('reads an owned closed generation at its immutable cutoff and rejects another session', async () => {
  const database = dimDatabase()
  const old = database.data.dimSessionBindingsTable.bind('product', 'old-native')
  database.data.dimSessionBindingsTable.replace(old, {
    ...old,
    dimSessionId: 'current-native',
    generation: 2
  })
  const source = {
    kind: 'dim' as const,
    sessionId: 'old-native',
    branchId: 'main',
    through: '9007199254740993',
    messageId: 'message'
  }
  const record: ChatMessageRecord = {
    id: 'message',
    sessionId: 'product',
    orderSeq: 1,
    role: 'user',
    content: '{"text":"immutable evidence"}',
    status: 'sent',
    isContextEdge: 0,
    metadata: '{}',
    createdAt: 1,
    updatedAt: 1
  }
  const transcript = vi.fn<DimContent['transcript']>(async () => ({
    messages: [record],
    through: source.through,
    activeTurnId: null,
    summary: null,
    contextFromOrderSeq: 1,
    pendingInputs: [],
    excludedContextMessageIds: [],
    images: {},
    contextText: {},
    pluginHookState: []
  }))
  const evidence = new DimMemoryEvidence({ database: database.data, content: { transcript } })
  try {
    await expect(evidence.read('other-product', [source])).rejects.toThrow(
      'another desktop session'
    )
    expect(transcript).not.toHaveBeenCalled()
    expect(await evidence.read('product', [source, { ...source }])).toEqual([
      { timeline: source, record }
    ])
    expect(transcript).toHaveBeenCalledTimes(1)
    expect(transcript).toHaveBeenCalledWith(
      { sessionId: 'old-native', branchId: 'main' },
      'product',
      '9007199254740993'
    )
  } finally {
    database.sqlite.close()
  }
})

it('excludes compaction indicator rows from memory extraction ranges and assistant cutoff', async () => {
  const database = dimDatabase()
  database.data.dimSessionBindingsTable.bind('product', 'native-1')
  const messages: ChatMessageRecord[] = [
    {
      id: 'u1',
      sessionId: 'product',
      orderSeq: 1,
      role: 'user',
      content: '{"text":"hello"}',
      status: 'sent',
      isContextEdge: 0,
      metadata: '{}',
      createdAt: 1,
      updatedAt: 1
    },
    {
      id: 'c1',
      sessionId: 'product',
      orderSeq: 2,
      role: 'assistant',
      content: JSON.stringify([
        {
          type: 'content',
          content: 'Conversation context compacted.',
          status: 'success',
          timestamp: 2
        }
      ]),
      status: 'sent',
      isContextEdge: 0,
      metadata: JSON.stringify({ messageType: 'compaction', compactionStatus: 'compacted' }),
      createdAt: 2,
      updatedAt: 2
    },
    {
      id: 'a1',
      sessionId: 'product',
      orderSeq: 3,
      role: 'assistant',
      content: JSON.stringify([
        { type: 'content', content: 'Actual answer.', status: 'success', timestamp: 3 }
      ]),
      status: 'sent',
      isContextEdge: 0,
      metadata: '{}',
      createdAt: 3,
      updatedAt: 3
    },
    {
      id: 'c2',
      sessionId: 'product',
      orderSeq: 4,
      role: 'assistant',
      content: JSON.stringify([
        {
          type: 'content',
          content: 'Conversation context compacted.',
          status: 'success',
          timestamp: 4
        }
      ]),
      status: 'sent',
      isContextEdge: 0,
      metadata: JSON.stringify({ messageType: 'compaction', compactionStatus: 'compacted' }),
      createdAt: 4,
      updatedAt: 4
    }
  ]
  const content = {
    latest: vi.fn(async () => ({
      event: { sequence: '10', type: 'turn', name: 'end', id: 'e10', create_at: 10, data: {} },
      through: '10'
    })),
    transcript: vi.fn(async () => ({
      messages,
      through: '10',
      activeTurnId: null,
      summary: null,
      contextFromOrderSeq: 1,
      pendingInputs: [],
      excludedContextMessageIds: [],
      images: {},
      contextText: {},
      pluginHookState: []
    }))
  }
  const source = new DimMemorySource({
    database: database.data,
    host: {} as never,
    content: content as unknown as DimContent
  })
  try {
    const range = await source.readRange('product', 0, 10)
    expect(range.rows.map((row) => row.messageId)).toEqual(['u1', 'a1'])
  } finally {
    database.sqlite.close()
  }
})
