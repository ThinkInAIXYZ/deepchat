import { describe, expect, it, vi } from 'vitest'
import type { ChatMessageRecord } from '@shared/types/agent-interface'
import type { MemoryCommandResult } from '@shared/contracts/routes'

vi.mock('pinia', async () => vi.importActual<typeof import('pinia')>('pinia'))

type MemoryUpdatedListener = (payload: {
  agentId: string
  reason: string
  version: number
  memoryId?: string
  sessionId?: string
  createdIds?: string[]
}) => void

const flushMicrotasks = async (cycles = 6): Promise<void> => {
  for (let index = 0; index < cycles; index += 1) {
    await Promise.resolve()
  }
}

function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((promiseResolve, promiseReject) => {
    resolve = promiseResolve
    reject = promiseReject
  })
  return { promise, resolve, reject }
}

const makeSession = () => ({
  id: 'session-1',
  title: 'Session',
  agentId: 'deepchat',
  status: 'none',
  projectDir: '/workspace',
  isPinned: false,
  isDraft: false,
  sessionKind: 'regular',
  parentSessionId: null,
  subagentMeta: null,
  createdAt: 1,
  updatedAt: 1
})

const makeAgent = () => ({
  id: 'deepchat',
  name: 'DeepChat',
  type: 'deepchat',
  agentType: 'deepchat',
  enabled: true,
  config: {
    memoryEnabled: true
  }
})

const makeMemory = (id: string, overrides: Record<string, unknown> = {}) => ({
  id,
  agentId: 'deepchat',
  kind: 'semantic',
  category: null,
  content: `${id} content`,
  importance: 0.6,
  status: 'embedded',
  sourceSession: null,
  sourceEntryIds: null,
  supersededBy: null,
  createdAt: 1000,
  ...overrides
})

const makeMessage = (
  id: string,
  role: ChatMessageRecord['role'],
  orderSeq: number
): ChatMessageRecord =>
  ({
    id,
    sessionId: 'session-1',
    orderSeq,
    role,
    content: role === 'user' ? '{"text":"question"}' : '[]',
    status: 'sent',
    isContextEdge: 0,
    metadata: '{}',
    traceCount: 0,
    createdAt: orderSeq,
    updatedAt: orderSeq
  }) as ChatMessageRecord

async function setupStore() {
  vi.resetModules()

  const listeners: MemoryUpdatedListener[] = []
  const memoryClient = {
    getByIds: vi.fn(),
    listViewManifests: vi.fn(),
    remove: vi.fn(),
    archive: vi.fn(),
    restore: vi.fn(),
    add: vi.fn(),
    onUpdated: vi.fn((listener: MemoryUpdatedListener) => {
      listeners.push(listener)
      return () => undefined
    })
  }
  const sessionClient = {
    getAgents: vi.fn(async () => []),
    listLightweight: vi.fn(async () => ({ items: [], hasMore: false, nextCursor: null })),
    getLightweightByIds: vi.fn(async () => []),
    create: vi.fn(),
    activate: vi.fn(),
    deactivate: vi.fn(),
    onUpdated: vi.fn(() => () => undefined),
    onStatusChanged: vi.fn(() => () => undefined)
  }
  const configClient = {
    getSetting: vi.fn(async () => 'project'),
    setSetting: vi.fn(async () => undefined),
    listAgents: vi.fn(async () => []),
    onAgentsChanged: vi.fn(() => () => undefined)
  }
  const chatClient = {
    sendMessage: vi.fn(async () => ({ accepted: true, requestId: null, messageId: null }))
  }
  const onboardingClient = {
    getState: vi.fn(async () => ({
      version: 1,
      status: 'idle',
      startedAt: null,
      completedAt: null,
      lastActiveAt: 1,
      currentStepId: null,
      steps: []
    })),
    setStepStatus: vi.fn(),
    complete: vi.fn()
  }
  const memoryModule = {
    createMemoryClient: vi.fn(() => memoryClient)
  }

  vi.doMock('@api/MemoryClient', () => memoryModule)
  vi.doMock('../../../src/renderer/api/MemoryClient', () => memoryModule)
  vi.doMock('../../../src/renderer/api/SessionClient', () => ({
    createSessionClient: vi.fn(() => sessionClient)
  }))
  vi.doMock('../../../src/renderer/api/ConfigClient', () => ({
    createConfigClient: vi.fn(() => configClient)
  }))
  vi.doMock('../../../src/renderer/api/ChatClient', () => ({
    createChatClient: vi.fn(() => chatClient)
  }))
  vi.doMock('../../../src/renderer/api/OnboardingClient', () => ({
    createOnboardingClient: vi.fn(() => onboardingClient)
  }))
  vi.doMock('../../../src/renderer/api/runtime', () => ({
    getRuntimeWebContentsId: vi.fn(async () => null)
  }))
  vi.doMock('../../../src/renderer/src/stores/ui/sessionIpc', () => ({
    bindSessionStoreIpc: vi.fn(() => ({
      cleanup: () => undefined,
      flushPendingTargetedUpdate: () => undefined
    }))
  }))

  const { createPinia, setActivePinia } = await import('pinia')
  setActivePinia(createPinia())
  const { useAgentStore } = await import('@/stores/ui/agent')
  const { useSessionStore } = await import('@/stores/ui/session')
  const { useMessageStore } = await import('@/stores/ui/message')
  const { useMemoryActivityStore } = await import('@/stores/ui/memoryActivity')

  const agentStore = useAgentStore()
  const sessionStore = useSessionStore()
  const messageStore = useMessageStore()

  agentStore.agents = [makeAgent() as any]
  sessionStore.sessions = [makeSession() as any]
  sessionStore.activeSessionId = 'session-1'
  messageStore.setCurrentSessionId('session-1')

  const store = useMemoryActivityStore()
  const emitMemoryUpdated = (payload: Parameters<MemoryUpdatedListener>[0]) => {
    for (const listener of listeners) {
      listener(payload)
    }
  }

  return {
    store,
    agentStore,
    sessionStore,
    messageStore,
    memoryClient,
    emitMemoryUpdated
  }
}

describe('memoryActivity store', () => {
  it('loads chip items only for extract events from the active memory-enabled session', async () => {
    const { store, memoryClient, emitMemoryUpdated } = await setupStore()
    memoryClient.getByIds.mockResolvedValue([makeMemory('m1')])

    emitMemoryUpdated({ agentId: 'deepchat', reason: 'update', version: 1, sessionId: 'session-1' })
    emitMemoryUpdated({
      agentId: 'deepchat',
      reason: 'extract',
      version: 2,
      sessionId: 'other-session',
      createdIds: ['m1']
    })
    emitMemoryUpdated({
      agentId: 'deepchat',
      reason: 'extract',
      version: 3,
      sessionId: 'session-1',
      createdIds: []
    })
    emitMemoryUpdated({
      agentId: 'deepchat',
      reason: 'extract',
      version: 4,
      createdIds: ['m1']
    })
    await flushMicrotasks()

    expect(memoryClient.getByIds).not.toHaveBeenCalled()
    expect(store.chipItems).toEqual([])

    emitMemoryUpdated({
      agentId: 'deepchat',
      reason: 'extract',
      version: 5,
      sessionId: 'session-1',
      createdIds: ['m1']
    })
    await flushMicrotasks()

    expect(memoryClient.getByIds).toHaveBeenCalledWith('deepchat', ['m1'])
    expect(store.chipItems.map((item) => item.id)).toEqual(['m1'])
  })

  it('clears chip and turn cache when the active session changes', async () => {
    const { store, sessionStore, memoryClient, emitMemoryUpdated } = await setupStore()
    memoryClient.getByIds.mockResolvedValue([makeMemory('m1')])

    emitMemoryUpdated({
      agentId: 'deepchat',
      reason: 'extract',
      version: 1,
      sessionId: 'session-1',
      createdIds: ['m1']
    })
    await flushMicrotasks()
    store.selectedTurnMessageId = 'assistant-1'

    sessionStore.activeSessionId = 'session-2'
    await flushMicrotasks()

    expect(store.chipItems).toEqual([])
    expect(store.selectedTurn).toBeNull()
  })

  it('does not leave a slow turn request permanently loading after another turn opens', async () => {
    const { store, messageStore, memoryClient } = await setupStore()
    messageStore.messageCache.set('user-a', makeMessage('user-a', 'user', 1))
    messageStore.messageCache.set('assistant-a', makeMessage('assistant-a', 'assistant', 2))
    messageStore.messageCache.set('user-b', makeMessage('user-b', 'user', 3))
    messageStore.messageCache.set('assistant-b', makeMessage('assistant-b', 'assistant', 4))
    messageStore.messageIds = ['user-a', 'assistant-a', 'user-b', 'assistant-b']
    const slowTurn = deferred<any[]>()
    memoryClient.listViewManifests.mockReturnValueOnce(slowTurn.promise).mockResolvedValueOnce([
      {
        sessionId: 'session-1',
        messageId: 'user-a',
        entryId: 11,
        policyVersion: 1,
        tokenBudget: 1000,
        estimatedTokens: 100,
        selectedCount: 0,
        selectedIds: [],
        droppedCount: 0,
        queryHash: 'a',
        createdAt: 200
      }
    ])

    void store.openTurnMemories('assistant-b')
    await flushMicrotasks()
    expect(store.selectedTurn?.status).toBe('loading')

    await store.openTurnMemories('assistant-a')
    expect(store.selectedTurn?.manifest?.entryId).toBe(11)

    slowTurn.resolve([
      {
        sessionId: 'session-1',
        messageId: 'user-b',
        entryId: 22,
        policyVersion: 1,
        tokenBudget: 1000,
        estimatedTokens: 100,
        selectedCount: 0,
        selectedIds: [],
        droppedCount: 0,
        queryHash: 'b',
        createdAt: 300
      }
    ])
    await flushMicrotasks()

    await store.openTurnMemories('assistant-b')
    expect(store.selectedTurn?.status).toBe('ready')
    expect(store.selectedTurn?.manifest?.entryId).toBe(22)
  })

  it('refreshes the open turn for cross-session extract without loading a chip', async () => {
    const { store, messageStore, memoryClient, emitMemoryUpdated } = await setupStore()
    messageStore.messageCache.set('user-1', makeMessage('user-1', 'user', 1))
    messageStore.messageCache.set('assistant-1', makeMessage('assistant-1', 'assistant', 2))
    messageStore.messageIds = ['user-1', 'assistant-1']
    memoryClient.listViewManifests
      .mockResolvedValueOnce([
        {
          sessionId: 'session-1',
          messageId: 'user-1',
          entryId: 1,
          policyVersion: 1,
          tokenBudget: 1000,
          estimatedTokens: 100,
          selectedCount: 0,
          selectedIds: [],
          droppedCount: 0,
          queryHash: 'old',
          createdAt: 200
        }
      ])
      .mockResolvedValueOnce([
        {
          sessionId: 'session-1',
          messageId: 'user-1',
          entryId: 2,
          policyVersion: 1,
          tokenBudget: 1000,
          estimatedTokens: 100,
          selectedCount: 0,
          selectedIds: [],
          droppedCount: 0,
          queryHash: 'fresh',
          createdAt: 300
        }
      ])

    await store.openTurnMemories('assistant-1')
    emitMemoryUpdated({
      agentId: 'deepchat',
      reason: 'extract',
      version: 2,
      sessionId: 'other-session',
      createdIds: ['m-other']
    })
    await flushMicrotasks()

    expect(memoryClient.listViewManifests).toHaveBeenCalledTimes(2)
    expect(memoryClient.getByIds).not.toHaveBeenCalled()
    expect(store.chipItems).toEqual([])
    expect(store.selectedTurn?.manifest?.entryId).toBe(2)
  })

  it('runs a follow-up refresh when a turn is invalidated during an in-flight background load', async () => {
    const { store, messageStore, memoryClient, emitMemoryUpdated } = await setupStore()
    messageStore.messageCache.set('user-1', makeMessage('user-1', 'user', 1))
    messageStore.messageCache.set('assistant-1', makeMessage('assistant-1', 'assistant', 2))
    messageStore.messageIds = ['user-1', 'assistant-1']
    const inFlightRefresh = deferred<any[]>()
    memoryClient.listViewManifests
      .mockResolvedValueOnce([
        {
          sessionId: 'session-1',
          messageId: 'user-1',
          entryId: 1,
          policyVersion: 1,
          tokenBudget: 1000,
          estimatedTokens: 100,
          selectedCount: 0,
          selectedIds: [],
          droppedCount: 0,
          queryHash: 'old',
          createdAt: 200
        }
      ])
      .mockReturnValueOnce(inFlightRefresh.promise)
      .mockResolvedValueOnce([
        {
          sessionId: 'session-1',
          messageId: 'user-1',
          entryId: 3,
          policyVersion: 1,
          tokenBudget: 1000,
          estimatedTokens: 100,
          selectedCount: 0,
          selectedIds: [],
          droppedCount: 0,
          queryHash: 'final',
          createdAt: 400
        }
      ])

    await store.openTurnMemories('assistant-1')
    emitMemoryUpdated({ agentId: 'deepchat', reason: 'reindex', version: 2 })
    await flushMicrotasks()
    emitMemoryUpdated({ agentId: 'deepchat', reason: 'reindex', version: 3 })
    await flushMicrotasks()

    inFlightRefresh.resolve([
      {
        sessionId: 'session-1',
        messageId: 'user-1',
        entryId: 2,
        policyVersion: 1,
        tokenBudget: 1000,
        estimatedTokens: 100,
        selectedCount: 0,
        selectedIds: [],
        droppedCount: 0,
        queryHash: 'stale',
        createdAt: 300
      }
    ])
    await flushMicrotasks()

    expect(memoryClient.listViewManifests).toHaveBeenCalledTimes(3)
    expect(store.selectedTurn?.manifest?.entryId).toBe(3)
    expect(store.selectedTurn?.stale).toBe(false)
  })

  it('does not auto-retry a failed background turn refresh until a new invalidation arrives', async () => {
    const { store, messageStore, memoryClient, emitMemoryUpdated } = await setupStore()
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
    messageStore.messageCache.set('user-1', makeMessage('user-1', 'user', 1))
    messageStore.messageCache.set('assistant-1', makeMessage('assistant-1', 'assistant', 2))
    messageStore.messageIds = ['user-1', 'assistant-1']
    memoryClient.listViewManifests.mockResolvedValueOnce([
      {
        sessionId: 'session-1',
        messageId: 'user-1',
        entryId: 1,
        policyVersion: 1,
        tokenBudget: 1000,
        estimatedTokens: 100,
        selectedCount: 0,
        selectedIds: [],
        droppedCount: 0,
        queryHash: 'old',
        createdAt: 200
      }
    ])

    await store.openTurnMemories('assistant-1')
    memoryClient.listViewManifests.mockRejectedValue(new Error('db down'))

    emitMemoryUpdated({ agentId: 'deepchat', reason: 'reindex', version: 2 })
    await flushMicrotasks(40)
    const callsAfterFirstFlush = memoryClient.listViewManifests.mock.calls.length

    await flushMicrotasks(40)

    expect(callsAfterFirstFlush).toBe(2)
    expect(memoryClient.listViewManifests).toHaveBeenCalledTimes(2)
    expect(store.selectedTurn?.status).toBe('ready')
    expect(store.selectedTurn?.manifest?.entryId).toBe(1)
    expect(store.selectedTurn?.stale).toBe(true)
    expect(store.selectedTurn?.error).toBe('db down')

    memoryClient.listViewManifests.mockResolvedValueOnce([
      {
        sessionId: 'session-1',
        messageId: 'user-1',
        entryId: 2,
        policyVersion: 1,
        tokenBudget: 1000,
        estimatedTokens: 100,
        selectedCount: 0,
        selectedIds: [],
        droppedCount: 0,
        queryHash: 'fresh',
        createdAt: 300
      }
    ])

    emitMemoryUpdated({ agentId: 'deepchat', reason: 'reindex', version: 3 })
    await flushMicrotasks()

    expect(memoryClient.listViewManifests).toHaveBeenCalledTimes(3)
    expect(store.selectedTurn?.manifest?.entryId).toBe(2)
    expect(store.selectedTurn?.stale).toBe(false)
    expect(store.selectedTurn?.error).toBeNull()
    warnSpy.mockRestore()
  })

  it('keeps existing chip state and draft when a newer chip load fails', async () => {
    const { store, memoryClient, emitMemoryUpdated } = await setupStore()
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
    memoryClient.getByIds
      .mockResolvedValueOnce([makeMemory('m1')])
      .mockRejectedValueOnce(new Error('load failed'))

    emitMemoryUpdated({
      agentId: 'deepchat',
      reason: 'extract',
      version: 1,
      sessionId: 'session-1',
      createdIds: ['m1']
    })
    await flushMicrotasks()
    store.startChipEdit(store.chipItems[0])
    store.setChipDraftText('draft text')

    emitMemoryUpdated({
      agentId: 'deepchat',
      reason: 'extract',
      version: 2,
      sessionId: 'session-1',
      createdIds: ['m2']
    })
    await flushMicrotasks()

    expect(store.chipItems.map((item) => item.id)).toEqual(['m1'])
    expect(store.displayChipItems.map((item) => item.id)).toEqual(['m1'])
    expect(store.chipDraft).toMatchObject({ memoryId: 'm1', text: 'draft text' })
    warnSpy.mockRestore()
  })

  it('marks amend as unrecovered when noop restoration is rejected', async () => {
    const { store, memoryClient, emitMemoryUpdated } = await setupStore()
    memoryClient.getByIds.mockResolvedValue([makeMemory('m1')])
    memoryClient.archive.mockResolvedValue({ action: 'applied' })
    memoryClient.add.mockResolvedValue({
      action: 'noop',
      reason: 'duplicate'
    })
    memoryClient.restore.mockResolvedValue({ action: 'rejected', reason: 'stale' })

    emitMemoryUpdated({
      agentId: 'deepchat',
      reason: 'extract',
      version: 1,
      sessionId: 'session-1',
      createdIds: ['m1']
    })
    await flushMicrotasks()

    await expect(store.amend('m1', 'duplicate content')).resolves.toBeNull()

    expect(memoryClient.restore).toHaveBeenCalledWith('deepchat', 'm1')
    expect(store.chipItems[0].memory.status).toBe('archived')
    expect(store.chipItems[0].error).toBe('amend_restore_failed')
  })

  it('short-circuits concurrent amend calls for the same memory', async () => {
    const { store, memoryClient, emitMemoryUpdated } = await setupStore()
    const archive = deferred<MemoryCommandResult>()
    memoryClient.getByIds.mockResolvedValue([makeMemory('m1')])
    memoryClient.archive.mockReturnValueOnce(archive.promise)
    memoryClient.add.mockResolvedValue({
      action: 'created',
      memoryId: 'm2'
    })

    emitMemoryUpdated({
      agentId: 'deepchat',
      reason: 'extract',
      version: 1,
      sessionId: 'session-1',
      createdIds: ['m1']
    })
    await flushMicrotasks()

    const firstAmend = store.amend('m1', 'edited content')
    await expect(store.amend('m1', 'second edit')).resolves.toBeNull()
    expect(memoryClient.archive).toHaveBeenCalledTimes(1)
    expect(memoryClient.add).not.toHaveBeenCalled()
    expect(memoryClient.restore).not.toHaveBeenCalled()

    archive.resolve({ action: 'applied' })
    await expect(firstAmend).resolves.toEqual({
      action: 'created',
      memoryId: 'm2'
    })
    expect(memoryClient.add).toHaveBeenCalledTimes(1)
    expect(memoryClient.restore).not.toHaveBeenCalled()
  })

  it('keeps the turn panel open and marks details archived after forget events', async () => {
    const { store, messageStore, memoryClient, emitMemoryUpdated } = await setupStore()
    messageStore.messageCache.set('user-1', makeMessage('user-1', 'user', 1))
    messageStore.messageCache.set('assistant-1', makeMessage('assistant-1', 'assistant', 2))
    messageStore.messageIds = ['user-1', 'assistant-1']
    memoryClient.listViewManifests.mockResolvedValue([
      {
        sessionId: 'session-1',
        messageId: 'user-1',
        entryId: 12,
        policyVersion: 1,
        tokenBudget: 1000,
        estimatedTokens: 100,
        selectedCount: 1,
        selectedIds: ['m1'],
        droppedCount: 0,
        queryHash: 'hash',
        createdAt: 200
      }
    ])
    memoryClient.getByIds
      .mockResolvedValueOnce([makeMemory('m1')])
      .mockResolvedValueOnce([makeMemory('m1', { status: 'archived' })])
    memoryClient.archive.mockResolvedValue({ action: 'applied' })

    await store.openTurnMemories('assistant-1')
    await expect(store.forget('m1')).resolves.toBe(true)
    emitMemoryUpdated({ agentId: 'deepchat', reason: 'extract', version: 2 })
    await flushMicrotasks()

    expect(store.selectedTurnMessageId).toBe('assistant-1')
    expect(store.selectedTurn?.details[0].memory?.status).toBe('archived')
  })

  it('keeps an active chip draft when a newer extract replaces chip items', async () => {
    const { store, memoryClient, emitMemoryUpdated } = await setupStore()
    memoryClient.getByIds
      .mockResolvedValueOnce([makeMemory('m1')])
      .mockResolvedValueOnce([makeMemory('m2')])

    emitMemoryUpdated({
      agentId: 'deepchat',
      reason: 'extract',
      version: 1,
      sessionId: 'session-1',
      createdIds: ['m1']
    })
    await flushMicrotasks()
    store.startChipEdit(store.chipItems[0])
    store.setChipDraftText('draft text')

    emitMemoryUpdated({
      agentId: 'deepchat',
      reason: 'extract',
      version: 2,
      sessionId: 'session-1',
      createdIds: ['m2']
    })
    await flushMicrotasks()

    expect(store.chipDraft).toMatchObject({ memoryId: 'm1', text: 'draft text' })
    expect(store.displayChipItems.map((item) => item.id)).toEqual(['m1', 'm2'])
  })

  it('removes only the deleted chip item when a delete echo carries memoryId', async () => {
    const { store, memoryClient, emitMemoryUpdated } = await setupStore()
    memoryClient.getByIds.mockResolvedValue([makeMemory('m1'), makeMemory('m2'), makeMemory('m3')])
    memoryClient.remove.mockResolvedValue({ action: 'applied' })

    emitMemoryUpdated({
      agentId: 'deepchat',
      reason: 'extract',
      version: 1,
      sessionId: 'session-1',
      createdIds: ['m1', 'm2', 'm3']
    })
    await flushMicrotasks()
    expect(store.chipItems.map((item) => item.id)).toEqual(['m1', 'm2', 'm3'])

    await expect(store.undoCreated('m1')).resolves.toBe(true)
    emitMemoryUpdated({ agentId: 'deepchat', reason: 'delete', version: 2, memoryId: 'm1' })
    await flushMicrotasks()

    expect(store.chipItems.map((item) => item.id)).toEqual(['m2', 'm3'])
  })

  it('does not let stale in-flight turn loads overwrite a newer reload', async () => {
    const { store, messageStore, memoryClient, emitMemoryUpdated } = await setupStore()
    messageStore.messageCache.set('user-1', makeMessage('user-1', 'user', 1))
    messageStore.messageCache.set('assistant-1', makeMessage('assistant-1', 'assistant', 2))
    messageStore.messageIds = ['user-1', 'assistant-1']
    const firstManifest = deferred<any[]>()
    memoryClient.listViewManifests
      .mockReturnValueOnce(firstManifest.promise)
      .mockResolvedValueOnce([
        {
          sessionId: 'session-1',
          messageId: 'user-1',
          entryId: 2,
          policyVersion: 1,
          tokenBudget: 1000,
          estimatedTokens: 100,
          selectedCount: 1,
          selectedIds: ['fresh'],
          droppedCount: 0,
          queryHash: 'fresh',
          createdAt: 300
        }
      ])
    memoryClient.getByIds.mockResolvedValue([makeMemory('fresh')])

    void store.openTurnMemories('assistant-1')
    emitMemoryUpdated({ agentId: 'deepchat', reason: 'reindex', version: 2 })
    await flushMicrotasks()

    firstManifest.resolve([
      {
        sessionId: 'session-1',
        messageId: 'user-1',
        entryId: 1,
        policyVersion: 1,
        tokenBudget: 1000,
        estimatedTokens: 100,
        selectedCount: 1,
        selectedIds: ['stale'],
        droppedCount: 0,
        queryHash: 'stale',
        createdAt: 200
      }
    ])
    await flushMicrotasks()

    expect(store.selectedTurnMessageId).toBe('assistant-1')
    expect(store.selectedTurn?.manifest?.entryId).toBe(2)
    expect(store.selectedTurn?.details[0].id).toBe('fresh')
  })
})
