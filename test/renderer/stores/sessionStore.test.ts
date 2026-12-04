import { createPinia, setActivePinia, disposePinia, type Pinia } from 'pinia'
import { effectScope, reactive, type EffectScope } from 'vue'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { GUIDED_ONBOARDING_RESUME_STORAGE_KEY } from '@/lib/onboardingResume'

const dependencies = vi.hoisted(() => ({
  createConfigClient: vi.fn(),
  createOnboardingClient: vi.fn(),
  createSessionClient: vi.fn(),
  createSyncClient: vi.fn(),
  createChatClient: vi.fn(),
  usePageRouterStore: vi.fn(),
  useAttachmentPreparationStore: vi.fn(),
  useAgentStore: vi.fn(),
  useDraftStore: vi.fn(),
  useMessageStore: vi.fn(),
  getRuntimeWebContentsId: vi.fn()
}))

vi.unmock('pinia')

vi.mock('@api/ConfigClient', () => ({ createConfigClient: dependencies.createConfigClient }))
vi.mock('@api/OnboardingClient', () => ({
  createOnboardingClient: dependencies.createOnboardingClient
}))
vi.mock('@api/SessionClient', () => ({ createSessionClient: dependencies.createSessionClient }))
vi.mock('@api/SyncClient', () => ({ createSyncClient: dependencies.createSyncClient }))
vi.mock('@api/ChatClient', () => ({ createChatClient: dependencies.createChatClient }))
vi.mock('@api/runtime', async () => ({
  ...(await vi.importActual<typeof import('@api/runtime')>('@api/runtime')),
  getRuntimeWebContentsId: dependencies.getRuntimeWebContentsId
}))
vi.mock('@/stores/ui/pageRouter', () => ({ usePageRouterStore: dependencies.usePageRouterStore }))
vi.mock('@/stores/ui/attachmentPreparation', () => ({
  useAttachmentPreparationStore: dependencies.useAttachmentPreparationStore
}))
vi.mock('@/stores/ui/agent', () => ({ useAgentStore: dependencies.useAgentStore }))
vi.mock('@/stores/ui/draft', () => ({ useDraftStore: dependencies.useDraftStore }))
vi.mock('@/stores/ui/message', () => ({ useMessageStore: dependencies.useMessageStore }))

type SessionListTestItem = {
  id: string
  title?: string
  label?: string
  sessions: Array<{ id: string }>
}

type SetupStoreOptions = {
  listOnly?: boolean
  initialSettings?: Record<string, unknown>
  failGetSetting?: boolean
  getSettingPromise?: Promise<unknown>
  selectedAgentId?: string | null
  filterAgentId?: string | null
  draftAgentId?: string
  enabledAgents?: Array<{ id: string; name?: string; type?: 'deepchat' | 'acp'; enabled?: boolean }>
  onboardingCurrentStepId?:
    | 'provider'
    | 'first-chat'
    | 'switch-model'
    | 'mcp'
    | 'skills'
    | 'plugins'
    | null
  runtimeIdentity?: Promise<{ windowId: number; webContentsId: number }>
}

const SIDEBAR_GROUP_MODE_KEY = 'sidebar_group_mode'
const storeScopes: EffectScope[] = []
const storePinia: Pinia[] = []

function createDeferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((innerResolve, innerReject) => {
    resolve = innerResolve
    reject = innerReject
  })
  return { promise, resolve, reject }
}

afterEach(() => {
  storeScopes.splice(0).forEach((scope) => scope.stop())
  storePinia.splice(0).forEach(disposePinia)
  window.sessionStorage.removeItem(GUIDED_ONBOARDING_RESUME_STORAGE_KEY)
})

const createSession = (overrides: Record<string, unknown> = {}) => ({
  id: 'session-1',
  title: 'Session',
  agentId: 'deepchat',
  status: 'none',
  projectDir: '/tmp/workspace',
  providerId: 'openai',
  modelId: 'gpt-4',
  isPinned: false,
  isDraft: false,
  sessionKind: 'regular',
  parentSessionId: null,
  subagentMeta: null,
  createdAt: 1,
  updatedAt: 1,
  ...overrides
})

const setupStore = async (options: SetupStoreOptions = {}) => {
  const importListeners: Array<(payload: any) => void> = []
  const sessionListeners: Array<(payload: any) => void> = []
  const sessionStatusListeners: Array<(payload: any) => void> = []
  const sessionCompactionListeners: Array<(payload: any) => void> = []

  const sessionClient = {
    list: vi.fn().mockResolvedValue({ sessions: [] }),
    getActive: vi.fn().mockResolvedValue({ session: null }),
    listLightweight: vi.fn().mockResolvedValue({
      items: [],
      hasMore: false,
      nextCursor: null
    }),
    getLightweightByIds: vi.fn().mockResolvedValue([]),
    create: vi.fn().mockResolvedValue({
      session: createSession()
    }),
    restore: vi.fn().mockResolvedValue({ session: null, messages: [] }),
    setSessionModel: vi
      .fn()
      .mockImplementation(async (_sessionId: string, providerId: string, modelId: string) =>
        createSession({ providerId, modelId })
      ),
    renameSession: vi
      .fn()
      .mockImplementation(async (_sessionId: string, title: string) =>
        createSession({ title, revision: 2 })
      ),
    toggleSessionPinned: vi
      .fn()
      .mockImplementation(async (_sessionId: string, pinned: boolean) =>
        createSession({ isPinned: pinned, revision: 2 })
      ),
    activate: vi.fn().mockResolvedValue({ activated: true }),
    deactivate: vi.fn().mockResolvedValue({ deactivated: true }),
    resolveReference: vi.fn().mockResolvedValue({}),
    getCompactionSnapshot: vi.fn().mockResolvedValue({
      state: {
        status: 'idle',
        cursorOrderSeq: 1,
        summaryUpdatedAt: null,
        boundaryReason: null
      },
      emitSeq: 0,
      latestAnchorEntryId: null
    }),
    getContextOccupancy: vi.fn().mockResolvedValue({
      freshness: 'unavailable',
      source: null,
      occupiedTokens: null,
      contextWindowTokens: null,
      requestSeq: null,
      manifestEntryId: null,
      providerAttemptEntryId: null,
      measuredAt: null
    }),
    onUpdated: vi.fn((listener: (payload: any) => void) => {
      sessionListeners.push(listener)
      return () => sessionListeners.splice(sessionListeners.indexOf(listener), 1)
    }),
    onStatusChanged: vi.fn((listener: (payload: any) => void) => {
      sessionStatusListeners.push(listener)
      return () => sessionStatusListeners.splice(sessionStatusListeners.indexOf(listener), 1)
    }),
    onCompactionChanged: vi.fn((listener: (payload: any) => void) => {
      sessionCompactionListeners.push(listener)
      return () =>
        sessionCompactionListeners.splice(sessionCompactionListeners.indexOf(listener), 1)
    })
  }
  const chatClient = {
    sendMessage: vi.fn().mockResolvedValue({
      accepted: true,
      requestId: null,
      messageId: null
    })
  }
  const pageRouter = {
    goToChat: vi.fn(),
    goToNewThread: vi.fn(),
    currentRoute: 'chat'
  }
  const attachmentPreparationStore = {
    stageInitialDraftRecovery: vi.fn(),
    consumeInitialDraftRecovery: vi.fn(() => null),
    clear: vi.fn()
  }
  const onboardingCurrentStepId = options.onboardingCurrentStepId ?? null
  const resolveOnboardingStateAfterCompletion = (stepId: 'first-chat' | 'switch-model') => ({
    version: 1,
    status: 'active' as const,
    startedAt: 1,
    completedAt: null,
    lastActiveAt: 2,
    currentStepId: stepId === 'switch-model' ? 'first-chat' : null,
    steps: [
      {
        id: 'provider',
        required: true,
        status: 'completed' as const,
        startedAt: 1,
        completedAt: 1,
        skippedAt: null
      },
      {
        id: 'mcp',
        required: false,
        status: 'skipped' as const,
        startedAt: null,
        completedAt: null,
        skippedAt: 1
      },
      {
        id: 'skills',
        required: false,
        status: 'skipped' as const,
        startedAt: null,
        completedAt: null,
        skippedAt: 1
      },
      {
        id: 'plugins',
        required: false,
        status: 'skipped' as const,
        startedAt: null,
        completedAt: null,
        skippedAt: 1
      },
      {
        id: 'switch-model',
        required: true,
        status: stepId === 'switch-model' ? ('completed' as const) : ('completed' as const),
        startedAt: 1,
        completedAt: 2,
        skippedAt: null
      },
      {
        id: 'first-chat',
        required: true,
        status: stepId === 'first-chat' ? ('completed' as const) : ('pending' as const),
        startedAt: stepId === 'first-chat' ? 1 : null,
        completedAt: stepId === 'first-chat' ? 2 : null,
        skippedAt: null
      }
    ]
  })
  const onboardingClient = {
    getState: vi.fn().mockResolvedValue({
      version: 1,
      status: onboardingCurrentStepId ? 'active' : 'idle',
      startedAt: onboardingCurrentStepId ? 1 : null,
      completedAt: null,
      lastActiveAt: 1,
      currentStepId: onboardingCurrentStepId,
      steps: [
        {
          id: 'provider',
          required: true,
          status: onboardingCurrentStepId === 'provider' ? 'in_progress' : 'pending',
          startedAt: onboardingCurrentStepId === 'provider' ? 1 : null,
          completedAt: null,
          skippedAt: null
        },
        {
          id: 'mcp',
          required: false,
          status: onboardingCurrentStepId === 'mcp' ? 'in_progress' : 'pending',
          startedAt: onboardingCurrentStepId === 'mcp' ? 1 : null,
          completedAt: null,
          skippedAt: null
        },
        {
          id: 'skills',
          required: false,
          status: onboardingCurrentStepId === 'skills' ? 'in_progress' : 'pending',
          startedAt: onboardingCurrentStepId === 'skills' ? 1 : null,
          completedAt: null,
          skippedAt: null
        },
        {
          id: 'plugins',
          required: false,
          status: onboardingCurrentStepId === 'plugins' ? 'in_progress' : 'pending',
          startedAt: onboardingCurrentStepId === 'plugins' ? 1 : null,
          completedAt: null,
          skippedAt: null
        },
        {
          id: 'switch-model',
          required: true,
          status: onboardingCurrentStepId === 'switch-model' ? 'in_progress' : 'pending',
          startedAt: onboardingCurrentStepId === 'switch-model' ? 1 : null,
          completedAt: null,
          skippedAt: null
        },
        {
          id: 'first-chat',
          required: true,
          status: onboardingCurrentStepId === 'first-chat' ? 'in_progress' : 'pending',
          startedAt: onboardingCurrentStepId === 'first-chat' ? 1 : null,
          completedAt: null,
          skippedAt: null
        }
      ]
    }),
    setStepStatus: vi
      .fn()
      .mockImplementation(async ({ stepId }: { stepId: 'first-chat' | 'switch-model' }) =>
        resolveOnboardingStateAfterCompletion(stepId)
      ),
    complete: vi.fn().mockResolvedValue({
      version: 1,
      status: 'completed',
      startedAt: 1,
      completedAt: 3,
      lastActiveAt: 3,
      currentStepId: null,
      steps: []
    })
  }
  const draftStore = reactive({ agentId: options.draftAgentId ?? 'deepchat' })
  dependencies.useDraftStore.mockReturnValue(draftStore)
  const agentStore = reactive({
    selectedAgentId: options.selectedAgentId ?? null,
    filterAgentId:
      options.filterAgentId !== undefined
        ? options.filterAgentId
        : (options.selectedAgentId ?? null),
    enabledAgents: (options.enabledAgents ?? []).map((agent) => ({
      name: agent.name ?? agent.id,
      type: agent.type ?? 'deepchat',
      enabled: agent.enabled ?? true,
      ...agent
    })),
    setSelectedAgent: vi.fn((id: string | null) => {
      agentStore.selectedAgentId = id
    })
  })
  const settings = { ...(options.initialSettings ?? {}) }
  const configClient = {
    getSetting: vi.fn(async <T>(key: string) => {
      if (options.failGetSetting) {
        throw new Error('failed to read setting')
      }
      if (options.getSettingPromise) {
        return (await options.getSettingPromise) as T
      }
      return settings[key] as T | undefined
    }),
    setSetting: vi.fn(async <T>(key: string, value: T) => {
      settings[key] = value
    })
  }
  const clearStreamingState = vi.fn()
  const setCurrentSessionId = vi.fn()
  const invalidateRecentSessionView = vi.fn()
  const purgeSessionTracking = vi.fn()
  dependencies.createConfigClient.mockReturnValue(configClient)
  dependencies.createOnboardingClient.mockReturnValue(onboardingClient)
  dependencies.createSessionClient.mockReturnValue(sessionClient)
  dependencies.createSyncClient.mockReturnValue({
    onImportCompleted: (listener: (payload: any) => void) => {
      importListeners.push(listener)
      return () => importListeners.splice(importListeners.indexOf(listener), 1)
    }
  })
  dependencies.createChatClient.mockReturnValue(chatClient)
  dependencies.usePageRouterStore.mockReturnValue(pageRouter)
  dependencies.useAttachmentPreparationStore.mockReturnValue(attachmentPreparationStore)
  dependencies.useAgentStore.mockReturnValue(agentStore)
  dependencies.useMessageStore.mockReturnValue({
    connect: vi.fn(() => vi.fn()),
    clearStreamingState,
    invalidateRecentSessionView,
    purgeSessionTracking,
    loadMessages: vi.fn(),
    setCurrentSessionId
  })
  dependencies.getRuntimeWebContentsId.mockImplementation(async () =>
    options.runtimeIdentity ? (await options.runtimeIdentity).webContentsId : 1
  )

  const { useSessionStore } = await import('@/stores/ui/session')
  const { useChatSessionStore } = await import('@/features/chat-session/store')
  const pinia = createPinia()
  storePinia.push(pinia)
  setActivePinia(pinia)
  const scope = effectScope()
  storeScopes.push(scope)
  const store = scope.run(() => useSessionStore(pinia))!
  const chatSession = options.listOnly ? null! : scope.run(() => useChatSessionStore(pinia))!
  chatSession?.connect()
  await new Promise((resolve) => setTimeout(resolve, 0))
  const emitSessionUpdate = (payload: unknown) => {
    for (const handler of sessionListeners) {
      handler(payload)
    }
  }
  const emitSessionStatusChange = (payload: unknown) => {
    for (const handler of sessionStatusListeners) {
      handler(payload)
    }
  }
  const emitSessionCompactionChange = (payload: unknown) => {
    for (const handler of sessionCompactionListeners) {
      handler(payload)
    }
  }
  return {
    store,
    pinia,
    chatSession,
    settings,
    configClient,
    clearStreamingState,
    invalidateRecentSessionView,
    purgeSessionTracking,
    setCurrentSessionId,
    sessionClient,
    chatClient,
    onboardingClient,
    agentStore,
    draftStore,
    pageRouter,
    attachmentPreparationStore,
    emitSessionUpdate,
    emitImportCompleted: (mode: 'increment' | 'overwrite') => {
      for (const handler of importListeners) handler({ version: Date.now(), mode })
    },
    emitSessionStatusChange,
    emitSessionCompactionChange
  }
}

describe('sessionStore.getFilteredGroups', () => {
  it('loads a standalone list without chat owners and binds one disposable window connection', async () => {
    const before = [
      dependencies.useMessageStore,
      dependencies.useAgentStore,
      dependencies.useDraftStore,
      dependencies.usePageRouterStore,
      dependencies.useAttachmentPreparationStore
    ].map((factory) => factory.mock.calls.length)
    const { store, pinia, sessionClient } = await setupStore({ listOnly: true })
    await store.fetchSessions()
    expect([...pinia._s.keys()]).toEqual(['session'])
    expect(
      [
        dependencies.useMessageStore,
        dependencies.useAgentStore,
        dependencies.useDraftStore,
        dependencies.usePageRouterStore,
        dependencies.useAttachmentPreparationStore
      ].map((factory) => factory.mock.calls.length)
    ).toEqual(before)
    expect(sessionClient.onUpdated).not.toHaveBeenCalled()
    const { useChatSessionStore } = await import('@/features/chat-session/store')
    const owner = useChatSessionStore(pinia)
    const stop = owner.connect()
    owner.connect()
    expect(sessionClient.onUpdated).toHaveBeenCalledTimes(1)
    stop()
    const stopAgain = owner.connect()
    expect(sessionClient.onUpdated).toHaveBeenCalledTimes(2)
    stop()
    sessionClient.getActive.mockResolvedValue({ session: createSession() })
    // A stale cleanup cannot disconnect the remounted window.
    const listener = sessionClient.onUpdated.mock.calls.at(-1)![0]
    listener({
      reason: 'activated',
      sessionIds: ['session-1'],
      activeSessionId: 'session-1',
      webContentsId: 1
    })
    await vi.waitFor(() => expect(store.activeSessionId).toBe('session-1'))
    stopAgain()
    disposePinia(pinia)
  })
  it('hides pinned sessions from grouped list and exposes them in pinned list', async () => {
    const { store } = await setupStore()
    const now = Date.now()

    store.sessions = [
      {
        id: 'pinned-1',
        title: 'Pinned',
        agentId: 'deepchat',
        status: 'none',
        projectDir: '/tmp/workspace',
        providerId: 'openai',
        modelId: 'gpt-4',
        isPinned: true,
        isDraft: false,
        createdAt: now - 100,
        updatedAt: now
      },
      {
        id: 'normal-1',
        title: 'Normal',
        agentId: 'deepchat',
        status: 'none',
        projectDir: '/tmp/workspace',
        providerId: 'openai',
        modelId: 'gpt-4',
        isPinned: false,
        isDraft: false,
        createdAt: now - 200,
        updatedAt: now - 200
      }
    ]

    const groupIds = store
      .getFilteredGroups(null)
      .flatMap((group: SessionListTestItem) =>
        group.sessions.map((session: { id: string }) => session.id)
      )
    const pinnedIds = store.getPinnedSessions(null).map((session: { id: string }) => session.id)

    expect(groupIds).toEqual(['normal-1'])
    expect(pinnedIds).toEqual(['pinned-1'])
  })

  it('merges group pages without changing global pagination or resurrecting deleted or stale rows', async () => {
    const { store, sessionClient, emitSessionUpdate } = await setupStore()
    store.sessions = [createSession({ id: 'current', title: 'Current', revision: 5 })]
    store.hasMore = true
    store.nextCursor = { id: 'global', updatedAt: 100 }
    const pending = createDeferred<{
      items: ReturnType<typeof createSession>[]
      hasMore: boolean
      nextCursor: { id: string; updatedAt: number }
    }>()
    sessionClient.listLightweight.mockReturnValueOnce(pending.promise)
    const request = store.loadSessionGroupPage({ projectDirs: ['/work/a'], limit: 5 })
    emitSessionUpdate({ reason: 'deleted', sessionIds: ['deleted'] })
    pending.resolve({
      items: [
        createSession({ id: 'current', title: 'Stale', revision: 4 }),
        createSession({ id: 'deleted' }),
        createSession({ id: 'old-workspace', projectDir: '/work/a' })
      ],
      hasMore: true,
      nextCursor: { id: 'old-workspace', updatedAt: 1 }
    })
    await request
    expect(store.sessions.map((session: { id: string }) => session.id).sort()).toEqual([
      'current',
      'old-workspace'
    ])
    expect(store.sessions.find((session: { id: string }) => session.id === 'current').title).toBe(
      'Current'
    )
    expect(store.nextCursor).toEqual({ id: 'global', updatedAt: 100 })
    expect(store.hasMore).toBe(true)
  })

  it('keeps grouped sessions alphabetically sorted after unpinning', async () => {
    const { store, sessionClient } = await setupStore({
      initialSettings: {
        [SIDEBAR_GROUP_MODE_KEY]: 'time'
      }
    })
    const now = Date.now()

    await store.fetchSessions()
    store.sessions = [
      createSession({ id: 'target', title: 'Zulu', isPinned: true, updatedAt: now - 10 }),
      createSession({
        id: 'grouped-existing',
        title: 'Alpha',
        isPinned: false,
        updatedAt: now - 1000
      })
    ]

    sessionClient.toggleSessionPinned.mockResolvedValueOnce(
      createSession({ id: 'target', title: 'Zulu', isPinned: false, revision: 2 })
    )
    await store.toggleSessionPinned('target', false)

    const groupedIds = store
      .getFilteredGroups(null)
      .flatMap((group: { sessions: Array<{ id: string }> }) =>
        group.sessions.map((session: { id: string }) => session.id)
      )
    expect(groupedIds).toEqual(['grouped-existing', 'target'])
  })
})

describe('sessionStore group mode preferences', () => {
  it('rolls failed writes back and propagates failures to queued callers', async () => {
    const { store, configClient } = await setupStore()
    const write = createDeferred<void>()

    await store.fetchSessions()
    configClient.setSetting.mockReturnValueOnce(write.promise)

    const firstWrite = store.setGroupMode('time')
    const secondWrite = store.setGroupMode('time')
    write.reject(new Error('failed to write setting'))

    await expect(firstWrite).rejects.toThrow('failed to write setting')
    await expect(secondWrite).rejects.toThrow('failed to write setting')
    expect(configClient.setSetting).toHaveBeenCalledTimes(1)
    expect(store.groupMode).toBe('project')

    configClient.setSetting.mockReset()
    configClient.setSetting.mockRejectedValue(new Error('failed to write setting'))

    const queuedTimeWrite = store.setGroupMode('time')
    const queuedProjectWrite = store.setGroupMode('project')

    await expect(queuedTimeWrite).rejects.toThrow('failed to write setting')
    await expect(queuedProjectWrite).rejects.toThrow('failed to write setting')
    expect(configClient.setSetting).toHaveBeenCalledTimes(2)
    expect(store.groupMode).toBe('project')
  })

  it('serializes concurrent group mode writes and persists the last toggle', async () => {
    const { store, settings, configClient } = await setupStore()
    const pendingResolvers: Array<() => void> = []

    await store.fetchSessions()
    configClient.setSetting.mockImplementation(async <T>(key: string, value: T) => {
      await new Promise<void>((resolve) => {
        pendingResolvers.push(() => {
          settings[key] = value
          resolve()
        })
      })
    })

    const firstToggle = store.toggleGroupMode()
    const secondToggle = store.toggleGroupMode()

    await Promise.resolve()

    expect(store.groupMode).toBe('project')
    expect(configClient.setSetting).toHaveBeenCalledTimes(1)

    pendingResolvers.shift()?.()
    await new Promise((resolve) => setTimeout(resolve, 0))

    expect(configClient.setSetting).toHaveBeenCalledTimes(2)

    pendingResolvers.shift()?.()
    await Promise.all([firstToggle, secondToggle])

    expect(settings[SIDEBAR_GROUP_MODE_KEY]).toBe('project')
  })
})

describe('sessionStore.startNewConversation', () => {
  it.each([undefined, '/work/app', null])(
    'uses the draft Agent regardless of filtering, active history, or workspace %s',
    async (projectDir) => {
      const { chatSession, store, agentStore, draftStore, pageRouter, sessionClient } =
        await setupStore({
          selectedAgentId: 'history-agent',
          filterAgentId: 'filtered-agent',
          draftAgentId: 'acp-a',
          enabledAgents: [{ id: 'deepchat' }, { id: 'acp-a', type: 'acp' }]
        })
      store.sessions = [createSession({ id: 'active', agentId: 'history-agent' })]
      store.activeSessionId = 'active'

      await chatSession.startNewConversation({
        refresh: true,
        ...(projectDir !== undefined ? { projectDir } : {})
      })

      expect(agentStore.selectedAgentId).toBe('acp-a')
      expect(draftStore.agentId).toBe('acp-a')
      expect(agentStore.filterAgentId).toBe('filtered-agent')
      expect(sessionClient.listLightweight).not.toHaveBeenCalled()
      expect(sessionClient.deactivate).toHaveBeenCalledOnce()
      expect(store.activeSessionId).toBeNull()
      expect(pageRouter.goToNewThread).toHaveBeenCalledWith({ refresh: true })
      expect(chatSession.newConversationProjectDirIntent).toEqual(
        projectDir === undefined ? null : { id: 1, projectDir, consumed: false }
      )
    }
  )

  it('keeps the draft Agent when browsing another Agent conversation', async () => {
    const { chatSession, store, agentStore, draftStore } = await setupStore({
      draftAgentId: 'deepchat',
      enabledAgents: [{ id: 'deepchat' }, { id: 'acp-a', type: 'acp' }]
    })
    store.sessions = [createSession({ id: 'acp-session', agentId: 'acp-a' })]
    await chatSession.selectSession('acp-session')
    expect(agentStore.selectedAgentId).toBe('acp-a')
    expect(draftStore.agentId).toBe('deepchat')

    await chatSession.startNewConversation()

    expect(agentStore.selectedAgentId).toBe('deepchat')
    expect(draftStore.agentId).toBe('deepchat')
  })

  it.each(['deepchat', 'removed-agent'])(
    'defaults %s to DeepChat independently of catalog ordering',
    async (draftAgentId) => {
      const { chatSession, store, agentStore, draftStore } = await setupStore({
        draftAgentId,
        enabledAgents: [{ id: 'acp-a', type: 'acp' }, { id: 'deepchat' }]
      })
      await chatSession.startNewConversation()
      expect(agentStore.selectedAgentId).toBe('deepchat')
      expect(draftStore.agentId).toBe('deepchat')
    }
  )
})

describe('sessionStore onboarding progress', () => {
  it.each(['failure', 'abort'] as const)(
    'opens an accepted first message after a draft submission %s without sending it again',
    async (kind) => {
      const { chatSession, store, sessionClient, pageRouter } = await setupStore()
      const failure = new Error(kind === 'abort' ? 'Aborted' : 'Reply failed')
      if (kind === 'abort') failure.name = 'AbortError'
      sessionClient.create.mockRejectedValueOnce(failure)
      const session = createSession({ status: 'error' })
      sessionClient.restore.mockResolvedValueOnce({
        session,
        messages: [{ id: 'accepted-user-message' }]
      })

      expect(
        await chatSession.createSession({
          agentId: 'deepchat',
          draftSessionId: session.id,
          message: 'Review the project'
        })
      ).toEqual({ session })
      expect(pageRouter.goToChat).toHaveBeenCalledWith(session.id)
      expect(store.activeSession?.status).toBe('error')
      expect(store.error).toBeNull()
      expect(sessionClient.create).toHaveBeenCalledTimes(1)
    }
  )

  it.each(['create reply', 'restore after lost reply'] as const)(
    'opens a preserved session with an unconfirmed first message via %s without resending',
    async (source) => {
      const { chatSession, store, sessionClient, pageRouter, onboardingClient } = await setupStore({
        onboardingCurrentStepId: 'first-chat'
      })
      const session = createSession({ status: 'none' })
      const result = { session, initialTurnUnconfirmed: true as const }
      if (source === 'create reply') {
        sessionClient.create.mockResolvedValueOnce(result)
      } else {
        sessionClient.create.mockRejectedValueOnce(new Error('Reply lost'))
        sessionClient.restore.mockResolvedValueOnce({ session, messages: [] })
      }

      await expect(
        chatSession.createSession({
          agentId: 'deepchat',
          ...(source === 'restore after lost reply' ? { draftSessionId: session.id } : {}),
          message: 'Review the project'
        })
      ).resolves.toEqual(result)
      expect(pageRouter.goToChat).toHaveBeenCalledWith(session.id)
      expect(store.activeSession?.status).toBe('none')
      expect(store.error).toBeNull()
      expect(sessionClient.create).toHaveBeenCalledOnce()
      expect(onboardingClient.setStepStatus).not.toHaveBeenCalled()
    }
  )

  it.each([true, false])(
    'recognizes an initial turn with no text when it has a reference=%s',
    async (hasReference) => {
      const { chatSession, store, onboardingClient } = await setupStore({
        onboardingCurrentStepId: 'first-chat'
      })
      await chatSession.createSession({
        agentId: 'deepchat',
        message: '',
        inlineItems: hasReference
          ? [
              {
                type: 'session',
                offset: 0,
                sessionId: 'source',
                title: 'Source',
                projectDir: null,
                tapeIncarnationId: 'inc-source'
              }
            ]
          : []
      })

      expect(store.activeSession?.status).toBe(hasReference ? 'working' : 'none')
      expect(onboardingClient.getState).toHaveBeenCalledTimes(hasReference ? 1 : 0)
      if (hasReference) {
        expect(onboardingClient.setStepStatus).toHaveBeenCalledWith({
          stepId: 'first-chat',
          status: 'completed'
        })
      }
    }
  )

  it('publishes a non-abort send failure even when cancellation was requested', async () => {
    const { chatSession, store, chatClient } = await setupStore()
    store.sessions = [createSession({ id: 'session-1', status: 'none' })]
    chatClient.sendMessage.mockRejectedValueOnce(new Error('OCR runtime unavailable'))

    await expect(
      chatSession.sendMessage('session-1', 'hello', {
        submissionId: 'submission-1',
        isCancellationRequested: () => true
      })
    ).rejects.toThrow('OCR runtime unavailable')

    expect(store.sessions[0]?.status).toBe('error')
    expect(store.error).toContain('OCR runtime unavailable')
  })
})

describe('sessionStore streaming cleanup', () => {
  it('keeps canonical, hydrated, and bootstrap session projections on the newest revision', async () => {
    const { chatSession, store } = await setupStore()
    const current = createSession({
      id: 'session-sync-1',
      title: 'Current title',
      status: 'generating',
      revision: 3,
      updatedAt: 3,
      providerId: 'acp',
      modelId: 'dimcode'
    })
    store.sessions = [current, createSession({ id: 'session-other', revision: 1 })]

    await chatSession.applyBootstrapShell({
      activeSessionId: 'session-sync-1',
      activeSession: current
    })
    store.applyRestoredSession(current)
    store.applyRestoredSession(
      createSession({
        id: 'session-sync-1',
        title: 'Stale title',
        status: 'idle',
        revision: 2,
        updatedAt: 4,
        providerId: 'legacy',
        modelId: 'legacy-model'
      })
    )

    expect(store.sessions.find((session) => session.id === 'session-sync-1')).toEqual(
      expect.objectContaining({ title: 'Current title', revision: 3 })
    )
    expect(store.activeSession).toEqual(
      expect.objectContaining({
        title: 'Current title',
        revision: 3,
        providerId: 'acp',
        modelId: 'dimcode',
        status: 'working'
      })
    )

    await chatSession.applyBootstrapShell({
      activeSessionId: 'session-other',
      activeSession: createSession({ id: 'session-other', revision: 1 })
    })
    await chatSession.applyBootstrapShell({
      activeSessionId: 'session-sync-1',
      activeSession: createSession({
        id: 'session-sync-1',
        title: 'Stale bootstrap title',
        revision: 2,
        updatedAt: 4
      })
    })

    expect(store.activeSession).toEqual(
      expect.objectContaining({ id: 'session-sync-1', title: 'Current title', revision: 3 })
    )
  })

  it('applies only the latest targeted update after runtime identity resolves', async () => {
    const runtimeIdentity = createDeferred<{ windowId: number; webContentsId: number }>()
    const { store, emitSessionUpdate, pageRouter } = await setupStore({
      runtimeIdentity: runtimeIdentity.promise
    })
    store.sessions = [createSession({ id: 'session-early' })]

    emitSessionUpdate({
      sessionIds: ['session-early'],
      reason: 'activated',
      webContentsId: 1,
      activeSessionId: 'session-early'
    })
    emitSessionUpdate({
      sessionIds: [],
      reason: 'deactivated',
      webContentsId: 1
    })

    expect(pageRouter.goToChat).not.toHaveBeenCalled()
    expect(pageRouter.goToNewThread).not.toHaveBeenCalled()

    runtimeIdentity.resolve({ windowId: 1, webContentsId: 1 })
    await new Promise((resolve) => setTimeout(resolve, 0))

    expect(store.activeSessionId).toBeNull()
    expect(pageRouter.goToNewThread).toHaveBeenCalledTimes(1)
    expect(pageRouter.goToChat).not.toHaveBeenCalled()
  })

  it('keeps the current session summary while duplicate activation rehydrates', async () => {
    const { chatSession, store, pageRouter, emitSessionUpdate, sessionClient } = await setupStore()
    store.sessions = [createSession({ id: 'session-acp', agentId: 'dimcode' })]
    sessionClient.getActive.mockResolvedValueOnce({
      session: createSession({
        id: 'session-acp',
        agentId: 'dimcode',
        providerId: 'acp',
        modelId: 'dimcode'
      })
    })
    await chatSession.selectSession('session-acp')
    pageRouter.goToChat.mockClear()
    let resolveActiveSession: (value: { session: ReturnType<typeof createSession> }) => void = () =>
      undefined
    sessionClient.getActive.mockReturnValueOnce(
      new Promise((resolve) => {
        resolveActiveSession = resolve
      })
    )

    emitSessionUpdate({
      sessionIds: ['session-acp'],
      reason: 'activated',
      webContentsId: 1,
      activeSessionId: 'session-acp'
    })

    expect(store.activeSession?.providerId).toBe('acp')
    expect(store.activeSession?.modelId).toBe('dimcode')
    expect(pageRouter.goToChat).not.toHaveBeenCalled()

    resolveActiveSession({
      session: createSession({
        id: 'session-acp',
        agentId: 'dimcode',
        providerId: 'acp',
        modelId: 'dimcode'
      })
    })
    await new Promise((resolve) => setTimeout(resolve, 0))

    expect(pageRouter.goToChat).toHaveBeenCalledWith('session-acp')
  })

  it.each(['selection', 'reference', 'close'])(
    'does not let delayed reference validation override a newer %s',
    async (action) => {
      const { chatSession, store, pageRouter, sessionClient, clearStreamingState } =
        await setupStore()
      store.activeSessionId = 'session-current'
      const validation = createDeferred<object>()
      sessionClient.resolveReference.mockReturnValueOnce(validation.promise)
      const first = chatSession.selectSession('session-a', 'inc-a')
      expect(sessionClient.resolveReference).toHaveBeenCalledWith({
        sessionId: 'session-a',
        expectedTapeIncarnationId: 'inc-a'
      })
      expect(sessionClient.activate).not.toHaveBeenCalled()
      expect(clearStreamingState).not.toHaveBeenCalled()
      if (action === 'close') {
        await chatSession.closeSession()
      } else {
        await chatSession.selectSession('session-b', action === 'reference' ? 'inc-b' : undefined)
      }
      validation.resolve({})
      await first
      expect(sessionClient.activate).not.toHaveBeenCalledWith('session-a')
      expect(pageRouter.goToChat).not.toHaveBeenCalledWith('session-a')
      expect(store.activeSessionId).toBe(action === 'close' ? null : 'session-b')
      if (action !== 'close') {
        expect(sessionClient.activate).toHaveBeenCalledExactlyOnceWith('session-b')
        expect(pageRouter.goToChat).toHaveBeenCalledWith('session-b')
      }
    }
  )

  it.each([false, true])(
    'only reports reference validation failure if still current (superseded=%s)',
    async (superseded) => {
      const { chatSession, store, sessionClient, clearStreamingState } = await setupStore()
      store.activeSessionId = 'session-current'
      const validation = createDeferred<object>()
      sessionClient.resolveReference.mockReturnValueOnce(validation.promise)
      const selection = chatSession.selectSession('session-a', 'stale-incarnation')
      const assertion = superseded
        ? expect(selection).resolves.toBeUndefined()
        : expect(selection).rejects.toThrow('reference reset')
      if (superseded) await chatSession.selectSession('session-b')
      validation.reject(new Error('reference reset'))
      await assertion
      expect(sessionClient.activate).not.toHaveBeenCalledWith('session-a')
      expect(store.activeSessionId).toBe(superseded ? 'session-b' : 'session-current')
      if (!superseded) expect(clearStreamingState).not.toHaveBeenCalled()
      expect(store.error).toBeNull()
    }
  )

  it('rejects stale session hydration after an A-B-A activation cycle', async () => {
    const { chatSession, store, sessionClient } = await setupStore()
    store.sessions = [
      createSession({ id: 'session-a', title: 'Session A' }),
      createSession({ id: 'session-b', title: 'Session B' })
    ]
    const staleSessionA = createDeferred<{ session: ReturnType<typeof createSession> }>()
    sessionClient.getActive
      .mockReturnValueOnce(staleSessionA.promise)
      .mockResolvedValueOnce({
        session: createSession({ id: 'session-b', title: 'Session B hydrated' })
      })
      .mockResolvedValueOnce({
        session: createSession({ id: 'session-a', title: 'Session A latest', revision: 2 })
      })

    const firstSelection = chatSession.selectSession('session-a')
    await Promise.resolve()
    await chatSession.selectSession('session-b')
    await chatSession.selectSession('session-a')

    expect(store.activeSession?.title).toBe('Session A latest')

    staleSessionA.resolve({
      session: createSession({ id: 'session-a', title: 'Session A stale' })
    })
    await firstSelection

    expect(store.activeSession?.title).toBe('Session A latest')
  })

  it('ignores status events older than the latest observed version', async () => {
    const { store, emitSessionStatusChange, invalidateRecentSessionView } = await setupStore()
    store.activeSessionId = 'session-status'
    store.sessions = [createSession({ id: 'session-status', status: 'none' })]

    emitSessionStatusChange({
      sessionId: 'session-status',
      status: 'generating',
      version: 2
    })
    emitSessionStatusChange({
      sessionId: 'session-status',
      status: 'idle',
      version: 1
    })

    expect(store.activeSession?.status).toBe('working')
    expect(invalidateRecentSessionView).toHaveBeenCalledTimes(1)
  })

  it('rejects late context occupancy responses across session switches', async () => {
    const first = createDeferred<any>()
    const second = createDeferred<any>()
    const { chatSession, store, sessionClient } = await setupStore()
    sessionClient.getContextOccupancy.mockReset()
    sessionClient.getContextOccupancy
      .mockReturnValueOnce(first.promise)
      .mockReturnValueOnce(second.promise)

    await chatSession.applyBootstrapShell({ activeSessionId: 'session-a' })
    await chatSession.applyBootstrapShell({ activeSessionId: 'session-b' })
    first.resolve({
      freshness: 'current',
      source: 'provider',
      occupiedTokens: 900,
      contextWindowTokens: 1_000,
      requestSeq: 1,
      manifestEntryId: 10,
      providerAttemptEntryId: 11,
      measuredAt: 100
    })
    await new Promise((resolve) => setTimeout(resolve, 0))
    expect(store.activeContextOccupancy).toBeNull()

    second.resolve({
      freshness: 'stale',
      source: 'estimated',
      occupiedTokens: 300,
      contextWindowTokens: 2_000,
      requestSeq: 2,
      manifestEntryId: 20,
      providerAttemptEntryId: null,
      measuredAt: 200
    })
    await vi.waitFor(() => {
      expect(store.activeContextOccupancy).toMatchObject({
        freshness: 'stale',
        occupiedTokens: 300
      })
    })
  })

  it('cancels a pending occupancy retry after switching sessions', async () => {
    const { chatSession, store, sessionClient } = await setupStore()
    sessionClient.getContextOccupancy.mockReset()
    sessionClient.getContextOccupancy.mockRejectedValueOnce(new Error('temporary IPC failure'))
    vi.useFakeTimers()

    try {
      await chatSession.applyBootstrapShell({ activeSessionId: 'session-a' })
      await Promise.resolve()
      await chatSession.applyBootstrapShell({ activeSessionId: 'session-b' })
      await vi.runAllTimersAsync()

      expect(sessionClient.getContextOccupancy).toHaveBeenCalledTimes(2)
      expect(sessionClient.getContextOccupancy).toHaveBeenNthCalledWith(1, 'session-a')
      expect(sessionClient.getContextOccupancy).toHaveBeenNthCalledWith(2, 'session-b')
    } finally {
      vi.useRealTimers()
    }
  })

  it('buffers compaction events until the active-session snapshot is applied', async () => {
    const snapshot = createDeferred<any>()
    const { chatSession, store, sessionClient, emitSessionCompactionChange } = await setupStore()
    sessionClient.getCompactionSnapshot.mockReturnValueOnce(snapshot.promise)

    await chatSession.applyBootstrapShell({ activeSessionId: 'session-a' })

    emitSessionCompactionChange({
      sessionId: 'session-a',
      status: 'compacted',
      cursorOrderSeq: 7,
      summaryUpdatedAt: null,
      boundaryReason: 'summary_rejected_larger',
      emitSeq: 3,
      latestAnchorEntryId: 30
    })
    emitSessionCompactionChange({
      sessionId: 'session-a',
      status: 'compacting',
      cursorOrderSeq: 5,
      summaryUpdatedAt: null,
      boundaryReason: null,
      emitSeq: 2,
      latestAnchorEntryId: 20
    })
    snapshot.resolve({
      state: {
        status: 'idle',
        cursorOrderSeq: 1,
        summaryUpdatedAt: null,
        boundaryReason: null
      },
      emitSeq: 1,
      latestAnchorEntryId: null
    })
    await Promise.resolve()

    expect(sessionClient.onCompactionChanged.mock.invocationCallOrder[0]).toBeLessThan(
      sessionClient.getCompactionSnapshot.mock.invocationCallOrder[0]
    )
    expect(store.activeCompactionSnapshot).toEqual({
      state: {
        status: 'compacted',
        cursorOrderSeq: 7,
        summaryUpdatedAt: null,
        boundaryReason: 'summary_rejected_larger'
      },
      emitSeq: 3,
      latestAnchorEntryId: 30
    })

    emitSessionCompactionChange({
      sessionId: 'session-a',
      status: 'compacting',
      cursorOrderSeq: 5,
      summaryUpdatedAt: null,
      boundaryReason: null,
      emitSeq: 2,
      latestAnchorEntryId: 20
    })
    expect(store.activeCompactionSnapshot?.emitSeq).toBe(3)
  })

  it('keeps buffered replacement state when the compaction snapshot fails', async () => {
    const snapshot = createDeferred<any>()
    const warnSpy = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
    const { chatSession, store, sessionClient, emitSessionCompactionChange } = await setupStore()
    sessionClient.getCompactionSnapshot
      .mockReturnValueOnce(snapshot.promise)
      .mockRejectedValueOnce(new Error('snapshot retry failed'))

    await chatSession.applyBootstrapShell({ activeSessionId: 'session-a' })
    emitSessionCompactionChange({
      sessionId: 'session-a',
      status: 'compacted',
      cursorOrderSeq: 7,
      summaryUpdatedAt: null,
      boundaryReason: 'summary_unavailable',
      emitSeq: 3,
      latestAnchorEntryId: 30
    })
    snapshot.reject(new Error('snapshot failed'))

    await vi.waitFor(() => {
      expect(sessionClient.getCompactionSnapshot).toHaveBeenCalledTimes(2)
      expect(store.activeCompactionSnapshot).toEqual({
        state: {
          status: 'compacted',
          cursorOrderSeq: 7,
          summaryUpdatedAt: null,
          boundaryReason: 'summary_unavailable'
        },
        emitSeq: 3,
        latestAnchorEntryId: 30
      })
    })

    emitSessionCompactionChange({
      sessionId: 'session-a',
      status: 'compacted',
      cursorOrderSeq: 9,
      summaryUpdatedAt: 400,
      boundaryReason: null,
      emitSeq: 4,
      latestAnchorEntryId: 40
    })
    expect(store.activeCompactionSnapshot?.emitSeq).toBe(4)
    expect(
      warnSpy.mock.calls.filter(
        ([message]) => message === '[sessionStore] Failed to synchronize compaction state:'
      )
    ).toHaveLength(1)
    warnSpy.mockRestore()
  })
})

describe('sessionStore pagination', () => {
  it.each(['increment', 'overwrite'] as const)(
    'refreshes imported sessions and rejects pre-import responses (%s)',
    async (mode) => {
      const { store, sessionClient, emitSessionUpdate, emitImportCompleted } = await setupStore()
      sessionClient.listLightweight.mockResolvedValueOnce({
        items: [createSession({ id: 'local' }), createSession({ id: 'restored' })],
        hasMore: false,
        nextCursor: null
      })
      await store.fetchSessions()
      emitSessionUpdate({ reason: 'deleted', sessionIds: ['restored'] })
      const pending = createDeferred<{
        items: ReturnType<typeof createSession>[]
        hasMore: boolean
        nextCursor: null
      }>()
      sessionClient.listLightweight.mockReturnValueOnce(pending.promise)
      const staleRefresh = store.fetchSessions()
      await vi.waitFor(() => expect(sessionClient.listLightweight).toHaveBeenCalledTimes(2))
      sessionClient.listLightweight.mockResolvedValueOnce({
        items: [createSession({ id: 'restored', title: 'From backup' })],
        hasMore: false,
        nextCursor: null
      })
      emitImportCompleted(mode)
      await store.fetchSessions()
      pending.resolve({
        items: [createSession({ id: 'stale-response' })],
        hasMore: false,
        nextCursor: null
      })
      await staleRefresh
      expect(store.sessions.map((session) => session.id).sort()).toEqual(
        mode === 'overwrite' ? ['restored'] : ['local', 'restored']
      )
      expect(store.sessions.find((session) => session.id === 'restored')?.title).toBe('From backup')
    }
  )

  it('reports a pending pagination error after refreshing sessions by ID', async () => {
    const { store, sessionClient } = await setupStore()
    const pendingPage = createDeferred<{
      items: ReturnType<typeof createSession>[]
      hasMore: boolean
      nextCursor: { updatedAt: number; id: string } | null
    }>()

    sessionClient.listLightweight
      .mockResolvedValueOnce({
        items: [createSession({ id: 'session-a', title: 'Original', updatedAt: 30 })],
        hasMore: true,
        nextCursor: { updatedAt: 30, id: 'session-a' }
      })
      .mockReturnValueOnce(pendingPage.promise)
    sessionClient.getLightweightByIds.mockResolvedValueOnce([
      createSession({ id: 'session-a', title: 'Refreshed', updatedAt: 40 })
    ])
    await store.fetchSessions()

    const loadMore = store.loadNextPage()
    await Promise.resolve()
    await store.refreshSessionsByIds(['session-a'])

    pendingPage.reject(new Error('pagination failure'))
    await loadMore

    expect(store.sessions).toEqual([
      expect.objectContaining({ id: 'session-a', title: 'Refreshed', updatedAt: 40 })
    ])
    expect(store.hasMore).toBe(true)
    expect(store.nextCursor).toEqual({ updatedAt: 30, id: 'session-a' })
    expect(store.error).toBe('Failed to load more sessions: Error: pagination failure')
    expect(store.loadingMore).toBe(false)
  })

  it('preserves workspace history and resumes pagination after a background refresh', async () => {
    const { chatSession, store, sessionClient, emitSessionUpdate } = await setupStore()
    const recent = Array.from({ length: 30 }, (_, index) =>
      createSession({
        id: `recent-${index}`,
        projectDir: '/work/recent',
        updatedAt: 200 - index
      })
    )
    const history = Array.from({ length: 30 }, (_, index) =>
      createSession({ id: `history-${index}`, updatedAt: 100 - index })
    )
    const historyCursor = { updatedAt: 71, id: 'history-29' }
    sessionClient.listLightweight
      .mockResolvedValueOnce({
        items: recent,
        hasMore: true,
        nextCursor: { updatedAt: 171, id: 'recent-29' }
      })
      .mockResolvedValueOnce({ items: history, hasMore: true, nextCursor: historyCursor })
    await store.fetchSessions()
    await store.loadNextPage()

    const created = createSession({ id: 'created', updatedAt: 300 })
    sessionClient.create.mockResolvedValueOnce({ session: created })
    await chatSession.createSession({
      message: '',
      agentId: 'deepchat',
      projectDir: '/tmp/workspace'
    })

    const firstPage = createDeferred<{
      items: ReturnType<typeof createSession>[]
      hasMore: boolean
      nextCursor: { updatedAt: number; id: string } | null
    }>()
    sessionClient.listLightweight.mockReturnValueOnce(firstPage.promise).mockResolvedValueOnce({
      items: [createSession({ id: 'older', updatedAt: 50 })],
      hasMore: false,
      nextCursor: null
    })

    emitSessionUpdate({ reason: 'list-refreshed', sessionIds: [] })
    const refresh = store.fetchSessions()
    await Promise.resolve()
    await store.loadNextPage()

    expect(sessionClient.listLightweight).toHaveBeenCalledTimes(3)
    expect(store.loading).toBe(true)
    firstPage.resolve({
      items: [created, ...recent.slice(0, 29)],
      hasMore: true,
      nextCursor: { updatedAt: 172, id: 'recent-28' }
    })
    await refresh

    const workspaceIds = () =>
      store
        .getFilteredGroups('deepchat')
        .find((group) => group.id === '/tmp/workspace')
        ?.sessions.map((session) => session.id)
    expect(workspaceIds()).toEqual(['created', ...history.map((session) => session.id)])
    expect(store.nextCursor).toEqual(historyCursor)
    expect(store.hasMore).toBe(true)

    await store.loadNextPage()

    expect(sessionClient.listLightweight.mock.calls.at(-1)?.[0].cursor).toEqual(historyCursor)
    expect(workspaceIds()).toEqual(['created', ...history.map((session) => session.id), 'older'])
    expect(store.sessions).toHaveLength(62)
    expect(store.hasMore).toBe(false)
    expect(store.nextCursor).toBeNull()
    expect(store.loadingMore).toBe(false)
    expect(store.error).toBeNull()
  })
})
