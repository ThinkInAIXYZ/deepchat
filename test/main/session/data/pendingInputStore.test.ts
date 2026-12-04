import { beforeEach, describe, expect, it, vi } from 'vitest'
import { SessionPendingInputStore } from '@/session/data/pendingInputStore'
import type { DeepChatPendingInputRow } from '@/session/data/tables/deepchatPendingInputs'

vi.mock('nanoid', () => ({
  nanoid: vi.fn()
}))

function createQueueRow(
  id: string,
  sessionId: string,
  queueOrder: number,
  state: DeepChatPendingInputRow['state']
): DeepChatPendingInputRow {
  const now = Date.now()

  return {
    id,
    session_id: sessionId,
    mode: 'queue',
    state,
    payload_json: JSON.stringify({ text: id, files: [] }),
    message_ids_json: '[]',
    assistant_message_id: null,
    blocking_json: null,
    retry_required_at: null,
    queue_order: queueOrder,
    claimed_at: state === 'claimed' ? now : null,
    consumed_at: state === 'consumed' ? now : null,
    created_at: now,
    updated_at: now
  }
}

function createStore(initialRows: DeepChatPendingInputRow[]) {
  const rows = new Map(initialRows.map((row) => [row.id, { ...row }]))

  const deepchatPendingInputsTable = {
    insert: vi.fn((row: any) => {
      const now = Date.now()
      rows.set(row.id, {
        id: row.id,
        session_id: row.sessionId,
        mode: row.mode,
        state: row.state ?? 'pending',
        payload_json: row.payloadJson,
        message_ids_json: row.messageIdsJson ?? '[]',
        assistant_message_id: row.assistantMessageId ?? null,
        blocking_json: row.blockingJson ?? null,
        retry_required_at: row.retryRequiredAt ?? null,
        queue_order: row.queueOrder ?? null,
        claimed_at: row.claimedAt ?? null,
        consumed_at: row.consumedAt ?? null,
        created_at: row.createdAt ?? now,
        updated_at: row.updatedAt ?? row.createdAt ?? now
      })
    }),
    get: vi.fn((id: string) => rows.get(id)),
    listBySession: vi.fn((sessionId: string) =>
      Array.from(rows.values()).filter((row) => row.session_id === sessionId)
    ),
    listActiveBySession: vi.fn((sessionId: string) =>
      Array.from(rows.values()).filter(
        (row) => row.session_id === sessionId && row.state !== 'consumed'
      )
    ),
    countActiveBySession: vi.fn(
      (sessionId: string) =>
        Array.from(rows.values()).filter(
          (row) =>
            row.session_id === sessionId &&
            row.state !== 'consumed' &&
            !(row.mode === 'queue' && row.state === 'claimed')
        ).length
    ),
    update: vi.fn((id: string, fields: Partial<DeepChatPendingInputRow>) => {
      const row = rows.get(id)
      if (!row) return
      rows.set(id, { ...row, ...fields, updated_at: Date.now() })
    }),
    delete: vi.fn((id: string) => {
      rows.delete(id)
    }),
    deleteBySession: vi.fn((sessionId: string) => {
      for (const [id, row] of rows) {
        if (row.session_id === sessionId) rows.delete(id)
      }
    }),
    listActive: vi.fn(() => Array.from(rows.values()).filter((row) => row.state !== 'consumed'))
  }

  const sqlitePresenter = {
    deepchatPendingInputsTable
  } as any

  return {
    store: new SessionPendingInputStore(sqlitePresenter),
    deepchatPendingInputsTable
  }
}

describe('SessionPendingInputStore', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('exports interrupted claimed drafts for migration without changing the legacy archive', () => {
    const { store, deepchatPendingInputsTable } = createStore([
      createQueueRow('interrupted', 'session-1', 0, 'claimed'),
      createQueueRow('waiting', 'session-1', 1, 'pending'),
      createQueueRow('finished', 'session-1', 2, 'consumed')
    ])
    expect(store.listMigrationInputs('session-1').map(({ id, state }) => ({ id, state }))).toEqual([
      { id: 'interrupted', state: 'retry_required' },
      { id: 'waiting', state: 'pending' }
    ])
    expect(deepchatPendingInputsTable.get('interrupted')?.state).toBe('claimed')
    expect(deepchatPendingInputsTable.update).not.toHaveBeenCalled()
  })

  it.each(['claimed', 'consumed'] as const)('rejects updates to %s queue inputs', (state) => {
    const row = createQueueRow(`${state}-1`, 'session-1', 1, state)
    const { store, deepchatPendingInputsTable } = createStore([row])

    expect(() => store.updateQueueInput(row.id, { text: 'replacement', files: [] })).toThrow(
      `Pending queue item ${row.id} is not editable.`
    )
    expect(deepchatPendingInputsTable.update).not.toHaveBeenCalled()
    expect(store.getInput(row.id)?.payload.text).toBe(row.id)
  })

  it('accepts only one retry transition and preserves edit-as-retry compatibility', () => {
    const released = createQueueRow('released-1', 'session-1', 1, 'retry_required')
    const { store } = createStore([released])

    expect(store.retryReleasedQueueInput(released.id).state).toBe('pending')
    expect(() => store.retryReleasedQueueInput(released.id)).toThrow(
      `Pending queue item ${released.id} does not require retry.`
    )

    const rereleased = createQueueRow('released-2', 'session-1', 2, 'retry_required')
    const secondStore = createStore([rereleased]).store
    expect(
      secondStore.updateQueueInput(rereleased.id, { text: 'edited retry', files: [] })
    ).toMatchObject({ state: 'pending', payload: { text: 'edited retry' } })
  })

  it.each([
    [
      'move',
      (store: SessionPendingInputStore) => store.moveQueueInput('session-1', 'pending-3', 0)
    ],
    ['delete', (store: SessionPendingInputStore) => store.deleteInput('pending-2')],
    [
      'Queue-to-Steer conversion',
      (store: SessionPendingInputStore) => store.convertQueueInputToSteer('pending-2')
    ]
  ])('preserves a claimed Queue slot across %s resequencing', (_operation, mutate) => {
    const { store } = createStore([
      createQueueRow('claimed-1', 'session-1', 1, 'claimed'),
      createQueueRow('pending-2', 'session-1', 2, 'pending'),
      createQueueRow('pending-3', 'session-1', 3, 'pending')
    ])

    mutate(store)
    store.releaseClaimedQueueInputForRetry('claimed-1')

    const queue = store.listPendingInputs('session-1').filter((item) => item.mode === 'queue')
    expect(queue[0]).toMatchObject({ id: 'claimed-1', state: 'retry_required', queueOrder: 1 })
    expect(new Set(queue.map((item) => item.queueOrder)).size).toBe(queue.length)
    expect(store.getNextPendingQueueInput('session-1')).toBeNull()
  })

  it.each([
    [undefined, 'send_without_image_content'],
    ['auto' as const, 'auto']
  ])(
    'preserves steer fallback policy with an appended %s override',
    (nextPolicy, expectedPolicy) => {
      const row = createQueueRow('steer-1', 'session-1', 0, 'pending')
      row.mode = 'steer'
      row.queue_order = null
      row.payload_json = JSON.stringify({
        text: 'first',
        files: [],
        attachmentFallbackPolicy: 'send_without_image_content'
      })
      const { store, deepchatPendingInputsTable } = createStore([row])

      store.appendSteerInput(
        'steer-1',
        {
          text: 'second',
          files: [],
          ...(nextPolicy ? { attachmentFallbackPolicy: nextPolicy } : {})
        },
        'steer-message-2'
      )

      const update = deepchatPendingInputsTable.update.mock.calls[0][1]
      expect(JSON.parse(update.payload_json)).toMatchObject({
        text: 'first\n\nsecond',
        attachmentFallbackPolicy: expectedPolicy
      })
    }
  )

  it('preserves whitespace and both reference positions when merging steer inputs', () => {
    const row = createQueueRow('steer-1', 'session-1', 0, 'pending')
    row.mode = 'steer'
    const reference = {
      type: 'session' as const,
      sessionId: 'source',
      title: 'Source',
      projectDir: null,
      tapeIncarnationId: 'inc-source'
    }
    row.payload_json = JSON.stringify({
      text: '  first  ',
      inlineItems: [{ ...reference, offset: 9 }]
    })
    const { store } = createStore([row])
    const merged = store.appendSteerInput(
      row.id,
      { text: '\n next ', inlineItems: [{ ...reference, sessionId: 'other', offset: 2 }] },
      'message-2'
    )

    expect(merged.payload.text).toBe('  first  \n\n\n next ')
    expect(merged.payload.inlineItems).toEqual([
      { ...reference, offset: 9 },
      { ...reference, sessionId: 'other', offset: 13 }
    ])
    expect(store.getInput(row.id)?.payload).toEqual(merged.payload)
  })

  it.each([
    [false, true, true],
    [true, false, true],
    [false, false, false]
  ])(
    'merges steer search intent with OR (%s + %s -> %s)',
    (existingSearch, nextSearch, expectedSearch) => {
      const row = createQueueRow('steer-1', 'session-1', 0, 'pending')
      row.mode = 'steer'
      row.queue_order = null
      row.payload_json = JSON.stringify({ text: 'first', files: [], search: existingSearch })
      const { store, deepchatPendingInputsTable } = createStore([row])

      store.appendSteerInput(
        'steer-1',
        { text: 'second', files: [], search: nextSearch },
        'steer-message-2'
      )

      const update = deepchatPendingInputsTable.update.mock.calls[0][1]
      expect(JSON.parse(update.payload_json)).toMatchObject({ search: expectedSearch })
    }
  )

  it.each([
    ['invalid JSON', 'not-json', 'JSON'],
    ['JSON string', JSON.stringify('legacy text'), 'shape'],
    ['invalid object', JSON.stringify({ files: [] }), 'shape']
  ])('degrades %s to raw text without blocking the queue', (_label, payloadJson, errorKind) => {
    const row = createQueueRow('corrupt-1', 'session-1', 1, 'pending')
    row.payload_json = payloadJson
    const { store } = createStore([row])
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => {})

    try {
      expect(store.getInput('corrupt-1')?.payload).toEqual({ text: payloadJson, files: [] })
      expect(consoleError).toHaveBeenCalledWith(
        `[DeepChatPendingInputStore] Invalid pending input payload ${errorKind}: corrupt-1`,
        expect.anything()
      )
    } finally {
      consoleError.mockRestore()
    }
  })
})
