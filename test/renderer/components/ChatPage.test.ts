import { beforeEach, describe, expect, it, vi } from 'vitest'
import { defineComponent, h, provide, reactive, ref } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'

function createDeferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((innerResolve) => {
    resolve = innerResolve
  })
  return { promise, resolve }
}

const passthrough = (name: string) =>
  defineComponent({
    name,
    template: '<div><slot /></div>'
  })

const clickStub = (name: string) =>
  defineComponent({
    name,
    emits: ['click'],
    template: '<button type="button" @click="$emit(\'click\', $event)"><slot /></button>'
  })

const buildAssistantMessage = (content: unknown) => ({
  id: 'm1',
  sessionId: 's1',
  orderSeq: 1,
  role: 'assistant' as const,
  content: JSON.stringify(content),
  status: 'sent' as const,
  isContextEdge: 0,
  metadata: JSON.stringify({
    model: 'dimcode-acp',
    provider: 'acp',
    reasoningStartTime: 1_200,
    reasoningEndTime: 4_500
  }),
  traceCount: 0,
  hasNestedExecutionAudit: false,
  createdAt: 1,
  updatedAt: 1
})

const buildSteerMessage = (text: string) => ({
  id: 'steer-user-1',
  sessionId: 's1',
  orderSeq: 2,
  role: 'user' as const,
  content: JSON.stringify({ text, files: [], links: [], search: false, think: false }),
  status: 'pending' as const,
  isContextEdge: 0,
  metadata: '{"inputReceipt":{"mode":"steer","readAt":null}}',
  traceCount: 0,
  hasNestedExecutionAudit: false,
  createdAt: 2,
  updatedAt: 2
})

type SetupOptions = {
  messages?: Array<Record<string, unknown>>
  sessions?: Array<Record<string, unknown>>
  isStreaming?: boolean
  streamingBlocks?: unknown[]
  currentStreamMessageId?: string | null
  currentStreamSessionId?: string | null
  currentSessionId?: string | null
  committedSessionId?: string | null
  pendingInputStorePatch?: Record<string, unknown>
  sessionKind?: 'regular' | 'subagent'
  activeSessionPatch?: Record<string, unknown>
  spotlightPendingJump?: { sessionId: string; messageId: string } | null
  deferStartupTasks?: boolean
  autoScrollEnabled?: boolean
  cachedMeasurements?: Readonly<Record<string, number>>
  mockChatSearch?: boolean
  modelVision?: boolean
  performanceReporter?: {
    recordChatSession: ReturnType<typeof vi.fn>
  }
}

const setup = async (options: SetupOptions = {}) => {
  vi.resetModules()
  vi.doUnmock('@/features/chat-page/composables/useChatSearch')

  const acpExtensions = reactive({
    requests: [],
    states: {},
    inspect: vi.fn(),
    dockedConversationId: null as string | null
  })
  vi.doMock('@/stores/acpExtensions', () => ({ useAcpExtensionsStore: () => acpExtensions }))

  const activeStatus = String(options.activeSessionPatch?.status ?? 'idle')
  const sessionStore = reactive({
    activeSession: {
      id: 's1',
      title: 'Session',
      projectDir: 'C:/repo',
      providerId: 'acp',
      modelId: 'dimcode-acp',
      status: activeStatus,
      sessionKind: options.sessionKind ?? 'regular',
      ...options.activeSessionPatch
    },
    activeSessionId: 's1',
    activeCompactionState: null as { status: 'idle' | 'compacting' | 'compacted' } | null,
    sessions: options.sessions ?? [
      {
        id: 's1',
        title: 'Session',
        agentId: 'default',
        status: activeStatus,
        projectDir: 'C:/repo',
        sessionKind: options.sessionKind ?? 'regular'
      }
    ],
    sendMessage: vi.fn().mockResolvedValue(undefined),
    fetchSessions: vi.fn().mockResolvedValue(undefined),
    selectSession: vi.fn().mockResolvedValue(undefined)
  })
  const messageStore = reactive({
    acknowledgedInteractions: new Map(),
    inFlightInteractions: new Map(),
    messages: options.messages ?? [
      buildAssistantMessage([
        {
          type: 'reasoning_content',
          content: 'thinking',
          status: 'success',
          timestamp: 1
        }
      ])
    ],
    isStreaming: options.isStreaming ?? false,
    streamingBlocks: options.streamingBlocks ?? [],
    currentStreamMessageId: options.currentStreamMessageId ?? null,
    streamRevision: 0,
    lastPersistedRevision: 0,
    currentSessionId: options.currentSessionId === undefined ? 's1' : options.currentSessionId,
    committedSessionId:
      options.committedSessionId === undefined ? 's1' : options.committedSessionId,
    committedSession:
      options.committedSessionId === null
        ? null
        : {
            id: options.committedSessionId ?? 's1'
          },
    currentStreamSessionId:
      options.currentStreamSessionId === undefined
        ? options.isStreaming
          ? 's1'
          : null
        : options.currentStreamSessionId,
    hasMoreHistory: false,
    isLoadingHistory: false,
    historyLoadError: false,
    messageIds: (
      options.messages ?? [
        buildAssistantMessage([
          {
            type: 'reasoning_content',
            content: 'thinking',
            status: 'success',
            timestamp: 1
          }
        ])
      ]
    ).map((message) => String(message.id)),
    messageCache: new Map(
      (
        options.messages ?? [
          buildAssistantMessage([
            {
              type: 'reasoning_content',
              content: 'thinking',
              status: 'success',
              timestamp: 1
            }
          ])
        ]
      ).map((message) => [String(message.id), message])
    ),
    getAssistantMessageBlocks: vi.fn((message: { content: string }) => JSON.parse(message.content)),
    getUserMessageContent: vi.fn((message: { content: string }) => JSON.parse(message.content)),
    getMessageMetadata: vi.fn((message: { metadata: string }) => JSON.parse(message.metadata)),
    loadMessages: vi.fn(),
    loadOlderMessages: vi.fn().mockResolvedValue(0),
    activateRecentSessionView: vi.fn().mockReturnValue(false),
    invalidateRecentSessionView: vi.fn(),
    applyPersistedMessageRecords: vi.fn(),
    clear: vi.fn(),
    clearStreamingState: vi.fn(),
    clearStreamingStateForOtherSession: vi.fn(),
    addOptimisticUserMessage: vi.fn().mockReturnValue('__optimistic_user_1'),
    removeOptimisticMessage: vi.fn()
  })
  messageStore.loadMessages.mockImplementation(async (sessionId: string) => {
    messageStore.currentSessionId = sessionId
    messageStore.committedSessionId = sessionId
    messageStore.committedSession = { id: sessionId }
    return { id: sessionId }
  })

  const pendingInputStore = reactive({
    items: [],
    queueItems: [],
    isAtCapacity: false,
    loadPendingInputs: vi.fn().mockResolvedValue(undefined),
    queueInput: vi.fn().mockResolvedValue(undefined),
    updateQueueInput: vi.fn().mockResolvedValue(undefined),
    moveQueueInput: vi.fn().mockResolvedValue(undefined),
    steerPendingInput: vi.fn().mockResolvedValue(undefined),
    deleteInput: vi.fn().mockResolvedValue(undefined),
    resolveBlockedInput: vi.fn().mockResolvedValue(undefined),
    clear: vi.fn(),
    ...options.pendingInputStorePatch
  })

  const modelStore = reactive({
    initialized: true,
    findChatSelectableModel: vi.fn((providerId: string, modelId: string) => ({
      providerId,
      providerName: providerId,
      model: {
        id: modelId,
        name: modelId,
        vision: options.modelVision ?? false
      }
    })),
    findModelByIdOrName: vi.fn((id: string) => ({
      model: {
        id,
        name: id === 'dimcode-acp' ? 'DimCode' : id
      }
    }))
  })
  const uiSettingsStore = reactive({
    autoScrollEnabled: options.autoScrollEnabled ?? true
  })
  const sidepanelStore = reactive({
    openTapeInspector: vi.fn()
  })

  const chatRespondToolInteraction = vi.fn().mockResolvedValue({ accepted: true })
  const chatClient = {
    sendMessage: vi.fn().mockResolvedValue({
      accepted: true,
      requestId: null,
      messageId: null
    }),
    steerActiveTurn: vi.fn().mockResolvedValue({
      accepted: true,
      message: buildSteerMessage('steer')
    }),
    cancelSubmission: vi.fn().mockResolvedValue({ cancelled: true }),
    stopStream: vi.fn().mockResolvedValue({ stopped: true }),
    respondToolInteraction: chatRespondToolInteraction
  }
  const sessionClient = {
    retryMessage: vi.fn().mockResolvedValue(undefined),
    deleteMessage: vi.fn().mockResolvedValue(undefined),
    editUserMessage: vi.fn().mockResolvedValue(undefined),
    forkSession: vi.fn().mockResolvedValue({ id: 'forked' }),
    compactSession: vi.fn().mockResolvedValue({
      compacted: true,
      state: {
        status: 'compacted',
        cursorOrderSeq: 3,
        summaryUpdatedAt: 123
      }
    })
  }
  const notify = vi.fn()
  const chatInputInsertWorkspaceReference = vi.fn().mockReturnValue(true)
  const chatInputTriggerAttach = vi.fn()
  const chatInputGetPendingSkillsSnapshot = vi.fn((): string[] => [])
  const chatInputGetDocumentSnapshot = vi.fn()
  const chatInputClearPendingSkills = vi.fn()
  const chatStatusBarOpenModelPicker = vi.fn(() => true)
  const attachmentPreparationStore = reactive({
    consumeInitialDraftRecovery: vi.fn(() => null),
    stageInitialDraftRecovery: vi.fn(),
    clear: vi.fn()
  })

  const spotlightStore = reactive({
    pendingMessageJump: options.spotlightPendingJump ?? null,
    clearPendingMessageJump: vi.fn(() => {
      spotlightStore.pendingMessageJump = null
    })
  })
  const startupDeferredTasks: Array<() => void | Promise<void>> = []

  vi.doMock('@/stores/ui/session', () => ({
    useSessionStore: () => sessionStore
  }))
  vi.doMock('@/features/chat-session/store', () => ({
    useChatSessionStore: () => sessionStore
  }))
  vi.doMock('@/stores/ui/message', () => ({
    useMessageStore: () => messageStore
  }))
  vi.doMock('@/stores/ui/pendingInput', () => ({
    usePendingInputStore: () => pendingInputStore
  }))
  vi.doMock('@/stores/ui/attachmentPreparation', () => ({
    useAttachmentPreparationStore: () => attachmentPreparationStore
  }))
  vi.doMock('@/stores/modelStore', () => ({
    useModelStore: () => modelStore
  }))
  vi.doMock('@/stores/uiSettingsStore', () => ({
    useUiSettingsStore: () => uiSettingsStore
  }))
  vi.doMock('@/stores/ui/sidepanel', () => ({
    useSidepanelStore: () => sidepanelStore
  }))
  vi.doMock('../../../src/renderer/api/ChatClient', () => ({
    createChatClient: vi.fn(() => chatClient)
  }))
  vi.doMock('@api/SessionClient', () => ({
    createSessionClient: vi.fn(() => sessionClient)
  }))
  vi.doMock('@renderer-notifications/rendererNotificationPort', () => ({
    notifyRenderer: notify
  }))
  vi.doMock('@/stores/ui/spotlight', () => ({
    useSpotlightStore: () => spotlightStore
  }))
  vi.doMock('@/lib/startupDeferred', () => ({
    scheduleStartupDeferredTask: vi.fn((task: () => void | Promise<void>) => {
      if (options.deferStartupTasks) {
        startupDeferredTasks.push(task)
      } else {
        void task()
      }
      return () => {}
    })
  }))
  vi.doMock('vue-i18n', () => ({
    useI18n: () => ({
      t: (key: string) => key,
      locale: { value: 'zh-CN' }
    })
  }))
  vi.doMock('@shadcn/components/ui/tooltip', () => ({
    TooltipProvider: passthrough('TooltipProvider')
  }))
  vi.doMock('@dc-ui/components/button', () => ({
    DcButton: clickStub('Button')
  }))
  vi.doMock('@shadcn/components/ui/alert-dialog', () => ({
    AlertDialog: defineComponent({
      name: 'AlertDialog',
      props: {
        open: {
          type: Boolean,
          default: false
        }
      },
      emits: ['update:open'],
      template: '<div v-if="open" class="alert-dialog-stub"><slot /></div>'
    }),
    AlertDialogAction: clickStub('AlertDialogAction'),
    AlertDialogAsyncAction: clickStub('AlertDialogAsyncAction'),
    AlertDialogCancel: clickStub('AlertDialogCancel'),
    AlertDialogContent: passthrough('AlertDialogContent'),
    AlertDialogDescription: passthrough('AlertDialogDescription'),
    AlertDialogFooter: passthrough('AlertDialogFooter'),
    AlertDialogHeader: passthrough('AlertDialogHeader'),
    AlertDialogTitle: passthrough('AlertDialogTitle')
  }))
  vi.doMock('@/components/chat/ChatTopBar.vue', () => ({
    default: defineComponent({
      name: 'ChatTopBar',
      props: {
        isReadOnly: {
          type: Boolean,
          default: false
        }
      },
      template: '<div class="chat-top-bar-stub" :data-read-only="String(isReadOnly)" />'
    })
  }))
  vi.doMock('@/components/chat/MessageList.vue', () => ({
    default: defineComponent({
      name: 'MessageList',
      props: {
        saveEdit: Function,
        messages: {
          type: Array,
          required: true
        },
        conversationId: {
          type: String,
          default: ''
        },
        ephemeralRateLimitBlock: {
          type: Object,
          default: null
        },
        ephemeralRateLimitMessageId: {
          type: String,
          default: null
        },
        isGenerating: {
          type: Boolean,
          default: false
        },
        traceMessageIds: {
          type: Array,
          default: () => []
        },
        isReadOnly: {
          type: Boolean,
          default: false
        },
        resolveCaptureParentId: {
          type: Function,
          default: undefined
        },
        beforeSpacerHeight: {
          type: Number,
          default: 0
        },
        afterSpacerHeight: {
          type: Number,
          default: 0
        },
        disableMarkdownVirtualization: {
          type: Boolean,
          default: false
        }
      },
      template:
        '<div class="message-list-stub" :data-read-only="String(isReadOnly)" :data-has-rate-limit="String(Boolean(ephemeralRateLimitBlock))" :data-disable-markdown-virtualization="String(disableMarkdownVirtualization)"><div data-message-window-origin aria-hidden="true" /><div v-for="message in messages" :key="message.renderKey ?? message.id" class="message-item-stub" :data-message-id="message.id" :data-render-key="message.renderKey ?? message.id"><span v-if="message.role === \'user\'">{{ message.content.text }}</span><span v-else>{{ message.content[0]?.content }}</span></div></div>'
    })
  }))
  vi.doMock('@/components/chat/ChatInputBox.vue', () => ({
    default: defineComponent({
      name: 'ChatInputBox',
      props: {
        modelValue: {
          type: String,
          default: ''
        },
        files: {
          type: Array,
          default: () => []
        },
        agentId: {
          type: String,
          default: 'deepchat'
        },
        isAcpSession: {
          type: Boolean,
          default: false
        },
        supportsVision: {
          type: Boolean,
          default: null
        },
        submitDisabled: {
          type: Boolean,
          default: false
        },
        queueSubmitEnabled: {
          type: Boolean,
          default: false
        },
        queueSubmitDisabled: {
          type: Boolean,
          default: false
        },
        isGenerating: {
          type: Boolean,
          default: false
        }
      },
      emits: [
        'update:modelValue',
        'update:files',
        'command-submit',
        'queue-submit',
        'submit',
        'switch-vision-model'
      ],
      setup(_, { expose }) {
        expose({
          triggerAttach: chatInputTriggerAttach,
          insertWorkspaceReference: chatInputInsertWorkspaceReference,
          getPendingSkillsSnapshot: chatInputGetPendingSkillsSnapshot,
          getDocumentSnapshot: chatInputGetDocumentSnapshot,
          clearPendingSkills: chatInputClearPendingSkills
        })
      },
      template:
        '<div class="chat-input-box-stub" :data-agent-id="agentId" :data-model-value="modelValue"><slot name="toolbar" /></div>'
    })
  }))
  vi.doMock('@/components/chat/ChatInputToolbar.vue', () => ({
    default: defineComponent({
      name: 'ChatInputToolbar',
      props: {
        isGenerating: {
          type: Boolean,
          default: false
        },
        hasInput: {
          type: Boolean,
          default: false
        },
        sendDisabled: {
          type: Boolean,
          default: false
        },
        queueDisabled: {
          type: Boolean,
          default: false
        },
        steerDisabled: {
          type: Boolean,
          default: false
        },
        isStopping: {
          type: Boolean,
          default: false
        }
      },
      emits: ['attach', 'queue', 'send', 'steer', 'stop'],
      template:
        '<div class="chat-input-toolbar-stub"><slot name="settings" /><button v-if="isGenerating && hasInput" data-testid="chat-steer-button" :disabled="steerDisabled" @click="$emit(\'steer\')" /><button v-if="isGenerating && !hasInput" data-testid="chat-stop-button" :disabled="isStopping" @click="$emit(\'stop\')" /></div>'
    })
  }))
  vi.doMock('@/components/chat/PendingInputLane.vue', () => ({
    default: defineComponent({
      name: 'PendingInputLane',
      props: {
        queueItems: {
          type: Array,
          default: () => []
        }
      },
      emits: ['steer-queue'],
      template:
        '<button class="pending-input-lane-stub" data-testid="pending-lane-steer" @click="$emit(\'steer-queue\', queueItems[0]?.id ?? \'queue-1\')" />'
    })
  }))
  vi.doMock('@/components/chat/ChatStatusBar.vue', () => ({
    default: defineComponent({
      name: 'ChatStatusBar',
      setup(_, { expose }) {
        expose({ openModelPicker: chatStatusBarOpenModelPicker })
        return () => h('div', { class: 'chat-status-bar-stub' })
      }
    })
  }))
  vi.doMock('@/components/chat/MemoryUpdateChip.vue', () => ({
    default: defineComponent({
      name: 'MemoryUpdateChip',
      props: {
        visible: {
          type: Boolean,
          default: true
        }
      },
      template: '<div class="memory-update-chip-stub" :data-visible="String(visible)" />'
    })
  }))
  vi.doMock('@/components/chat/MemoryTurnDialog.vue', () => ({
    default: defineComponent({
      name: 'MemoryTurnDialog',
      template: '<div class="memory-turn-dialog-stub" />'
    })
  }))
  vi.doMock('@/components/chat/ChatToolInteractionOverlay.vue', () => ({
    default: defineComponent({
      name: 'ChatToolInteractionOverlay',
      emits: ['respond'],
      template:
        '<button class="chat-tool-interaction-overlay-stub" @click="$emit(\'respond\', { kind: \'permission\', granted: true })" />'
    })
  }))
  const disposeChatSearch = vi.fn()
  if (options.mockChatSearch) {
    vi.doMock('@/features/chat-page/composables/useChatSearch', () => ({
      useChatSearch: () => ({
        isChatSearchOpen: ref(false),
        chatSearchQuery: ref(''),
        activeChatSearchIndex: ref(0),
        setChatSearchBarRef: vi.fn(),
        chatSearchResults: ref([]),
        closeChatSearch: vi.fn(),
        clearChatSearchState: vi.fn(),
        goToNextChatSearchMatch: vi.fn(),
        goToPreviousChatSearchMatch: vi.fn(),
        handleSearchKeydown: vi.fn(),
        disposeChatSearch
      })
    }))
  }
  vi.doMock('@/components/chat/ChatSearchBar.vue', () => ({
    default: defineComponent({
      name: 'ChatSearchBar',
      props: {
        modelValue: {
          type: String,
          default: ''
        },
        activeMatch: {
          type: Number,
          default: 0
        },
        totalMatches: {
          type: Number,
          default: 0
        }
      },
      emits: ['update:modelValue', 'previous', 'next', 'close'],
      setup(_, { expose }) {
        expose({
          focusInput: vi.fn(),
          selectInput: vi.fn()
        })
      },
      template:
        '<div class="chat-search-bar-stub" :data-active-match="String(activeMatch)" :data-total-matches="String(totalMatches)" />'
    })
  }))
  vi.doMock('@/components/trace/TraceDialog.vue', () => ({
    default: passthrough('TraceDialog')
  }))

  const { recentMessageMeasurementCache } =
    await import('@/composables/message/recentMessageMeasurementCache')
  recentMessageMeasurementCache.clear()
  if (options.cachedMeasurements) {
    recentMessageMeasurementCache.set('s1', options.cachedMeasurements)
    messageStore.activateRecentSessionView.mockReturnValue(true)
  }

  const ChatPage = (await import('@/features/chat-page/ChatPage.vue')).default
  const { RENDERER_PERFORMANCE_REPORTER } =
    await import('@/platform/performance/rendererPerformance')
  const Host = defineComponent({
    components: { ChatPage },
    setup() {
      if (options.performanceReporter) {
        provide(RENDERER_PERFORMANCE_REPORTER, options.performanceReporter as never)
      }
    },
    template: '<ChatPage session-id="s1" />'
  })
  const wrapper = mount(Host)

  await flushPromises()

  return {
    wrapper,
    acpExtensions,
    chatClient,
    chatRespondToolInteraction,
    sessionClient,
    sessionStore,
    sidepanelStore,
    notify,
    messageStore,
    pendingInputStore,
    spotlightStore,
    chatInputInsertWorkspaceReference,
    chatInputTriggerAttach,
    chatInputGetPendingSkillsSnapshot,
    chatInputGetDocumentSnapshot,
    chatInputClearPendingSkills,
    chatStatusBarOpenModelPicker,
    recentMessageMeasurementCache,
    disposeChatSearch,
    flushStartupDeferredTasks: async () => {
      while (startupDeferredTasks.length > 0) {
        const task = startupDeferredTasks.shift()
        if (task) {
          await task()
        }
      }
      await flushPromises()
    }
  }
}

describe('ChatPage', () => {
  beforeEach(() => {
    localStorage.clear()
  })

  it('bounds mounted message rows for long loaded histories', async () => {
    const messages = Array.from({ length: 300 }, (_, index) => ({
      ...buildAssistantMessage([
        {
          type: 'content',
          content: `message ${index}`,
          status: 'success',
          timestamp: index
        }
      ]),
      id: `m${index}`,
      orderSeq: index + 1,
      createdAt: index + 1,
      updatedAt: index + 1
    }))
    const { wrapper } = await setup({ messages })
    const messageList = wrapper.findComponent({ name: 'MessageList' })

    expect((messageList.props('messages') as unknown[]).length).toBeLessThanOrEqual(90)
    const resolveCaptureParentId = messageList.props('resolveCaptureParentId') as (
      messageId: string,
      parentId?: string
    ) => string | undefined
    expect(resolveCaptureParentId).toBeTypeOf('function')
    expect(resolveCaptureParentId('m150')).toBeUndefined()
    expect(messageList.props('beforeSpacerHeight')).toBeGreaterThan(0)
  })

  it('restores cached measurements before the first keyed-session render', async () => {
    const messages = Array.from({ length: 300 }, (_, index) => ({
      ...buildAssistantMessage([
        {
          type: 'content',
          content: `message ${index}`,
          status: 'success',
          timestamp: index
        }
      ]),
      id: `m${index}`,
      orderSeq: index + 1,
      createdAt: index + 1,
      updatedAt: index + 1
    }))
    const baseline = await setup({ messages, deferStartupTasks: true })
    const baselineBefore = Number(
      baseline.wrapper.findComponent({ name: 'MessageList' }).props('beforeSpacerHeight')
    )
    baseline.wrapper.unmount()

    const cached = await setup({
      messages,
      deferStartupTasks: true,
      cachedMeasurements: { m0: 500 }
    })
    const cachedBefore = Number(
      cached.wrapper.findComponent({ name: 'MessageList' }).props('beforeSpacerHeight')
    )

    expect(cachedBefore - baselineBefore).toBe(312)
    cached.wrapper.unmount()
  })

  it('docks the pending question surface and expands its chip into a panel', async () => {
    const { wrapper } = await setup({
      activeSessionPatch: { status: 'working' },
      messages: [
        buildAssistantMessage([
          {
            type: 'action',
            action_type: 'question_request',
            status: 'pending',
            tool_call: {
              id: 'tool-1',
              name: 'question',
              params: '{}'
            }
          }
        ])
      ]
    })

    expect(wrapper.find('.chat-tool-interaction-overlay-stub').exists()).toBe(true)
    expect(wrapper.find('[data-testid="agent-interaction-dock-bar"]').exists()).toBe(false)

    const overlay = wrapper.get('.chat-tool-interaction-overlay-stub')
    const panel = overlay.element.closest('[data-testid="agent-interaction-dock-panel"]')
    expect(panel?.classList.contains('interaction-dock-panel')).toBe(true)
    expect(
      panel?.querySelector('.interaction-dock-panel__body.dc-overscroll-contain')
    ).not.toBeNull()

    await wrapper.get('[data-testid="agent-interaction-dock-panel-header"]').trigger('click')
    expect(wrapper.find('.chat-tool-interaction-overlay-stub').exists()).toBe(false)
    const bar = wrapper.get('[data-testid="agent-interaction-dock-bar"]')
    expect(bar.find('[data-testid="agent-interaction-dock-question-chip"]').exists()).toBe(true)

    await wrapper.get('[data-testid="agent-interaction-dock-question-chip"]').trigger('click')
    expect(wrapper.find('.chat-tool-interaction-overlay-stub').exists()).toBe(true)
    expect(wrapper.find('[data-testid="agent-interaction-dock-question-chip"]').exists()).toBe(
      false
    )
  })

  it('releases a cold-session composer when another load commits the selected view', async () => {
    const pageRestore = createDeferred<null>()
    const { wrapper, messageStore, chatClient, flushStartupDeferredTasks } = await setup({
      messages: [],
      currentSessionId: 's1',
      committedSessionId: null,
      deferStartupTasks: true
    })
    messageStore.loadMessages.mockReturnValueOnce(pageRestore.promise)
    const input = wrapper.findComponent({ name: 'ChatInputBox' })

    input.vm.$emit('update:modelValue', 'first turn')
    await flushPromises()
    expect(wrapper.find('[data-testid="chat-session-loading-overlay"]').exists()).toBe(true)
    expect(input.props('submitDisabled')).toBe(true)

    const drainingStartupTasks = flushStartupDeferredTasks()
    await flushPromises()
    expect(messageStore.loadMessages).toHaveBeenCalledWith('s1', 100)

    messageStore.committedSessionId = 's1'
    messageStore.committedSession = { id: 's1' }
    await flushPromises()

    expect(wrapper.find('[data-testid="chat-session-loading-overlay"]').exists()).toBe(false)
    expect(input.props('submitDisabled')).toBe(false)
    input.vm.$emit('submit')
    await flushPromises()
    expect(chatClient.sendMessage).toHaveBeenCalledWith('s1', {
      text: 'first turn',
      files: []
    })

    pageRestore.resolve(null)
    await drainingStartupTasks
    wrapper.unmount()
  })

  it('hides the previous session behind a fixed viewport overlay until atomic commit', async () => {
    const targetLoad = createDeferred<void>()
    const { wrapper, messageStore } = await setup()
    messageStore.loadMessages.mockReturnValueOnce(
      targetLoad.promise.then(() => {
        messageStore.currentSessionId = 's2'
        messageStore.committedSessionId = 's2'
        messageStore.committedSession = { id: 's2' }
        return { id: 's2' }
      })
    )

    await wrapper.setProps({ sessionId: 's2' })
    await flushPromises()

    const viewportRegion = wrapper.get('[data-testid="chat-viewport-region"]')
    const scrollViewport = wrapper.get('[data-testid="chat-page"]')
    const loadingOverlay = wrapper.get('[data-testid="chat-session-loading-overlay"]')

    expect(loadingOverlay.get('[data-testid="chat-session-skeleton"]').exists()).toBe(true)
    expect(loadingOverlay.attributes('role')).toBe('status')
    expect(loadingOverlay.attributes('aria-busy')).toBe('true')
    expect(loadingOverlay.attributes('aria-label')).toBe('common.loading')
    expect(loadingOverlay.text()).not.toContain('common.loading')
    expect(loadingOverlay.element.parentElement).toBe(viewportRegion.element)
    expect(scrollViewport.element.parentElement).toBe(viewportRegion.element)
    expect(scrollViewport.find('[data-testid="chat-session-loading-overlay"]').exists()).toBe(false)
    expect(wrapper.findComponent({ name: 'MessageList' }).props('messages')).toEqual([])
    expect(messageStore.clear).not.toHaveBeenCalled()

    targetLoad.resolve()
    await flushPromises()

    expect(wrapper.find('[data-testid="chat-session-loading-overlay"]').exists()).toBe(false)
    wrapper.unmount()
  })

  it('does not compensate history scroll after switching sessions', async () => {
    const deferredHistoryLoad = createDeferred<number>()
    const deferredSessionLoad = createDeferred<unknown>()
    const messages = Array.from({ length: 100 }, (_, index) => ({
      ...buildAssistantMessage([
        { type: 'content', content: `message ${index}`, status: 'success', timestamp: index }
      ]),
      id: `history-${index}`,
      orderSeq: index + 1
    }))
    const { wrapper, messageStore } = await setup({ messages, deferStartupTasks: true })
    const chatPage = wrapper.get('[data-testid="chat-page"]').element as HTMLDivElement

    let scrollHeight = 1000
    let scrollTop = 40
    Object.defineProperty(chatPage, 'clientHeight', {
      configurable: true,
      get: () => 500
    })
    Object.defineProperty(chatPage, 'scrollHeight', {
      configurable: true,
      get: () => scrollHeight
    })
    Object.defineProperty(chatPage, 'scrollTop', {
      configurable: true,
      get: () => scrollTop,
      set: (value: number) => {
        scrollTop = value
      }
    })

    messageStore.hasMoreHistory = true
    messageStore.loadOlderMessages.mockReturnValueOnce(deferredHistoryLoad.promise)
    await wrapper.get('[data-testid="chat-page"]').trigger('wheel', { deltaY: -20 })
    await wrapper.get('[data-testid="chat-page"]').trigger('scroll')
    expect(messageStore.loadOlderMessages).not.toHaveBeenCalled()
    await wrapper.get('[data-testid="chat-page"]').trigger('scrollend')
    expect(messageStore.loadOlderMessages).toHaveBeenCalledOnce()

    messageStore.loadMessages.mockReturnValueOnce(
      deferredSessionLoad.promise.then((session) => {
        messageStore.currentSessionId = 's2'
        messageStore.committedSessionId = 's2'
        messageStore.committedSession = { id: 's2' }
        return session
      })
    )
    await wrapper.setProps({ sessionId: 's2' })
    scrollHeight = 1500

    deferredHistoryLoad.resolve(20)
    await flushPromises()

    expect(scrollTop).toBe(40)

    deferredSessionLoad.resolve(undefined)
    wrapper.unmount()
  })

  it('keeps touch ownership through momentum until scrollend', async () => {
    vi.useFakeTimers()
    try {
      const messages = Array.from({ length: 100 }, (_, index) => ({
        ...buildAssistantMessage([
          { type: 'content', content: `message ${index}`, status: 'success', timestamp: index }
        ]),
        id: `history-${index}`,
        orderSeq: index + 1
      }))
      const { wrapper, messageStore } = await setup({ messages, deferStartupTasks: true })
      const viewport = wrapper.get('[data-testid="chat-page"]')
      const chatPage = viewport.element as HTMLDivElement
      Object.defineProperty(chatPage, 'clientHeight', { configurable: true, get: () => 500 })
      Object.defineProperty(chatPage, 'scrollHeight', { configurable: true, get: () => 1200 })
      Object.defineProperty(chatPage, 'scrollTop', { configurable: true, get: () => 0 })
      messageStore.hasMoreHistory = true
      messageStore.loadOlderMessages.mockResolvedValue(1)

      await viewport.trigger('touchstart', { touches: [{ clientY: 100 }] })
      await viewport.trigger('touchmove', { touches: [{ clientY: 120 }] })
      await viewport.trigger('touchend')
      await vi.advanceTimersByTimeAsync(100)
      await viewport.trigger('scroll')
      await vi.advanceTimersByTimeAsync(100)

      expect(messageStore.loadOlderMessages).not.toHaveBeenCalled()
      await viewport.trigger('scrollend')
      await flushPromises()
      expect(messageStore.loadOlderMessages).toHaveBeenCalledOnce()
      wrapper.unmount()
    } finally {
      vi.useRealTimers()
    }
  })

  it('retries failed history loading even before the initial restore threshold', async () => {
    const messages = Array.from({ length: 20 }, (_, index) => ({
      ...buildAssistantMessage([
        { type: 'content', content: `message ${index}`, status: 'success', timestamp: index }
      ]),
      id: `history-${index}`,
      orderSeq: index + 1
    }))
    const { wrapper, messageStore } = await setup({ messages, deferStartupTasks: true })
    const chatPage = wrapper.get('[data-testid="chat-page"]').element as HTMLDivElement
    let scrollTop = 0
    Object.defineProperty(chatPage, 'clientHeight', { configurable: true, get: () => 500 })
    Object.defineProperty(chatPage, 'scrollHeight', { configurable: true, get: () => 1200 })
    Object.defineProperty(chatPage, 'scrollTop', {
      configurable: true,
      get: () => scrollTop,
      set: (value: number) => {
        scrollTop = value
      }
    })

    messageStore.hasMoreHistory = true
    messageStore.historyLoadError = true
    await flushPromises()

    const error = wrapper.get('[data-testid="history-load-error"]')
    expect(error.attributes('role')).toBe('alert')
    await wrapper.get('[data-testid="history-load-retry"]').trigger('click')
    await flushPromises()

    expect(messageStore.loadOlderMessages).toHaveBeenCalledOnce()
    wrapper.unmount()
  })

  it.each(['unchanged', 'failed'] as const)(
    'clears manual compaction feedback after %s without suppressing another session',
    async (outcome) => {
      const { wrapper, sessionClient, sessionStore } = await setup({
        activeSessionPatch: { providerId: 'openai', modelId: 'gpt-4' }
      })
      const deferredCompaction = createDeferred<void>()
      sessionClient.compactSession.mockImplementationOnce(async () => {
        await deferredCompaction.promise
        if (outcome === 'failed') throw new Error('Summary provider unavailable')
        return { compacted: false }
      })

      wrapper.findComponent({ name: 'ChatInputBox' }).vm.$emit('command-submit', '/compact')
      await flushPromises()
      expect(sessionClient.compactSession).toHaveBeenCalledWith('s1')
      sessionStore.activeSession.status = 'working'
      sessionStore.activeSession.id = 's2'
      sessionStore.activeSessionId = 's2'
      await wrapper.setProps({ sessionId: 's2' })
      await flushPromises()
      const messageList = wrapper.findComponent({ name: 'MessageList' })
      expect(messageList.props('messages').at(-1).id).toBe('__pending_assistant_generating_s2')

      deferredCompaction.resolve()
      await flushPromises()
      sessionStore.activeSession.id = 's1'
      sessionStore.activeSessionId = 's1'
      await wrapper.setProps({ sessionId: 's1' })
      await flushPromises()
      expect(messageList.props('messages').at(-1).id).toBe('__pending_assistant_generating_s1')
    }
  )

  it('uses restored compaction state without hiding a real assistant reply', async () => {
    const compaction = {
      ...buildAssistantMessage([]),
      id: 'compaction-1',
      metadata: JSON.stringify({ messageType: 'compaction', compactionStatus: 'compacting' })
    }
    const { wrapper, sessionStore, messageStore } = await setup({
      activeSessionPatch: { status: 'working', providerId: 'openai' },
      messages: [compaction]
    })
    sessionStore.activeCompactionState = { status: 'compacting' }
    await flushPromises()
    const messageList = wrapper.findComponent({ name: 'MessageList' })
    expect(messageList.props('messages').map((message: { id: string }) => message.id)).toEqual([
      'compaction-1'
    ])

    const reply = {
      ...buildAssistantMessage([{ type: 'content', content: 'Real reply', status: 'pending' }]),
      id: 'reply-1',
      orderSeq: 2,
      status: 'pending'
    }
    messageStore.messages.push(reply)
    messageStore.messageIds.push(reply.id)
    messageStore.messageCache.set(reply.id, reply)
    messageStore.lastPersistedRevision += 1
    await flushPromises()
    expect(messageList.props('messages').map((message: { id: string }) => message.id)).toEqual([
      'compaction-1',
      'reply-1'
    ])
  })

  it('shows a pending assistant row immediately after submitting before stream starts', async () => {
    const deferredSend = createDeferred<{ accepted: true; requestId: null; messageId: null }>()
    const { wrapper, chatClient, messageStore } = await setup()
    chatClient.sendMessage.mockReturnValueOnce(deferredSend.promise)
    const input = wrapper.findComponent({ name: 'ChatInputBox' })

    input.vm.$emit('update:modelValue', 'slow first token')
    await flushPromises()
    input.vm.$emit('submit')
    await flushPromises()

    const messageList = wrapper.findComponent({ name: 'MessageList' })
    const messages = messageList.props('messages') as Array<{ id: string; role: string }>
    expect(messageStore.addOptimisticUserMessage).toHaveBeenCalledWith('s1', {
      text: 'slow first token',
      files: []
    })
    expect(messages.some((message) => message.id.startsWith('__pending_assistant_'))).toBe(true)

    messageStore.isStreaming = true
    messageStore.currentStreamSessionId = 's1'
    await flushPromises()

    const streamingMessages = messageList.props('messages') as Array<{ id: string; role: string }>
    const pendingAssistant = streamingMessages.find((message) =>
      message.id.startsWith('__pending_assistant_')
    )
    expect(pendingAssistant).toBeDefined()

    const firstChunkMessage = {
      ...buildAssistantMessage([
        {
          type: 'content',
          content: 'first chunk',
          status: 'loading',
          timestamp: 2
        }
      ]),
      id: 'assistant-stream-1',
      orderSeq: 2,
      status: 'pending' as const
    }
    messageStore.currentStreamMessageId = firstChunkMessage.id
    messageStore.streamingBlocks = JSON.parse(firstChunkMessage.content)
    messageStore.messages.push(firstChunkMessage)
    messageStore.messageIds.push(firstChunkMessage.id)
    messageStore.messageCache.set(firstChunkMessage.id, firstChunkMessage)
    await flushPromises()

    const firstChunkMessages = messageList.props('messages') as Array<{
      id: string
      renderKey?: string
    }>
    const firstChunkAssistant = firstChunkMessages.find(
      (message) => message.id === firstChunkMessage.id
    )
    expect(
      firstChunkMessages.some((message) => message.id.startsWith('__pending_assistant_'))
    ).toBe(false)
    expect(firstChunkAssistant?.renderKey).toBe(pendingAssistant?.id)

    deferredSend.resolve({ accepted: true, requestId: null, messageId: null })
    await flushPromises()
  })

  it('announces regeneration while the retry request is pending', async () => {
    const { wrapper, sessionClient } = await setup({
      activeSessionPatch: { providerId: 'openai', modelId: 'gpt-4.1' }
    })
    const retry = createDeferred<{ accepted: false }>()
    sessionClient.retryMessage.mockReturnValueOnce(retry.promise)
    const status = wrapper.get('[data-testid="chat-generation-status"]')
    expect(status.text()).toBe('chat.notify.generationComplete')

    wrapper.getComponent({ name: 'MessageList' }).vm.$emit('retry', 'm1')
    await flushPromises()

    expect(sessionClient.retryMessage).toHaveBeenCalledWith('s1', 'm1')
    expect(wrapper.get('[data-testid="chat-page-shell"]').attributes('data-generating')).toBe(
      'false'
    )
    expect(status.text()).toBe('chat.toolCall.subagents.status.running')
    expect(wrapper.getComponent({ name: 'MessageList' }).props('messages')).toMatchObject([
      { role: 'assistant', status: 'pending', content: [] }
    ])

    retry.resolve({ accepted: false })
    await flushPromises()
    expect(status.text()).toBe('chat.notify.generationComplete')
    expect(wrapper.get('.message-list-stub').text()).toContain('thinking')
    wrapper.unmount()
  })

  it('shows the edited prompt and one empty reply before saving or retrying finishes', async () => {
    const { wrapper, sessionClient } = await setup({
      activeSessionPatch: { providerId: 'openai' },
      messages: [
        { ...buildSteerMessage('Original'), status: 'sent', metadata: '{}' },
        { ...buildAssistantMessage([{ type: 'content', content: 'Old reply' }]), orderSeq: 3 },
        { ...buildSteerMessage('Later'), id: 'u2', orderSeq: 4 }
      ]
    })
    const save = createDeferred<void>()
    const retry = createDeferred<{ accepted: true }>()
    sessionClient.editUserMessage.mockReturnValueOnce(save.promise)
    sessionClient.retryMessage.mockReturnValueOnce(retry.promise)
    const list = wrapper.getComponent({ name: 'MessageList' })
    const result = list.props('saveEdit')({ messageId: 'steer-user-1', text: 'Edited' })
    await flushPromises()
    expect(sessionClient.retryMessage).not.toHaveBeenCalled()
    expect(list.props('messages')).toMatchObject([
      { role: 'user', content: { text: 'Edited' } },
      { role: 'assistant', status: 'pending', content: [] }
    ])
    const pendingRow = list.get('.message-item-stub:last-child').element
    save.resolve()
    await flushPromises()
    expect(sessionClient.retryMessage).toHaveBeenCalledWith('s1', 'steer-user-1')
    expect(list.get('.message-item-stub:last-child').element).toBe(pendingRow)
    expect(list.text()).toBe('Edited')
    retry.resolve({ accepted: true })
    expect(await result).toBe(true)
    wrapper.unmount()
  })

  it('blocks duplicate stop requests while cancellation is pending', async () => {
    const stopping = createDeferred<{ stopped: boolean }>()
    const { wrapper, chatClient } = await setup({ isStreaming: true })
    chatClient.stopStream.mockReturnValueOnce(stopping.promise)
    const toolbar = wrapper.findComponent({ name: 'ChatInputToolbar' })

    toolbar.vm.$emit('stop')
    await flushPromises()
    expect(toolbar.props('isStopping')).toBe(true)

    toolbar.vm.$emit('stop')
    await flushPromises()
    expect(chatClient.stopStream).toHaveBeenCalledTimes(1)

    stopping.resolve({ stopped: true })
    await flushPromises()

    expect(toolbar.props('isStopping')).toBe(false)
  })

  it('follows a restored session after the observed message geometry grows', async () => {
    let nextFrameId = 1
    const rafCallbacks = new Map<number, FrameRequestCallback>()
    const resizeCallbacks: ResizeObserverCallback[] = []
    const originalResizeObserver = globalThis.ResizeObserver
    class TestResizeObserver {
      constructor(callback: ResizeObserverCallback) {
        resizeCallbacks.push(callback)
      }

      observe() {}
      unobserve() {}
      disconnect() {}
    }
    vi.stubGlobal('ResizeObserver', TestResizeObserver)
    const flushRaf = async () => {
      const callbacks = Array.from(rafCallbacks.values())
      rafCallbacks.clear()
      callbacks.forEach((cb) => cb(0))
      await flushPromises()
    }
    const rafSpy = vi.spyOn(window, 'requestAnimationFrame').mockImplementation((cb) => {
      const frameId = nextFrameId
      nextFrameId += 1
      rafCallbacks.set(frameId, cb)
      return frameId
    })
    const cancelRafSpy = vi.spyOn(window, 'cancelAnimationFrame').mockImplementation((frameId) => {
      rafCallbacks.delete(frameId)
    })

    try {
      const { wrapper, flushStartupDeferredTasks } = await setup({
        deferStartupTasks: true
      })
      const chatPage = wrapper.get('[data-testid="chat-page"]').element as HTMLDivElement

      let scrollHeight = 1200
      let scrollTop = 0
      Object.defineProperty(chatPage, 'clientHeight', {
        configurable: true,
        get: () => 500
      })
      Object.defineProperty(chatPage, 'scrollHeight', {
        configurable: true,
        get: () => scrollHeight
      })
      Object.defineProperty(chatPage, 'scrollTop', {
        configurable: true,
        get: () => scrollTop,
        set: (value: number) => {
          scrollTop = value
        }
      })

      await flushStartupDeferredTasks()
      await flushRaf()
      expect(scrollTop).toBe(700)

      scrollHeight = 1350
      resizeCallbacks.forEach((callback) => callback([], {} as ResizeObserver))
      await flushRaf()
      expect(scrollTop).toBe(850)

      wrapper.unmount()
    } finally {
      rafSpy.mockRestore()
      cancelRafSpy.mockRestore()
      if (originalResizeObserver) {
        vi.stubGlobal('ResizeObserver', originalResizeObserver)
      } else {
        Reflect.deleteProperty(globalThis, 'ResizeObserver')
      }
    }
  })

  it('does not commit restore after the user scrolls before loading completes', async () => {
    let nextFrameId = 1
    const rafCallbacks = new Map<number, FrameRequestCallback>()
    const flushRaf = async () => {
      const callbacks = Array.from(rafCallbacks.values())
      rafCallbacks.clear()
      callbacks.forEach((callback) => callback(0))
      await flushPromises()
    }
    const rafSpy = vi.spyOn(window, 'requestAnimationFrame').mockImplementation((callback) => {
      const frameId = nextFrameId
      nextFrameId += 1
      rafCallbacks.set(frameId, callback)
      return frameId
    })
    const cancelRafSpy = vi.spyOn(window, 'cancelAnimationFrame').mockImplementation((frameId) => {
      rafCallbacks.delete(frameId)
    })

    try {
      const { wrapper, flushStartupDeferredTasks } = await setup({ deferStartupTasks: true })
      const chatPage = wrapper.get('[data-testid="chat-page"]').element as HTMLDivElement
      let scrollTop = 420

      Object.defineProperty(chatPage, 'clientHeight', { configurable: true, get: () => 500 })
      Object.defineProperty(chatPage, 'scrollHeight', { configurable: true, get: () => 1200 })
      Object.defineProperty(chatPage, 'scrollTop', {
        configurable: true,
        get: () => scrollTop,
        set: (value: number) => {
          scrollTop = value
        }
      })
      rafCallbacks.clear()

      await wrapper.get('[data-testid="chat-page"]').trigger('wheel', { deltaY: -20 })
      await flushStartupDeferredTasks()
      await flushRaf()

      expect(scrollTop).toBe(420)
      expect(rafCallbacks.size).toBe(0)
      wrapper.unmount()
    } finally {
      rafSpy.mockRestore()
      cancelRafSpy.mockRestore()
    }
  })

  it('compensates queued measurements in the same frame without a later rollback', async () => {
    vi.useFakeTimers()
    let nextFrameId = 1
    const rafCallbacks = new Map<number, FrameRequestCallback>()
    const flushRaf = async () => {
      const callbacks = Array.from(rafCallbacks.values())
      rafCallbacks.clear()
      callbacks.forEach((callback) => callback(0))
      await flushPromises()
    }
    const rafSpy = vi.spyOn(window, 'requestAnimationFrame').mockImplementation((callback) => {
      const frameId = nextFrameId
      nextFrameId += 1
      rafCallbacks.set(frameId, callback)
      return frameId
    })
    const cancelRafSpy = vi.spyOn(window, 'cancelAnimationFrame').mockImplementation((frameId) => {
      rafCallbacks.delete(frameId)
    })

    try {
      const messages = Array.from({ length: 180 }, (_, index) => ({
        ...buildAssistantMessage([
          {
            type: 'content',
            content: `message ${index}`,
            status: 'success',
            timestamp: index
          }
        ]),
        id: `m${index}`,
        orderSeq: index + 1,
        createdAt: index + 1,
        updatedAt: index + 1
      }))
      const { wrapper } = await setup({ messages, deferStartupTasks: true })
      const chatPage = wrapper.get('[data-testid="chat-page"]').element as HTMLDivElement
      let scrollTop = 250

      Object.defineProperty(chatPage, 'clientHeight', {
        configurable: true,
        get: () => 500
      })
      Object.defineProperty(chatPage, 'scrollHeight', {
        configurable: true,
        get: () => 2000
      })
      Object.defineProperty(chatPage, 'scrollTop', {
        configurable: true,
        get: () => scrollTop,
        set: (value: number) => {
          scrollTop = value
        }
      })
      vi.spyOn(chatPage, 'getBoundingClientRect').mockReturnValue({ top: 0 } as DOMRect)
      const origin = wrapper.get('[data-message-window-origin]').element as HTMLElement
      vi.spyOn(origin, 'getBoundingClientRect').mockImplementation(
        () => ({ top: -scrollTop }) as DOMRect
      )
      rafCallbacks.clear()

      await wrapper.get('[data-testid="chat-page"]').trigger('wheel', { deltaY: -4 })
      wrapper.findComponent({ name: 'MessageList' }).vm.$emit('measure', {
        messageId: 'm0',
        height: 300
      })

      await vi.advanceTimersByTimeAsync(140)
      await flushRaf()

      expect(scrollTop).toBe(362)
      expect(rafCallbacks.size).toBe(2)
      await flushRaf()
      expect(rafCallbacks.size).toBe(0)
      wrapper.unmount()
    } finally {
      rafSpy.mockRestore()
      cancelRafSpy.mockRestore()
      vi.useRealTimers()
    }
  })

  it('opens the inline search with Ctrl+F and closes it with Escape', async () => {
    const { wrapper } = await setup()

    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'f', ctrlKey: true }))
    await flushPromises()
    expect(wrapper.find('.chat-search-bar-stub').exists()).toBe(true)
    expect(
      wrapper.find('.message-list-stub').attributes('data-disable-markdown-virtualization')
    ).toBe('true')

    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape' }))
    await flushPromises()
    expect(wrapper.find('.chat-search-bar-stub').exists()).toBe(false)
    expect(
      wrapper.find('.message-list-stub').attributes('data-disable-markdown-virtualization')
    ).toBe('false')
  })

  it('uses message-window coordinates for search jumps without loading history', async () => {
    let nextFrameId = 1
    const rafCallbacks = new Map<number, FrameRequestCallback>()
    const flushRaf = async () => {
      const callbacks = Array.from(rafCallbacks.values())
      rafCallbacks.clear()
      callbacks.forEach((callback) => callback(0))
      await flushPromises()
    }
    const rafSpy = vi.spyOn(window, 'requestAnimationFrame').mockImplementation((callback) => {
      const frameId = nextFrameId
      nextFrameId += 1
      rafCallbacks.set(frameId, callback)
      return frameId
    })
    const cancelRafSpy = vi.spyOn(window, 'cancelAnimationFrame').mockImplementation((frameId) => {
      rafCallbacks.delete(frameId)
    })
    const previousScrollIntoView = HTMLElement.prototype.scrollIntoView
    const scrollIntoView = vi.fn()
    Object.defineProperty(HTMLElement.prototype, 'scrollIntoView', {
      configurable: true,
      value: scrollIntoView
    })

    try {
      const messages = Array.from({ length: 180 }, (_, index) => ({
        ...buildAssistantMessage([
          {
            type: 'content',
            content: index === 0 || index === 20 ? `needle result ${index}` : `message ${index}`,
            status: 'success',
            timestamp: index
          }
        ]),
        id: `m${index}`,
        orderSeq: index + 1,
        createdAt: index + 1,
        updatedAt: index + 1
      }))
      const { wrapper, messageStore } = await setup({ messages, deferStartupTasks: true })
      const chatPage = wrapper.get('[data-testid="chat-page"]').element as HTMLDivElement
      const origin = wrapper.get('[data-message-window-origin]').element as HTMLDivElement

      let scrollTop = 30_000
      Object.defineProperty(chatPage, 'clientHeight', {
        configurable: true,
        get: () => 500
      })
      Object.defineProperty(chatPage, 'scrollHeight', {
        configurable: true,
        get: () => 40_000
      })
      Object.defineProperty(chatPage, 'scrollTop', {
        configurable: true,
        get: () => scrollTop,
        set: (value: number) => {
          scrollTop = value
        }
      })
      vi.spyOn(chatPage, 'getBoundingClientRect').mockReturnValue({
        top: 100
      } as DOMRect)
      vi.spyOn(origin, 'getBoundingClientRect').mockImplementation(
        () =>
          ({
            top: 180 - scrollTop
          }) as DOMRect
      )

      messageStore.hasMoreHistory = true
      await wrapper.get('[data-testid="chat-page"]').trigger('scroll')
      await flushRaf()

      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'f', metaKey: true }))
      await flushPromises()
      const searchBar = wrapper.findComponent({ name: 'ChatSearchBar' })
      searchBar.vm.$emit('update:modelValue', 'needle')
      await flushPromises()
      await new Promise((resolve) => setTimeout(resolve, 180))
      await flushPromises()
      await flushRaf()
      await flushRaf()

      expect(scrollTop).toBe(0)
      await wrapper.get('[data-testid="chat-page"]').trigger('scroll')
      expect(messageStore.loadOlderMessages).not.toHaveBeenCalled()

      searchBar.vm.$emit('next')
      await flushPromises()
      await flushRaf()
      await flushRaf()

      expect(scrollTop).toBe(80 + 20 * 188 - Math.round(500 / 3))
      expect(scrollIntoView).not.toHaveBeenCalled()

      const searchScrollCallCount = scrollIntoView.mock.calls.length
      scrollTop = 20_000
      await wrapper.get('[data-testid="chat-page"]').trigger('scroll')
      await flushRaf()
      await flushRaf()

      expect(scrollTop).toBe(20_000)
      expect(scrollIntoView).toHaveBeenCalledTimes(searchScrollCallCount)

      wrapper.unmount()
    } finally {
      rafSpy.mockRestore()
      cancelRafSpy.mockRestore()
      Object.defineProperty(HTMLElement.prototype, 'scrollIntoView', {
        configurable: true,
        value: previousScrollIntoView
      })
    }
  })

  it('keeps subagent sessions read-only while allowing their pending interaction', async () => {
    const { wrapper, chatClient, messageStore, acpExtensions, sessionStore } = await setup({
      sessionKind: 'subagent',
      messages: [
        buildAssistantMessage([
          {
            type: 'action',
            action_type: 'question_request',
            status: 'pending',
            tool_call: {
              id: 'tool-1',
              name: 'question',
              params: '{}'
            }
          }
        ])
      ],
      pendingInputStorePatch: {
        queueItems: [
          {
            id: 'p1',
            mode: 'queue',
            payload: { text: 'queued', files: [] }
          }
        ]
      }
    })

    expect(wrapper.find('.chat-top-bar-stub').attributes('data-read-only')).toBe('true')
    expect(wrapper.find('.message-list-stub').attributes('data-read-only')).toBe('true')
    expect(wrapper.find('.chat-input-box-stub').exists()).toBe(false)
    expect(wrapper.find('.pending-input-lane-stub').exists()).toBe(false)
    expect(wrapper.find('[data-testid="chat-composer-region"]').exists()).toBe(false)
    expect(wrapper.find('[data-testid="chat-read-only-interaction-region"]').exists()).toBe(true)
    expect(wrapper.find('.chat-tool-interaction-overlay-stub').exists()).toBe(true)
    expect(wrapper.findComponent({ name: 'ChatStatusBar' }).exists()).toBe(false)

    await wrapper.find('.chat-tool-interaction-overlay-stub').trigger('click')
    await flushPromises()

    expect(chatClient.respondToolInteraction).toHaveBeenCalledWith({
      sessionId: 's1',
      messageId: 'm1',
      toolCallId: 'tool-1',
      response: {
        kind: 'permission',
        granted: true
      }
    })
    expect(messageStore.loadMessages).toHaveBeenCalledWith('s1', undefined)
    expect(acpExtensions.dockedConversationId).toBeNull()
    sessionStore.activeSession.sessionKind = 'regular'
    await flushPromises()
    expect(acpExtensions.dockedConversationId).toBe('s1')
    sessionStore.activeSession.sessionKind = 'subagent'
    await flushPromises()
    expect(acpExtensions.dockedConversationId).toBeNull()
    wrapper.unmount()
  })

  it('consumes pending spotlight message jumps after loading the target session', async () => {
    vi.useFakeTimers()
    const scrollIntoView = vi.fn()
    Object.defineProperty(HTMLElement.prototype, 'scrollIntoView', {
      value: scrollIntoView,
      configurable: true
    })

    const { wrapper, spotlightStore } = await setup({
      spotlightPendingJump: {
        sessionId: 's1',
        messageId: 'm1'
      }
    })

    await flushPromises()
    await vi.advanceTimersByTimeAsync(32)
    await flushPromises()

    expect(wrapper.find('[data-message-id="m1"]').classes()).toContain('message-highlight')
    expect(scrollIntoView).not.toHaveBeenCalled()
    expect(spotlightStore.clearPendingMessageJump).toHaveBeenCalled()
    vi.useRealTimers()
  })
})
