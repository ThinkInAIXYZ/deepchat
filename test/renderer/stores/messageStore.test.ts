import { describe, expect, it, vi } from 'vitest'

function createDeferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((innerResolve, innerReject) => {
    resolve = innerResolve
    void innerReject
  })
  return { promise, resolve }
}

function buildUserMessage(id: string, sessionId: string, orderSeq: number, text: string) {
  return {
    id,
    sessionId,
    orderSeq,
    role: 'user' as const,
    content: JSON.stringify({ text, files: [], links: [], search: false, think: false }),
    status: 'sent' as const,
    isContextEdge: 0,
    metadata: '{}',
    traceCount: 0,
    createdAt: orderSeq,
    updatedAt: orderSeq
  }
}

const setupStore = async () => {
  vi.resetModules()

  const messageListeners: Array<(payload: any) => void> = []
  const sessionClient = {
    restore: vi.fn().mockResolvedValue({
      session: { id: 's1' },
      messages: [],
      nextCursor: null,
      hasMore: false
    }),
    listMessagesPage: vi.fn().mockResolvedValue({
      messages: [],
      nextCursor: null,
      hasMore: false
    }),
    onMessagesChanged: vi.fn((listener: (payload: any) => void) => {
      messageListeners.push(listener)
      return () => {
        messageListeners.splice(messageListeners.indexOf(listener), 1)
      }
    })
  }
  const streamListeners = {
    updated: [] as Array<(payload: any) => void>,
    completed: [] as Array<(payload: any) => void>,
    failed: [] as Array<(payload: any) => void>
  }
  const ipcListeners = {
    end: [] as Array<(event: unknown, payload: any) => void>,
    error: [] as Array<(event: unknown, payload: any) => void>
  }
  const chatClient = {
    onStreamUpdated: vi.fn((listener: (payload: any) => void) => {
      streamListeners.updated.push(listener)
      return () => {
        streamListeners.updated.splice(streamListeners.updated.indexOf(listener), 1)
      }
    }),
    onStreamCompleted: vi.fn((listener: (payload: any) => void) => {
      streamListeners.completed.push(listener)
      return () => {
        streamListeners.completed.splice(streamListeners.completed.indexOf(listener), 1)
      }
    }),
    onStreamFailed: vi.fn((listener: (payload: any) => void) => {
      streamListeners.failed.push(listener)
      return () => {
        streamListeners.failed.splice(streamListeners.failed.indexOf(listener), 1)
      }
    }),
    onStreamActivity: vi.fn(() => () => undefined)
  }

  vi.doMock('pinia', async () => {
    const actual = await vi.importActual<typeof import('pinia')>('pinia')
    return {
      ...actual,
      defineStore: (_id: string, setup: () => unknown) => setup
    }
  })

  vi.doMock('../../../src/renderer/api/SessionClient', () => ({
    createSessionClient: vi.fn(() => sessionClient)
  }))
  vi.doMock('../../../src/renderer/api/ChatClient', () => ({
    createChatClient: vi.fn(() => chatClient)
  }))

  ;(window as any).electron = {
    ipcRenderer: {
      on: vi.fn((channel: string, listener: (event: unknown, payload: any) => void) => {
        if (channel === 'stream:end') {
          ipcListeners.end.push(listener)
        }
        if (channel === 'stream:error') {
          ipcListeners.error.push(listener)
        }
      }),
      removeListener: vi.fn()
    }
  }
  const { useMessageStore } = await import('@/stores/ui/message')
  const store = useMessageStore()
  store.connect()
  store.setCurrentSessionId('s1')
  return { store, sessionClient, streamListeners, ipcListeners, messageListeners }
}

describe('messageStore', () => {
  it('accepts stream updates after active-session sync and before persisted hydration', async () => {
    const { store, streamListeners } = await setupStore()
    store.setCurrentSessionId('s1')

    const responseHandler = streamListeners.updated[0]
    expect(typeof responseHandler).toBe('function')

    responseHandler({
      sessionId: 's1',
      requestId: 'm1',
      messageId: 'm1',
      providerId: 'acp',
      modelId: 'dimcode',
      updatedAt: 1,
      blocks: [
        {
          type: 'content',
          content: 'hello',
          status: 'pending',
          timestamp: 1
        }
      ]
    })

    expect(store.isStreaming.value).toBe(true)
    expect(store.currentStreamMessageId.value).toBe('m1')
    expect(store.committedSessionId.value).toBeNull()
    expect(store.messages.value).toHaveLength(0)

    await store.loadMessages('s1')

    expect(store.committedSessionId.value).toBe('s1')
    expect(store.messages.value).toHaveLength(1)
    expect(store.messages.value[0]?.id).toBe('m1')
    expect(store.messages.value[0]?.metadata).toBe('{"provider":"acp","model":"dimcode"}')
  })

  it('applies persisted steer receipt updates without reloading the transcript', async () => {
    const { store, sessionClient, messageListeners } = await setupStore()
    const unreadMessage = {
      ...buildUserMessage('steer-1', 's1', 1, 'redirect'),
      status: 'pending' as const,
      metadata: '{"inputReceipt":{"mode":"steer","readAt":null}}'
    }
    sessionClient.restore.mockResolvedValueOnce({
      session: { id: 's1' },
      nextCursor: null,
      hasMore: false,
      messages: [unreadMessage]
    })
    await store.loadMessages('s1')
    const revision = store.lastPersistedRevision.value

    messageListeners[0]({
      sessionId: 's1',
      messages: [
        {
          ...unreadMessage,
          metadata: '{"inputReceipt":{"mode":"steer","readAt":1000}}',
          updatedAt: 2
        }
      ]
    })

    expect(store.messages.value[0]?.metadata).toContain('"readAt":1000')
    expect(store.lastPersistedRevision.value).toBe(revision + 1)

    messageListeners[0]({
      sessionId: 's1',
      messages: [unreadMessage]
    })
    expect(store.messages.value[0]?.metadata).toContain('"readAt":1000')
  })

  it('replaces an optimistic user with its persisted source record', async () => {
    const { store, messageListeners } = await setupStore()
    await store.loadMessages('s1')

    const optimisticId = store.addOptimisticUserMessage('s1', {
      text: 'hello',
      files: [],
      search: true,
      activeSkills: ['skill-a']
    })

    expect(store.messages.value).toHaveLength(1)
    expect(store.messages.value[0]?.id).toBe(optimisticId)
    expect(store.messages.value[0]?.content).toContain('skill-a')
    expect(JSON.parse(store.messages.value[0]!.content)).toMatchObject({ search: true })

    messageListeners[0]({
      sessionId: 's1',
      messages: [
        buildUserMessage('source-user', 's1', 1, 'hello'),
        {
          ...buildUserMessage('steer-user', 's1', 2, 'steer'),
          status: 'pending',
          metadata: '{"inputReceipt":{"mode":"steer","readAt":null}}'
        }
      ]
    })

    expect(store.messageIds.value).toEqual(['source-user', 'steer-user'])
  })

  it('ignores stale loadMessages results', async () => {
    const { store, sessionClient } = await setupStore()
    const firstLoad = createDeferred<any[]>()
    const secondLoad = createDeferred<any[]>()

    sessionClient.restore
      .mockReturnValueOnce(
        firstLoad.promise.then((messages) => ({
          session: { id: 's1' },
          nextCursor: null,
          hasMore: false,
          messages
        }))
      )
      .mockReturnValueOnce(
        secondLoad.promise.then((messages) => ({
          session: { id: 's1' },
          nextCursor: null,
          hasMore: false,
          messages
        }))
      )

    const firstPromise = store.loadMessages('s1')
    const secondPromise = store.loadMessages('s1')

    secondLoad.resolve([
      {
        id: 'm2',
        sessionId: 's1',
        orderSeq: 2,
        role: 'user',
        content: '{"text":"latest","files":[],"links":[],"search":false,"think":false}',
        status: 'sent',
        isContextEdge: 0,
        metadata: '{}',
        traceCount: 0,
        createdAt: 2,
        updatedAt: 2
      }
    ])
    await secondPromise

    firstLoad.resolve([
      {
        id: 'm1',
        sessionId: 's1',
        orderSeq: 1,
        role: 'user',
        content: '{"text":"stale","files":[],"links":[],"search":false,"think":false}',
        status: 'sent',
        isContextEdge: 0,
        metadata: '{}',
        traceCount: 0,
        createdAt: 1,
        updatedAt: 1
      }
    ])
    await firstPromise

    expect(store.messages.value).toHaveLength(1)
    expect(store.messages.value[0]?.id).toBe('m2')
  })

  it('does not let a late load select a session owned by another navigation', async () => {
    const { store, sessionClient } = await setupStore()
    await store.loadMessages('s1')
    store.setCurrentSessionId('s2')

    const restoreCallsBeforeLateLoad = sessionClient.restore.mock.calls.length
    expect(await store.loadMessages('s1')).toBeNull()

    expect(store.currentSessionId.value).toBe('s2')
    expect(store.committedSessionId.value).toBe('s1')
    expect(sessionClient.restore).toHaveBeenCalledTimes(restoreCallsBeforeLateLoad)
  })

  it('restores a recently visited session view synchronously', async () => {
    const { store, sessionClient } = await setupStore()
    sessionClient.restore
      .mockResolvedValueOnce({
        session: { id: 's1' },
        nextCursor: null,
        hasMore: false,
        messages: [buildUserMessage('s1-message', 's1', 1, 'session one')]
      })
      .mockResolvedValueOnce({
        session: { id: 's2' },
        nextCursor: null,
        hasMore: false,
        messages: [buildUserMessage('s2-message', 's2', 1, 'session two')]
      })

    await store.loadMessages('s1')
    store.setCurrentSessionId('s2')
    await store.loadMessages('s2')

    store.setCurrentSessionId('s1')
    expect(store.activateRecentSessionView('s1')).toBe(true)
    expect(store.currentSessionId.value).toBe('s1')
    expect(store.messages.value.map((message) => message.id)).toEqual(['s1-message'])
  })

  it('increments lastPersistedRevision for same-length persisted reloads', async () => {
    const { store, sessionClient } = await setupStore()
    const firstPayload = [
      {
        id: 'm1',
        sessionId: 's1',
        orderSeq: 1,
        role: 'assistant',
        content: '[{"type":"content","content":"first","status":"success","timestamp":1}]',
        status: 'sent',
        isContextEdge: 0,
        metadata: '{"totalTokens":1}',
        traceCount: 0,
        createdAt: 1,
        updatedAt: 1
      }
    ]
    const secondPayload = [
      {
        ...firstPayload[0],
        content: '[{"type":"content","content":"second","status":"success","timestamp":1}]',
        metadata: '{"totalTokens":2}'
      }
    ]

    sessionClient.restore
      .mockResolvedValueOnce({
        session: { id: 's1' },
        messages: firstPayload,
        nextCursor: null,
        hasMore: false
      })
      .mockResolvedValueOnce({
        session: { id: 's1' },
        messages: secondPayload,
        nextCursor: null,
        hasMore: false
      })

    await store.loadMessages('s1')
    const firstRevision = store.lastPersistedRevision.value

    await store.loadMessages('s1')

    expect(store.messages.value).toHaveLength(1)
    expect(store.messages.value[0]?.content).toContain('second')
    expect(store.lastPersistedRevision.value).toBe(firstRevision + 1)
  })

  it('marks a failed history request as retryable without exhausting history', async () => {
    const { store, sessionClient } = await setupStore()
    // A full first page keeps loadMessages' fill loop from issuing the paged
    // request itself, so the rejection below is consumed by loadOlderMessages.
    const recentMessages = Array.from({ length: 100 }, (_, index) =>
      buildUserMessage(`m${index + 2}`, 's1', index + 2, 'recent')
    )
    sessionClient.restore.mockResolvedValueOnce({
      session: { id: 's1' },
      messages: recentMessages,
      nextCursor: { orderSeq: 2, id: 'm2' },
      hasMore: true
    })
    sessionClient.listMessagesPage.mockRejectedValueOnce(new Error('offline'))

    await store.loadMessages('s1')
    await store.loadOlderMessages()

    expect(store.historyLoadError.value).toBe(true)
    expect(store.hasMoreHistory.value).toBe(true)
    expect(store.isLoadingHistory.value).toBe(false)

    sessionClient.listMessagesPage.mockResolvedValueOnce({
      messages: [buildUserMessage('m1', 's1', 1, 'older')],
      nextCursor: null,
      hasMore: false
    })

    await store.loadOlderMessages()

    expect(store.historyLoadError.value).toBe(false)
    expect(store.messageIds.value).toEqual(['m1', ...recentMessages.map((message) => message.id)])
  })

  it('ignores stale older-history results after switching sessions', async () => {
    const { store, sessionClient } = await setupStore()
    const recentMessages = Array.from({ length: 100 }, (_, index) =>
      buildUserMessage(`s1-${index + 2}`, 's1', index + 2, `recent-${index + 2}`)
    )
    const olderPage = createDeferred<{
      messages: ReturnType<typeof buildUserMessage>[]
      nextCursor: null
      hasMore: false
    }>()

    sessionClient.restore
      .mockResolvedValueOnce({
        session: { id: 's1' },
        messages: recentMessages,
        nextCursor: { orderSeq: 2, id: 's1-2' },
        hasMore: true
      })
      .mockResolvedValueOnce({
        session: { id: 's2' },
        messages: [buildUserMessage('s2-only', 's2', 1, 'other-session')],
        nextCursor: null,
        hasMore: false
      })
    sessionClient.listMessagesPage.mockReturnValueOnce(olderPage.promise)

    await store.loadMessages('s1')
    void store.loadOlderMessages()

    store.clear()
    store.setCurrentSessionId('s2')
    await store.loadMessages('s2')

    olderPage.resolve({
      messages: [buildUserMessage('s1-older', 's1', 1, 'stale-history')],
      nextCursor: null,
      hasMore: false
    })

    await new Promise((resolve) => setTimeout(resolve, 0))
    expect(store.messages.value).toHaveLength(1)
    expect(store.messages.value[0]?.id).toBe('s2-only')
    expect(store.hasMoreHistory.value).toBe(false)
    expect(store.isLoadingHistory.value).toBe(false)
  })

  it('does not let a superseded request reclaim the stream with a later snapshot', async () => {
    const { store, streamListeners } = await setupStore()
    await store.loadMessages('s1')

    streamListeners.updated[0]({
      kind: 'snapshot',
      sessionId: 's1',
      requestId: 'request-old',
      messageId: 'message-old',
      updatedAt: 1,
      blocks: [{ type: 'content', content: 'old', status: 'pending', timestamp: 1 }]
    })
    streamListeners.updated[0]({
      kind: 'snapshot',
      sessionId: 's1',
      requestId: 'request-new',
      messageId: 'message-new',
      updatedAt: 2,
      blocks: [{ type: 'content', content: 'new', status: 'pending', timestamp: 2 }]
    })
    streamListeners.updated[0]({
      kind: 'snapshot',
      sessionId: 's1',
      requestId: 'request-old',
      messageId: 'message-old',
      updatedAt: 3,
      blocks: [{ type: 'content', content: 'late old', status: 'pending', timestamp: 3 }]
    })

    expect(store.currentStreamRequestId.value).toBe('request-new')
    expect(store.currentStreamMessageId.value).toBe('message-new')
    expect(store.streamingBlocks.value[0]).toMatchObject({ content: 'new' })
    expect(store.messageCache.value.get('message-old')?.content).not.toContain('late old')
  })

  it('keeps settled request tombstones across reconnect and many later terminals', async () => {
    const { store, sessionClient, streamListeners, messageListeners } = await setupStore()
    await store.loadMessages('s1')

    streamListeners.updated[0]({
      kind: 'snapshot',
      sessionId: 's1',
      requestId: 'request-settled',
      messageId: 'message-settled',
      updatedAt: 1,
      blocks: [{ type: 'content', content: 'live', status: 'pending', timestamp: 1 }]
    })
    streamListeners.completed[0]({
      sessionId: 's1',
      requestId: 'request-settled',
      messageId: 'message-settled',
      completedAt: 2
    })
    await new Promise((resolve) => setTimeout(resolve, 0))

    for (let index = 0; index < 129; index += 1) {
      streamListeners.completed[0]({
        sessionId: `inactive-${index}`,
        requestId: `request-${index}`,
        messageId: `message-${index}`,
        completedAt: index + 3
      })
    }

    const stop = store.connect()
    expect(streamListeners.updated).toHaveLength(1)
    expect(streamListeners.completed).toHaveLength(1)
    stop()
    expect(streamListeners.updated).toHaveLength(0)
    expect(streamListeners.completed).toHaveLength(0)
    expect(messageListeners).toHaveLength(0)
    store.connect()
    expect(streamListeners.updated).toHaveLength(1)
    expect(messageListeners).toHaveLength(1)

    streamListeners.updated[0]({
      kind: 'snapshot',
      sessionId: 's1',
      requestId: 'request-settled',
      messageId: 'message-settled',
      updatedAt: 500,
      blocks: [{ type: 'content', content: 'resurrected', status: 'pending', timestamp: 500 }]
    })

    expect(sessionClient.restore).toHaveBeenCalledTimes(2)
    expect(store.isStreaming.value).toBe(false)
    expect(store.currentStreamRequestId.value).toBeNull()
    expect(store.streamingBlocks.value).toEqual([])
  })

  it('ignores stream snapshots that arrive after their terminal event', async () => {
    const { store, sessionClient, streamListeners } = await setupStore()
    sessionClient.restore
      .mockResolvedValueOnce({
        session: { id: 's1' },
        messages: [],
        nextCursor: null,
        hasMore: false
      })
      .mockResolvedValueOnce({
        session: { id: 's1' },
        messages: [buildUserMessage('persisted', 's1', 1, 'persisted')],
        nextCursor: null,
        hasMore: false
      })
    await store.loadMessages('s1')

    streamListeners.updated[0]({
      kind: 'snapshot',
      sessionId: 's1',
      requestId: 'request-1',
      messageId: 'message-1',
      updatedAt: 1,
      blocks: [{ type: 'content', content: 'live', status: 'pending', timestamp: 1 }]
    })
    streamListeners.completed[0]({
      sessionId: 's1',
      requestId: 'request-1',
      messageId: 'message-1',
      completedAt: 2
    })
    streamListeners.updated[0]({
      kind: 'snapshot',
      sessionId: 's1',
      requestId: 'request-1',
      messageId: 'message-1',
      updatedAt: 3,
      blocks: [{ type: 'content', content: 'late', status: 'pending', timestamp: 3 }]
    })
    streamListeners.failed[0]({
      sessionId: 's1',
      requestId: 'request-1',
      messageId: 'message-1',
      failedAt: 4,
      error: 'duplicate terminal'
    })
    await new Promise((resolve) => setTimeout(resolve, 0))

    expect(sessionClient.restore).toHaveBeenCalledTimes(2)
    expect(store.isStreaming.value).toBe(false)
    expect(store.currentStreamRequestId.value).toBeNull()
    expect(store.messageIds.value).toEqual(['persisted'])
  })

  it('falls back to full sort after older history creates an unsorted id window', async () => {
    const { store, sessionClient, streamListeners } = await setupStore()
    sessionClient.restore.mockResolvedValueOnce({
      session: { id: 's1' },
      nextCursor: { orderSeq: 3, id: 'm3' },
      hasMore: true,
      messages: [buildUserMessage('m3', 's1', 3, 'three'), buildUserMessage('m4', 's1', 4, 'four')]
    })
    sessionClient.listMessagesPage.mockResolvedValueOnce({
      messages: [buildUserMessage('m2', 's1', 2, 'two'), buildUserMessage('m1', 's1', 1, 'one')],
      nextCursor: null,
      hasMore: false
    })

    await store.loadMessages('s1')
    await store.loadOlderMessages()
    expect(store.messageIds.value).toEqual(['m2', 'm1', 'm3', 'm4'])

    streamListeners.updated[0]({
      sessionId: 's1',
      requestId: 'm5',
      messageId: 'm5',
      updatedAt: 5,
      blocks: [
        {
          type: 'content',
          content: 'streaming',
          status: 'pending',
          timestamp: 5
        }
      ]
    })

    expect(store.messageIds.value).toEqual(['m1', 'm2', 'm3', 'm4', 'm5'])
  })

  it('reuses stable assistant blocks when shallow payload fields are equivalent', async () => {
    const { store, sessionClient, streamListeners } = await setupStore()
    sessionClient.restore.mockResolvedValueOnce({
      session: { id: 's1' },
      nextCursor: null,
      hasMore: false,
      messages: [
        {
          ...buildUserMessage('m1', 's1', 1, 'assistant'),
          role: 'assistant' as const,
          content:
            '[{"type":"action","action_type":"rate_limit","status":"success","timestamp":1,"extra":{"providerId":"openai","currentQps":1}},{"type":"content","content":"done","status":"success","timestamp":2}]'
        }
      ]
    })

    await store.loadMessages('s1')
    const firstBlocks = store.getAssistantMessageBlocks(store.messages.value[0]!)

    streamListeners.updated[0]({
      sessionId: 's1',
      requestId: 'm1',
      messageId: 'm1',
      updatedAt: 2,
      blocks: [
        {
          type: 'action',
          action_type: 'rate_limit',
          status: 'success',
          timestamp: 1,
          extra: { providerId: 'openai', currentQps: 1 }
        },
        {
          type: 'content',
          content: 'streaming',
          status: 'pending',
          timestamp: 2
        }
      ]
    })

    const updatedBlocks = store.getAssistantMessageBlocks(store.messages.value[0]!)
    expect(updatedBlocks[0]).toBe(firstBlocks[0])
  })

  it('skips duplicate snapshots by revision and applies bumped revisions', async () => {
    const { store, streamListeners } = await setupStore()
    await store.loadMessages('s1')

    const emit = (revision: number, text: string, updatedAt: number) =>
      streamListeners.updated[0]({
        sessionId: 's1',
        requestId: 'm1',
        messageId: 'm1',
        providerId: 'acp',
        modelId: 'dimcode',
        updatedAt,
        revision,
        blocks: [{ type: 'content', content: text, status: 'pending', timestamp: updatedAt }]
      })

    emit(1, 'hello', 1)
    const firstRecord = store.messageCache.value.get('m1')!
    expect(firstRecord).toBeDefined()
    expect(firstRecord.content).toContain('hello')

    emit(1, 'hello-again', 1)
    const afterDuplicate = store.messageCache.value.get('m1')!
    expect(afterDuplicate.content).toContain('hello')
    expect(afterDuplicate.content).not.toContain('hello-again')
    expect(afterDuplicate.updatedAt).toBe(firstRecord.updatedAt)

    emit(2, 'hello-again', 2)
    const afterAdvance = store.messageCache.value.get('m1')!
    expect(afterAdvance.content).toContain('hello-again')
  })

  it('applies the first revision-zero snapshot to an existing pending record', async () => {
    const { store, sessionClient, streamListeners } = await setupStore()
    sessionClient.restore.mockResolvedValueOnce({
      session: { id: 's1' },
      nextCursor: null,
      hasMore: false,
      messages: [
        {
          id: 'm1',
          sessionId: 's1',
          orderSeq: 1,
          role: 'assistant' as const,
          content: JSON.stringify([
            { type: 'content', content: 'stale-initial', status: 'pending', timestamp: 1 }
          ]),
          status: 'pending' as const,
          isContextEdge: 0,
          metadata: '{}',
          traceCount: 0,
          createdAt: 1,
          updatedAt: 1
        }
      ]
    })
    await store.loadMessages('s1')
    expect(store.messageCache.value.get('m1')?.content).toContain('stale-initial')

    const emit = (revision: number, text: string, updatedAt: number) =>
      streamListeners.updated[0]({
        sessionId: 's1',
        requestId: 'm1',
        messageId: 'm1',
        providerId: 'acp',
        modelId: 'dimcode',
        updatedAt,
        revision,
        blocks: [{ type: 'content', content: text, status: 'pending', timestamp: updatedAt }]
      })

    // No recorded revision yet: a first revision-0 snapshot must update the record
    // instead of being treated as already applied.
    emit(0, 'fresh-snapshot', 2)
    const updated = store.messageCache.value.get('m1')!
    expect(updated.content).toContain('fresh-snapshot')

    // Once revision 0 is recorded, duplicates are still deduped.
    emit(0, 'duplicate-snapshot', 3)
    const afterDuplicate = store.messageCache.value.get('m1')!
    expect(afterDuplicate.content).toContain('fresh-snapshot')
    expect(afterDuplicate.updatedAt).toBe(updated.updatedAt)
  })
})
