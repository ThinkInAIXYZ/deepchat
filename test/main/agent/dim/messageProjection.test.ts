import { createHash } from 'node:crypto'
import { describe, expect, it } from 'vitest'
import type { ChatMessageRecord } from '@shared/types/agent-interface'
import type { DimSessionBinding } from '@/session/data/tables/dimSessionBindings'
import { projectDimEvent, dimCompactionMessageId } from '@/agent/dim/messageProjection'
import { projectDimHistory } from '@/agent/dim/historyImport'
import type { DimEvent } from '@/agent/dim/sessionConnection'

function makeBinding(overrides: Partial<DimSessionBinding> = {}): DimSessionBinding {
  return {
    sessionId: 'session-1',
    dimSessionId: 'native-1',
    branchId: 'main',
    generation: 1,
    cursor: '0',
    nextOrderSeq: 2,
    status: 'idle',
    activeTurnId: null,
    assistantMessageId: null,
    createdAt: 1,
    updatedAt: 1,
    ...overrides
  }
}

function makeMessage(overrides: Partial<ChatMessageRecord> = {}): ChatMessageRecord {
  return {
    id: 'msg-1',
    sessionId: 'session-1',
    orderSeq: 1,
    role: 'assistant',
    content: '[]',
    status: 'sent',
    isContextEdge: 0,
    metadata: '{}',
    createdAt: 1,
    updatedAt: 1,
    ...overrides
  }
}

describe('dim JSON parsing guards', () => {
  it('handles malformed or non-object metadata in input/consumed, compaction, and active turn events', () => {
    const binding = makeBinding({
      activeTurnId: 'turn-1',
      assistantMessageId: 'dim:native-1:main:turn-1'
    })

    const consumed = projectDimEvent(
      binding,
      {
        id: 'ev-1',
        sequence: '1',
        create_at: 100,
        type: 'input',
        name: 'consumed',
        data: { input_id: 'inp-1' }
      },
      () => makeMessage({ id: 'dim:native-1:main:user:inp-1', role: 'user', metadata: '{bad' }),
      () => null
    )
    expect(consumed.messages).toHaveLength(1)
    expect(JSON.parse(consumed.messages[0].metadata)).toEqual({})

    const compactionId = dimCompactionMessageId(binding, '2')
    const compactionStart = projectDimEvent(
      binding,
      {
        id: 'ev-2',
        sequence: '2',
        create_at: 200,
        type: 'context',
        name: 'compaction-start',
        data: {}
      },
      (id) => (id === compactionId ? makeMessage({ id, metadata: '[]' }) : null),
      () => null
    )
    expect(compactionStart.messages).toHaveLength(1)
    expect(JSON.parse(compactionStart.messages[0].metadata)).toMatchObject({
      messageType: 'compaction',
      compactionStatus: 'compacting'
    })

    const compactionEnd = projectDimEvent(
      binding,
      {
        id: 'ev-3',
        sequence: '3',
        create_at: 300,
        type: 'context',
        name: 'compaction',
        data: { start: '2', status: 'completed' }
      },
      (id) => (id === compactionId ? makeMessage({ id, metadata: '{bad' }) : null),
      () => null
    )
    expect(compactionEnd.messages).toHaveLength(1)
    expect(JSON.parse(compactionEnd.messages[0].metadata)).toMatchObject({
      messageType: 'compaction',
      compactionStatus: 'compacted'
    })

    const turnEnd = projectDimEvent(
      binding,
      {
        id: 'ev-4',
        sequence: '4',
        create_at: 400,
        type: 'turn',
        name: 'end',
        data: { turn_id: 'turn-1' }
      },
      () =>
        makeMessage({
          id: 'dim:native-1:main:turn-1',
          status: 'pending',
          content: '{bad',
          metadata: '[]'
        }),
      () => null
    )
    expect(turnEnd.messages).toHaveLength(1)
    expect(JSON.parse(turnEnd.messages[0].content)).toEqual([])
    expect(JSON.parse(turnEnd.messages[0].metadata)).toMatchObject({ runOutcome: 'completed' })
  })

  it('handles malformed or non-object metadata in projectDimHistory', () => {
    const binding = makeBinding()
    const payload = JSON.stringify({
      formatVersion: 1,
      productSessionId: 'session-1',
      messages: [makeMessage({ id: 'hist-1', orderSeq: 1, metadata: '{bad' })],
      summary: null
    })
    const digest = createHash('sha256').update(payload).digest('hex')
    const chunkEvent: DimEvent = {
      id: 'chunk-1',
      sequence: '1',
      create_at: 100,
      type: 'deepchat',
      name: 'history-chunk',
      data: { migrationId: 'mig-1', index: 0, payload }
    }
    const sealEvent: DimEvent = {
      id: 'seal-1',
      sequence: '2',
      create_at: 200,
      type: 'deepchat',
      name: 'history-sealed',
      data: {
        migrationId: 'mig-1',
        chunks: 1,
        digest,
        productSessionId: 'session-1',
        messages: 1
      }
    }
    const imported = projectDimHistory(binding, sealEvent, (key) =>
      key === 'history:mig-1:0' ? chunkEvent : null
    )
    expect(imported.messages).toHaveLength(1)
    expect(JSON.parse(imported.messages[0].metadata)).toMatchObject({
      dim: { sessionId: 'native-1', branchId: 'main', imported: true }
    })
  })

  it('filters invalid assistant block entries on turn/end while preserving valid siblings', () => {
    const binding = makeBinding({
      activeTurnId: 'turn-1',
      assistantMessageId: 'dim:native-1:main:turn-1'
    })
    const result = projectDimEvent(
      binding,
      {
        id: 'ev-2',
        sequence: '2',
        create_at: 200,
        type: 'turn',
        name: 'end',
        data: { turn_id: 'turn-1', status: 'completed', reason: 'end_turn' }
      },
      () =>
        makeMessage({
          id: 'dim:native-1:main:turn-1',
          role: 'assistant',
          content: JSON.stringify([
            null,
            'bad',
            {},
            { type: 'content', status: 123 },
            { type: 'content', content: 'kept', status: 'loading', timestamp: 100 }
          ])
        }),
      () => null
    )
    expect(result.messages).toHaveLength(1)
    expect(JSON.parse(result.messages[0].content)).toEqual([
      { type: 'content', content: 'kept', status: 'success', timestamp: 100 }
    ])
  })
})
