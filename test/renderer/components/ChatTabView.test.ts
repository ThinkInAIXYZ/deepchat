import { flushPromises, mount } from '@vue/test-utils'
import { defineComponent, onUnmounted, provide, reactive } from 'vue'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

type SetupOptions = {
  collapsed?: boolean
  currentRoute?: 'newThread' | 'chat'
  selectedAgentId?: string | null
  chatSessionId?: string | null
  newConversationTargetAgentId?: string | null
  sessionError?: string | null
  activeSessionId?: string | null
  bootstrapActiveSessionId?: string | null
  bootstrapReject?: boolean
  performanceReporter?: {
    recordStartup: ReturnType<typeof vi.fn>
    observeStartupWorkload: ReturnType<typeof vi.fn>
  }
}

const setup = async (options: SetupOptions = {}) => {
  vi.resetModules()

  const { recentMessageMeasurementCache } =
    await import('@/composables/message/recentMessageMeasurementCache')
  recentMessageMeasurementCache.clear()
  let nextChatPageInstanceId = 1
  const chatPageMounts: Array<{ instanceId: number; sessionId: string }> = []

  const markStartupInteractive = vi.fn()
  const draftStore = reactive({ workspaceSessionId: null as string | null })
  const pageRouter = reactive({
    currentRoute: options.currentRoute ?? 'newThread',
    chatSessionId: options.chatSessionId ?? (options.currentRoute === 'chat' ? 'session-1' : null),
    initialize: vi.fn().mockResolvedValue(undefined)
  })
  const sessionStore = reactive({
    activeSession:
      options.currentRoute === 'chat'
        ? {
            projectDir: 'C:/repo',
            providerId: 'openai'
          }
        : null,
    activeSessionId:
      options.activeSessionId ??
      options.chatSessionId ??
      (options.currentRoute === 'chat' ? 'session-1' : null),
    error: options.sessionError ?? null,
    newConversationTargetAgentId: options.newConversationTargetAgentId ?? 'deepchat',
    hasLoadedInitialPage: false,
    applyBootstrapShell: vi.fn().mockImplementation(async ({ activeSessionId, activeSession }) => {
      sessionStore.activeSessionId = activeSessionId
      sessionStore.activeSession = activeSession
    }),
    fetchSessions: vi.fn().mockResolvedValue(undefined),
    setSessionProjectDir: vi.fn().mockResolvedValue(undefined),
    startNewConversation: vi.fn().mockResolvedValue(undefined)
  })
  const agentStore = reactive({
    selectedAgentId: options.selectedAgentId ?? null,
    setSelectedAgent: vi.fn((id: string) => {
      agentStore.selectedAgentId = id
    }),
    applyBootstrapAgents: vi.fn(),
    fetchAgents: vi.fn().mockResolvedValue(undefined)
  })
  const sidebarStore = reactive({
    collapsed: options.collapsed ?? false
  })
  const projectStore = reactive({
    selectedProject: null as { path: string } | null,
    selectProject: vi.fn(),
    applyBootstrapDefaultProjectPath: vi.fn(),
    refreshProjectSnapshot: vi.fn().mockResolvedValue(undefined)
  })
  const modelStore = {
    initialize: vi.fn().mockResolvedValue(undefined)
  }
  const ollamaStore = {
    initialize: vi.fn().mockResolvedValue(undefined)
  }

  vi.doMock('@/stores/ui/pageRouter', () => ({
    usePageRouterStore: () => pageRouter
  }))
  vi.doMock('@/stores/ui/draft', () => ({ useDraftStore: () => draftStore }))
  vi.doMock('@/stores/ui/session', () => ({
    useSessionStore: () => sessionStore
  }))
  vi.doMock('@/features/chat-session/store', () => ({
    useChatSessionStore: () => sessionStore
  }))
  vi.doMock('@/stores/ui/agent', () => ({
    useAgentStore: () => agentStore
  }))
  vi.doMock('@/stores/ui/sidebar', () => ({
    useSidebarStore: () => sidebarStore
  }))
  vi.doMock('@/stores/ui/project', () => ({
    useProjectStore: () => projectStore
  }))
  vi.doMock('@/stores/modelStore', () => ({
    useModelStore: () => modelStore
  }))
  vi.doMock('@/stores/ollamaStore', () => ({
    useOllamaStore: () => ollamaStore
  }))
  vi.doMock('@api/StartupClient', () => ({
    createStartupClient: () => ({
      getBootstrap: vi.fn().mockImplementation(async () => {
        if (options.bootstrapReject) {
          throw new Error('bootstrap failed')
        }

        return {
          startupRunId: 'run-1',
          activeSessionId:
            options.bootstrapActiveSessionId === undefined
              ? sessionStore.activeSessionId
              : options.bootstrapActiveSessionId,
          activeSession:
            options.bootstrapActiveSessionId === undefined
              ? sessionStore.activeSession
              : options.bootstrapActiveSessionId
                ? { ...sessionStore.activeSession, id: options.bootstrapActiveSessionId }
                : null,
          agents:
            agentStore.selectedAgentId === null
              ? []
              : [
                  {
                    id: agentStore.selectedAgentId,
                    name: agentStore.selectedAgentId
                  }
                ],
          defaultProjectPath: 'C:/repo',
          defaultChatWorkspacePath: null
        }
      })
    })
  }))
  vi.doMock('@/lib/startupDeferred', () => ({
    markStartupInteractive,
    scheduleStartupDeferredTask: vi.fn((task: () => void | Promise<void>) => {
      void task()
      return () => {}
    })
  }))
  vi.doMock('@api/ConfigClient', () => ({
    createConfigClient: () => ({
      getSetting: vi.fn().mockResolvedValue(undefined)
    })
  }))
  vi.doMock('vue-i18n', () => ({
    useI18n: () => ({
      t: (key: string) => key
    })
  }))
  vi.doMock('@iconify/vue', () => ({
    Icon: defineComponent({
      name: 'Icon',
      template: '<span data-testid="icon" />'
    })
  }))
  vi.doMock('@/components/sidepanel/ChatSidePanel.vue', () => ({
    default: defineComponent({
      name: 'ChatSidePanel',
      props: {
        sessionId: {
          type: String,
          default: null
        },
        workspacePath: {
          type: String,
          default: null
        }
      },
      template: '<div data-testid="chat-side-panel" />'
    })
  }))

  vi.doMock('@/components/browser/AgentBrowserPiP.vue', () => ({
    default: defineComponent({
      name: 'AgentBrowserPiP',
      template: '<div data-testid="agent-browser-pip-stub" />'
    })
  }))
  vi.doMock('@/components/computerUse/AgentComputerUsePiP.vue', () => ({
    default: defineComponent({
      name: 'AgentComputerUsePiP',
      template: '<div data-testid="agent-computer-use-pip-stub" />'
    })
  }))
  vi.doMock('@/pages/NewThreadPage.vue', () => ({
    default: defineComponent({
      name: 'NewThreadPage',
      template: '<div data-testid="new-thread-page" />'
    })
  }))
  vi.doMock('@/features/chat-page/ChatPage.vue', () => ({
    default: defineComponent({
      name: 'ChatPage',
      props: {
        sessionId: {
          type: String,
          required: true
        }
      },
      setup(props) {
        const sessionId = props.sessionId
        const instanceId = nextChatPageInstanceId
        nextChatPageInstanceId += 1
        const cachedHeight = recentMessageMeasurementCache.get(sessionId)?.message ?? null
        chatPageMounts.push({ instanceId, sessionId })
        onUnmounted(() => {
          recentMessageMeasurementCache.set(sessionId, { message: 321 })
        })
        return { cachedHeight, instanceId }
      },
      template:
        '<div data-testid="chat-page" :data-instance-id="instanceId" :data-cached-height="cachedHeight">{{ sessionId }}</div>'
    })
  }))

  const ChatTabView = (await import('@/apps/chat-main/ChatTabView.vue')).default
  const { RENDERER_PERFORMANCE_REPORTER } =
    await import('@/platform/performance/rendererPerformance')
  const Host = defineComponent({
    components: { ChatTabView },
    setup() {
      if (options.performanceReporter) {
        provide(RENDERER_PERFORMANCE_REPORTER, options.performanceReporter as never)
      }
    },
    template: '<ChatTabView />'
  })
  const wrapper = mount(Host)

  await flushPromises()
  await vi.runAllTimersAsync()
  await flushPromises()

  return {
    wrapper,
    draftStore,
    pageRouter,
    agentStore,
    modelStore,
    ollamaStore,
    projectStore,
    sessionStore,
    markStartupInteractive,
    chatPageMounts,
    recentMessageMeasurementCache
  }
}

describe('ChatTabView startup and routing', () => {
  beforeEach(() => {
    vi.useFakeTimers()
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  it('uses the draft workspace before sending and keeps the panel mounted when entering chat', async () => {
    const { wrapper, draftStore, projectStore, sessionStore, pageRouter } = await setup({
      selectedAgentId: 'deepchat'
    })
    draftStore.workspaceSessionId = 'draft-1'
    projectStore.selectedProject = { path: '/draft-project' }
    await flushPromises()
    const panel = wrapper.getComponent({ name: 'ChatSidePanel' })
    expect(panel.props()).toMatchObject({ sessionId: 'draft-1', workspacePath: '/draft-project' })
    panel.vm.$emit('update:workspacePath', '/selected-project')
    expect(projectStore.selectProject).toHaveBeenCalledWith('/selected-project', 'manual')
    pageRouter.currentRoute = 'chat'
    pageRouter.chatSessionId = 'draft-1'
    sessionStore.activeSession = { projectDir: '/selected-project', providerId: 'openai' }
    await flushPromises()
    expect(wrapper.getComponent({ name: 'ChatSidePanel' }).vm).toBe(panel.vm)
    expect(panel.props()).toMatchObject({
      sessionId: 'draft-1',
      workspacePath: '/selected-project'
    })
    panel.vm.$emit('update:workspacePath', '/another-project')
    expect(sessionStore.setSessionProjectDir).toHaveBeenCalledWith('draft-1', '/another-project')
    wrapper.unmount()
  })

  it('passes a null session id through fallback recovery when the snapshot is still usable', async () => {
    const { pageRouter, sessionStore } = await setup({
      collapsed: false,
      currentRoute: 'newThread',
      activeSessionId: null,
      sessionError: null
    })

    expect(sessionStore.fetchSessions).toHaveBeenCalledTimes(1)
    expect(pageRouter.initialize).toHaveBeenCalledWith({
      activeSessionId: null
    })
  })
})
