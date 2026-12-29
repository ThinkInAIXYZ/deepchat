import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { UserMessageInlineItem } from '@shared/types/agent-interface'

const mockState = vi.hoisted(() => {
  const coreStatusValue = { state: 'ready' as 'ready' | 'stopped', error: null as string | null }
  const offlinePreviewValue = { enabled: false }
  const sessionClient = {
    createDraftSession: vi.fn(),
    ensureAcpDraftSession: vi.fn(),
    getAcpSessionConfigOptions: vi.fn(),
    getAcpSessionCommands: vi.fn(),
    setAcpSessionConfigOption: vi.fn(),
    getPermissionMode: vi.fn(),
    setPermissionMode: vi.fn(),
    setSessionToolMode: vi.fn(),
    getSessionDisabledAgentTools: vi.fn(),
    updateSessionDisabledAgentTools: vi.fn(),
    getLightweightByIds: vi.fn(),
    getActive: vi.fn(),
    activate: vi.fn(),
    deactivate: vi.fn(),
    create: vi.fn(),
    discardDraftSession: vi.fn(),
    queuePendingInput: vi.fn(),
    listPendingInputs: vi.fn(),
    restore: vi.fn(),
    listMessagesPage: vi.fn(),
    getSessionGenerationSettings: vi.fn()
  }
  const chatClient = {
    sendMessage: vi.fn(),
    stopStream: vi.fn()
  }
  const fileClient = {
    prepareFile: vi.fn()
  }
  const toasts: Array<{ title: string; description?: string; tone?: string }> = []
  return {
    coreStatusValue,
    offlinePreviewValue,
    sessionClient,
    chatClient,
    fileClient,
    toasts,
    transcribeAudio: vi.fn(),
    showNativeOpenDialog: vi.fn(),
    readGrantedFile: vi.fn()
  }
})

vi.mock('nsh', () => {
  function signal<T>(initial: T) {
    let value = initial
    const getter = (() => value) as {
      (): T
      set: (next: T) => void
      update: (fn: (prev: T) => T) => void
    }
    getter.set = (next: T) => {
      value = next
    }
    getter.update = (fn: (prev: T) => T) => {
      value = fn(value)
    }
    return getter
  }
  function computed<T>(fn: () => T) {
    return () => fn()
  }
  return {
    signal,
    computed,
    cleanup: vi.fn(),
    effect: vi.fn(),
    Text: () => null,
    View: () => null,
    token: (name: string) => name,
    reduceMotion: () => true,
    LayoutAnimation: { configureNext: vi.fn() },
    Storage: {
      getItem: vi.fn(async () => null),
      setItem: vi.fn(async () => {})
    }
  }
})

vi.mock('nsh/base', () => ({
  Button: () => null
}))

vi.mock('../../../apps/desktop-nsh/src/stores/app', () => ({
  openSettingsSection: vi.fn()
}))

vi.mock('../../../apps/desktop-nsh/src/api', () => ({
  coreStatus: () => mockState.coreStatusValue,
  offlinePreviewMode: () => mockState.offlinePreviewValue.enabled,
  createSessionClient: () => mockState.sessionClient,
  createChatClient: () => mockState.chatClient,
  createFileClient: () => mockState.fileClient,
  createApprovalClient: () => ({ resolve: vi.fn() }),
  createConfigClient: () => ({
    getSetting: vi.fn(),
    setSetting: vi.fn(),
    resolveDeepChatAgentConfig: vi.fn()
  }),
  showNativeOpenDialog: mockState.showNativeOpenDialog,
  readGrantedFile: mockState.readGrantedFile,
  createModelClient: () => ({
    transcribeAudio: mockState.transcribeAudio,
    getCapabilities: vi.fn(),
    getModelConfig: vi.fn(),
    getDbProviderModels: vi.fn()
  }),
  createOnboardingClient: () => ({
    getState: vi.fn(),
    complete: vi.fn()
  }),
  createProviderCatalogClient: () => ({ listCatalogs: vi.fn() }),
  createProviderClient: () => ({ getProviderSummaries: vi.fn() }),
  createMcpClient: () => ({
    getMcpEnabled: vi.fn(),
    getMcpServers: vi.fn(),
    getMcpClients: vi.fn(),
    getAllToolDefinitions: vi.fn(),
    onConfigChanged: () => () => {},
    onServerStatusChanged: () => () => {}
  }),
  createPluginClient: () => ({ listPlugins: vi.fn() }),
  createSkillClient: () => ({ onSessionChanged: () => () => {} }),
  createToolClient: () => ({ getConfigurableAgentToolDefinitions: vi.fn() }),
  createProjectClient: () => ({
    getSnapshot: vi.fn(),
    pathExists: vi.fn(),
    selectDirectory: vi.fn(),
    openDirectory: vi.fn()
  })
}))

vi.mock('../../../apps/desktop-nsh/src/ui', () => ({
  tr: (key: string) => key,
  Badge: () => null,
  Icon: () => null,
  Spinner: () => null,
  Switch: () => null,
  pushToast: (toast: { title: string; description?: string; tone?: string }) => {
    mockState.toasts.push(toast)
  }
}))

vi.mock('../../../apps/desktop-nsh/src/features/cli/ToolInteractionBlocks', () => ({
  extractToolInteractionFields: () => ({}),
  isInteractionInterrupted: (input?: {
    interrupted?: boolean
    questionResolution?: string
    interactionStatus?: string
  }) =>
    Boolean(
      input?.interrupted ||
      input?.questionResolution === 'interrupted' ||
      input?.interactionStatus === 'interrupted'
    ),
  isStaleDimInteractionError: () => false
}))

vi.mock('../../../apps/desktop-nsh/src/features/mcp/McpAppView', () => ({
  extractMcpToolResult: () => undefined
}))

import {
  acpAuthChallenge,
  acpConfigError,
  acpConfigLoading,
  acpConfigOptions,
  acpDraftSessionId,
  acpSessionCommands,
  activateNewThreadPermissionMode,
  activeDisabledAgentTools,
  activeModelCapabilities,
  activeModelDefaultToolMode,
  activeSessionToolModeOverride,
  activeToolModeOverride,
  cancelAcpWarmup,
  draftDisabledAgentTools,
  draftToolModeOverride,
  ensureAcpComposerState,
  hydrateSessionDisabledAgentTools,
  hydrateSessionPermissionMode,
  hydrateSessionToolMode,
  permissionMode,
  resetDraftDisabledAgentTools,
  resetDraftPermissionModeOverride,
  resetDraftToolModeOverride,
  resolvedActiveToolMode,
  selectedModelId,
  selectedProviderId,
  sessionDisabledAgentToolsById,
  sessionPermissionModeById,
  sessionToolModeOverrideById,
  setActiveAgentToolGroupEnabled,
  setActiveDisabledAgentTools,
  setActivePermissionMode,
  setActiveToolMode,
  toggleActiveAgentTool,
  toolModeError,
  type PermissionModeOption
} from '../../../apps/desktop-nsh/src/stores/modelCatalogStore'
import {
  agents,
  defaultChatWorkspacePath,
  selectedAgentId,
  selectedProjectPath
} from '../../../apps/desktop-nsh/src/stores/projectStore'
import {
  activeSessionId,
  clearComposerDraft,
  composerDraftsByKey,
  consumeNewThreadDraftSession,
  discardNewThreadDraftSession,
  ensureNewThreadDraftSession,
  getComposerDraft,
  getMatchingNewThreadDraftSessionId,
  newThreadDraftSessionId,
  sessions,
  startNewThread,
  updateComposerDraft
} from '../../../apps/desktop-nsh/src/stores/sessionStore'
import { createVoiceInput } from '../../../apps/desktop-nsh/src/features/composer/voiceInput'
import {
  AGENT_TOOL_GROUP_ORDER,
  getAgentToolGroupLabel
} from '../../../apps/desktop-nsh/src/features/composer/ComposerToolsConfigSection'
import {
  activeMessages,
  isSubmittingNewTurn,
  loadSessionMessages,
  mapPersistedMessageRecord,
  mergeRestoredComposerDraft,
  messagesBySession,
  sendChatMessage,
  shouldRenderAssistantErrorFallback,
  streamingSessionIds
} from '../../../apps/desktop-nsh/src/stores/chatStreamStore'

function deferred<T = void>() {
  let resolve!: (value: T | PromiseLike<T>) => void
  let reject!: (reason?: unknown) => void
  const promise = new Promise<T>((res, rej) => {
    resolve = res
    reject = rej
  })
  return { promise, resolve, reject }
}

function makeSessionRef(offset: number, sessionId: string): UserMessageInlineItem {
  return {
    type: 'session',
    sessionId,
    title: `Ref ${sessionId}`,
    offset
  }
}

beforeEach(() => {
  vi.clearAllMocks()
  mockState.coreStatusValue.state = 'ready'
  mockState.coreStatusValue.error = null
  mockState.offlinePreviewValue.enabled = false
  mockState.toasts.length = 0

  mockState.sessionClient.activate.mockResolvedValue(undefined)
  mockState.sessionClient.deactivate.mockResolvedValue(undefined)
  mockState.sessionClient.createDraftSession.mockResolvedValue({ sessionId: 'draft-default-1' })
  mockState.sessionClient.discardDraftSession.mockResolvedValue({ discarded: false })
  mockState.sessionClient.listPendingInputs.mockResolvedValue({ items: [] })
  mockState.sessionClient.getAcpSessionConfigOptions.mockResolvedValue({ options: [] })
  mockState.sessionClient.getAcpSessionCommands.mockResolvedValue([])
  mockState.sessionClient.setPermissionMode.mockResolvedValue(undefined)
  mockState.sessionClient.setSessionToolMode.mockImplementation(
    async (sessionId: string, override: 'agent' | 'code' | 'minimal' | null) => ({
      id: sessionId,
      toolModeOverride: override
    })
  )
  mockState.sessionClient.getSessionDisabledAgentTools.mockResolvedValue([
    'html_render',
    'html_render_section',
    'schedule'
  ])
  mockState.sessionClient.updateSessionDisabledAgentTools.mockImplementation(
    async (_sessionId: string, disabledAgentTools: string[]) => disabledAgentTools
  )
  mockState.sessionClient.getLightweightByIds.mockResolvedValue([])
  mockState.sessionClient.getActive.mockResolvedValue({ session: null })
  mockState.chatClient.sendMessage.mockResolvedValue({ messageId: 'm-1' })

  agents.set([
    { id: 'deepchat', name: 'DeepChat', type: 'deepchat', enabled: true },
    { id: 'local-delay', name: 'DelayAgent', type: 'acp', enabled: true }
  ])
  selectedAgentId.set('deepchat')
  selectedProjectPath.set('/work')
  defaultChatWorkspacePath.set(null)
  selectedProviderId.set('minimax')
  selectedModelId.set('MiniMax-M3')

  sessions.set([])
  activeSessionId.set(null)
  consumeNewThreadDraftSession()
  messagesBySession.set({})
  streamingSessionIds.set({})
  composerDraftsByKey.set({})

  cancelAcpWarmup()
  resetDraftPermissionModeOverride()
  sessionPermissionModeById.set({})
  activateNewThreadPermissionMode()
  permissionMode.set('full_access')
  sessionToolModeOverrideById.set({})
  resetDraftToolModeOverride()
  activeSessionToolModeOverride.set(null)
  toolModeError.set(null)
  sessionDisabledAgentToolsById.set({})
  resetDraftDisabledAgentTools()
  activeModelCapabilities.set({
    loading: false,
    supportsReasoning: true,
    effortOptions: ['off', 'low', 'medium', 'high'],
    temperatureMode: 'editable',
    maxTokensLimit: 32768,
    contextLengthLimit: 128000,
    speechRecognition: false
  })
})

describe('Voice input ownership', () => {
  it('keeps the recorder mounted when file selection is attempted during capture', async () => {
    const voice = createVoiceInput(vi.fn())
    voice.setOpen(true)
    const id = voice.recordingId()!
    voice.setCapturing(id, true)
    expect(voice.fileDisabled()).toBe(true)
    await voice.pickFile()
    expect(mockState.showNativeOpenDialog).not.toHaveBeenCalled()
    expect(voice.recordingId()).toBe(id)
    voice.setCapturing(id, false)
    expect(voice.fileDisabled()).toBe(false)
    voice.setCapturing(id, true)
    voice.setOpen(false)
    voice.setOpen(true)
    voice.setCapturing(id, true)
    expect(voice.fileDisabled()).toBe(false)
  })

  it('blocks overlapping recordings and drops a delayed response after switching drafts', async () => {
    const reply = deferred<string>()
    mockState.transcribeAudio.mockReturnValueOnce(reply.promise)
    const insert = vi.fn()
    const voice = createVoiceInput(insert)
    activeSessionId.set('a')
    voice.setOpen(true)
    const id = voice.recordingId()!
    const pending = voice.transcribe(id, 'YQ==', 'audio/webm', 'voice.webm')
    await Promise.resolve()
    expect(mockState.transcribeAudio).toHaveBeenCalledWith(
      'minimax',
      'MiniMax-M3',
      'YQ==',
      'audio/webm',
      'voice.webm'
    )
    expect(voice.recordingId()).toBeNull()
    voice.setOpen(false)
    activeSessionId.set('b')
    voice.setOpen(true)
    expect(voice.recordingId()).toBeNull()
    await voice.transcribe(id, 'Yg==', 'audio/webm', 'voice.webm')
    expect(mockState.transcribeAudio).toHaveBeenCalledTimes(1)
    reply.resolve('private transcript')
    await pending
    expect(insert).not.toHaveBeenCalled()
    expect(voice.open()).toBe(true)
    mockState.transcribeAudio.mockResolvedValueOnce(' current draft ')
    await voice.transcribe(voice.recordingId()!, 'Yg==', 'audio/webm', 'voice.webm')
    expect(insert).toHaveBeenCalledExactlyOnceWith('current draft')
  })

  it('skips upload if the destination changes during file selection or reading', async () => {
    const insert = vi.fn()
    const voice = createVoiceInput(insert)
    for (const change of [
      () => selectedAgentId.set('another-agent'),
      () => selectedProviderId.set('another-provider'),
      () => selectedModelId.set('another-model'),
      () => activeSessionId.set('another-session')
    ]) {
      voice.setOpen(true)
      const file = deferred<string>()
      mockState.showNativeOpenDialog.mockResolvedValueOnce({ filePaths: ['/tmp/audio.wav'] })
      mockState.readGrantedFile.mockReturnValueOnce(file.promise)
      const pending = voice.pickFile()
      await Promise.resolve()
      change()
      file.resolve('YQ==')
      await pending
      voice.setOpen(false)
    }
    expect(mockState.readGrantedFile).toHaveBeenCalledTimes(4)
    expect(mockState.transcribeAudio).not.toHaveBeenCalled()
    expect(insert).not.toHaveBeenCalled()
  })
})

describe('R01: ACP first-turn send with and without warmed draft', () => {
  it('activates warmed ACP draft, syncs updated permissionMode, and calls chatClient.sendMessage instead of sessions.create', async () => {
    selectedAgentId.set('local-delay')
    permissionMode.set('full_access')
    mockState.sessionClient.ensureAcpDraftSession.mockResolvedValue({
      status: 'ready',
      session: { id: 'acp-draft-1', agentId: 'local-delay', projectDir: '/work' }
    })
    mockState.sessionClient.getAcpSessionConfigOptions.mockResolvedValue({
      options: [
        {
          id: 'model',
          label: 'Model',
          type: 'select',
          currentValue: 'check-model',
          options: [{ value: 'check-model', label: 'QA Echo' }]
        }
      ]
    })

    await ensureAcpComposerState({
      agentId: 'local-delay',
      projectDir: '/work',
      sessionId: null
    })
    expect(acpDraftSessionId()).toBe('acp-draft-1')
    expect(acpConfigOptions()).toHaveLength(1)

    // User changes permission mode on NewThread after warmup
    await setActivePermissionMode('default', null)

    const ok = await sendChatMessage('What is 2+2?')
    expect(ok).toBe(true)
    expect(mockState.sessionClient.create).not.toHaveBeenCalled()
    expect(mockState.sessionClient.setPermissionMode).toHaveBeenCalledWith('acp-draft-1', 'default')
    expect(mockState.sessionClient.activate).toHaveBeenCalledWith('acp-draft-1')
    expect(mockState.chatClient.sendMessage).toHaveBeenCalledWith('acp-draft-1', {
      text: 'What is 2+2?',
      files: undefined,
      inlineItems: undefined
    })
    // A08: promoted ACP draft must NEVER be discarded after sendMessage accepts; only clear local ref.
    expect(mockState.sessionClient.discardDraftSession).not.toHaveBeenCalled()
    expect(activeSessionId()).toBe('acp-draft-1')
    expect(acpDraftSessionId()).toBeNull()
    expect(acpConfigOptions()).toHaveLength(1)
    expect(sessions().some((s) => s.id === 'acp-draft-1')).toBe(true)
    expect(sessionPermissionModeById()['acp-draft-1']).toBe('default')
  })

  it('creates ACP session without draftSessionId when no warmed draft exists yet', async () => {
    selectedAgentId.set('local-delay')
    mockState.sessionClient.create.mockResolvedValue({
      session: {
        id: 'acp-created-1',
        title: 'Hello ACP',
        agentId: 'local-delay',
        projectDir: '/work',
        providerId: 'acp',
        modelId: 'local-delay',
        isPinned: false,
        updatedAt: Date.now()
      }
    })

    const ok = await sendChatMessage('Hello ACP')
    expect(ok).toBe(true)
    expect(mockState.sessionClient.create).toHaveBeenCalledTimes(1)
    const createArg = mockState.sessionClient.create.mock.calls[0][0]
    expect(createArg.draftSessionId).toBeUndefined()
    expect(createArg.agentId).toBe('local-delay')
    expect(createArg.providerId).toBe('acp')
    expect(createArg.modelId).toBe('local-delay')
    expect(createArg.projectDir).toBe('/work')
    expect(activeSessionId()).toBe('acp-created-1')
  })

  it('surfaces error block and skips discardDraftSession when promoted ACP sendMessage fails', async () => {
    selectedAgentId.set('local-delay')
    mockState.sessionClient.ensureAcpDraftSession.mockResolvedValue({
      status: 'ready',
      session: { id: 'acp-draft-fail', agentId: 'local-delay', projectDir: '/work' }
    })
    await ensureAcpComposerState({
      agentId: 'local-delay',
      projectDir: '/work',
      sessionId: null
    })

    mockState.chatClient.sendMessage.mockRejectedValueOnce(new Error('ACP request refused'))

    const ok = await sendChatMessage('Trigger refusal')
    expect(ok).toBe(false)
    expect(mockState.sessionClient.discardDraftSession).not.toHaveBeenCalled()
    const msgs = messagesBySession()['acp-draft-fail'] ?? []
    const assistant = msgs.find((m) => m.role === 'assistant')
    expect(assistant?.status).toBe('error')
    expect(assistant?.isStreaming).toBe(false)
    expect(assistant?.blocks.some((b) => b.type === 'error' && b.content.includes('refused'))).toBe(
      true
    )
  })
})

describe('R20: In-flight ACP warmup cancellation and DeepChat first-turn isolation', () => {
  it('ignores late ACP warmup completion after cancelAcpWarmup and switching back to DeepChat', async () => {
    selectedAgentId.set('local-delay')
    const draftGate = deferred<{
      status: 'ready'
      session: { id: string }
    }>()
    mockState.sessionClient.ensureAcpDraftSession.mockReturnValue(draftGate.promise)

    const warmup = ensureAcpComposerState({
      agentId: 'local-delay',
      projectDir: '/work',
      sessionId: null
    })
    expect(acpConfigLoading()).toBe(true)

    // User switches back to DeepChat while warmup is still in flight
    selectedAgentId.set('deepchat')
    cancelAcpWarmup()
    expect(acpConfigLoading()).toBe(false)

    // Delayed ACP draft finally resolves
    draftGate.resolve({ status: 'ready', session: { id: 'stale-acp-draft' } })
    await warmup

    expect(acpDraftSessionId()).toBeNull()
    expect(acpConfigOptions()).toEqual([])
    expect(acpSessionCommands()).toEqual([])
    expect(acpConfigError()).toBeNull()
    expect(acpAuthChallenge()).toBeNull()
    expect(mockState.sessionClient.getAcpSessionConfigOptions).not.toHaveBeenCalled()

    // Normal DeepChat first turn succeeds without draftSessionId
    mockState.sessionClient.create.mockResolvedValue({
      session: {
        id: 'deepchat-1',
        title: 'Normal M3 turn',
        agentId: 'deepchat',
        projectDir: '/work',
        providerId: 'minimax',
        modelId: 'MiniMax-M3',
        isPinned: false,
        updatedAt: Date.now()
      }
    })
    const ok = await sendChatMessage('Normal M3 turn')
    expect(ok).toBe(true)
    expect(mockState.sessionClient.create).toHaveBeenCalledTimes(1)
    expect(mockState.sessionClient.create.mock.calls[0][0].draftSessionId).toBeUndefined()
    expect(mockState.sessionClient.create.mock.calls[0][0].agentId).toBe('deepchat')
  })

  it('guards against late warmup resolution even if selectedAgent changed without cancelAcpWarmup', async () => {
    selectedAgentId.set('local-delay')
    const draftGate = deferred<{ status: 'ready'; session: { id: string } }>()
    mockState.sessionClient.ensureAcpDraftSession.mockReturnValue(draftGate.promise)

    const warmup = ensureAcpComposerState({
      agentId: 'local-delay',
      projectDir: '/work',
      sessionId: null
    })

    // Switch agent without calling cancelAcpWarmup
    selectedAgentId.set('deepchat')
    draftGate.resolve({ status: 'ready', session: { id: 'stale-acp-draft-2' } })
    await warmup

    expect(acpDraftSessionId()).toBeNull()
    expect(acpConfigOptions()).toEqual([])
    expect(acpConfigLoading()).toBe(false)
  })
})

describe('R03: Rapid double submit on NewThread creates at most one session', () => {
  it('blocks concurrent NewThread submit while sessions.create is in flight', async () => {
    const createGate = deferred<{
      session: {
        id: string
        title: string
        agentId: string
        projectDir: string
        providerId: string
        modelId: string
        isPinned: boolean
        updatedAt: number
      }
    }>()
    mockState.sessionClient.create.mockReturnValue(createGate.promise)

    const first = sendChatMessage('Respond only with PINE-221. No tools.')
    expect(isSubmittingNewTurn()).toBe(true)

    // Second click 140ms later while create is still pending
    const second = sendChatMessage('Respond only with PINE-221. No tools.')
    expect(await second).toBe(false)
    expect(mockState.sessionClient.create).toHaveBeenCalledTimes(1)

    createGate.resolve({
      session: {
        id: 'sess-pine-1',
        title: 'Respond only with PINE-221. No tools.',
        agentId: 'deepchat',
        projectDir: '/work',
        providerId: 'minimax',
        modelId: 'MiniMax-M3',
        isPinned: false,
        updatedAt: Date.now()
      }
    })
    expect(await first).toBe(true)
    expect(isSubmittingNewTurn()).toBe(false)
    expect(sessions()).toHaveLength(1)
    expect(
      (messagesBySession()['sess-pine-1'] ?? []).filter((m) => m.role === 'user')
    ).toHaveLength(1)
  })

  it('releases lock and preserves draft on NewThread creation failure so user can retry', async () => {
    updateComposerDraft(
      null,
      () => ({
        text: 'Retryable prompt',
        attachments: [],
        inlineItems: [makeSessionRef(0, 'prev-s')]
      }),
      'deepchat'
    )
    mockState.sessionClient.create.mockRejectedValueOnce(new Error('Network down'))

    const failed = await sendChatMessage('Retryable prompt', [], [makeSessionRef(0, 'prev-s')])
    expect(failed).toBe(false)
    expect(isSubmittingNewTurn()).toBe(false)
    expect(activeSessionId()).toBeNull()
    expect(getComposerDraft(null, 'deepchat').text).toBe('Retryable prompt')
    expect(getComposerDraft(null, 'deepchat').inlineItems).toHaveLength(1)

    mockState.sessionClient.create.mockResolvedValueOnce({
      session: {
        id: 'sess-retry-ok',
        title: 'Retryable prompt',
        agentId: 'deepchat',
        projectDir: '/work',
        providerId: 'minimax',
        modelId: 'MiniMax-M3',
        isPinned: false,
        updatedAt: Date.now()
      }
    })
    const retried = await sendChatMessage('Retryable prompt', [], [makeSessionRef(0, 'prev-s')])
    expect(retried).toBe(true)
    expect(activeSessionId()).toBe('sess-retry-ok')
    expect(getComposerDraft(null, 'deepchat').text).toBe('')
  })
})

describe('R04 & R08: Permission mode write/hydrate concurrency', () => {
  it.each([
    {
      name: 'fail + succeed',
      outcomes: [false, true] as const,
      expectedReturns: [false, true],
      expectedMode: 'full_access' as PermissionModeOption
    },
    {
      name: 'succeed + fail',
      outcomes: [true, false] as const,
      expectedReturns: [true, false],
      expectedMode: 'auto_approve' as PermissionModeOption
    },
    {
      name: 'fail + fail',
      outcomes: [false, false] as const,
      expectedReturns: [false, false],
      expectedMode: 'default' as PermissionModeOption
    },
    {
      name: 'succeed + succeed',
      outcomes: [true, true] as const,
      expectedReturns: [true, true],
      expectedMode: 'full_access' as PermissionModeOption
    }
  ])(
    'R04 ($name): keeps persisted, cache, and UI aligned',
    async ({ outcomes, expectedReturns, expectedMode }) => {
      const sid = `sess-r04-${outcomes.join('-')}`
      let persisted: PermissionModeOption = 'default'
      permissionMode.set('default')

      let callIndex = 0
      mockState.sessionClient.setPermissionMode.mockImplementation(
        async (_id: string, nextMode: PermissionModeOption) => {
          const shouldSucceed = outcomes[callIndex++]
          await Promise.resolve()
          if (!shouldSucceed) {
            throw new Error(`write failed for ${nextMode}`)
          }
          persisted = nextMode
        }
      )

      const results = await Promise.all([
        setActivePermissionMode('auto_approve', sid),
        setActivePermissionMode('full_access', sid)
      ])

      expect(results).toEqual(expectedReturns)
      expect(persisted).toBe(expectedMode)
      expect(sessionPermissionModeById()[sid]).toBe(expectedMode)
      expect(permissionMode()).toBe(expectedMode)
    }
  )

  it('R08 (read-then-write): ignores stale hydrate that resolves after a newer write', async () => {
    const sid = 'sess-r08-rw'
    let persisted: PermissionModeOption = 'full_access'
    const oldRead = deferred<PermissionModeOption>()

    mockState.sessionClient.getPermissionMode.mockReturnValueOnce(oldRead.promise)
    mockState.sessionClient.setPermissionMode.mockImplementation(
      async (_id: string, nextMode: PermissionModeOption) => {
        persisted = nextMode
      }
    )

    const readPromise = hydrateSessionPermissionMode(sid)
    const ok = await setActivePermissionMode('default', sid)
    expect(ok).toBe(true)

    oldRead.resolve('full_access')
    await readPromise

    expect(persisted).toBe('default')
    expect(sessionPermissionModeById()[sid]).toBe('default')
    expect(permissionMode()).toBe('default')
  })

  it('R08 (write-then-read): hydrate waits for in-flight write and never reverts saved mode', async () => {
    const sid = 'sess-r08-wr'
    let persisted: PermissionModeOption = 'full_access'
    const writeGate = deferred<void>()

    mockState.sessionClient.setPermissionMode.mockImplementation(
      async (_id: string, nextMode: PermissionModeOption) => {
        await writeGate.promise
        persisted = nextMode
      }
    )
    mockState.sessionClient.getPermissionMode.mockImplementation(async () => persisted)

    const writePromise = setActivePermissionMode('default', sid)
    const hydratePromise = hydrateSessionPermissionMode(sid)

    writeGate.resolve()
    await Promise.all([writePromise, hydratePromise])

    expect(persisted).toBe('default')
    expect(sessionPermissionModeById()[sid]).toBe('default')
    expect(permissionMode()).toBe('default')
  })

  it('R08 (session switch & cache reactivation): stale read on A never poisons A cache after switching to B and back', async () => {
    const oldReadA = deferred<PermissionModeOption>()
    let persistedA: PermissionModeOption = 'full_access'
    const persistedB: PermissionModeOption = 'auto_approve'

    mockState.sessionClient.getPermissionMode.mockImplementation(async (id: string) => {
      if (id === 'A') return await oldReadA.promise
      return persistedB
    })
    mockState.sessionClient.setPermissionMode.mockImplementation(
      async (id: string, nextMode: PermissionModeOption) => {
        if (id === 'A') persistedA = nextMode
      }
    )

    const readA = hydrateSessionPermissionMode('A')
    await setActivePermissionMode('default', 'A')
    await hydrateSessionPermissionMode('B')
    expect(permissionMode()).toBe('auto_approve')

    oldReadA.resolve('full_access')
    await readA

    expect(persistedA).toBe('default')
    expect(sessionPermissionModeById().A).toBe('default')
    expect(permissionMode()).toBe('auto_approve')

    // Re-activating A uses cached 'default' immediately and fetches 'default'
    mockState.sessionClient.getPermissionMode.mockImplementation(async () => persistedA)
    await hydrateSessionPermissionMode('A')
    expect(permissionMode()).toBe('default')
    expect(sessionPermissionModeById().A).toBe('default')
  })
})

describe('R05: Failed queue restore shifts new draft inlineItems offsets accurately', () => {
  it('shifts new draft inlineItems by prefix length + newline in the exact R05 scenario', () => {
    const merged = mergeRestoredComposerDraft(
      { text: 'Old', attachments: [], inlineItems: [makeSessionRef(2, 's-old')] },
      { text: 'New', attachments: [], inlineItems: [makeSessionRef(1, 's-new')] }
    )
    expect(merged.text).toBe('Old\nNew')
    expect(merged.inlineItems.map((i) => i.offset)).toEqual([2, 5])
  })

  it('handles CJK, multiline text, and inlineItems on old only / new only / both / empty text', () => {
    const cjk = mergeRestoredComposerDraft(
      { text: '第一行\n第二行', attachments: [], inlineItems: [makeSessionRef(4, 's1')] },
      { text: '中文\n草稿', attachments: [], inlineItems: [makeSessionRef(3, 's2')] }
    )
    expect(cjk.text).toBe('第一行\n第二行\n中文\n草稿')
    expect(cjk.inlineItems.map((i) => i.offset)).toEqual([4, 11])
    expect(cjk.text[4]).toBe('第')
    expect(cjk.text[11]).toBe('草')

    const oldOnly = mergeRestoredComposerDraft(
      { text: 'Old', attachments: [], inlineItems: [makeSessionRef(2, 's1')] },
      { text: 'New', attachments: [], inlineItems: [] }
    )
    expect(oldOnly.inlineItems.map((i) => i.offset)).toEqual([2])

    const newOnly = mergeRestoredComposerDraft(
      { text: 'Old', attachments: [], inlineItems: [] },
      { text: 'New', attachments: [], inlineItems: [makeSessionRef(1, 's2')] }
    )
    expect(newOnly.inlineItems.map((i) => i.offset)).toEqual([5])

    const pureText = mergeRestoredComposerDraft(
      { text: 'Old', attachments: [], inlineItems: [] },
      { text: 'New', attachments: [], inlineItems: [] }
    )
    expect(pureText.text).toBe('Old\nNew')
    expect(pureText.inlineItems).toEqual([])

    const emptyRestoredText = mergeRestoredComposerDraft(
      { text: '', attachments: [], inlineItems: [makeSessionRef(0, 's1')] },
      { text: 'New', attachments: [], inlineItems: [makeSessionRef(1, 's2')] }
    )
    expect(emptyRestoredText.text).toBe('New')
    expect(emptyRestoredText.inlineItems.map((i) => i.offset)).toEqual([0, 1])

    const emptyPrevWithInline = mergeRestoredComposerDraft(
      { text: 'Old', attachments: [], inlineItems: [] },
      { text: '', attachments: [], inlineItems: [makeSessionRef(0, 's2')] }
    )
    expect(emptyPrevWithInline.text).toBe('Old')
    expect(emptyPrevWithInline.inlineItems.map((i) => i.offset)).toEqual([3])
  })

  it('restores failed queue text and references across a move without reselecting old skills', async () => {
    const sid = 'sess-r05'
    sessions.set([
      {
        id: sid,
        title: 'Streaming',
        agentId: 'deepchat',
        projectDir: '/work',
        providerId: 'minimax',
        modelId: 'MiniMax-M3',
        isPinned: false,
        updatedAt: Date.now(),
        status: 'generating',
        isGenerating: true
      }
    ])
    activeSessionId.set(sid)
    streamingSessionIds.set({ [sid]: true })

    const queueGate = deferred<never>()
    mockState.sessionClient.queuePendingInput.mockReturnValue(queueGate.promise)

    const sendPromise = sendChatMessage(
      'Old',
      [],
      [{ type: 'skill', skillName: 'notes', offset: 0 }, makeSessionRef(2, 's-old')]
    )
    await Promise.resolve()
    expect(mockState.sessionClient.queuePendingInput).toHaveBeenCalledTimes(1)

    expect(mockState.sessionClient.queuePendingInput).toHaveBeenCalledWith(
      sid,
      expect.objectContaining({ skillProjectDir: '/work' })
    )
    sessions.update((list) => list.map((s) => ({ ...s, projectDir: '/other' })))
    updateComposerDraft(
      sid,
      () => ({
        text: 'New',
        attachments: [],
        inlineItems: [{ type: 'skill', skillName: 'fresh', offset: 0 }, makeSessionRef(1, 's-new')]
      }),
      'deepchat'
    )

    queueGate.reject(new Error('Queue rejected'))
    expect(await sendPromise).toBe(false)

    const restored = getComposerDraft(sid, 'deepchat')
    expect(restored.text).toBe('Old\nNew')
    expect(restored.inlineItems.map((i) => i.offset)).toEqual([2, 4, 5])
    expect(restored.inlineItems[1]).toMatchObject({ type: 'skill', skillName: 'fresh' })
    sessions.update((list) => list.map((s) => ({ ...s, projectDir: '/third' })))
    expect(getComposerDraft(sid).inlineItems.map((i) => i.offset)).toEqual([2, 5])
    clearComposerDraft(sid, 'deepchat')
  })
})

describe('R07: Interrupted assistant error messages without explicit error block', () => {
  it('Sample 1: activity-only error record settles lingering loading blocks and triggers fallback notice', () => {
    const mapped = mapPersistedMessageRecord(
      {
        id: 'a-1',
        role: 'assistant',
        status: 'error',
        createdAt: 1000,
        content: JSON.stringify([
          { type: 'reasoning_content', content: 'Thinking...', status: 'loading' },
          {
            type: 'tool_call',
            status: 'loading',
            tool_call: { id: 'tc-1', name: 'read_file', params: '{"path":"a.ts"}' }
          },
          {
            type: 'tool_call',
            status: 'success',
            tool_call: {
              id: 'tc-2',
              name: 'list_dir',
              params: '{}',
              response: 'ok'
            }
          }
        ])
      },
      'sess-r07'
    )

    expect(mapped.status).toBe('error')
    expect(mapped.isStreaming).toBe(false)
    expect(mapped.blocks[0].status).toBe('success')
    expect(mapped.blocks[1].status).toBe('error')
    expect(mapped.blocks[2].status).toBe('success')
    expect(shouldRenderAssistantErrorFallback(mapped)).toBe(true)
  })

  it('Sample 2: partial content with status=error and no error block triggers fallback notice', () => {
    const mapped = mapPersistedMessageRecord(
      {
        id: 'a-2',
        role: 'assistant',
        status: 'error',
        createdAt: 2000,
        content: JSON.stringify([
          { type: 'reasoning_content', content: 'Plan', status: 'success' },
          { type: 'content', content: 'Partial answer...', status: 'loading' }
        ])
      },
      'sess-r07'
    )

    expect(mapped.status).toBe('error')
    expect(mapped.isStreaming).toBe(false)
    expect(mapped.blocks[1].status).toBe('success')
    expect(shouldRenderAssistantErrorFallback(mapped)).toBe(true)
  })

  it('Sample 3: message that already contains an error or guard_stop block never duplicates error', () => {
    const withError = mapPersistedMessageRecord(
      {
        id: 'a-3',
        role: 'assistant',
        status: 'error',
        createdAt: 3000,
        content: JSON.stringify([
          { type: 'reasoning_content', content: 'Plan', status: 'success' },
          { type: 'error', content: 'common.error.sessionInterrupted', status: 'error' }
        ])
      },
      'sess-r07'
    )
    expect(shouldRenderAssistantErrorFallback(withError)).toBe(false)

    const withGuardStop = mapPersistedMessageRecord(
      {
        id: 'a-3b',
        role: 'assistant',
        status: 'error',
        createdAt: 3001,
        content: JSON.stringify([{ type: 'guard_stop', content: 'Stopped', status: 'error' }])
      },
      'sess-r07'
    )
    expect(shouldRenderAssistantErrorFallback(withGuardStop)).toBe(false)
  })

  it('keeps empty-block error messages visible in activeMessages and ignores sent/streaming messages', () => {
    const emptyErr = mapPersistedMessageRecord(
      {
        id: 'a-empty-err',
        role: 'assistant',
        status: 'error',
        createdAt: 4000,
        content: JSON.stringify([])
      },
      'sess-r07'
    )
    const sentMsg = mapPersistedMessageRecord(
      {
        id: 'a-sent',
        role: 'assistant',
        status: 'sent',
        createdAt: 5000,
        content: JSON.stringify([{ type: 'content', content: 'OK', status: 'success' }])
      },
      'sess-r07'
    )
    const pendingMsg = mapPersistedMessageRecord(
      {
        id: 'a-pending',
        role: 'assistant',
        status: 'pending',
        createdAt: 6000,
        content: JSON.stringify([])
      },
      'sess-r07'
    )

    activeSessionId.set('sess-r07')
    messagesBySession.set({ 'sess-r07': [emptyErr, sentMsg, pendingMsg] })

    expect(activeMessages().map((m) => m.id)).toContain('a-empty-err')
    expect(shouldRenderAssistantErrorFallback(emptyErr)).toBe(true)
    expect(shouldRenderAssistantErrorFallback(sentMsg)).toBe(false)
    expect(shouldRenderAssistantErrorFallback(pendingMsg)).toBe(false)
  })
})

describe('S01: NewThread submission preserves post-snapshot input and clears cleanly on normal submit', () => {
  it('retains extra text appended during slow session creation instead of wiping the whole draft', async () => {
    const createGate = deferred<{ session: { id: string; title: string; agentId: string } }>()
    mockState.sessionClient.create.mockReturnValue(createGate.promise)

    updateComposerDraft(
      null,
      () => ({
        text: 'Reply only PINE-292. No tools.',
        attachments: [],
        inlineItems: []
      }),
      'deepchat'
    )

    const sendPromise = sendChatMessage('Reply only PINE-292. No tools.', [], [])
    expect(isSubmittingNewTurn()).toBe(true)

    // Simulate extra text appended while sessions.create is still pending
    updateComposerDraft(null, (prev) => ({ ...prev, text: `${prev.text} UNSENT-921` }), 'deepchat')

    createGate.resolve({
      session: { id: 'sess-s01', title: 'PINE-292', agentId: 'deepchat' }
    })
    expect(await sendPromise).toBe(true)
    expect(isSubmittingNewTurn()).toBe(false)

    // Sent message contains only the original snapshot; appended tail stays in the new-thread draft
    expect(mockState.sessionClient.create).toHaveBeenCalledWith(
      expect.objectContaining({ message: 'Reply only PINE-292. No tools.' })
    )
    expect(getComposerDraft(null, 'deepchat').text).toBe('UNSENT-921')
    clearComposerDraft(null, 'deepchat')
  })

  it('clears the new-thread draft cleanly when nothing was appended after submit', async () => {
    mockState.sessionClient.create.mockResolvedValue({
      session: { id: 'sess-s01-clean', title: 'Clean', agentId: 'deepchat' }
    })

    updateComposerDraft(
      null,
      () => ({ text: 'Normal message', attachments: [], inlineItems: [] }),
      'deepchat'
    )

    expect(await sendChatMessage('Normal message', [], [])).toBe(true)
    expect(getComposerDraft(null, 'deepchat').text).toBe('')
  })
})

describe('T07 & T08: NewThread and session disabledAgentTools and toolModeOverride', () => {
  it('passes NewThread disabledAgentTools and toolModeOverride to sessions.create and resets drafts after creation', async () => {
    expect(draftDisabledAgentTools()).toEqual(['html_render', 'html_render_section', 'schedule'])
    expect(draftToolModeOverride()).toBeNull()
    expect(activeModelDefaultToolMode()).toBe('agent')
    expect(resolvedActiveToolMode()).toBe('agent')

    // Enable default-disabled html_render and disable default-enabled web_search
    await toggleActiveAgentTool('html_render', null)
    await toggleActiveAgentTool('web_search', null)
    await setActiveToolMode('code', null)

    expect(draftDisabledAgentTools()).toEqual(['html_render_section', 'schedule', 'web_search'])
    expect(activeDisabledAgentTools()).toEqual(['html_render_section', 'schedule', 'web_search'])
    expect(draftToolModeOverride()).toBe('code')
    expect(resolvedActiveToolMode()).toBe('code')

    mockState.sessionClient.create.mockResolvedValueOnce({
      session: {
        id: 'sess-t07-t08',
        title: 'Configured turn',
        agentId: 'deepchat',
        projectDir: '/work',
        providerId: 'minimax',
        modelId: 'MiniMax-M3',
        toolModeOverride: 'code',
        isPinned: false,
        updatedAt: Date.now()
      }
    })

    expect(await sendChatMessage('Configured turn')).toBe(true)
    expect(mockState.sessionClient.create).toHaveBeenCalledWith(
      expect.objectContaining({
        disabledAgentTools: ['html_render_section', 'schedule', 'web_search'],
        toolModeOverride: 'code'
      })
    )

    // Created session retains chosen values immediately
    expect(activeSessionId()).toBe('sess-t07-t08')
    expect(sessionDisabledAgentToolsById()['sess-t07-t08']).toEqual([
      'html_render_section',
      'schedule',
      'web_search'
    ])
    expect(sessionToolModeOverrideById()['sess-t07-t08']).toBe('code')
    expect(activeToolModeOverride()).toBe('code')

    // NewThread draft resets cleanly to defaults
    expect(draftDisabledAgentTools()).toEqual(['html_render', 'html_render_section', 'schedule'])
    expect(draftToolModeOverride()).toBeNull()
  })

  it('supports NewThread group toggle and model default toolMode resolution', async () => {
    activeModelCapabilities.update((prev) => ({ ...prev, defaultToolMode: 'minimal' }))
    expect(activeModelDefaultToolMode()).toBe('minimal')
    expect(resolvedActiveToolMode()).toBe('minimal')

    await setActiveToolMode('code', null)
    expect(resolvedActiveToolMode()).toBe('code')
    await setActiveToolMode(null, null)
    expect(draftToolModeOverride()).toBeNull()
    expect(resolvedActiveToolMode()).toBe('minimal')

    // Enable whole html_render group, then disable it again
    await setActiveAgentToolGroupEnabled(['html_render', 'html_render_section'], true, null)
    expect(draftDisabledAgentTools()).toEqual(['schedule'])
    await setActiveAgentToolGroupEnabled(['html_render', 'html_render_section'], false, null)
    expect(draftDisabledAgentTools()).toEqual(['html_render', 'html_render_section', 'schedule'])
  })

  it('persists existing session setActiveToolMode and rolls back cleanly on failure', async () => {
    const sid = 'sess-tool-mode'
    activeSessionId.set(sid)

    expect(await setActiveToolMode('code', sid)).toBe(true)
    expect(mockState.sessionClient.setSessionToolMode).toHaveBeenCalledWith(sid, 'code')
    expect(sessionToolModeOverrideById()[sid]).toBe('code')
    expect(activeSessionToolModeOverride()).toBe('code')
    expect(activeToolModeOverride()).toBe('code')

    mockState.sessionClient.setSessionToolMode.mockRejectedValueOnce(new Error('session busy'))
    expect(await setActiveToolMode('minimal', sid)).toBe(false)
    expect(sessionToolModeOverrideById()[sid]).toBe('code')
    expect(activeSessionToolModeOverride()).toBe('code')
    expect(toolModeError()).toBe('chat.input.toolMode.updateFailed')
    expect(mockState.toasts.some((toast) => toast.tone === 'error')).toBe(true)

    // Reverting to model default succeeds and clears error
    expect(await setActiveToolMode(null, sid)).toBe(true)
    expect(mockState.sessionClient.setSessionToolMode).toHaveBeenLastCalledWith(sid, null)
    expect(sessionToolModeOverrideById()[sid]).toBeNull()
    expect(toolModeError()).toBeNull()
  })

  it('hydrates existing session toolModeOverride and disabledAgentTools and ignores stale restore after newer write', async () => {
    const sid = 'sess-hydrate-tools'
    sessions.set([
      {
        id: sid,
        title: 'Existing',
        agentId: 'deepchat',
        projectDir: '/work',
        providerId: 'minimax',
        modelId: 'MiniMax-M3',
        isPinned: false,
        updatedAt: Date.now(),
        status: 'idle'
      }
    ])
    activeSessionId.set(sid)

    const restoreGate = deferred<{
      session: {
        providerId: string
        modelId: string
        status: string
        toolModeOverride: 'agent'
      }
      messages: []
      nextCursor: null
      hasMore: false
    }>()
    mockState.sessionClient.restore.mockReturnValueOnce(restoreGate.promise)
    mockState.sessionClient.getSessionGenerationSettings.mockResolvedValueOnce(null)
    mockState.sessionClient.getPermissionMode.mockResolvedValueOnce('full_access')
    mockState.sessionClient.getSessionDisabledAgentTools.mockResolvedValueOnce([
      'cronjob',
      'html_render'
    ])

    const loadPromise = loadSessionMessages(sid)
    // Newer user write finishes before restore resolves
    expect(await setActiveToolMode('code', sid)).toBe(true)

    restoreGate.resolve({
      session: {
        providerId: 'minimax',
        modelId: 'MiniMax-M3',
        status: 'idle',
        toolModeOverride: 'agent'
      },
      messages: [],
      nextCursor: null,
      hasMore: false
    })
    await loadPromise
    await Promise.resolve()

    // Stale restore must not overwrite newer toolModeOverride write
    expect(sessionToolModeOverrideById()[sid]).toBe('code')
    // Disabled agent tools hydrate and normalize legacy 'cronjob' -> 'schedule'
    expect(sessionDisabledAgentToolsById()[sid]).toEqual(['html_render', 'schedule'])

    // Direct hydrateSessionToolMode reads lightweight session record when no write raced
    const sid2 = 'sess-hydrate-lightweight'
    mockState.sessionClient.getLightweightByIds.mockResolvedValueOnce([
      { id: sid2, toolModeOverride: 'minimal' }
    ])
    await hydrateSessionToolMode(sid2)
    expect(sessionToolModeOverrideById()[sid2]).toBe('minimal')
  })

  it('persists existing session setActiveDisabledAgentTools and rolls back on failure', async () => {
    const sid = 'sess-disabled-tools'
    activeSessionId.set(sid)
    mockState.sessionClient.getSessionDisabledAgentTools.mockResolvedValueOnce([
      'html_render',
      'html_render_section',
      'schedule'
    ])
    expect(await hydrateSessionDisabledAgentTools(sid)).toEqual([
      'html_render',
      'html_render_section',
      'schedule'
    ])

    // Enable html_render
    expect(await toggleActiveAgentTool('html_render', sid)).toBe(true)
    expect(mockState.sessionClient.updateSessionDisabledAgentTools).toHaveBeenCalledWith(sid, [
      'html_render_section',
      'schedule'
    ])
    expect(activeDisabledAgentTools()).toEqual(['html_render_section', 'schedule'])

    // Failed write rolls back to last confirmed state
    mockState.sessionClient.updateSessionDisabledAgentTools.mockRejectedValueOnce(
      new Error('db locked')
    )
    expect(
      await setActiveDisabledAgentTools(['exec', 'html_render_section', 'schedule'], sid)
    ).toBe(false)
    expect(sessionDisabledAgentToolsById()[sid]).toEqual(['html_render_section', 'schedule'])
    expect(mockState.toasts.some((toast) => toast.description?.includes('db locked'))).toBe(true)
  })
})

describe('U03: NewThread draft browser session promotion and blank-draft isolation', () => {
  it('deduplicates concurrent createDraftSession calls, promotes via draftSessionId, and starts next draft clean', async () => {
    const draftGate = deferred<{ sessionId: string }>()
    mockState.sessionClient.createDraftSession.mockReturnValueOnce(draftGate.promise)

    const p1 = ensureNewThreadDraftSession('deepchat', '/work')
    const p2 = ensureNewThreadDraftSession('deepchat', '/work')
    expect(mockState.sessionClient.createDraftSession).toHaveBeenCalledTimes(1)

    draftGate.resolve({ sessionId: 'draft-browser-1' })
    expect(await Promise.all([p1, p2])).toEqual(['draft-browser-1', 'draft-browser-1'])
    expect(newThreadDraftSessionId()).toBe('draft-browser-1')
    expect(getMatchingNewThreadDraftSessionId('deepchat')).toBe('draft-browser-1')

    mockState.sessionClient.create.mockResolvedValueOnce({
      session: {
        id: 'draft-browser-1',
        title: 'Reply only with QA-rotate',
        agentId: 'deepchat',
        projectDir: '/work',
        providerId: 'minimax',
        modelId: 'MiniMax-M3',
        isPinned: false,
        updatedAt: Date.now()
      }
    })

    const sent = await sendChatMessage('Reply only with QA-rotate')
    expect(sent).toBe(true)
    expect(mockState.sessionClient.create).toHaveBeenCalledWith(
      expect.objectContaining({
        agentId: 'deepchat',
        draftSessionId: 'draft-browser-1',
        message: 'Reply only with QA-rotate'
      })
    )
    // Promoted without discarding the session
    expect(activeSessionId()).toBe('draft-browser-1')
    expect(newThreadDraftSessionId()).toBeNull()
    expect(mockState.sessionClient.discardDraftSession).not.toHaveBeenCalled()

    // Opening a fresh blank draft starts clean with no leftover draft session ID
    startNewThread()
    expect(activeSessionId()).toBeNull()
    expect(newThreadDraftSessionId()).toBeNull()
    expect(getMatchingNewThreadDraftSessionId('deepchat')).toBeNull()
  })

  it('discards unsubmitted draft on startNewThread and serializes discard before creating the next draft', async () => {
    mockState.sessionClient.createDraftSession
      .mockResolvedValueOnce({ sessionId: 'draft-old' })
      .mockResolvedValueOnce({ sessionId: 'draft-fresh' })
    const discardGate = deferred<{ discarded: boolean }>()
    mockState.sessionClient.discardDraftSession.mockReturnValueOnce(discardGate.promise)

    expect(await ensureNewThreadDraftSession('deepchat', '/work')).toBe('draft-old')
    expect(newThreadDraftSessionId()).toBe('draft-old')

    startNewThread()
    expect(newThreadDraftSessionId()).toBeNull()
    expect(mockState.sessionClient.discardDraftSession).toHaveBeenCalledWith('draft-old')

    // Requesting a new draft while discard is still in flight waits for discard to finish first
    const nextDraftPromise = ensureNewThreadDraftSession('deepchat', '/work')
    await Promise.resolve()
    expect(mockState.sessionClient.createDraftSession).toHaveBeenCalledTimes(1)

    discardGate.resolve({ discarded: true })
    expect(await nextDraftPromise).toBe('draft-fresh')
    expect(mockState.sessionClient.createDraftSession).toHaveBeenCalledTimes(2)
    expect(newThreadDraftSessionId()).toBe('draft-fresh')
  })

  it('preserves draft on create failure and discards mismatched-agent draft instead of passing it', async () => {
    mockState.sessionClient.createDraftSession.mockResolvedValueOnce({ sessionId: 'draft-retry' })
    expect(await ensureNewThreadDraftSession('deepchat', '/work')).toBe('draft-retry')

    mockState.sessionClient.create.mockRejectedValueOnce(new Error('temporary error'))
    expect(await sendChatMessage('First try')).toBe(false)
    // Draft stays alive for retry after failed creation
    expect(newThreadDraftSessionId()).toBe('draft-retry')
    expect(mockState.sessionClient.discardDraftSession).not.toHaveBeenCalled()

    // Switch to another DeepChat agent -> old draft does not match and must be discarded, not reused
    agents.update((list) => [
      ...list,
      { id: 'deepchat-alt', name: 'Alt', type: 'deepchat', enabled: true }
    ])
    selectedAgentId.set('deepchat-alt')
    expect(getMatchingNewThreadDraftSessionId('deepchat-alt')).toBeNull()

    mockState.sessionClient.create.mockResolvedValueOnce({
      session: {
        id: 'alt-session-1',
        title: 'Alt turn',
        agentId: 'deepchat-alt',
        projectDir: '/work',
        providerId: 'minimax',
        modelId: 'MiniMax-M3',
        isPinned: false,
        updatedAt: Date.now()
      }
    })
    expect(await sendChatMessage('Alt turn')).toBe(true)
    const createCall = mockState.sessionClient.create.mock.calls[1][0]
    expect(createCall.draftSessionId).toBeUndefined()
    expect(mockState.sessionClient.discardDraftSession).toHaveBeenCalledWith('draft-retry')
    expect(await discardNewThreadDraftSession()).toBe(false)
  })
})

describe('U12: External CDP browser tool group label and ordering', () => {
  it('maps yobrowser-cdp to localized YoBrowser (External CDP) label right after yobrowser', () => {
    expect(AGENT_TOOL_GROUP_ORDER.indexOf('yobrowser-cdp')).toBe(
      AGENT_TOOL_GROUP_ORDER.indexOf('yobrowser') + 1
    )
    expect(getAgentToolGroupLabel('yobrowser')).toBe('chat.input.tools.groups.yobrowser')
    expect(getAgentToolGroupLabel('yobrowser-cdp')).toBe(
      'chat.input.tools.groups.yobrowser (common.browser.modeExternalCdp)'
    )
    expect(getAgentToolGroupLabel('yobrowser-cdp')).not.toBe('yobrowser-cdp')
  })
})
