import { afterEach, describe, expect, it, vi } from 'vitest'
import { createPinia } from 'pinia'
import { defineComponent, nextTick, reactive, ref } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'
import type {
  EnvironmentSummary,
  SessionPageCursor
} from '../../../src/shared/types/agent-interface'

vi.mock('pinia', async () => vi.importActual<typeof import('pinia')>('pinia'))

type SetupOptions = {
  realDraggable?: boolean
  realDcButton?: boolean
  groupMode?: 'time' | 'project'
  selectedAgentId?: string | null
  filterAgentId?: string | null
  enabledAgents?: Array<{ id: string; name: string; type?: 'deepchat' | 'acp'; enabled?: boolean }>
  activeSession?: { id: string; agentId: string } | null
  hasActiveSession?: boolean
  hasLoadedInitialPage?: boolean
  sessions?: Array<{ id: string }>
  hasMore?: boolean
  loading?: boolean
  loadingMore?: boolean
  error?: string | null
  onLoadSessionGroupPage?: (input: {
    projectDirs?: Array<string | null>
    agentId?: string
    limit?: number
    cursor?: SessionPageCursor | null
  }) => Promise<{ hasMore: boolean; nextCursor: SessionPageCursor | null }>
  nextPages?: Array<{ items: Array<{ id: string }>; hasMore: boolean }>
  onLoadNextPage?: (sessionStore: {
    loadingMore: boolean
    sessions: Array<{ id: string }>
    hasMore: boolean
  }) => Promise<void>
  pinnedSessions?: Array<{ id: string; title: string; status: string; isPinned?: boolean }>
  groups?: Array<{
    id: string
    label: string
    labelKey?: string
    sessions: Array<{
      id: string
      title: string
      status: string
      isPinned?: boolean
      projectDir?: string
      updatedAt?: number
    }>
  }>
  remoteStatus?: {
    enabled: boolean
    state: 'disabled' | 'stopped' | 'starting' | 'running' | 'backoff' | 'error'
  }
  collapsed?: boolean
  platform?: 'darwin' | 'win32' | 'linux'
  projectEnvironments?: Array<Partial<EnvironmentSummary> & Pick<EnvironmentSummary, 'path'>>
  projects?: Array<{ path: string }>
  archivedProjectEnvironments?: Array<
    Partial<EnvironmentSummary> & Pick<EnvironmentSummary, 'path'>
  >
  removedProjectEnvironments?: Array<Partial<EnvironmentSummary> & Pick<EnvironmentSummary, 'path'>>
  openFolderPickerResult?: string | null
  openFolderPickerError?: Error
  setGroupModeError?: Error
  defaultChatWorkspacePath?: string | null
  defaultProjectPath?: string | null
  projectSnapshotReady?: boolean
  currentRouteName?: string
}

const createEnvironment = (
  environment: Partial<EnvironmentSummary> & Pick<EnvironmentSummary, 'path'>,
  fallbackStatus: EnvironmentSummary['status'] = 'active'
): EnvironmentSummary => {
  const status = environment.status ?? fallbackStatus
  return {
    path: environment.path,
    name: environment.name ?? environment.path.split(/[\\/]/).pop() ?? environment.path,
    sessionCount: environment.sessionCount ?? 1,
    lastUsedAt: environment.lastUsedAt ?? 0,
    isTemp: environment.isTemp ?? false,
    exists: environment.exists ?? true,
    status,
    sortOrder: environment.sortOrder ?? 0,
    archivedAt:
      environment.archivedAt !== undefined
        ? environment.archivedAt
        : status === 'archived'
          ? 100
          : null,
    removedAt:
      environment.removedAt !== undefined
        ? environment.removedAt
        : status === 'removed'
          ? 100
          : null
  }
}

const TEST_TIMEOUT_MS = 20000

const createDomRect = (left: number, top: number, width: number, height: number): DOMRect =>
  ({
    x: left,
    y: top,
    left,
    top,
    width,
    height,
    right: left + width,
    bottom: top + height,
    toJSON: () => ({})
  }) as DOMRect

const dispatchWindowKeydown = (
  key: string,
  modifiers: Partial<
    Pick<KeyboardEventInit, 'altKey' | 'ctrlKey' | 'metaKey' | 'repeat' | 'shiftKey'>
  > = {}
) =>
  window.dispatchEvent(
    new KeyboardEvent('keydown', {
      key,
      bubbles: true,
      cancelable: true,
      ...modifiers
    })
  )

const flushSidebarFillFrame = async () => {
  vi.advanceTimersByTime(16)
  await flushPromises()
}

const setSidebarListSize = (
  wrapper: { get: (selector: string) => { element: Element } },
  sizes: {
    scrollHeight: number
    clientHeight: number
  }
) => {
  const listElement = wrapper.get('.session-list').element
  Object.defineProperty(listElement, 'scrollHeight', {
    configurable: true,
    value: sizes.scrollHeight
  })
  Object.defineProperty(listElement, 'clientHeight', {
    configurable: true,
    value: sizes.clientHeight
  })
}

const mountedWrappers: Array<{ unmount: () => void }> = []

const trackMountedWrapper = <T extends { unmount: () => void }>(wrapper: T): T => {
  let mounted = true
  const originalUnmount = wrapper.unmount.bind(wrapper)

  wrapper.unmount = () => {
    if (!mounted) {
      return
    }

    mounted = false
    const wrapperIndex = mountedWrappers.indexOf(wrapper)
    if (wrapperIndex !== -1) {
      mountedWrappers.splice(wrapperIndex, 1)
    }
    originalUnmount()
  }

  mountedWrappers.push(wrapper)
  return wrapper
}

afterEach(() => {
  mountedWrappers.splice(0).forEach((wrapper) => wrapper.unmount())
  vi.restoreAllMocks()
  vi.clearAllTimers()
  vi.useRealTimers()
  vi.unstubAllGlobals()
})

const setup = async (options: SetupOptions = {}) => {
  vi.resetModules()
  vi.useFakeTimers()

  const operations: string[] = []
  const filteredGroups = reactive(options.groups ?? [])
  const remoteStatus = options.remoteStatus ?? {
    enabled: false,
    state: 'disabled' as const
  }
  const agentStore = reactive({
    selectedAgentId: options.selectedAgentId !== undefined ? options.selectedAgentId : 'deepchat',
    filterAgentId:
      options.filterAgentId !== undefined
        ? options.filterAgentId
        : (options.selectedAgentId ?? 'deepchat'),
    selectedAgentName: 'DeepChat',
    enabledAgents: (options.enabledAgents ?? [
      { id: 'acp-a', name: 'ACP A', type: 'acp' as const, enabled: true }
    ]) as Array<{ id: string; name: string; type: 'deepchat' | 'acp'; enabled: boolean }>,
    setSelectedAgent: vi.fn((id: string | null) => {
      operations.push(`set:${id ?? 'all'}`)
      agentStore.selectedAgentId = id
    }),
    setFilterAgent: vi.fn((id: string | null) => {
      agentStore.filterAgentId = id
    })
  })

  const sessionStore = reactive({
    groupMode: (options.groupMode ?? 'time') as 'time' | 'project',
    activeSessionId: (options.activeSession?.id ?? 'session-1') as string | null,
    activeSession: options.activeSession ?? null,
    hasActiveSession: options.hasActiveSession ?? true,
    hasLoadedInitialPage: options.hasLoadedInitialPage ?? true,
    sessions: (options.sessions ?? []) as Array<{ id: string }>,
    hasMore: options.hasMore ?? false,
    loading: options.loading ?? false,
    loadingMore: options.loadingMore ?? false,
    error: options.error ?? null,
    historyRevision: 0,
    loadSessionGroupPage: vi.fn(async (input) =>
      options.onLoadSessionGroupPage
        ? options.onLoadSessionGroupPage(input)
        : { hasMore: false, nextCursor: null }
    ),
    loadNextPage: vi.fn(async () => {
      if (options.onLoadNextPage) {
        await options.onLoadNextPage(sessionStore)
        return
      }

      const nextPage = (options.nextPages ?? []).shift()
      if (!nextPage) {
        sessionStore.hasMore = false
        return
      }
      sessionStore.sessions = [...sessionStore.sessions, ...nextPage.items]
      sessionStore.hasMore = nextPage.hasMore
    }),
    startNewConversation: vi.fn().mockResolvedValue(undefined),
    selectSession: vi.fn(async (id: string) => {
      operations.push(`select:${id}`)
      sessionStore.activeSessionId = id
    }),
    closeSession: vi.fn(async () => {
      operations.push('close')
      sessionStore.hasActiveSession = false
      sessionStore.activeSessionId = null
    }),
    renameSession: vi.fn(async (id: string, title: string) => {
      operations.push(`rename:${id}:${title}`)
    }),
    clearSessionMessages: vi.fn(async (id: string) => {
      operations.push(`clear:${id}`)
    }),
    deleteSession: vi.fn(async (id: string) => {
      operations.push(`delete:${id}`)
    }),
    toggleSessionPinned: vi.fn(async (id: string, pinned: boolean) => {
      operations.push(`pin:${id}:${pinned}`)
    }),
    setGroupMode: vi.fn(async (mode: 'time' | 'project') => {
      if (options.setGroupModeError) {
        throw options.setGroupModeError
      }
      sessionStore.groupMode = mode
    }),
    toggleGroupMode: vi.fn(),
    getPinnedSessions: vi.fn(() => options.pinnedSessions ?? []),
    getFilteredGroups: vi.fn(() => filteredGroups)
  })

  const themeStore = reactive({
    isDark: false
  })
  const sidebarStore = reactive({
    collapsed: options.collapsed ?? false,
    toggleSidebar: vi.fn(() => {
      sidebarStore.collapsed = !sidebarStore.collapsed
    }),
    setCollapsed: vi.fn((value: boolean) => {
      sidebarStore.collapsed = value
    })
  })
  const pageRouterStore = reactive({
    goToNewThread: vi.fn()
  })
  const projectStore = reactive({
    projects: options.projects ?? [],
    environments: (options.projectEnvironments ?? []).map((environment) =>
      createEnvironment(environment)
    ),
    archivedEnvironments: (options.archivedProjectEnvironments ?? []).map((environment) =>
      createEnvironment(environment, 'archived')
    ),
    removedEnvironments: (options.removedProjectEnvironments ?? []).map((environment) =>
      createEnvironment(environment, 'removed')
    ),
    error: null as string | null,
    defaultChatWorkspacePath: options.defaultChatWorkspacePath ?? null,
    defaultProjectPath: options.defaultProjectPath ?? null,
    snapshotReady: options.projectSnapshotReady ?? true,
    refreshProjectSnapshot: vi.fn().mockResolvedValue(undefined),
    reorderEnvironments: vi.fn().mockResolvedValue(undefined),
    archiveEnvironment: vi.fn().mockResolvedValue(undefined),
    openDirectory: vi.fn().mockResolvedValue(undefined),
    setDefaultProject: vi.fn().mockResolvedValue(undefined),
    openFolderPicker: vi.fn(async () => {
      if (options.openFolderPickerError) {
        throw options.openFolderPickerError
      }
      return options.openFolderPickerResult ?? null
    }),
    selectProject: vi.fn((path: string | null, source?: string) => {
      operations.push(`project:${path ?? 'none'}:${source ?? 'default'}`)
    })
  })
  const spotlightStore = reactive({
    open: false,
    toggleSpotlight: vi.fn(() => {
      spotlightStore.open = !spotlightStore.open
    })
  })
  const router = {
    currentRoute: ref({
      name: options.currentRouteName ?? 'chat',
      query: {},
      params: {}
    }),
    hasRoute: vi.fn((name: string) => ['chat', 'plugins', 'plugins-detail'].includes(String(name))),
    push: vi.fn(async (location: { name?: string }) => {
      router.currentRoute.value = {
        name: location.name ?? router.currentRoute.value.name,
        query: {},
        params: {}
      }
    }),
    replace: vi.fn(async (location: { name?: string }) => {
      router.currentRoute.value = {
        name: location.name ?? router.currentRoute.value.name,
        query: {},
        params: {}
      }
    })
  }
  const settingsClient = {
    openSettings: vi.fn().mockResolvedValue({ windowId: 99 })
  }
  const deviceClient = {
    getDeviceInfo: vi.fn().mockResolvedValue({
      platform: options.platform ?? 'darwin',
      osVersion: '',
      osVersionMetadata: []
    })
  }
  const remoteControlClient = {
    listRemoteChannels: vi.fn(async () => [
      {
        id: 'telegram' as const,
        titleKey: 'settings.remote.telegram.title',
        descriptionKey: 'settings.remote.telegram.description',
        supportsCronDelivery: true
      },
      {
        id: 'feishu' as const,
        titleKey: 'settings.remote.feishu.title',
        descriptionKey: 'settings.remote.feishu.description',
        supportsCronDelivery: true
      },
      {
        id: 'qqbot' as const,
        titleKey: 'settings.remote.qqbot.title',
        descriptionKey: 'settings.remote.qqbot.description',
        supportsCronDelivery: false
      },
      {
        id: 'discord' as const,
        titleKey: 'settings.remote.discord.title',
        descriptionKey: 'settings.remote.discord.description',
        supportsCronDelivery: true
      },
      {
        id: 'weixin-ilink' as const,
        titleKey: 'settings.remote.weixinIlink.title',
        descriptionKey: 'settings.remote.weixinIlink.description',
        supportsCronDelivery: true
      }
    ]),
    getChannelStatus: vi.fn(
      async (channel: 'telegram' | 'feishu' | 'qqbot' | 'discord' | 'weixin-ilink') =>
        channel === 'telegram'
          ? {
              channel: 'telegram' as const,
              enabled: remoteStatus.enabled,
              state: remoteStatus.state,
              pollOffset: 0,
              bindingCount: 0,
              allowedUserCount: 0,
              lastError: null,
              botUser: null
            }
          : {
              channel:
                channel === 'weixin-ilink'
                  ? ('weixin-ilink' as const)
                  : channel === 'discord'
                    ? ('discord' as const)
                    : channel === 'qqbot'
                      ? ('qqbot' as const)
                      : ('feishu' as const),
              enabled: false,
              state: 'disabled' as const,
              ...(channel === 'discord'
                ? {
                    bindingCount: 0,
                    pairedChannelCount: 0,
                    lastError: null,
                    botUser: null
                  }
                : channel === 'qqbot'
                  ? {
                      bindingCount: 0,
                      pairedUserCount: 0,
                      lastError: null,
                      botUser: null
                    }
                  : channel === 'weixin-ilink'
                    ? {
                        bindingCount: 0,
                        accountCount: 0,
                        connectedAccountCount: 0,
                        lastError: null,
                        accounts: []
                      }
                    : {
                        bindingCount: 0,
                        pairedUserCount: 0,
                        lastError: null,
                        botUser: null
                      })
            }
    ),
    getTelegramStatus: vi.fn().mockResolvedValue({
      enabled: remoteStatus.enabled,
      state: remoteStatus.state,
      pollOffset: 0,
      bindingCount: 0,
      allowedUserCount: 0,
      lastError: null,
      botUser: null
    })
  }

  vi.doMock('@/stores/ui/agent', () => ({
    useAgentStore: () => agentStore
  }))
  vi.doMock('@/stores/ui/session', () => ({
    useSessionStore: () => sessionStore
  }))
  vi.doMock('@/features/chat-session/store', () => ({
    useChatSessionStore: () => sessionStore
  }))
  vi.doMock('@/stores/ui/sidebar', () => ({
    useSidebarStore: () => sidebarStore
  }))
  vi.doMock('@/stores/theme', () => ({
    useThemeStore: () => themeStore
  }))
  vi.doMock('@/stores/ui/pageRouter', () => ({
    usePageRouterStore: () => pageRouterStore
  }))
  vi.doMock('@/stores/ui/project', () => ({
    useProjectStore: () => projectStore
  }))
  vi.doMock('@/stores/ui/spotlight', () => ({
    useSpotlightStore: () => spotlightStore
  }))
  vi.doMock('@api/SettingsClient', () => ({
    createSettingsClient: vi.fn(() => settingsClient)
  }))
  vi.doMock('@api/DeviceClient', () => ({
    createDeviceClient: vi.fn(() => deviceClient)
  }))
  vi.doMock('@api/RemoteControlClient', () => ({
    createRemoteControlClient: vi.fn(() => remoteControlClient)
  }))
  const notifyRenderer = vi.fn()
  vi.doMock('@renderer-notifications/rendererNotificationPort', () => ({
    notifyRenderer
  }))
  vi.doMock('vue-i18n', () => ({
    useI18n: () => ({
      t: (key: string) => key
    })
  }))
  vi.doMock('vue-router', () => ({
    useRouter: () => router
  }))

  const passthrough = defineComponent({
    template: '<div><slot /></div>'
  })

  const slotOnlyStub = defineComponent({
    template: '<slot />'
  })

  const dialogStub = defineComponent({
    props: {
      open: {
        type: Boolean,
        default: false
      }
    },
    template: '<div v-if="open"><slot /></div>'
  })

  const buttonStub = defineComponent({
    props: {
      icon: {
        type: String,
        default: ''
      }
    },
    emits: ['click'],
    template:
      '<button v-bind="$attrs" @click="$emit(\'click\', $event)"><span v-if="icon">{{ icon }}</span><slot /></button>'
  })

  const contextMenuItemStub = defineComponent({
    emits: ['select'],
    template: '<button type="button" @click="$emit(\'select\')"><slot /></button>'
  })

  const draggableStub = defineComponent({
    name: 'draggable',
    props: {
      modelValue: {
        type: Array,
        default: () => []
      },
      disabled: {
        type: Boolean,
        default: false
      }
    },
    emits: ['start', 'end', 'update:modelValue'],
    template:
      '<div data-testid="project-group-draggable" :data-disabled="String(disabled)"><slot v-for="item in modelValue" name="item" :element="item" /></div>'
  })

  const dropdownMenuItemStub = defineComponent({
    props: {
      disabled: {
        type: Boolean,
        default: false
      }
    },
    emits: ['select'],
    template:
      '<button type="button" :disabled="disabled" @click="$emit(\'select\')"><slot /></button>'
  })

  if (options.realDraggable) vi.doUnmock('vuedraggable')
  else vi.doMock('vuedraggable', () => ({ default: draggableStub }))
  vi.doMock('@shadcn/components/ui/dropdown-menu', () => ({
    DropdownMenu: passthrough,
    DropdownMenuTrigger: passthrough,
    DropdownMenuContent: passthrough,
    DropdownMenuItem: dropdownMenuItemStub,
    DropdownMenuSeparator: passthrough
  }))

  const WindowSideBar = (await import('@/components/WindowSideBar.vue')).default
  const tooltipStubs = options.realDcButton
    ? {}
    : {
        TooltipProvider: passthrough,
        Tooltip: slotOnlyStub,
        TooltipContent: passthrough,
        TooltipTrigger: slotOnlyStub,
        DcButton: buttonStub
      }
  const wrapper = trackMountedWrapper(
    mount(WindowSideBar, {
      attachTo: options.realDcButton ? document.body : undefined,
      global: {
        plugins: [createPinia()],
        stubs: {
          ...tooltipStubs,
          ContextMenu: passthrough,
          ContextMenuTrigger: passthrough,
          ContextMenuContent: passthrough,
          ContextMenuSeparator: passthrough,
          ContextMenuItem: contextMenuItemStub,
          draggable: options.realDraggable ? false : draggableStub,
          Dialog: dialogStub,
          DialogContent: passthrough,
          DialogDescription: passthrough,
          DialogFooter: passthrough,
          DialogHeader: passthrough,
          DialogTitle: passthrough,
          AgentAvatar: true,
          Icon: true,
          ModelIcon: true
        }
      }
    })
  )

  await flushPromises()

  return {
    wrapper,
    operations,
    agentStore,
    sessionStore,
    settingsClient,
    deviceClient,
    remoteControlClient,
    spotlightStore,
    router,
    pageRouterStore,
    sidebarStore,
    projectStore,
    notifyRenderer,
    filteredGroups
  }
}

describe('WindowSideBar agent switch', () => {
  it.each([null, 'deepchat', 'acp-a'])(
    'keeps the active conversation when selecting the checked %s filter',
    async (id) => {
      const { wrapper, agentStore, sessionStore } = await setup({
        selectedAgentId: id,
        filterAgentId: id,
        activeSession: { id: 'active-conversation', agentId: 'deepchat' },
        enabledAgents: [
          { id: 'deepchat', name: 'DeepChat', type: 'deepchat', enabled: true },
          { id: 'acp-a', name: 'ACP A', type: 'acp', enabled: true }
        ]
      })

      const item =
        id === null
          ? '[data-testid="sidebar-agent-all-button"]'
          : `[data-testid="sidebar-agent-button"][data-agent-id="${id}"]`
      expect(wrapper.get(item).attributes('role')).toBe('menuitemradio')
      expect(wrapper.get(item).attributes('aria-checked')).toBe('true')
      await wrapper.get(item).trigger('click')
      await flushPromises()

      expect(sessionStore.closeSession).not.toHaveBeenCalled()
      expect(agentStore.setSelectedAgent).not.toHaveBeenCalled()
      expect(sessionStore.activeSessionId).toBe('active-conversation')
      expect(agentStore.filterAgentId).toBe(id)
    },
    TEST_TIMEOUT_MS
  )

  it.each([null, 'acp-a'])('changes only history filtering when selecting %s', async (id) => {
    const { wrapper, agentStore, sessionStore, router } = await setup()
    await (wrapper.vm as any).handleAgentSelect(id)
    expect(agentStore.setFilterAgent).toHaveBeenCalledWith(id)
    expect(agentStore.filterAgentId).toBe(id)
    expect(agentStore.selectedAgentId).toBe('deepchat')
    expect(sessionStore.closeSession).not.toHaveBeenCalled()
    expect(router.push).not.toHaveBeenCalled()
  })

  it.each([null, 'deepchat'])(
    'preserves the explicit %s filter when the active conversation uses another Agent',
    async (filterAgentId) => {
      const { wrapper, sessionStore } = await setup({
        selectedAgentId: 'acp-a',
        filterAgentId,
        activeSession: {
          id: 'session-acp',
          agentId: 'acp-a'
        },
        enabledAgents: [
          { id: 'deepchat', name: 'DeepChat', type: 'deepchat', enabled: true },
          { id: 'acp-a', name: 'ACP A', type: 'acp', enabled: true }
        ]
      })

      await wrapper.vm.$nextTick()

      expect(
        wrapper.get(`[data-agent-id="${filterAgentId ?? '__all__'}"]`).attributes('data-selected')
      ).toBe('true')
      expect(wrapper.get('[data-agent-id="acp-a"]').attributes('data-selected')).toBe('false')
      expect(sessionStore.getPinnedSessions).toHaveBeenCalledWith(filterAgentId)
      expect(sessionStore.getFilteredGroups).toHaveBeenCalledWith(filterAgentId)
    },
    TEST_TIMEOUT_MS
  )

  it(
    'collapses and expands pinned sessions from the pinned folder header',
    async () => {
      const { wrapper } = await setup({
        pinnedSessions: [
          {
            id: 'pinned-1',
            title: 'Pinned Session',
            status: 'none'
          }
        ]
      })

      await wrapper.vm.$nextTick()

      expect(wrapper.text()).toContain('chat.sidebar.pinned')
      expect(wrapper.text()).toContain('Pinned Session')

      await wrapper.find('[data-group-id="__pinned__"]').trigger('click')
      await wrapper.vm.$nextTick()

      expect(wrapper.get('[data-group-id="__pinned__"]').attributes('aria-expanded')).toBe('false')

      await wrapper.find('[data-group-id="__pinned__"]').trigger('click')
      await wrapper.vm.$nextTick()

      expect(wrapper.get('[data-group-id="__pinned__"]').attributes('aria-expanded')).toBe('true')
    },
    TEST_TIMEOUT_MS
  )

  it(
    'starts new conversations from project folder headers only in project grouping',
    async () => {
      const { wrapper, projectStore, router, sessionStore } = await setup({
        currentRouteName: 'plugins',
        groupMode: 'project',
        projectEnvironments: [{ path: '/work/design' }],
        groups: [
          {
            id: '/work/design',
            label: 'design',
            sessions: [
              {
                id: 'project-design',
                title: 'Design Session',
                status: 'none',
                projectDir: '/work/design'
              }
            ]
          }
        ]
      })

      await wrapper.vm.$nextTick()

      await wrapper.get('[data-testid="window-sidebar-project-new-button"]').trigger('click')
      await flushPromises()

      expect(projectStore.selectProject).toHaveBeenCalledWith('/work/design', 'manual')
      expect(router.push).toHaveBeenCalledWith({ name: 'chat' })
      expect(sessionStore.startNewConversation).toHaveBeenCalledWith({
        refresh: true,
        projectDir: '/work/design'
      })

      const { wrapper: timeWrapper } = await setup({
        groupMode: 'time',
        groups: [
          {
            id: 'today',
            label: 'Today',
            sessions: [
              {
                id: 'time-project',
                title: 'Time Project Session',
                status: 'none',
                projectDir: '/work/design'
              }
            ]
          }
        ]
      })

      await timeWrapper.vm.$nextTick()

      expect(timeWrapper.find('[data-testid="window-sidebar-project-new-button"]').exists()).toBe(
        false
      )
    },
    TEST_TIMEOUT_MS
  )

  it('disambiguates duplicate workspace labels with minimal parent context', async () => {
    const { wrapper, projectStore } = await setup({
      groupMode: 'project',
      groups: [
        {
          id: '/work/team-a/app',
          label: 'app',
          sessions: [
            {
              id: 'session-a',
              title: 'Session A',
              status: 'none',
              projectDir: '/work/team-a/app',
              updatedAt: 100
            }
          ]
        },
        {
          id: '/work/design',
          label: 'design',
          sessions: [
            {
              id: 'session-d',
              title: 'Session D',
              status: 'none',
              projectDir: '/work/design',
              updatedAt: 90
            }
          ]
        }
      ],
      projectEnvironments: [
        { path: '/work/team-a/app', sessionCount: 1 },
        { path: '/work/archive/app', sessionCount: 0 },
        { path: '/work/design', sessionCount: 1 }
      ]
    })

    const teamGroup = wrapper.get('[data-group-id="/work/team-a/app"]')
    const archiveGroup = wrapper.get('[data-group-id="/work/archive/app"]')
    const designGroup = wrapper.get('[data-group-id="/work/design"]')
    expect(teamGroup.text()).toContain('app · team-a')
    expect(archiveGroup.text()).toContain('app · archive')
    expect(designGroup.text()).not.toContain('design ·')

    expect(teamGroup.attributes('title')).toBeUndefined()
    expect(teamGroup.text()).not.toContain('/work/team-a/app')
    const pathTooltips = wrapper
      .findAll('[data-testid="workspace-path-tooltip"]')
      .map((tooltip) => tooltip.text())
    expect(pathTooltips).toContain('/work/team-a/app')
    expect(pathTooltips).toContain('/work/archive/app')

    projectStore.environments.splice(1, 1)
    await flushPromises()

    expect(wrapper.find('[data-group-id="/work/archive/app"]').exists()).toBe(false)
    expect(wrapper.get('[data-group-id="/work/team-a/app"]').text()).not.toContain('app · team-a')
  })

  it('uses Project-store readiness and recovers after a later snapshot commit', async () => {
    const { wrapper, projectStore } = await setup({
      groupMode: 'project',
      projectSnapshotReady: false,
      projectEnvironments: [{ path: '/work/recovered', sessionCount: 0 }]
    })

    expect(wrapper.find('[data-group-id="/work/recovered"]').exists()).toBe(false)

    projectStore.snapshotReady = true
    await flushPromises()

    expect(wrapper.find('[data-group-id="/work/recovered"]').exists()).toBe(true)
  })

  it('uses durable counts for empty workspace semantics', async () => {
    const { wrapper, sessionStore } = await setup({
      groupMode: 'project',
      projects: [{ path: '/tmp/selected' }],
      projectEnvironments: [
        { path: '/work/empty', sessionCount: 0 },
        { path: '/work/filtered', sessionCount: 3 },
        { path: '/tmp/internal', sessionCount: 0, isTemp: true },
        { path: '/tmp/selected', sessionCount: 0, isTemp: true }
      ]
    })

    expect(wrapper.find('[data-group-id="/work/empty"]').exists()).toBe(true)
    expect(wrapper.find('[data-group-id="/work/filtered"]').exists()).toBe(true)
    expect(wrapper.find('[data-group-id="/tmp/internal"]').exists()).toBe(false)
    expect(wrapper.find('[data-group-id="/tmp/selected"]').exists()).toBe(true)
    expect(wrapper.findAll('[data-testid="window-sidebar-empty-workspace-label"]')).toHaveLength(2)

    await wrapper.get('[data-group-id="/work/filtered"]').trigger('click')
    await flushPromises()
    expect(sessionStore.startNewConversation).not.toHaveBeenCalled()
  })

  it(
    'adds a workspace from date grouping and focuses the registered row',
    async () => {
      const focusSpy = vi.spyOn(HTMLElement.prototype, 'focus')
      const { wrapper, projectStore, sessionStore } = await setup({
        groupMode: 'time',
        openFolderPickerResult: '/work/new',
        projectEnvironments: [{ path: '/work/existing', sessionCount: 0 }]
      })
      projectStore.openFolderPicker.mockImplementation(async () => {
        projectStore.environments.unshift(
          createEnvironment({ path: '/work/new', name: 'new', sessionCount: 0 })
        )
        return '/work/new'
      })

      await wrapper.get('[data-testid="window-sidebar-add-workspace-button"]').trigger('click')
      await flushPromises()

      expect(projectStore.openFolderPicker).toHaveBeenCalledWith({ select: false })
      expect(projectStore.selectProject).not.toHaveBeenCalled()
      expect(sessionStore.setGroupMode).toHaveBeenCalledWith('project')
      expect(sessionStore.groupMode).toBe('project')
      expect(wrapper.find('[data-group-id="/work/new"]').exists()).toBe(true)
      expect(
        wrapper.findAll('[data-group-id]').map((group) => group.attributes('data-group-id'))
      ).toEqual(['/work/new', '/work/existing'])
      expect(focusSpy.mock.instances).toContain(wrapper.get('[data-group-id="/work/new"]').element)
    },
    TEST_TIMEOUT_MS
  )

  it(
    'serializes overlapping pin toggles across two sessions',
    async () => {
      const sessionA = { id: 'pin-a', title: 'Pin A', status: 'none', isPinned: false }
      const sessionB = { id: 'pin-b', title: 'Pin B', status: 'none', isPinned: false }
      const { wrapper, sessionStore } = await setup({
        groups: [
          {
            id: 'common.time.today',
            label: 'common.time.today',
            labelKey: 'common.time.today',
            sessions: [sessionA, sessionB]
          }
        ]
      })

      let resolveFirstToggle: (() => void) | undefined
      sessionStore.toggleSessionPinned.mockImplementationOnce(
        () =>
          new Promise<void>((resolve) => {
            resolveFirstToggle = () => resolve()
          })
      )

      const items = wrapper.findAllComponents({ name: 'WindowSideBarSessionItem' })
      items[0].vm.$emit('toggle-pin', sessionA)
      items[1].vm.$emit('toggle-pin', sessionB)
      await flushPromises()

      expect(sessionStore.toggleSessionPinned).toHaveBeenCalledTimes(1)
      expect(sessionStore.toggleSessionPinned).toHaveBeenCalledWith('pin-a', true)

      resolveFirstToggle?.()
      await flushPromises()

      expect(sessionStore.toggleSessionPinned).toHaveBeenCalledTimes(2)
      expect(sessionStore.toggleSessionPinned).toHaveBeenLastCalledWith('pin-b', true)
    },
    TEST_TIMEOUT_MS
  )

  it(
    'does not show shortcut badges after a number shortcut cancels the pending hold',
    async () => {
      const { wrapper, sessionStore } = await setup({
        groups: [
          {
            id: 'common.time.today',
            label: 'common.time.today',
            labelKey: 'common.time.today',
            sessions: [
              {
                id: 'group-1',
                title: 'Group Session 1',
                status: 'none'
              }
            ]
          }
        ]
      })

      dispatchWindowKeydown('Meta', { metaKey: true })
      dispatchWindowKeydown('1', { metaKey: true })
      await flushPromises()

      expect(sessionStore.selectSession).toHaveBeenLastCalledWith('group-1')

      vi.advanceTimersByTime(500)
      await wrapper.vm.$nextTick()

      expect(wrapper.find('[data-testid="sidebar-session-shortcut-badge"]').exists()).toBe(false)
    },
    TEST_TIMEOUT_MS
  )

  it('keeps settings beside the collapse button and hides them in the rail', async () => {
    const { wrapper, settingsClient } = await setup()
    const toggle = wrapper.get('[data-testid="window-sidebar-toggle"]')
    const settings = wrapper.get('[data-testid="app-settings-button"]')
    const plugins = wrapper.get('[data-testid="app-plugins-button"]')

    expect(settings.element.parentElement).toBe(toggle.element.parentElement)
    expect(toggle.attributes('tooltip')).toBeUndefined()
    expect(toggle.attributes('label')).toBe('chat.sidebar.collapseSidebar')
    expect(plugins.attributes('tooltip')).toBeUndefined()
    expect(settings.attributes('tooltip')).toBe('routes.settings')
    expect(wrapper.find('[data-testid="app-scheduled-tasks-button"]').exists()).toBe(false)
    expect(wrapper.find('input[type="search"]').exists()).toBe(false)
    await settings.trigger('click')
    expect(settingsClient.openSettings).toHaveBeenCalledTimes(1)

    await toggle.trigger('click')
    expect(wrapper.find('[data-testid="app-settings-button"]').exists()).toBe(false)
    expect(wrapper.get('[data-testid="app-plugins-button"]').attributes('tooltip')).toBe(
      'routes.plugins'
    )
    expect(wrapper.get('[data-testid="window-sidebar-toggle"]').attributes('tooltip')).toBe(
      'chat.sidebar.expandSidebar'
    )
    expect(wrapper.get('[data-testid="window-sidebar-toggle"]').attributes('aria-expanded')).toBe(
      'false'
    )
    await wrapper.get('[data-testid="window-sidebar-toggle"]').trigger('click')
    expect(wrapper.find('[data-testid="app-settings-button"]').exists()).toBe(true)
    expect(
      wrapper.get('[data-testid="window-sidebar-toggle"]').attributes('tooltip')
    ).toBeUndefined()
  })

  it('keeps keyboard focus on the sidebar toggle in both directions with real DcButton', async () => {
    const { wrapper } = await setup({ realDcButton: true })
    const toggle = wrapper.get('[data-testid="window-sidebar-toggle"]')
    const button = toggle.element as HTMLButtonElement

    button.focus()
    expect(document.activeElement).toBe(button)

    await toggle.trigger('click')
    await nextTick()
    expect(wrapper.get('[data-testid="window-sidebar-toggle"]').element).toBe(button)
    expect(document.activeElement).toBe(button)
    expect(button.getAttribute('aria-expanded')).toBe('false')

    await toggle.trigger('click')
    await nextTick()
    expect(wrapper.get('[data-testid="window-sidebar-toggle"]').element).toBe(button)
    expect(document.activeElement).toBe(button)
    expect(button.getAttribute('aria-expanded')).toBe('true')
  })

  it('disables ineligible workspace shortcuts for missing and default directories', async () => {
    const { wrapper, projectStore } = await setup({
      groupMode: 'project',
      defaultProjectPath: '/work/default',
      projectEnvironments: [
        { path: '/work/default', name: 'default' },
        { path: '/work/missing', name: 'missing', exists: false }
      ]
    })

    const openActions = wrapper.findAll('[data-testid="window-sidebar-open-workspace-menu-item"]')
    const defaultActions = wrapper.findAll(
      '[data-testid="window-sidebar-set-default-workspace-menu-item"]'
    )
    const newChatActions = wrapper.findAll(
      '[data-testid="window-sidebar-new-chat-workspace-menu-item"]'
    )

    const defaultBadges = wrapper.findAll('[data-testid="window-sidebar-default-workspace-badge"]')
    expect(defaultBadges).toHaveLength(1)
    expect(wrapper.get('[data-group-id="/work/default"]').text()).toContain(
      'settings.environments.badges.default'
    )

    expect(openActions).toHaveLength(2)
    expect(openActions[0].attributes('disabled')).toBeUndefined()
    expect(openActions[1].attributes('disabled')).toBeDefined()
    expect(defaultActions[0].attributes('disabled')).toBeDefined()
    expect(defaultActions[1].attributes('disabled')).toBeDefined()
    expect(newChatActions[0].attributes('disabled')).toBeUndefined()
    expect(newChatActions[1].attributes('disabled')).toBeDefined()

    await openActions[1].trigger('click')
    await defaultActions[0].trigger('click')
    expect(projectStore.openDirectory).not.toHaveBeenCalled()
    expect(projectStore.setDefaultProject).not.toHaveBeenCalled()
  })

  it('guards workspace shortcuts when menu select fires without pointer clicks', async () => {
    const { wrapper, projectStore, sessionStore } = await setup({
      groupMode: 'project',
      projectEnvironments: [
        { path: '/work/active', name: 'active', sessionCount: 1 },
        { path: '/work/missing', name: 'missing', exists: false }
      ]
    })

    const { DcDropdownActionItem } = await import('@dc-ui/components/dropdown-action-item')
    const findMenuItems = (testId: string) =>
      wrapper
        .findAllComponents(DcDropdownActionItem)
        .filter((item) => item.attributes('data-testid') === testId)

    findMenuItems('window-sidebar-open-workspace-menu-item')[0].vm.$emit('select')
    await flushPromises()
    expect(projectStore.openDirectory).toHaveBeenCalledWith('/work/active')

    findMenuItems('window-sidebar-open-workspace-menu-item')[1].vm.$emit('select')
    findMenuItems('window-sidebar-set-default-workspace-menu-item')[1].vm.$emit('select')
    findMenuItems('window-sidebar-new-chat-workspace-menu-item')[1].vm.$emit('select')
    await flushPromises()

    expect(projectStore.openDirectory).toHaveBeenCalledTimes(1)
    expect(projectStore.setDefaultProject).not.toHaveBeenCalled()
    expect(sessionStore.startNewConversation).not.toHaveBeenCalledWith(
      expect.objectContaining({ projectDir: '/work/missing' })
    )
  })

  it(
    'archives the only active workspace after confirmation while move actions stay disabled',
    async () => {
      const { wrapper, projectStore } = await setup({
        groupMode: 'project',
        projectEnvironments: [{ path: '/work/only', name: 'only', sessionCount: 0 }]
      })
      let resolveArchive!: () => void
      projectStore.archiveEnvironment.mockImplementation(async (projectPath: string) => {
        await new Promise<void>((resolve) => {
          resolveArchive = resolve
        })
        const index = projectStore.environments.findIndex(
          (environment) => environment.path === projectPath
        )
        const [environment] = projectStore.environments.splice(index, 1)
        projectStore.archivedEnvironments.push({
          ...environment,
          status: 'archived',
          archivedAt: 100
        })
      })

      expect(wrapper.findAll('[aria-label="chat.sidebar.projectGroupActions"]')).toHaveLength(1)
      const moveActions = wrapper
        .findAll('button')
        .filter((button) => button.text().startsWith('chat.sidebar.moveProjectGroup'))
      expect(moveActions).toHaveLength(4)
      expect(moveActions.every((button) => button.attributes('disabled') !== undefined)).toBe(true)

      await wrapper
        .get('[data-testid="window-sidebar-archive-workspace-menu-item"]')
        .trigger('click')
      await flushPromises()

      expect(
        wrapper.find('[data-testid="window-sidebar-archive-workspace-confirm"]').exists()
      ).toBe(true)

      await wrapper.get('[data-testid="window-sidebar-archive-workspace-confirm"]').trigger('click')

      expect(projectStore.archiveEnvironment).toHaveBeenCalledTimes(1)
      expect(
        wrapper
          .get('[data-testid="window-sidebar-archive-workspace-confirm"]')
          .attributes('disabled')
      ).toBeDefined()
      expect(
        wrapper
          .get('[data-testid="window-sidebar-archive-workspace-cancel"]')
          .attributes('disabled')
      ).toBeDefined()

      await wrapper.get('[data-testid="window-sidebar-archive-workspace-confirm"]').trigger('click')
      expect(projectStore.archiveEnvironment).toHaveBeenCalledTimes(1)

      resolveArchive()
      await flushPromises()

      expect(projectStore.archiveEnvironment).toHaveBeenCalledWith('/work/only')
      expect(wrapper.find('[data-group-id="/work/only"]').exists()).toBe(false)
      expect(
        wrapper.find('[data-testid="window-sidebar-archive-workspace-confirm"]').exists()
      ).toBe(false)
    },
    TEST_TIMEOUT_MS
  )

  it(
    'labels the built-in chat workspace separately from reorderable project groups',
    async () => {
      const chatGroup = {
        id: '/Users/test/Documents/DeepChat',
        label: 'DeepChat',
        sessions: [
          {
            id: 'chat-default',
            title: 'Default Chat Session',
            status: 'none'
          }
        ]
      }
      const alphaGroup = {
        id: '/work/alpha',
        label: 'alpha',
        sessions: [
          {
            id: 'project-alpha',
            title: 'Alpha Session',
            status: 'none'
          }
        ]
      }
      const betaGroup = {
        id: '/work/beta',
        label: 'beta',
        sessions: [
          {
            id: 'project-beta',
            title: 'Beta Session',
            status: 'none'
          }
        ]
      }
      const { wrapper, projectStore } = await setup({
        groupMode: 'project',
        pinnedSessions: [
          {
            id: 'pinned-chat',
            title: 'Pinned Session',
            status: 'none',
            isPinned: true
          }
        ],
        defaultChatWorkspacePath: '/Users/test/Documents/DeepChat',
        projectEnvironments: [
          { path: '/Users/test/Documents/DeepChat' },
          { path: '/work/alpha' },
          { path: '/work/beta' }
        ],
        groups: [chatGroup, alphaGroup, betaGroup]
      })

      await wrapper.vm.$nextTick()

      expect(wrapper.text()).toContain('chat.sidebar.chatSection')
      expect(wrapper.text()).toContain('chat.sidebar.workspace')
      expect(wrapper.text()).toContain('Default Chat Session')
      expect(
        wrapper.findAll('button[data-group-id]').map((button) => button.attributes('data-group-id'))
      ).toEqual(['__pinned__', '__chat__', '/work/alpha', '/work/beta'])
      expect(wrapper.findAll('[aria-label="chat.sidebar.projectGroupActions"]')).toHaveLength(2)

      const draggable = wrapper.getComponent({ name: 'draggable' })
      const renderedGroups = draggable.props('modelValue') as Array<{ id: string }>
      draggable.vm.$emit('update:modelValue', [...renderedGroups].reverse())
      await flushPromises()

      expect(projectStore.reorderEnvironments).toHaveBeenCalledWith([
        '/Users/test/Documents/DeepChat',
        '/work/beta',
        '/work/alpha'
      ])
    },
    TEST_TIMEOUT_MS
  )

  it(
    'sorts time workspace group sessions and chats by recency',
    async () => {
      const { wrapper } = await setup({
        groupMode: 'time',
        groups: [
          {
            id: 'common.time.today',
            label: 'common.time.today',
            labelKey: 'common.time.today',
            sessions: [
              {
                id: 'workspace-alpha',
                title: 'Alpha workspace',
                status: 'none',
                projectDir: '/work/alpha',
                updatedAt: 100
              },
              {
                id: 'chat-older',
                title: 'Older chat',
                status: 'none',
                projectDir: '',
                updatedAt: 200
              },
              {
                id: 'workspace-zulu',
                title: 'Zulu workspace',
                status: 'none',
                projectDir: '/work/alpha',
                updatedAt: 300
              }
            ]
          },
          {
            id: 'common.time.yesterday',
            label: 'common.time.yesterday',
            labelKey: 'common.time.yesterday',
            sessions: [
              {
                id: 'chat-newer',
                title: 'Newer chat',
                status: 'none',
                projectDir: '',
                updatedAt: 400
              }
            ]
          }
        ]
      })

      await wrapper.vm.$nextTick()

      expect(
        wrapper
          .findAll('[data-testid="sidebar-session-item"]')
          .map((item) => item.attributes('data-session-id'))
      ).toEqual(['chat-newer', 'chat-older', 'workspace-zulu', 'workspace-alpha'])
    },
    TEST_TIMEOUT_MS
  )

  it(
    'opens the delete dialog and dispatches delete actions',
    async () => {
      const session = {
        id: 'normal-1',
        title: 'Normal Session',
        status: 'none',
        isPinned: false
      }
      const { wrapper, sessionStore } = await setup({
        groups: [
          {
            id: 'common.time.today',
            label: 'common.time.today',
            labelKey: 'common.time.today',
            sessions: [session]
          }
        ]
      })

      const item = wrapper.findComponent({ name: 'WindowSideBarSessionItem' })

      item.vm.$emit('delete', session)
      await wrapper.vm.$nextTick()
      expect(wrapper.text()).toContain('dialog.delete.title')

      await (wrapper.vm as any).handleDeleteConfirm()
      expect(sessionStore.deleteSession).toHaveBeenCalledWith('normal-1')
    },
    TEST_TIMEOUT_MS
  )

  it('keeps the previous remote display when a refresh fails', async () => {
    const { wrapper, remoteControlClient, router } = await setup({
      remoteStatus: {
        enabled: true,
        state: 'running'
      }
    })
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined)

    remoteControlClient.listRemoteChannels.mockResolvedValueOnce([
      {
        id: 'qqbot',
        titleKey: 'settings.remote.qqbot.title',
        descriptionKey: 'settings.remote.qqbot.description',
        supportsCronDelivery: false
      }
    ])
    remoteControlClient.getChannelStatus.mockRejectedValueOnce(new Error('IPC unavailable'))

    vi.advanceTimersByTime(2_000)
    await flushPromises()

    await wrapper.find('[data-testid="remote-control-button"]').trigger('click')

    expect(router.push).toHaveBeenLastCalledWith({
      name: 'plugins-detail',
      params: { pluginId: 'remote:telegram' }
    })
    expect(warn).toHaveBeenCalledWith(
      '[WindowSideBar] Failed to refresh remote control status:',
      expect.any(Error)
    )

    warn.mockRestore()
    wrapper.unmount()
  })

  it('drops a stale overlapping refresh so it cannot overwrite newer status', async () => {
    const { wrapper, remoteControlClient } = await setup({
      remoteStatus: {
        enabled: true,
        state: 'running'
      }
    })

    let resolveStaleTelegramStatus: (() => void) | undefined
    remoteControlClient.getChannelStatus.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveStaleTelegramStatus = () =>
            resolve({
              channel: 'telegram' as const,
              enabled: true,
              state: 'stopped' as const,
              pollOffset: 0,
              bindingCount: 0,
              allowedUserCount: 0,
              lastError: null,
              botUser: null
            })
        })
    )

    vi.advanceTimersByTime(2_000)
    await flushPromises()

    const setDocumentVisibility = (state: DocumentVisibilityState) => {
      Object.defineProperty(document, 'visibilityState', { configurable: true, value: state })
      document.dispatchEvent(new Event('visibilitychange'))
    }

    try {
      setDocumentVisibility('hidden')
      await flushPromises()
      setDocumentVisibility('visible')
      await flushPromises()

      expect(wrapper.find('[data-testid="remote-control-button"]').attributes('title')).toContain(
        'chat.sidebar.remoteControlStatus.running'
      )

      resolveStaleTelegramStatus?.()
      await flushPromises()

      expect(wrapper.find('[data-testid="remote-control-button"]').attributes('title')).toContain(
        'chat.sidebar.remoteControlStatus.running'
      )
    } finally {
      Reflect.deleteProperty(document, 'visibilityState')
    }

    wrapper.unmount()
  })
})

describe('WindowSideBar session row transitions', () => {
  it(
    'renders rows loaded during pagination',
    async () => {
      let resolvePage: (() => void) | undefined
      const pageLoaded = new Promise<void>((resolve) => {
        resolvePage = resolve
      })
      const groups = reactive([
        {
          id: 'common.time.today',
          label: 'common.time.today',
          labelKey: 'common.time.today',
          sessions: [{ id: 'session-1', title: 'Existing', status: 'none' }]
        }
      ])
      const { wrapper } = await setup({
        sessions: [{ id: 'session-1' }],
        hasMore: true,
        groups,
        onLoadNextPage: async (sessionStore) => {
          sessionStore.loadingMore = true
          await pageLoaded
          sessionStore.sessions = [...sessionStore.sessions, { id: 'session-2' }]
          groups[0].sessions.push({ id: 'session-2', title: 'Loaded', status: 'none' })
          sessionStore.loadingMore = false
          sessionStore.hasMore = false
        }
      })
      setSidebarListSize(wrapper, { scrollHeight: 0, clientHeight: 0 })

      await flushSidebarFillFrame()
      await wrapper.vm.$nextTick()

      resolvePage?.()
      await flushPromises()
      await nextTick()

      expect(wrapper.text()).toContain('Loaded')

      wrapper.unmount()
    },
    TEST_TIMEOUT_MS
  )
})

describe('WindowSideBar session batches', () => {
  const sessions = (prefix: string, count: number, projectDir = '') =>
    Array.from({ length: count }, (_, index) => ({
      id: `${prefix}-${index + 1}`,
      title: `${prefix} ${index + 1}`,
      status: 'none',
      updatedAt: 100 - index,
      projectDir
    }))

  const groupRows = (wrapper: Awaited<ReturnType<typeof setup>>['wrapper'], prefix: string) =>
    wrapper
      .findAll('[data-testid="sidebar-session-item"]')
      .filter(
        (row) => row.isVisible() && row.attributes('data-session-id')?.startsWith(`${prefix}-`)
      )
      .map((row) => row.attributes('data-session-id'))

  it('expands groups independently, resets on collapse and preserves limits across sidebar collapse', async () => {
    const { wrapper, sidebarStore, sessionStore } = await setup({
      realDraggable: true,
      groupMode: 'project',
      groups: [
        { id: '__no_project__', label: 'Chat', sessions: sessions('chat', 12) },
        { id: '/work/a', label: 'A', sessions: sessions('a', 8, '/work/a') },
        { id: '/work/b', label: 'B', sessions: sessions('b', 8, '/work/b') }
      ]
    })
    expect(groupRows(wrapper, 'chat')).toHaveLength(5)
    expect(groupRows(wrapper, 'a')).toHaveLength(5)
    expect(groupRows(wrapper, 'b')).toHaveLength(5)

    dispatchWindowKeydown('6', { metaKey: true })
    await flushPromises()
    expect(sessionStore.selectSession).toHaveBeenLastCalledWith('a-1')

    await wrapper.get('[data-group-id="__chat__:more"]').trigger('click')
    expect(groupRows(wrapper, 'chat')).toHaveLength(10)
    expect(groupRows(wrapper, 'a')).toHaveLength(5)
    await wrapper.get('[data-group-id="/work/a:more"]').trigger('click')
    expect(groupRows(wrapper, 'a')).toHaveLength(8)
    expect(wrapper.find('[data-group-id="/work/a:more"]').exists()).toBe(false)
    expect(groupRows(wrapper, 'b')).toHaveLength(5)

    sidebarStore.collapsed = true
    await nextTick()
    sidebarStore.collapsed = false
    await nextTick()
    expect(groupRows(wrapper, 'chat')).toHaveLength(10)

    await wrapper.get('[data-group-id="__chat__:more"]').trigger('click')
    expect(groupRows(wrapper, 'chat')).toHaveLength(12)
    expect(wrapper.find('[data-group-id="__chat__:more"]').exists()).toBe(false)
    await wrapper.get('[data-group-id="__chat__"]').trigger('click')
    expect(wrapper.get('[data-group-id="__chat__"]').attributes('aria-expanded')).toBe('false')
    await wrapper.get('[data-group-id="__chat__"]').trigger('click')
    expect(groupRows(wrapper, 'chat')).toHaveLength(5)
    expect(groupRows(wrapper, 'a')).toHaveLength(8)
  })

  it('loads old workspace pages, retries in place and keeps a collapsed group closed when a page arrives', async () => {
    const history = sessions('old', 12, '/work/old')
    const groups = reactive([{ id: '/work/old', label: 'Old', sessions: history.slice(0, 1) }])
    let attempts = 0
    let resolveInitialPage: (() => void) | undefined
    let resolvePage: (() => void) | undefined
    const { wrapper, sessionStore } = await setup({
      groupMode: 'project',
      hasMore: true,
      groups,
      onLoadSessionGroupPage: async (input) => {
        if (!input.projectDirs?.includes('/work/old')) return { hasMore: false, nextCursor: null }
        attempts += 1
        if (attempts === 1) {
          await new Promise<void>((resolve) => {
            resolveInitialPage = resolve
          })
          groups[0].sessions = history.slice(0, 5)
          return { hasMore: true, nextCursor: { id: 'old-5', updatedAt: 96 } }
        }
        if (attempts === 2) throw new Error('Temporary read failure')
        if (attempts === 3) {
          await new Promise<void>((resolve) => {
            resolvePage = resolve
          })
          groups[0].sessions = history.slice(0, 10)
          return { hasMore: true, nextCursor: { id: 'old-10', updatedAt: 91 } }
        }
        groups[0].sessions = history
        return { hasMore: false, nextCursor: null }
      }
    })
    const initialLoadButton = wrapper.get<HTMLButtonElement>('[data-group-id="/work/old:more"]')
    expect(initialLoadButton.element.disabled).toBe(true)
    initialLoadButton.element.click()
    resolveInitialPage?.()
    await flushPromises()
    expect(attempts).toBe(1)
    expect(groupRows(wrapper, 'old')).toHaveLength(5)
    setSidebarListSize(wrapper, { scrollHeight: 80, clientHeight: 500 })
    await flushSidebarFillFrame()
    expect(sessionStore.loadNextPage).not.toHaveBeenCalled()
    expect(sessionStore.loadSessionGroupPage).toHaveBeenCalledWith(
      expect.objectContaining({
        projectDirs: ['/work/old'],
        agentId: 'deepchat',
        isPinned: false,
        includeDrafts: false,
        limit: 5
      })
    )

    await wrapper.get('[data-group-id="/work/old:more"]').trigger('click')
    await flushPromises()
    expect(groupRows(wrapper, 'old')).toHaveLength(5)
    expect(wrapper.get('[data-group-id="/work/old:more"]').text()).toBe(
      'chat.sidebar.loadMoreFailed'
    )
    await wrapper.get('[data-group-id="/work/old:more"]').trigger('click')
    expect(wrapper.get('[data-group-id="/work/old:more"]').attributes('disabled')).toBeDefined()
    await wrapper.get('[data-group-id="/work/old:more"]').trigger('click')
    expect(attempts).toBe(3)
    await wrapper.get('[data-group-id="/work/old"]').trigger('click')
    resolvePage?.()
    await flushPromises()
    expect(wrapper.get('[data-group-id="/work/old"]').attributes('aria-expanded')).toBe('false')
    await wrapper.get('[data-group-id="/work/old"]').trigger('click')
    expect(groupRows(wrapper, 'old')).toHaveLength(5)
    await wrapper.get('[data-group-id="/work/old:more"]').trigger('click')
    expect(groupRows(wrapper, 'old')).toHaveLength(10)
    expect(attempts).toBe(3)
    await wrapper.get('[data-group-id="/work/old:more"]').trigger('click')
    await flushPromises()
    expect(groupRows(wrapper, 'old')).toHaveLength(12)
    expect(wrapper.find('[data-group-id="/work/old:more"]').exists()).toBe(false)
  })
})

describe('WindowSideBar viewport auto-fill', () => {
  it(
    'keeps loading pages until the session list viewport is filled',
    async () => {
      const { wrapper, sessionStore } = await setup({
        sessions: [{ id: 'session-1' }],
        hasMore: true,
        nextPages: [
          { items: [{ id: 'session-2' }], hasMore: true },
          { items: [{ id: 'session-3' }], hasMore: false }
        ]
      })

      await flushSidebarFillFrame()

      expect(sessionStore.loadNextPage).toHaveBeenCalledTimes(2)
      expect(sessionStore.hasMore).toBe(false)
      expect(sessionStore.sessions.map((session) => session.id)).toEqual([
        'session-1',
        'session-2',
        'session-3'
      ])

      wrapper.unmount()
    },
    TEST_TIMEOUT_MS
  )

  it(
    'does not auto-load after a group collapse makes the visible list too short',
    async () => {
      const { wrapper, sessionStore } = await setup({
        hasMore: true,
        sessions: [{ id: 'session-1' }, { id: 'session-2' }],
        groups: [
          {
            id: 'common.time.today',
            label: 'common.time.today',
            labelKey: 'common.time.today',
            sessions: [
              { id: 'session-1', title: 'Alpha', status: 'none', projectDir: '/work/today' },
              { id: 'session-2', title: 'Bravo', status: 'none', projectDir: '/work/today' }
            ]
          }
        ],
        nextPages: [{ items: [{ id: 'session-3' }], hasMore: false }]
      })
      setSidebarListSize(wrapper, { scrollHeight: 240, clientHeight: 120 })
      await flushSidebarFillFrame()
      expect(sessionStore.loadNextPage).not.toHaveBeenCalled()

      await wrapper.get('[data-group-id="common.time.today"]').trigger('click')
      setSidebarListSize(wrapper, { scrollHeight: 80, clientHeight: 120 })
      await flushSidebarFillFrame()

      expect(sessionStore.loadNextPage).not.toHaveBeenCalled()
      expect(sessionStore.sessions.map((session) => session.id)).toEqual(['session-1', 'session-2'])

      wrapper.unmount()
    },
    TEST_TIMEOUT_MS
  )

  it('keeps loaded results and offers retry after pagination fails', async () => {
    const { wrapper, sessionStore } = await setup({
      hasMore: true,
      error: 'Failed to load more sessions',
      sessions: [{ id: 'session-1' }],
      groups: [
        {
          id: 'common.time.today',
          label: 'common.time.today',
          labelKey: 'common.time.today',
          sessions: [{ id: 'session-1', title: 'Alpha', status: 'none' }]
        }
      ]
    })

    expect(wrapper.get('[data-testid="sidebar-session-pagination-error"]').text()).toContain(
      'Failed to load more sessions'
    )
    await wrapper.get('[data-testid="sidebar-session-pagination-retry"]').trigger('click')
    expect(sessionStore.loadNextPage).toHaveBeenCalledTimes(1)
    expect(wrapper.text()).toContain('Alpha')

    wrapper.unmount()
  })
})
