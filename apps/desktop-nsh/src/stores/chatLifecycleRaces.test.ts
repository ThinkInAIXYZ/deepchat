import { afterAll, beforeEach, describe, expect, test } from 'nsh/test'
import type { TerminalRef } from 'nsh/base'
import type { DeepchatBridge } from '@shared/contracts/bridge'
import type { DeepchatEventPayload } from '@shared/contracts/events'
import type { UserMessageInlineItem } from '@shared/types/agent-interface'
import { coreStatus, offlinePreviewMode } from '../api/bridge'
import { setDeepchatBridge } from '../api/clients/core'
import {
  formatPermissionDescription,
  formatToolDisplayName
} from '../features/cli/ToolInteractionBlocks'
import {
  AGENT_TOOL_GROUP_ORDER,
  getAgentToolGroupLabel
} from '../features/composer/ComposerToolsConfigSection'
import { createVoiceInput } from '../features/composer/voiceInput'
import {
  closeTerminalTab,
  createTerminalTab,
  registerTerminalRef,
  restartTerminalTab,
  sendTerminalData,
  subscribeTerminalEvents
} from '../features/sidepanel/terminal/useTerminalSession'
import { clearToasts, getActiveToasts, tr } from '../ui'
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
} from './chatStreamStore'
import {
  acpAuthChallenge,
  acpConfigError,
  acpConfigLoading,
  acpConfigOptions,
  acpDraftSessionId,
  acpSessionCommands,
  activateNewThreadGenerationSettings,
  activateNewThreadPermissionMode,
  activeDisabledAgentTools,
  activeModelCapabilities,
  activeModelDefaultToolMode,
  activeSessionToolModeOverride,
  activeToolModeOverride,
  canDisableThinkingBudget,
  cancelAcpWarmup,
  contextLengthSetting,
  draftDisabledAgentTools,
  draftToolModeOverride,
  ensureAcpComposerState,
  getFirstTurnGenerationSettings,
  hydrateSessionDisabledAgentTools,
  hydrateSessionGenerationSettings,
  hydrateSessionPermissionMode,
  hydrateSessionToolMode,
  maxTokensSetting,
  permissionMode,
  refreshActiveModelCapabilities,
  resetDraftDisabledAgentTools,
  resetDraftGenerationOverrides,
  resetDraftPermissionModeOverride,
  resetDraftToolModeOverride,
  resolvedActiveToolMode,
  selectedModelId,
  selectedProviderId,
  sessionDisabledAgentToolsById,
  sessionGenerationById,
  sessionPermissionModeById,
  sessionToolModeOverrideById,
  setActiveAgentToolGroupEnabled,
  setActiveDisabledAgentTools,
  setActivePermissionMode,
  setActiveSessionModel,
  setActiveToolMode,
  syncDraftAgentDefaults,
  systemPromptSetting,
  temperatureSetting,
  thinkingBudgetSetting,
  thinkingEffort,
  toggleActiveAgentTool,
  toolModeError,
  updateActiveGenerationSettings,
  waitPendingSessionConfigUpdates,
  type PermissionModeOption
} from './modelCatalogStore'
import {
  agents,
  defaultChatWorkspacePath,
  selectedAgentId,
  selectedProjectPath
} from './projectStore'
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
} from './sessionStore'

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
    projectDir: '/work',
    tapeIncarnationId: `inc-${sessionId}`,
    offset
  }
}

type RouteHandler = (input: any) => Promise<any> | any

const routeCalls = new Map<string, any[]>()
const routeHandlers = new Map<string, RouteHandler>()
const routeQueues = new Map<string, RouteHandler[]>()

function getCalls(route: string): any[] {
  return routeCalls.get(route) ?? []
}

function setHandler(route: string, handler: RouteHandler): void {
  routeHandlers.set(route, handler)
}

function enqueueHandler(route: string, handler: RouteHandler): void {
  const queue = routeQueues.get(route) ?? []
  queue.push(handler)
  routeQueues.set(route, queue)
}

const mockBridge: DeepchatBridge = {
  async invoke(routeName, input) {
    const list = routeCalls.get(routeName) ?? []
    list.push(input)
    routeCalls.set(routeName, list)

    const queue = routeQueues.get(routeName)
    if (queue && queue.length > 0) {
      const next = queue.shift()!
      return await next(input)
    }
    const handler = routeHandlers.get(routeName)
    if (handler) {
      return await handler(input)
    }
    return {} as any
  },
  on() {
    return () => {}
  }
}

beforeEach(() => {
  routeCalls.clear()
  routeHandlers.clear()
  routeQueues.clear()
  setDeepchatBridge(mockBridge)

  coreStatus.set({
    state: 'ready',
    pid: 1,
    socketPath: null,
    userDataPath: null,
    error: null
  })
  offlinePreviewMode.set(false)
  clearToasts()

  setHandler('sessions.activate', () => ({}))
  setHandler('sessions.deactivate', () => ({}))
  setHandler('sessions.createDraft', () => ({ sessionId: 'draft-default-1' }))
  setHandler('sessions.discardDraft', () => ({ discarded: false }))
  setHandler('sessions.listPendingInputs', () => ({ items: [] }))
  setHandler('sessions.getAcpSessionConfigOptions', () => ({
    state: { source: 'configOptions', options: [] }
  }))
  setHandler('sessions.getAcpSessionCommands', () => ({ commands: [] }))
  setHandler('sessions.setPermissionMode', () => ({}))
  setHandler('sessions.setToolMode', (input: { sessionId: string; override: any }) => ({
    session: {
      id: input.sessionId,
      toolModeOverride: input.override
    }
  }))
  setHandler('sessions.getDisabledAgentTools', () => ({
    disabledAgentTools: ['html_render', 'html_render_section', 'schedule']
  }))
  setHandler(
    'sessions.updateDisabledAgentTools',
    (input: { sessionId: string; disabledAgentTools: string[] }) => ({
      disabledAgentTools: input.disabledAgentTools
    })
  )
  setHandler('sessions.getLightweightByIds', () => ({ items: [] }))
  setHandler('sessions.getActive', () => ({ session: null }))
  setHandler('chat.sendMessage', () => ({ messageId: 'm-1' }))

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
  sessionGenerationById.set({})
  resetDraftGenerationOverrides()
  thinkingEffort.set('off')
  thinkingBudgetSetting.set(null)
  temperatureSetting.set(0.6)
  maxTokensSetting.set(32768)
  contextLengthSetting.set(128000)
  systemPromptSetting.set('')
  activeModelCapabilities.set({
    loading: false,
    supportsReasoning: true,
    effortOptions: ['off', 'low', 'medium', 'high'],
    supportsThinkingBudget: false,
    thinkingBudgetRange: {},
    defaultTemperature: 0.6,
    temperatureMode: 'editable',
    maxTokensLimit: 32768,
    contextLengthLimit: 128000,
    speechRecognition: false
  })
})

afterAll(() => {
  clearToasts()
  setDeepchatBridge(null)
  coreStatus.set({
    state: 'stopped',
    pid: null,
    socketPath: null,
    userDataPath: null,
    error: null
  })
})

test('terminal startup queries survive attach and restart without replay overlap', async () => {
  let emit!: (event: DeepchatEventPayload<'terminal.output'>) => void
  setDeepchatBridge({
    ...mockBridge,
    on(name, listener) {
      if (name === 'terminal.output') emit = listener as typeof emit
      return () => {}
    }
  })
  const unsubscribe = subscribeTerminalEvents()
  const query = '\x1b[6n'
  setHandler('terminal.attach', () => {
    emit({ terminalId: 'other', offset: 0, data: 'unrelated' })
    emit({ terminalId: 'first', offset: 0, data: query })
    return { terminalId: 'first', replay: '', outputEnd: 0, status: 'running' }
  })
  setHandler('terminal.restart', () => {
    emit({ terminalId: 'second', offset: 40, data: `😀${query}` })
    return { terminalId: 'second', replay: '😀', outputEnd: 42, status: 'running' }
  })
  const tab = await createTerminalTab()
  try {
    let output = ''
    registerTerminalRef(tab.id, {
      reset() {
        output = ''
      },
      write(data: string) {
        output += data
        if (data.includes(query)) void sendTerminalData(tab.id, '\x1b[1;1R')
      }
    } as TerminalRef)
    expect(output).toBe(query)
    await restartTerminalTab(tab.id)
    emit({ terminalId: 'second', offset: 42, data: `${query}$ ` })
    emit({ terminalId: 'first', offset: 4, data: 'stale' })
    expect(output).toBe(`😀${query}$ `)
    expect(getCalls('terminal.input').map((input) => input.terminalId)).toEqual(['first', 'second'])
  } finally {
    unsubscribe()
    await closeTerminalTab(tab.id)
  }
})

describe('Voice input ownership', () => {
  test('keeps the recorder mounted when file selection is attempted during capture', async () => {
    let dialogCalls = 0
    const voice = createVoiceInput(() => {}, {
      showOpenDialog: async () => {
        dialogCalls += 1
        return { canceled: true, filePaths: [] }
      }
    })
    voice.setOpen(true)
    const id = voice.recordingId()!
    voice.setCapturing(id, true)
    expect(voice.fileDisabled()).toBe(true)
    await voice.pickFile()
    expect(dialogCalls).toBe(0)
    expect(voice.recordingId()).toBe(id)
    voice.setCapturing(id, false)
    expect(voice.fileDisabled()).toBe(false)
    voice.setCapturing(id, true)
    voice.setOpen(false)
    voice.setOpen(true)
    voice.setCapturing(id, true)
    expect(voice.fileDisabled()).toBe(false)
    voice.setOpen(false)
  })

  test('blocks overlapping recordings and drops a delayed response after switching drafts', async () => {
    const reply = deferred<{ text: string }>()
    enqueueHandler('models.transcribeAudio', () => reply.promise)
    const inserted: string[] = []
    const voice = createVoiceInput((text) => inserted.push(text))
    activeSessionId.set('a')
    voice.setOpen(true)
    const id = voice.recordingId()!
    const pending = voice.transcribe(id, 'YQ==', 'audio/webm', 'voice.webm')
    await Promise.resolve()
    expect(getCalls('models.transcribeAudio')).toEqual([
      {
        providerId: 'minimax',
        modelId: 'MiniMax-M3',
        audioBase64: 'YQ==',
        mimeType: 'audio/webm',
        filename: 'voice.webm'
      }
    ])
    expect(voice.recordingId()).toBeNull()
    voice.setOpen(false)
    activeSessionId.set('b')
    voice.setOpen(true)
    expect(voice.recordingId()).toBeNull()
    await voice.transcribe(id, 'Yg==', 'audio/webm', 'voice.webm')
    expect(getCalls('models.transcribeAudio')).toHaveLength(1)
    reply.resolve({ text: 'private transcript' })
    await pending
    expect(inserted).toEqual([])
    expect(voice.open()).toBe(true)
    enqueueHandler('models.transcribeAudio', () => ({ text: ' current draft ' }))
    await voice.transcribe(voice.recordingId()!, 'Yg==', 'audio/webm', 'voice.webm')
    expect(inserted).toEqual(['current draft'])
    voice.setOpen(false)
  })

  test('skips upload if the destination changes during file selection or reading', async () => {
    const inserted: string[] = []
    let readCalls = 0
    let activeFileGate = deferred<string>()
    let readStarted = deferred<void>()
    const voice = createVoiceInput((text) => inserted.push(text), {
      showOpenDialog: async () => ({ canceled: false, filePaths: ['/tmp/audio.wav'] }),
      readFile: () => {
        readCalls += 1
        readStarted.resolve()
        return activeFileGate.promise
      }
    })
    for (const change of [
      () => selectedAgentId.set('another-agent'),
      () => selectedProviderId.set('another-provider'),
      () => selectedModelId.set('another-model'),
      () => activeSessionId.set('another-session')
    ]) {
      voice.setOpen(true)
      activeFileGate = deferred<string>()
      readStarted = deferred<void>()
      const pending = voice.pickFile()
      await readStarted.promise
      change()
      activeFileGate.resolve('YQ==')
      await pending
      voice.setOpen(false)
    }
    expect(readCalls).toBe(4)
    expect(getCalls('models.transcribeAudio')).toHaveLength(0)
    expect(inserted).toEqual([])
  })
})

describe('R01: ACP first-turn send with and without warmed draft', () => {
  test('activates warmed ACP draft, syncs updated permissionMode, and calls chatClient.sendMessage instead of sessions.create', async () => {
    selectedAgentId.set('local-delay')
    permissionMode.set('full_access')
    setHandler('sessions.ensureAcpDraft', () => ({
      status: 'ready',
      session: { id: 'acp-draft-1', agentId: 'local-delay', projectDir: '/work' }
    }))
    setHandler('sessions.getAcpSessionConfigOptions', () => ({
      state: {
        source: 'configOptions',
        options: [
          {
            id: 'model',
            label: 'Model',
            type: 'select',
            currentValue: 'check-model',
            options: [{ value: 'check-model', label: 'QA Echo' }]
          }
        ]
      }
    }))

    await ensureAcpComposerState({
      agentId: 'local-delay',
      projectDir: '/work',
      sessionId: null
    })
    expect(acpDraftSessionId()).toBe('acp-draft-1')
    expect(acpConfigOptions()).toHaveLength(1)

    await setActivePermissionMode('default', null)

    const ok = await sendChatMessage('What is 2+2?')
    expect(ok).toBe(true)
    expect(getCalls('sessions.create')).toHaveLength(0)
    expect(getCalls('sessions.setPermissionMode')).toContainEqual({
      sessionId: 'acp-draft-1',
      mode: 'default'
    })
    expect(getCalls('sessions.activate')).toContainEqual({ sessionId: 'acp-draft-1' })
    expect(getCalls('chat.sendMessage')).toEqual([
      {
        sessionId: 'acp-draft-1',
        content: {
          text: 'What is 2+2?',
          files: undefined,
          inlineItems: undefined
        }
      }
    ])
    expect(getCalls('sessions.discardDraft')).toHaveLength(0)
    expect(activeSessionId()).toBe('acp-draft-1')
    expect(acpDraftSessionId()).toBeNull()
    expect(acpConfigOptions()).toHaveLength(1)
    expect(sessions().some((s) => s.id === 'acp-draft-1')).toBe(true)
    expect(sessionPermissionModeById()['acp-draft-1']).toBe('default')
  })

  test('creates ACP session without draftSessionId when no warmed draft exists yet', async () => {
    selectedAgentId.set('local-delay')
    setHandler('sessions.create', () => ({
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
    }))

    const ok = await sendChatMessage('Hello ACP')
    expect(ok).toBe(true)
    expect(getCalls('sessions.create')).toHaveLength(1)
    const createArg = getCalls('sessions.create')[0]
    expect(createArg.draftSessionId).toBeUndefined()
    expect(createArg.agentId).toBe('local-delay')
    expect(createArg.providerId).toBe('acp')
    expect(createArg.modelId).toBe('local-delay')
    expect(createArg.projectDir).toBe('/work')
    expect(activeSessionId()).toBe('acp-created-1')
  })

  test('surfaces error block and skips discardDraftSession when promoted ACP sendMessage fails', async () => {
    selectedAgentId.set('local-delay')
    setHandler('sessions.ensureAcpDraft', () => ({
      status: 'ready',
      session: { id: 'acp-draft-fail', agentId: 'local-delay', projectDir: '/work' }
    }))
    await ensureAcpComposerState({
      agentId: 'local-delay',
      projectDir: '/work',
      sessionId: null
    })

    enqueueHandler('chat.sendMessage', () => Promise.reject(new Error('ACP request refused')))

    const ok = await sendChatMessage('Trigger refusal')
    expect(ok).toBe(false)
    expect(getCalls('sessions.discardDraft')).toHaveLength(0)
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
  test('ignores late ACP warmup completion after cancelAcpWarmup and switching back to DeepChat', async () => {
    selectedAgentId.set('local-delay')
    const draftGate = deferred<{
      status: 'ready'
      session: { id: string }
    }>()
    setHandler('sessions.ensureAcpDraft', () => draftGate.promise)

    const warmup = ensureAcpComposerState({
      agentId: 'local-delay',
      projectDir: '/work',
      sessionId: null
    })
    expect(acpConfigLoading()).toBe(true)

    selectedAgentId.set('deepchat')
    cancelAcpWarmup()
    expect(acpConfigLoading()).toBe(false)

    draftGate.resolve({ status: 'ready', session: { id: 'stale-acp-draft' } })
    await warmup

    expect(acpDraftSessionId()).toBeNull()
    expect(acpConfigOptions()).toEqual([])
    expect(acpSessionCommands()).toEqual([])
    expect(acpConfigError()).toBeNull()
    expect(acpAuthChallenge()).toBeNull()
    expect(getCalls('sessions.getAcpSessionConfigOptions')).toHaveLength(0)

    setHandler('sessions.create', () => ({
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
    }))
    const ok = await sendChatMessage('Normal M3 turn')
    expect(ok).toBe(true)
    expect(getCalls('sessions.create')).toHaveLength(1)
    expect(getCalls('sessions.create')[0].draftSessionId).toBeUndefined()
    expect(getCalls('sessions.create')[0].agentId).toBe('deepchat')
  })

  test('guards against late warmup resolution even if selectedAgent changed without cancelAcpWarmup', async () => {
    selectedAgentId.set('local-delay')
    const draftGate = deferred<{ status: 'ready'; session: { id: string } }>()
    setHandler('sessions.ensureAcpDraft', () => draftGate.promise)

    const warmup = ensureAcpComposerState({
      agentId: 'local-delay',
      projectDir: '/work',
      sessionId: null
    })

    selectedAgentId.set('deepchat')
    draftGate.resolve({ status: 'ready', session: { id: 'stale-acp-draft-2' } })
    await warmup

    expect(acpDraftSessionId()).toBeNull()
    expect(acpConfigOptions()).toEqual([])
    expect(acpConfigLoading()).toBe(false)
  })
})

describe('R03: Rapid double submit on NewThread creates at most one session', () => {
  test('blocks concurrent NewThread submit while sessions.create is in flight', async () => {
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
    setHandler('sessions.create', () => createGate.promise)

    const first = sendChatMessage('Respond only with PINE-221. No tools.')
    expect(isSubmittingNewTurn()).toBe(true)

    const second = sendChatMessage('Respond only with PINE-221. No tools.')
    expect(await second).toBe(false)
    expect(getCalls('sessions.create')).toHaveLength(1)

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

  test('releases lock and preserves draft on NewThread creation failure so user can retry', async () => {
    updateComposerDraft(
      null,
      () => ({
        text: 'Retryable prompt',
        attachments: [],
        inlineItems: [makeSessionRef(0, 'prev-s')]
      }),
      'deepchat'
    )
    enqueueHandler('sessions.create', () => Promise.reject(new Error('Network down')))

    const failed = await sendChatMessage('Retryable prompt', [], [makeSessionRef(0, 'prev-s')])
    expect(failed).toBe(false)
    expect(isSubmittingNewTurn()).toBe(false)
    expect(activeSessionId()).toBeNull()
    expect(getComposerDraft(null, 'deepchat').text).toBe('Retryable prompt')
    expect(getComposerDraft(null, 'deepchat').inlineItems).toHaveLength(1)

    enqueueHandler('sessions.create', () => ({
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
    }))
    const retried = await sendChatMessage('Retryable prompt', [], [makeSessionRef(0, 'prev-s')])
    expect(retried).toBe(true)
    expect(activeSessionId()).toBe('sess-retry-ok')
    expect(getComposerDraft(null, 'deepchat').text).toBe('')
  })
})

describe('R04 & R08: Permission mode write/hydrate concurrency', () => {
  const r04Cases = [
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
  ]

  for (const { name, outcomes, expectedReturns, expectedMode } of r04Cases) {
    test(`R04 (${name}): keeps persisted, cache, and UI aligned`, async () => {
      const sid = `sess-r04-${outcomes.join('-')}`
      let persisted: PermissionModeOption = 'default'
      permissionMode.set('default')

      let callIndex = 0
      setHandler('sessions.setPermissionMode', async (input: { mode: PermissionModeOption }) => {
        const shouldSucceed = outcomes[callIndex++]
        await Promise.resolve()
        if (!shouldSucceed) {
          throw new Error(`write failed for ${input.mode}`)
        }
        persisted = input.mode
        return {}
      })

      const results = await Promise.all([
        setActivePermissionMode('auto_approve', sid),
        setActivePermissionMode('full_access', sid)
      ])

      expect(results).toEqual(expectedReturns)
      expect(persisted).toBe(expectedMode)
      expect(sessionPermissionModeById()[sid]).toBe(expectedMode)
      expect(permissionMode()).toBe(expectedMode)
    })
  }

  test('R08 (read-then-write): ignores stale hydrate that resolves after a newer write', async () => {
    const sid = 'sess-r08-rw'
    let persisted: PermissionModeOption = 'full_access'
    const oldRead = deferred<{ mode: PermissionModeOption }>()

    enqueueHandler('sessions.getPermissionMode', () => oldRead.promise)
    setHandler('sessions.setPermissionMode', (input: { mode: PermissionModeOption }) => {
      persisted = input.mode
      return {}
    })

    const readPromise = hydrateSessionPermissionMode(sid)
    const ok = await setActivePermissionMode('default', sid)
    expect(ok).toBe(true)

    oldRead.resolve({ mode: 'full_access' })
    await readPromise

    expect(persisted).toBe('default')
    expect(sessionPermissionModeById()[sid]).toBe('default')
    expect(permissionMode()).toBe('default')
  })

  test('R08 (write-then-read): hydrate waits for in-flight write and never reverts saved mode', async () => {
    const sid = 'sess-r08-wr'
    let persisted: PermissionModeOption = 'full_access'
    const writeGate = deferred<void>()

    setHandler('sessions.setPermissionMode', async (input: { mode: PermissionModeOption }) => {
      await writeGate.promise
      persisted = input.mode
      return {}
    })
    setHandler('sessions.getPermissionMode', () => ({ mode: persisted }))

    const writePromise = setActivePermissionMode('default', sid)
    const hydratePromise = hydrateSessionPermissionMode(sid)

    writeGate.resolve()
    await Promise.all([writePromise, hydratePromise])

    expect(persisted).toBe('default')
    expect(sessionPermissionModeById()[sid]).toBe('default')
    expect(permissionMode()).toBe('default')
  })

  test('R08 (session switch & cache reactivation): stale read on A never poisons A cache after switching to B and back', async () => {
    const oldReadA = deferred<{ mode: PermissionModeOption }>()
    let persistedA: PermissionModeOption = 'full_access'
    const persistedB: PermissionModeOption = 'auto_approve'

    setHandler('sessions.getPermissionMode', async (input: { sessionId: string }) => {
      if (input.sessionId === 'A') return await oldReadA.promise
      return { mode: persistedB }
    })
    setHandler(
      'sessions.setPermissionMode',
      (input: { sessionId: string; mode: PermissionModeOption }) => {
        if (input.sessionId === 'A') persistedA = input.mode
        return {}
      }
    )

    const readA = hydrateSessionPermissionMode('A')
    await setActivePermissionMode('default', 'A')
    await hydrateSessionPermissionMode('B')
    expect(permissionMode()).toBe('auto_approve')

    oldReadA.resolve({ mode: 'full_access' })
    await readA

    expect(persistedA).toBe('default')
    expect(sessionPermissionModeById().A).toBe('default')
    expect(permissionMode()).toBe('auto_approve')

    setHandler('sessions.getPermissionMode', () => ({ mode: persistedA }))
    await hydrateSessionPermissionMode('A')
    expect(permissionMode()).toBe('default')
    expect(sessionPermissionModeById().A).toBe('default')
  })
})

describe('R05: Failed queue restore shifts new draft inlineItems offsets accurately', () => {
  test('shifts new draft inlineItems by prefix length + newline in the exact R05 scenario', () => {
    const merged = mergeRestoredComposerDraft(
      { text: 'Old', attachments: [], inlineItems: [makeSessionRef(2, 's-old')] },
      { text: 'New', attachments: [], inlineItems: [makeSessionRef(1, 's-new')] }
    )
    expect(merged.text).toBe('Old\nNew')
    expect(merged.inlineItems.map((i) => i.offset)).toEqual([2, 5])
  })

  test('handles CJK, multiline text, and inlineItems on old only / new only / both / empty text', () => {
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

  test('restores failed queue text and references across a move without reselecting old skills', async () => {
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
    setHandler('sessions.queuePendingInput', () => queueGate.promise)

    const sendPromise = sendChatMessage(
      'Old',
      [],
      [{ type: 'skill', skillName: 'notes', offset: 0 }, makeSessionRef(2, 's-old')]
    )
    await Promise.resolve()
    expect(getCalls('sessions.queuePendingInput')).toHaveLength(1)
    expect(getCalls('sessions.queuePendingInput')[0]).toMatchObject({
      sessionId: sid,
      content: { skillProjectDir: '/work' }
    })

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
  test('Sample 1: activity-only error record settles lingering loading blocks and triggers fallback notice', () => {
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

  test('Sample 2: partial content with status=error and no error block triggers fallback notice', () => {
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

  test('Sample 3: message that already contains an error or guard_stop block never duplicates error', () => {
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

  test('keeps empty-block error messages visible in activeMessages and ignores sent/streaming messages', () => {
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
  test('retains extra text appended during slow session creation instead of wiping the whole draft', async () => {
    const createGate = deferred<{ session: { id: string; title: string; agentId: string } }>()
    setHandler('sessions.create', () => createGate.promise)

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

    updateComposerDraft(null, (prev) => ({ ...prev, text: `${prev.text} UNSENT-921` }), 'deepchat')

    createGate.resolve({
      session: { id: 'sess-s01', title: 'PINE-292', agentId: 'deepchat' }
    })
    expect(await sendPromise).toBe(true)
    expect(isSubmittingNewTurn()).toBe(false)

    expect(getCalls('sessions.create')[0]).toMatchObject({
      message: 'Reply only PINE-292. No tools.'
    })
    expect(getComposerDraft(null, 'deepchat').text).toBe('UNSENT-921')
    clearComposerDraft(null, 'deepchat')
  })

  test('clears the new-thread draft cleanly when nothing was appended after submit', async () => {
    setHandler('sessions.create', () => ({
      session: { id: 'sess-s01-clean', title: 'Clean', agentId: 'deepchat' }
    }))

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
  test('passes NewThread disabledAgentTools and toolModeOverride to sessions.create and resets drafts after creation', async () => {
    expect(draftDisabledAgentTools()).toEqual(['html_render', 'html_render_section', 'schedule'])
    expect(draftToolModeOverride()).toBeNull()
    expect(activeModelDefaultToolMode()).toBe('agent')
    expect(resolvedActiveToolMode()).toBe('agent')

    await toggleActiveAgentTool('html_render', null)
    await toggleActiveAgentTool('web_search', null)
    await setActiveToolMode('code', null)

    expect(draftDisabledAgentTools()).toEqual(['html_render_section', 'schedule', 'web_search'])
    expect(activeDisabledAgentTools()).toEqual(['html_render_section', 'schedule', 'web_search'])
    expect(draftToolModeOverride()).toBe('code')
    expect(resolvedActiveToolMode()).toBe('code')

    enqueueHandler('sessions.create', () => ({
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
    }))

    expect(await sendChatMessage('Configured turn')).toBe(true)
    expect(getCalls('sessions.create')[0]).toMatchObject({
      disabledAgentTools: ['html_render_section', 'schedule', 'web_search'],
      toolModeOverride: 'code'
    })

    expect(activeSessionId()).toBe('sess-t07-t08')
    expect(sessionDisabledAgentToolsById()['sess-t07-t08']).toEqual([
      'html_render_section',
      'schedule',
      'web_search'
    ])
    expect(sessionToolModeOverrideById()['sess-t07-t08']).toBe('code')
    expect(activeToolModeOverride()).toBe('code')

    expect(draftDisabledAgentTools()).toEqual(['html_render', 'html_render_section', 'schedule'])
    expect(draftToolModeOverride()).toBeNull()
  })

  test('supports NewThread group toggle and model default toolMode resolution', async () => {
    activeModelCapabilities.update((prev) => ({ ...prev, defaultToolMode: 'minimal' }))
    expect(activeModelDefaultToolMode()).toBe('minimal')
    expect(resolvedActiveToolMode()).toBe('minimal')

    await setActiveToolMode('code', null)
    expect(resolvedActiveToolMode()).toBe('code')
    await setActiveToolMode(null, null)
    expect(draftToolModeOverride()).toBeNull()
    expect(resolvedActiveToolMode()).toBe('minimal')

    await setActiveAgentToolGroupEnabled(['html_render', 'html_render_section'], true, null)
    expect(draftDisabledAgentTools()).toEqual(['schedule'])
    await setActiveAgentToolGroupEnabled(['html_render', 'html_render_section'], false, null)
    expect(draftDisabledAgentTools()).toEqual(['html_render', 'html_render_section', 'schedule'])
  })

  test('persists existing session setActiveToolMode and rolls back cleanly on failure', async () => {
    const sid = 'sess-tool-mode'
    activeSessionId.set(sid)

    expect(await setActiveToolMode('code', sid)).toBe(true)
    expect(getCalls('sessions.setToolMode')).toContainEqual({ sessionId: sid, override: 'code' })
    expect(sessionToolModeOverrideById()[sid]).toBe('code')
    expect(activeSessionToolModeOverride()).toBe('code')
    expect(activeToolModeOverride()).toBe('code')

    enqueueHandler('sessions.setToolMode', () => Promise.reject(new Error('session busy')))
    expect(await setActiveToolMode('minimal', sid)).toBe(false)
    expect(sessionToolModeOverrideById()[sid]).toBe('code')
    expect(activeSessionToolModeOverride()).toBe('code')
    expect(toolModeError()).toBe(tr('chat.input.toolMode.updateFailed'))
    expect(getActiveToasts().some((toast) => toast.tone === 'error')).toBe(true)

    expect(await setActiveToolMode(null, sid)).toBe(true)
    expect(getCalls('sessions.setToolMode').at(-1)).toEqual({ sessionId: sid, override: null })
    expect(sessionToolModeOverrideById()[sid]).toBeNull()
    expect(toolModeError()).toBeNull()
  })

  test('hydrates existing session toolModeOverride and disabledAgentTools and ignores stale restore after newer write', async () => {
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
    enqueueHandler('sessions.restore', () => restoreGate.promise)
    enqueueHandler('sessions.getGenerationSettings', () => ({ settings: null }))
    enqueueHandler('sessions.getPermissionMode', () => ({ mode: 'full_access' }))
    enqueueHandler('sessions.getDisabledAgentTools', () => ({
      disabledAgentTools: ['cronjob', 'html_render']
    }))

    const loadPromise = loadSessionMessages(sid)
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
    await new Promise((resolve) => setTimeout(resolve, 0))

    expect(sessionToolModeOverrideById()[sid]).toBe('code')
    expect(sessionDisabledAgentToolsById()[sid]).toEqual(['html_render', 'schedule'])

    const sid2 = 'sess-hydrate-lightweight'
    enqueueHandler('sessions.getLightweightByIds', () => ({
      items: [{ id: sid2, toolModeOverride: 'minimal' }]
    }))
    await hydrateSessionToolMode(sid2)
    expect(sessionToolModeOverrideById()[sid2]).toBe('minimal')
  })

  test('persists existing session setActiveDisabledAgentTools and rolls back on failure', async () => {
    const sid = 'sess-disabled-tools'
    activeSessionId.set(sid)
    enqueueHandler('sessions.getDisabledAgentTools', () => ({
      disabledAgentTools: ['html_render', 'html_render_section', 'schedule']
    }))
    expect(await hydrateSessionDisabledAgentTools(sid)).toEqual([
      'html_render',
      'html_render_section',
      'schedule'
    ])

    expect(await toggleActiveAgentTool('html_render', sid)).toBe(true)
    expect(getCalls('sessions.updateDisabledAgentTools')).toContainEqual({
      sessionId: sid,
      disabledAgentTools: ['html_render_section', 'schedule']
    })
    expect(activeDisabledAgentTools()).toEqual(['html_render_section', 'schedule'])

    enqueueHandler('sessions.updateDisabledAgentTools', () =>
      Promise.reject(new Error('db locked'))
    )
    expect(
      await setActiveDisabledAgentTools(['exec', 'html_render_section', 'schedule'], sid)
    ).toBe(false)
    expect(sessionDisabledAgentToolsById()[sid]).toEqual(['html_render_section', 'schedule'])
    expect(getActiveToasts().some((toast) => toast.description?.includes('db locked'))).toBe(true)
  })
})

describe('U03: NewThread draft browser session promotion and blank-draft isolation', () => {
  test('deduplicates concurrent createDraftSession calls, promotes via draftSessionId, and starts next draft clean', async () => {
    const draftGate = deferred<{ sessionId: string }>()
    enqueueHandler('sessions.createDraft', () => draftGate.promise)

    const p1 = ensureNewThreadDraftSession('deepchat', '/work')
    const p2 = ensureNewThreadDraftSession('deepchat', '/work')
    expect(getCalls('sessions.createDraft')).toHaveLength(1)

    draftGate.resolve({ sessionId: 'draft-browser-1' })
    expect(await Promise.all([p1, p2])).toEqual(['draft-browser-1', 'draft-browser-1'])
    expect(newThreadDraftSessionId()).toBe('draft-browser-1')
    expect(getMatchingNewThreadDraftSessionId('deepchat')).toBe('draft-browser-1')

    enqueueHandler('sessions.create', () => ({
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
    }))

    const sent = await sendChatMessage('Reply only with QA-rotate')
    expect(sent).toBe(true)
    expect(getCalls('sessions.create')[0]).toMatchObject({
      agentId: 'deepchat',
      draftSessionId: 'draft-browser-1',
      message: 'Reply only with QA-rotate'
    })
    expect(activeSessionId()).toBe('draft-browser-1')
    expect(newThreadDraftSessionId()).toBeNull()
    expect(getCalls('sessions.discardDraft')).toHaveLength(0)

    startNewThread()
    expect(activeSessionId()).toBeNull()
    expect(newThreadDraftSessionId()).toBeNull()
    expect(getMatchingNewThreadDraftSessionId('deepchat')).toBeNull()
  })

  test('discards unsubmitted draft on startNewThread and serializes discard before creating the next draft', async () => {
    enqueueHandler('sessions.createDraft', () => ({ sessionId: 'draft-old' }))
    enqueueHandler('sessions.createDraft', () => ({ sessionId: 'draft-fresh' }))
    const discardGate = deferred<{ discarded: boolean }>()
    enqueueHandler('sessions.discardDraft', () => discardGate.promise)

    expect(await ensureNewThreadDraftSession('deepchat', '/work')).toBe('draft-old')
    expect(newThreadDraftSessionId()).toBe('draft-old')

    startNewThread()
    expect(newThreadDraftSessionId()).toBeNull()
    expect(getCalls('sessions.discardDraft')).toEqual([{ sessionId: 'draft-old' }])

    const nextDraftPromise = ensureNewThreadDraftSession('deepchat', '/work')
    await Promise.resolve()
    expect(getCalls('sessions.createDraft')).toHaveLength(1)

    discardGate.resolve({ discarded: true })
    expect(await nextDraftPromise).toBe('draft-fresh')
    expect(getCalls('sessions.createDraft')).toHaveLength(2)
    expect(newThreadDraftSessionId()).toBe('draft-fresh')
  })

  test('preserves draft on create failure and discards mismatched-agent draft instead of passing it', async () => {
    enqueueHandler('sessions.createDraft', () => ({ sessionId: 'draft-retry' }))
    expect(await ensureNewThreadDraftSession('deepchat', '/work')).toBe('draft-retry')

    enqueueHandler('sessions.create', () => Promise.reject(new Error('temporary error')))
    expect(await sendChatMessage('First try')).toBe(false)
    expect(newThreadDraftSessionId()).toBe('draft-retry')
    expect(getCalls('sessions.discardDraft')).toHaveLength(0)

    agents.update((list) => [
      ...list,
      { id: 'deepchat-alt', name: 'Alt', type: 'deepchat', enabled: true }
    ])
    selectedAgentId.set('deepchat-alt')
    expect(getMatchingNewThreadDraftSessionId('deepchat-alt')).toBeNull()

    enqueueHandler('sessions.create', () => ({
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
    }))
    expect(await sendChatMessage('Alt turn')).toBe(true)
    const createCall = getCalls('sessions.create')[1]
    expect(createCall.draftSessionId).toBeUndefined()
    expect(getCalls('sessions.discardDraft')).toEqual([{ sessionId: 'draft-retry' }])
    expect(await discardNewThreadDraftSession()).toBe(false)
  })
})

describe('U12: External CDP browser tool group label and ordering', () => {
  test('maps yobrowser-cdp to localized YoBrowser (External CDP) label right after yobrowser', () => {
    expect(AGENT_TOOL_GROUP_ORDER.indexOf('yobrowser-cdp')).toBe(
      AGENT_TOOL_GROUP_ORDER.indexOf('yobrowser') + 1
    )
    expect(getAgentToolGroupLabel('yobrowser')).toBe(tr('chat.input.tools.groups.yobrowser'))
    expect(getAgentToolGroupLabel('yobrowser-cdp')).toBe(
      `${tr('chat.input.tools.groups.yobrowser')} (${tr('common.browser.modeExternalCdp')})`
    )
    expect(getAgentToolGroupLabel('yobrowser-cdp')).not.toBe('yobrowser-cdp')
  })
})

describe('Permission approval display names strip deepchat_mcp_ prefix', () => {
  test('formats prefixed Freefall and CUA tool names cleanly for permission banners and cards', () => {
    expect(formatToolDisplayName('deepchat_mcp_freefall_list_windows')).toBe(
      'freefall_list_windows'
    )
    expect(formatToolDisplayName('deepchat_mcp_cua_click')).toBe('cua_click')
    expect(formatToolDisplayName('write')).toBe('write')
    expect(formatToolDisplayName(undefined)).toBe('')

    const description = formatPermissionDescription(
      'components.messageBlockPermissionRequest.description.write',
      'deepchat_mcp_freefall_list_windows',
      JSON.stringify({
        toolName: 'deepchat_mcp_freefall_list_windows',
        displayName: 'freefall_list_windows',
        permissionType: 'write'
      })
    )
    expect(description).toContain('freefall_list_windows')
    expect(description).not.toContain('deepchat_mcp_freefall_list_windows')
  })
})

describe('Composer settings mapping, write serialization, and capability alignment (B2/B5/B9)', () => {
  test('a response or rollback cannot replace a newer debounced system prompt', async () => {
    for (const fail of [false, true]) {
      const sid = `prompt-${fail}`
      const started = deferred()
      const gate = deferred()
      enqueueHandler('sessions.updateGenerationSettings', async () => {
        started.resolve()
        await gate.promise
        if (fail) throw new Error('Save failed')
        return { settings: { systemPrompt: 'A' } }
      })
      const first = updateActiveGenerationSettings(sid, { systemPrompt: 'A' })
      await started.promise
      await updateActiveGenerationSettings(sid, { systemPrompt: 'AB' }, { debounceMs: 300 })
      gate.resolve()
      expect(await first).toBe(!fail)
      expect(systemPromptSetting()).toBe('AB')
      expect(sessionGenerationById()[sid].systemPrompt).toBe('AB')
      setHandler('sessions.updateGenerationSettings', (input) => ({ settings: input.settings }))
      await updateActiveGenerationSettings(sid, { systemPrompt: systemPromptSetting() + 'C' })
      expect(systemPromptSetting()).toBe('ABC')
    }
  })

  test('thinking and output edits keep room for an Anthropic answer in either order', async () => {
    activateNewThreadGenerationSettings()
    setHandler('models.getConfig', () => ({ config: { maxTokens: 8192, thinkingBudget: 1024 } }))
    setHandler('models.getCapabilities', () => ({
      capabilities: {
        supportsReasoning: true,
        reasoningPortrait: { mode: 'budget', defaultEnabled: false, budget: { min: 1024 } },
        thinkingBudgetRange: { min: 1024, minOutputTokens: 2048 }
      }
    }))
    await refreshActiveModelCapabilities('anthropic', 'claude-haiku-4-5')
    expect(thinkingBudgetSetting()).toBe(1024)
    expect(getFirstTurnGenerationSettings()).toBeUndefined()
    await updateActiveGenerationSettings(null, { maxTokens: 1024 })
    expect(getFirstTurnGenerationSettings()).toEqual({ maxTokens: 2048 })
    await updateActiveGenerationSettings(null, { thinkingBudget: 0, maxTokens: 1024 })
    expect(maxTokensSetting()).toBe(1024)
    await updateActiveGenerationSettings(null, { thinkingBudget: 1024 })
    expect(getFirstTurnGenerationSettings()).toEqual({ thinkingBudget: 1024, maxTokens: 2048 })
  })

  test('effort converted to a budget constrains either edit order but adaptive effort does not', async () => {
    for (const adaptive of [false, true]) {
      resetDraftGenerationOverrides()
      activateNewThreadGenerationSettings()
      setHandler('models.getConfig', () => ({ config: { maxTokens: 8192 } }))
      setHandler('models.getCapabilities', () => ({
        capabilities: {
          supportsReasoning: true,
          reasoningPortrait: {
            mode: 'mixed',
            defaultEnabled: adaptive,
            effortOptions: ['none', 'high'],
            budget: { min: 1024, default: 4096 }
          },
          thinkingBudgetRange: {
            minOutputTokens: 2048,
            ...(!adaptive ? { minOutputTokensForEffort: 2048 } : {})
          }
        }
      }))
      await refreshActiveModelCapabilities(
        'anthropic',
        adaptive ? 'claude-opus-4-6' : 'claude-opus-4-5'
      )
      await updateActiveGenerationSettings(null, { reasoningEffort: 'none', maxTokens: 1024 })
      expect(maxTokensSetting()).toBe(1024)
      await updateActiveGenerationSettings(null, { reasoningEffort: 'high' })
      const expected = { reasoningEffort: 'high', maxTokens: adaptive ? 1024 : 2048 }
      expect(getFirstTurnGenerationSettings()).toEqual(expected)
      await updateActiveGenerationSettings(null, { maxTokens: 1024 })
      expect(getFirstTurnGenerationSettings()).toEqual(expected)
    }
  })

  test('budget-mode, effort-mode, and fixed-mode capabilities avoid fabrication and sync NewThread defaults', async () => {
    // 1. Budget-only model (Gemini 2.5 Flash) — must NOT fabricate effort options!
    setHandler('models.getCapabilities', () => ({
      capabilities: {
        identity: {
          providerId: 'google',
          requestModelId: 'gemini-2.5-flash',
          catalogMatched: true,
          catalogModelId: 'gemini-2.5-flash'
        },
        mediaSettings: { image: false, video: false },
        defaultToolMode: 'code',
        requestPolicy: {
          temperature: { mode: 'passthrough' },
          topP: { mode: 'passthrough' },
          reasoning: { mode: 'passthrough' }
        },
        supportsAudioInput: false,
        supportsReasoning: true,
        reasoningPortrait: {
          supported: true,
          defaultEnabled: false,
          mode: 'budget',
          budget: { default: -1, min: 512, max: 24576, auto: -1 }
        },
        thinkingBudgetRange: { min: 512, max: 24576, default: -1 },
        supportsSearch: true,
        searchDefaults: { default: false, forced: false },
        temperatureCapability: true,
        supportsTemperatureControl: true,
        supportsReasoningEffort: false,
        supportsVerbosity: false
      }
    }))
    setHandler('models.getConfig', () => ({
      config: { temperature: 0.6, maxTokens: 65536, contextLength: 1000000 }
    }))
    setHandler('config.resolveDeepChatAgentConfig', () => ({
      config: { systemPrompt: 'Agent default prompt' }
    }))

    activateNewThreadGenerationSettings()
    await refreshActiveModelCapabilities('google', 'gemini-2.5-flash')
    await syncDraftAgentDefaults('deepchat')

    expect(activeModelCapabilities().effortOptions).toEqual([])
    expect(activeModelCapabilities().supportsThinkingBudget).toBe(true)
    expect(activeModelCapabilities().thinkingBudgetRange).toEqual({
      min: 512,
      max: 24576,
      default: -1,
      auto: -1
    })
    expect(activeModelDefaultToolMode()).toBe('code')
    expect(thinkingBudgetSetting()).toBe(0)
    expect(temperatureSetting()).toBe(0.6)
    expect(maxTokensSetting()).toBe(65536)
    expect(systemPromptSetting()).toBe('Agent default prompt')
    expect(getFirstTurnGenerationSettings()).toBeUndefined()

    // 2. An unedited first turn inherits reasoning from the model.
    setHandler('models.getCapabilities', () => ({
      capabilities: {
        identity: {
          providerId: 'openai',
          requestModelId: 'gpt-5.6',
          catalogMatched: true,
          catalogModelId: 'gpt-5.6'
        },
        mediaSettings: { image: false, video: false },
        requestPolicy: {
          temperature: { mode: 'passthrough' },
          topP: { mode: 'passthrough' },
          reasoning: { mode: 'passthrough' }
        },
        supportsAudioInput: false,
        supportsReasoning: true,
        reasoningPortrait: {
          supported: true,
          defaultEnabled: true,
          mode: 'effort',
          effort: 'medium',
          effortOptions: ['none', 'low', 'medium', 'high', 'xhigh', 'max']
        },
        thinkingBudgetRange: {},
        supportsSearch: false,
        searchDefaults: {},
        temperatureCapability: true,
        supportsTemperatureControl: true,
        supportsReasoningEffort: true,
        reasoningEffortDefault: 'medium',
        supportsVerbosity: true,
        verbosityDefault: 'medium'
      }
    }))
    await refreshActiveModelCapabilities('openai', 'gpt-5.6')
    expect(activeModelCapabilities().effortOptions).toEqual([
      'off',
      'low',
      'medium',
      'high',
      'xhigh',
      'max'
    ])
    expect(thinkingEffort()).toBe('medium')
    expect(getFirstTurnGenerationSettings()).toBeUndefined()
    enqueueHandler('models.getConfig', () => ({ config: { reasoningEffort: 'low' } }))
    await refreshActiveModelCapabilities('openai', 'gpt-5.6')
    expect(thinkingEffort()).toBe('low')
    expect(getFirstTurnGenerationSettings()).toBeUndefined()
    await updateActiveGenerationSettings(null, { reasoningEffort: 'high' })
    expect(getFirstTurnGenerationSettings()).toEqual({ reasoningEffort: 'high' })
    resetDraftGenerationOverrides()

    // 3. Effort model with defaultEnabled: false (Claude Opus 4.7) — offers 'off', defaults OFF
    setHandler('models.getCapabilities', () => ({
      capabilities: {
        identity: {
          providerId: 'anthropic',
          requestModelId: 'claude-opus-4-7',
          catalogMatched: true,
          catalogModelId: 'claude-opus-4-7'
        },
        mediaSettings: { image: false, video: false },
        requestPolicy: {
          temperature: { mode: 'omit' },
          topP: { mode: 'passthrough' },
          reasoning: { mode: 'passthrough' }
        },
        supportsAudioInput: false,
        supportsReasoning: true,
        reasoningPortrait: {
          supported: true,
          defaultEnabled: false,
          mode: 'effort',
          effort: 'high',
          effortOptions: ['low', 'medium', 'high', 'xhigh', 'max']
        },
        thinkingBudgetRange: {},
        supportsSearch: false,
        searchDefaults: {},
        temperatureCapability: false,
        supportsTemperatureControl: false,
        supportsReasoningEffort: true,
        reasoningEffortDefault: 'high',
        supportsVerbosity: false
      }
    }))
    await refreshActiveModelCapabilities('anthropic', 'claude-opus-4-7')
    expect(activeModelCapabilities().effortOptions).toEqual([
      'off',
      'low',
      'medium',
      'high',
      'xhigh',
      'max'
    ])
    expect(activeModelCapabilities().temperatureMode).toBe('unsupported')
    expect(thinkingEffort()).toBe('off')
    expect(getFirstTurnGenerationSettings()).toBeUndefined()

    // 4. Fixed-mode model (Kimi K2.7-code) — no fabricated effort or budget options
    setHandler('models.getCapabilities', () => ({
      capabilities: {
        identity: {
          providerId: 'moonshot',
          requestModelId: 'kimi-k2.7-code',
          catalogMatched: true,
          catalogModelId: 'kimi-k2.7-code'
        },
        mediaSettings: { image: false, video: false },
        requestPolicy: {
          temperature: { mode: 'fixed', value: 1.0 },
          topP: { mode: 'passthrough' },
          reasoning: { mode: 'fixed', value: true }
        },
        supportsAudioInput: false,
        supportsReasoning: true,
        reasoningPortrait: {
          supported: true,
          defaultEnabled: true,
          mode: 'fixed'
        },
        thinkingBudgetRange: {},
        supportsSearch: false,
        searchDefaults: {},
        temperatureCapability: true,
        supportsTemperatureControl: false,
        supportsReasoningEffort: false,
        supportsVerbosity: false
      }
    }))
    await refreshActiveModelCapabilities('moonshot', 'kimi-k2.7-code')
    expect(activeModelCapabilities().reasoningMode).toBe('fixed')
    expect(activeModelCapabilities().effortOptions).toEqual([])
    expect(activeModelCapabilities().supportsThinkingBudget).toBe(false)
    expect(activeModelCapabilities().temperatureMode).toBe('fixed')
    expect(activeModelCapabilities().fixedTemperature).toBe(1.0)
  })

  test('waitPendingSessionConfigUpdates flushes debounced systemPrompt and awaits model & generation writes before chat.sendMessage', async () => {
    const sid = 'sess-tracked-writes'
    sessions.set([
      {
        id: sid,
        title: 'Tracked',
        agentId: 'deepchat',
        projectDir: null,
        providerId: 'openai',
        modelId: 'gpt-5',
        isPinned: false,
        updatedAt: Date.now()
      }
    ])
    activeSessionId.set(sid)
    selectedProviderId.set('openai')
    selectedModelId.set('gpt-5')

    const order: string[] = []
    const modelGate = deferred<void>()
    const genGate = deferred<void>()

    setHandler('sessions.setModel', async (input) => {
      order.push(`setModel:start:${input.modelId}`)
      await modelGate.promise
      order.push(`setModel:end:${input.modelId}`)
      return {
        session: {
          id: sid,
          providerId: input.providerId,
          modelId: input.modelId
        }
      }
    })
    setHandler('sessions.getGenerationSettings', () => ({
      settings: {
        systemPrompt: 'Persisted prompt',
        temperature: 0.6,
        contextLength: 200000,
        maxTokens: 8192,
        timeout: 120000,
        thinkingBudget: 4096
      }
    }))
    setHandler('sessions.updateGenerationSettings', async (input) => {
      order.push(`updateGen:start:${Object.keys(input.settings).sort().join(',')}`)
      await genGate.promise
      order.push(`updateGen:end:${Object.keys(input.settings).sort().join(',')}`)
      return {
        settings: {
          systemPrompt: input.settings.systemPrompt ?? 'Persisted prompt',
          temperature: input.settings.temperature ?? 0.6,
          contextLength: 200000,
          maxTokens: input.settings.maxTokens ?? 8192,
          timeout: 120000,
          thinkingBudget: input.settings.thinkingBudget ?? 4096
        }
      }
    })
    setHandler('models.getCapabilities', () => ({
      capabilities: {
        identity: {
          providerId: 'anthropic',
          requestModelId: 'claude-haiku-4-5',
          catalogMatched: true,
          catalogModelId: 'claude-haiku-4-5'
        },
        mediaSettings: { image: false, video: false },
        requestPolicy: {
          temperature: { mode: 'passthrough' },
          topP: { mode: 'passthrough' },
          reasoning: { mode: 'passthrough' }
        },
        supportsAudioInput: false,
        supportsReasoning: true,
        reasoningPortrait: {
          supported: true,
          defaultEnabled: false,
          mode: 'budget',
          budget: { min: 1024 }
        },
        thinkingBudgetRange: { min: 1024 },
        supportsSearch: false,
        searchDefaults: {},
        temperatureCapability: true,
        supportsTemperatureControl: true,
        supportsReasoningEffort: false,
        supportsVerbosity: false
      }
    }))
    setHandler('models.getConfig', () => ({
      config: { temperature: 0.6, maxTokens: 8192, contextLength: 200000 }
    }))
    setHandler('chat.sendMessage', () => {
      order.push('chat.sendMessage')
      return { requestId: 'req-1', messageId: 'msg-1' }
    })

    // Fire model switch + debounced systemPrompt edit + immediate send
    const modelPromise = setActiveSessionModel(sid, 'anthropic', 'claude-haiku-4-5')
    void updateActiveGenerationSettings(
      sid,
      { systemPrompt: 'Custom system prompt' },
      { debounceMs: 500 }
    )
    const sendPromise = sendChatMessage('Hello after quick edits')

    await Promise.resolve()
    // Neither commit has finished yet, so chat.sendMessage must NOT have run!
    expect(order).not.toContain('chat.sendMessage')

    modelGate.resolve()
    genGate.resolve()
    await Promise.all([modelPromise, sendPromise, waitPendingSessionConfigUpdates(sid)])

    const sendIdx = order.indexOf('chat.sendMessage')
    expect(sendIdx).toBeGreaterThan(-1)
    expect(order.indexOf('setModel:end:claude-haiku-4-5')).toBeLessThan(sendIdx)
    expect(order.indexOf('updateGen:end:systemPrompt')).toBeLessThan(sendIdx)
  })

  test('session switch hydrates generation settings before querying model capabilities', async () => {
    const sid = 'sess-restore-order'
    sessions.set([
      {
        id: sid,
        title: 'Restore Order',
        agentId: 'deepchat',
        projectDir: null,
        providerId: 'minimax',
        modelId: 'MiniMax-M3',
        isPinned: false,
        updatedAt: Date.now()
      }
    ])
    activeSessionId.set(sid)
    // Simulate previous session having reasoning OFF
    thinkingEffort.set('off')

    const capQueries: Array<{ reasoningEnabled?: boolean }> = []
    setHandler('sessions.restore', () => ({
      session: {
        id: sid,
        providerId: 'minimax',
        modelId: 'MiniMax-M3',
        status: 'idle'
      },
      messages: [],
      nextCursor: null,
      hasMore: false
    }))
    setHandler('sessions.getGenerationSettings', () => ({
      settings: {
        systemPrompt: '',
        temperature: 0.6,
        contextLength: 200000,
        maxTokens: 16384,
        timeout: 120000,
        reasoningEffort: 'high'
      }
    }))
    setHandler('models.getCapabilities', (input) => {
      capQueries.push({ reasoningEnabled: input.reasoningEnabled })
      return {
        capabilities: {
          identity: {
            providerId: 'minimax',
            requestModelId: 'MiniMax-M3',
            catalogMatched: true,
            catalogModelId: 'MiniMax-M3'
          },
          mediaSettings: { image: false, video: false },
          requestPolicy: {
            temperature: input.reasoningEnabled ? { mode: 'omit' } : { mode: 'passthrough' },
            topP: { mode: 'passthrough' },
            reasoning: { mode: 'passthrough' }
          },
          supportsAudioInput: false,
          supportsReasoning: true,
          reasoningPortrait: {
            supported: true,
            defaultEnabled: true,
            mode: 'effort',
            effort: 'high',
            effortOptions: ['low', 'medium', 'high']
          },
          thinkingBudgetRange: {},
          supportsSearch: false,
          searchDefaults: {},
          temperatureCapability: true,
          supportsTemperatureControl: !input.reasoningEnabled,
          supportsReasoningEffort: true,
          reasoningEffortDefault: 'high',
          supportsVerbosity: false
        }
      }
    })
    setHandler('models.getConfig', () => ({
      config: { temperature: 0.6, maxTokens: 16384, contextLength: 200000 }
    }))

    await loadSessionMessages(sid)
    // Allow chained hydration -> capability refresh microtasks to settle
    await new Promise((r) => setTimeout(r, 20))

    expect(thinkingEffort()).toBe('high')
    expect(capQueries.length).toBeGreaterThanOrEqual(1)
    expect(capQueries[capQueries.length - 1].reasoningEnabled).toBe(true)
    expect(activeModelCapabilities().temperatureMode).toBe('unsupported')
  })

  test('maps all Rust deepchat-* built-in tool server groups to localized labels', () => {
    for (const serverName of [
      'deepchat-skills',
      'deepchat-memory',
      'deepchat-knowledge',
      'deepchat-media',
      'deepchat-session'
    ]) {
      expect(AGENT_TOOL_GROUP_ORDER).toContain(serverName)
      expect(getAgentToolGroupLabel(serverName)).not.toBe(serverName)
    }
    expect(getAgentToolGroupLabel('deepchat-skills')).toBe(
      tr('chat.input.tools.groups.agentSkills')
    )
  })

  test('refreshActiveModelCapabilities ignores stale currentCaps across model switches in both directions', async () => {
    const sid = 'sess-stale-caps'
    sessions.set([
      {
        id: sid,
        title: 'Switch Models',
        agentId: 'deepchat',
        projectDir: null,
        providerId: 'openai',
        modelId: 'gpt-4o',
        isPinned: false,
        updatedAt: Date.now()
      }
    ])
    activeSessionId.set(sid)
    selectedProviderId.set('openai')
    selectedModelId.set('gpt-4o')

    const queries: Array<{ providerId: string; modelId: string; reasoningEnabled?: boolean }> = []
    setHandler('models.getConfig', () => ({
      config: { temperature: 0.6, maxTokens: 16384, contextLength: 200000 }
    }))

    // Direction 1: currentCaps is non-reasoning (gpt-4o), switch to session on claude-opus-4-7 with explicit reasoningEffort='high'
    activeModelCapabilities.set({
      loading: false,
      supportsReasoning: false,
      effortOptions: [],
      supportsThinkingBudget: false,
      thinkingBudgetRange: {},
      defaultTemperature: 0.6,
      temperatureMode: 'editable',
      maxTokensLimit: 16384,
      contextLengthLimit: 128000,
      speechRecognition: false
    })
    setHandler('sessions.setModel', (input) => ({
      session: { id: sid, providerId: input.providerId, modelId: input.modelId }
    }))
    setHandler('sessions.getGenerationSettings', () => ({
      settings: {
        systemPrompt: '',
        temperature: 0.6,
        contextLength: 200000,
        maxTokens: 16384,
        timeout: 120000,
        reasoningEffort: 'high'
      }
    }))
    setHandler('models.getCapabilities', (input) => {
      queries.push({
        providerId: input.providerId,
        modelId: input.modelId,
        reasoningEnabled: input.reasoningEnabled
      })
      return {
        capabilities: {
          identity: {
            providerId: input.providerId,
            requestModelId: input.modelId,
            catalogMatched: true,
            catalogModelId: input.modelId
          },
          mediaSettings: { image: false, video: false },
          requestPolicy: {
            temperature:
              input.reasoningEnabled === true ? { mode: 'omit' } : { mode: 'passthrough' },
            topP: { mode: 'passthrough' },
            reasoning: { mode: 'passthrough' }
          },
          supportsAudioInput: false,
          supportsReasoning: true,
          reasoningPortrait: {
            supported: true,
            defaultEnabled: false,
            mode: 'effort',
            effort: 'high',
            effortOptions: ['low', 'medium', 'high', 'xhigh', 'max']
          },
          thinkingBudgetRange: {},
          supportsSearch: false,
          searchDefaults: {},
          temperatureCapability: true,
          supportsTemperatureControl: input.reasoningEnabled !== true,
          supportsReasoningEffort: true,
          reasoningEffortDefault: 'high',
          supportsVerbosity: false
        }
      }
    })

    await setActiveSessionModel(sid, 'anthropic', 'claude-opus-4-7')
    expect(queries[queries.length - 1]).toEqual({
      providerId: 'anthropic',
      modelId: 'claude-opus-4-7',
      reasoningEnabled: true
    })
    expect(activeModelCapabilities().temperatureMode).toBe('unsupported')

    // Direction 2: currentCaps has reasoning ON (claude-opus-4-7, effort='high'),
    // switch to claude-haiku-4-5 where backend cleared incompatible reasoningEffort.
    // Must send reasoningEnabled: undefined (NOT stale true!) so temperature stays editable.
    setHandler('sessions.getGenerationSettings', () => ({
      settings: {
        systemPrompt: '',
        temperature: 0.6,
        contextLength: 200000,
        maxTokens: 64000,
        timeout: 120000
      }
    }))
    setHandler('models.getCapabilities', (input) => {
      queries.push({
        providerId: input.providerId,
        modelId: input.modelId,
        reasoningEnabled: input.reasoningEnabled
      })
      const effectiveReasoning = input.reasoningEnabled ?? false
      return {
        capabilities: {
          identity: {
            providerId: input.providerId,
            requestModelId: input.modelId,
            catalogMatched: true,
            catalogModelId: input.modelId
          },
          mediaSettings: { image: false, video: false },
          requestPolicy: {
            temperature: effectiveReasoning ? { mode: 'omit' } : { mode: 'passthrough' },
            topP: effectiveReasoning ? { mode: 'omit' } : { mode: 'passthrough' },
            reasoning: { mode: 'passthrough' }
          },
          supportsAudioInput: false,
          supportsReasoning: true,
          reasoningPortrait: {
            supported: true,
            defaultEnabled: false,
            mode: 'budget',
            budget: { min: 1024 }
          },
          thinkingBudgetRange: { min: 1024 },
          supportsSearch: false,
          searchDefaults: {},
          temperatureCapability: true,
          supportsTemperatureControl: !effectiveReasoning,
          supportsReasoningEffort: false,
          supportsVerbosity: false
        }
      }
    })

    await setActiveSessionModel(sid, 'anthropic', 'claude-haiku-4-5')
    expect(queries[queries.length - 1]).toEqual({
      providerId: 'anthropic',
      modelId: 'claude-haiku-4-5',
      reasoningEnabled: undefined
    })
    expect(activeModelCapabilities().temperatureMode).toBe('editable')
    expect(thinkingBudgetSetting()).toBe(0)
  })

  test('non-disableable budget model (gemini-2.5-pro) disallows off and defaults to auto (-1)', async () => {
    setHandler('models.getConfig', () => ({
      config: { temperature: 0.6, maxTokens: 65536, contextLength: 1048576 }
    }))
    setHandler('models.getCapabilities', () => ({
      capabilities: {
        identity: {
          providerId: 'google',
          requestModelId: 'gemini-2.5-pro',
          catalogMatched: true,
          catalogModelId: 'gemini-2.5-pro'
        },
        mediaSettings: { image: false, video: false },
        requestPolicy: {
          temperature: { mode: 'passthrough' },
          topP: { mode: 'passthrough' },
          reasoning: { mode: 'passthrough' }
        },
        supportsAudioInput: false,
        supportsReasoning: true,
        reasoningPortrait: {
          supported: true,
          defaultEnabled: true,
          mode: 'budget',
          budget: { default: -1, min: 128, max: 32768, auto: -1 }
        },
        thinkingBudgetRange: { min: 128, max: 32768, default: -1 },
        supportsSearch: true,
        searchDefaults: { default: false, forced: false },
        temperatureCapability: true,
        supportsTemperatureControl: true,
        supportsReasoningEffort: false,
        supportsVerbosity: false
      }
    }))

    activateNewThreadGenerationSettings()
    await refreshActiveModelCapabilities('google', 'gemini-2.5-pro')
    expect(canDisableThinkingBudget(activeModelCapabilities())).toBe(false)
    expect(thinkingBudgetSetting()).toBe(-1)
    expect(getFirstTurnGenerationSettings()).toBeUndefined()

    // Disableable gemini-2.5-flash (min: 0) allows off
    setHandler('models.getCapabilities', () => ({
      capabilities: {
        identity: {
          providerId: 'google',
          requestModelId: 'gemini-2.5-flash',
          catalogMatched: true,
          catalogModelId: 'gemini-2.5-flash'
        },
        mediaSettings: { image: false, video: false },
        requestPolicy: {
          temperature: { mode: 'passthrough' },
          topP: { mode: 'passthrough' },
          reasoning: { mode: 'passthrough' }
        },
        supportsAudioInput: false,
        supportsReasoning: true,
        reasoningPortrait: {
          supported: true,
          defaultEnabled: true,
          mode: 'budget',
          budget: { default: -1, min: 0, max: 24576, auto: -1 }
        },
        thinkingBudgetRange: { min: 0, max: 24576, default: -1 },
        supportsSearch: true,
        searchDefaults: { default: false, forced: false },
        temperatureCapability: true,
        supportsTemperatureControl: true,
        supportsReasoningEffort: false,
        supportsVerbosity: false
      }
    }))
    await refreshActiveModelCapabilities('google', 'gemini-2.5-flash')
    expect(canDisableThinkingBudget(activeModelCapabilities())).toBe(true)
  })
})
