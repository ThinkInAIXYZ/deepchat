import { mount, flushPromises } from '@vue/test-utils'
import { reactive, ref } from 'vue'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { GUIDED_ONBOARDING_RESUME_STORAGE_KEY } from '@/lib/onboardingResume'

const DEV_WELCOME_OVERRIDE_KEY = '__deepchat_dev_force_welcome'

const mountApp = async (options?: {
  initComplete?: boolean
  routeName?: 'chat' | 'welcome'
  hasActiveSession?: boolean
  pageRouteName?: 'newThread' | 'chat'
  chatSessionId?: string | null
  onboardingStatus?: 'idle' | 'active' | 'completed'
  onboardingCurrentStepId?:
    | 'provider'
    | 'first-chat'
    | 'switch-model'
    | 'mcp'
    | 'skills'
    | 'plugins'
    | null
  trackRuntimeLifecycle?: boolean
}) => {
  vi.resetModules()
  vi.doUnmock('@/composables/useAppIpcRuntime')

  const initComplete = options?.initComplete ?? false
  const routeName = options?.routeName ?? 'chat'
  const hasActiveSession = options?.hasActiveSession ?? false
  const pageRouteName = options?.pageRouteName ?? 'chat'
  const chatSessionId = options?.chatSessionId ?? (pageRouteName === 'chat' ? 'session-1' : null)
  const onboardingStatus = options?.onboardingStatus ?? 'idle'
  const onboardingCurrentStepId = options?.onboardingCurrentStepId ?? null
  const trackRuntimeLifecycle = options?.trackRuntimeLifecycle ?? false
  const setupAppIpcRuntime = vi.fn()
  const cleanupAppIpcRuntime = vi.fn()
  const route = reactive({
    meta: {},
    name: routeName,
    path: routeName === 'welcome' ? '/welcome' : '/chat',
    fullPath: routeName === 'welcome' ? '/welcome' : '/chat'
  })
  const currentRoute = ref(route)

  const setRoute = (name: 'chat' | 'welcome') => {
    route.name = name
    route.path = name === 'welcome' ? '/welcome' : '/chat'
    route.fullPath = route.path
    currentRoute.value = route
  }

  const router = {
    isReady: vi.fn().mockResolvedValue(undefined),
    replace: vi.fn().mockImplementation(async ({ name }: { name: 'chat' | 'welcome' }) => {
      setRoute(name)
    }),
    push: vi.fn().mockImplementation(async ({ name }: { name: string }) => {
      if (name === 'chat' || name === 'welcome') {
        setRoute(name)
      }
    }),
    currentRoute
  }

  const configService = {
    getSetting: vi.fn().mockResolvedValue(initComplete)
  }
  const onboardingClient = {
    getState: vi.fn().mockResolvedValue({
      version: 1,
      status: onboardingStatus,
      startedAt: onboardingStatus === 'idle' ? null : 1,
      completedAt: onboardingStatus === 'completed' ? 5 : null,
      lastActiveAt: 1,
      currentStepId: onboardingCurrentStepId,
      steps: [
        {
          id: 'provider',
          required: true,
          status:
            onboardingStatus === 'completed'
              ? 'completed'
              : onboardingCurrentStepId === 'provider'
                ? 'in_progress'
                : 'pending',
          startedAt: onboardingCurrentStepId === 'provider' ? 1 : null,
          completedAt: onboardingStatus === 'completed' ? 2 : null,
          skippedAt: null
        },
        {
          id: 'first-chat',
          required: true,
          status:
            onboardingStatus === 'completed'
              ? 'completed'
              : onboardingCurrentStepId === 'first-chat'
                ? 'in_progress'
                : 'pending',
          startedAt: onboardingCurrentStepId === 'first-chat' ? 1 : null,
          completedAt: onboardingStatus === 'completed' ? 3 : null,
          skippedAt: null
        },
        {
          id: 'switch-model',
          required: true,
          status:
            onboardingStatus === 'completed'
              ? 'completed'
              : onboardingCurrentStepId === 'switch-model'
                ? 'in_progress'
                : 'pending',
          startedAt: onboardingCurrentStepId === 'switch-model' ? 1 : null,
          completedAt: onboardingStatus === 'completed' ? 4 : null,
          skippedAt: null
        },
        {
          id: 'mcp',
          required: false,
          status:
            onboardingStatus === 'completed'
              ? 'skipped'
              : onboardingCurrentStepId === 'mcp'
                ? 'in_progress'
                : 'pending',
          startedAt: onboardingCurrentStepId === 'mcp' ? 1 : null,
          completedAt: null,
          skippedAt: onboardingStatus === 'completed' ? 5 : null
        },
        {
          id: 'skills',
          required: false,
          status:
            onboardingStatus === 'completed'
              ? 'skipped'
              : onboardingCurrentStepId === 'skills'
                ? 'in_progress'
                : 'pending',
          startedAt: onboardingCurrentStepId === 'skills' ? 1 : null,
          completedAt: null,
          skippedAt: onboardingStatus === 'completed' ? 5 : null
        },
        {
          id: 'plugins',
          required: false,
          status:
            onboardingStatus === 'completed'
              ? 'skipped'
              : onboardingCurrentStepId === 'plugins'
                ? 'in_progress'
                : 'pending',
          startedAt: onboardingCurrentStepId === 'plugins' ? 1 : null,
          completedAt: null,
          skippedAt: onboardingStatus === 'completed' ? 5 : null
        }
      ]
    }),
    start: vi.fn().mockResolvedValue({
      version: 1,
      status: 'active',
      startedAt: 1,
      completedAt: null,
      lastActiveAt: 1,
      currentStepId: 'provider',
      steps: [
        {
          id: 'provider',
          required: true,
          status: 'in_progress',
          startedAt: 1,
          completedAt: null,
          skippedAt: null
        },
        {
          id: 'first-chat',
          required: true,
          status: 'pending',
          startedAt: null,
          completedAt: null,
          skippedAt: null
        },
        {
          id: 'switch-model',
          required: true,
          status: 'pending',
          startedAt: null,
          completedAt: null,
          skippedAt: null
        },
        {
          id: 'mcp',
          required: false,
          status: 'pending',
          startedAt: null,
          completedAt: null,
          skippedAt: null
        },
        {
          id: 'skills',
          required: false,
          status: 'pending',
          startedAt: null,
          completedAt: null,
          skippedAt: null
        },
        {
          id: 'plugins',
          required: false,
          status: 'pending',
          startedAt: null,
          completedAt: null,
          skippedAt: null
        }
      ]
    })
  }
  const pageRouterStore = {
    currentRoute: pageRouteName,
    chatSessionId,
    goToNewThread: vi.fn()
  }
  const sidepanelStore = {
    toggleWorkspace: vi.fn()
  }
  const sidebarStore = {
    toggleSidebar: vi.fn(),
    setCollapsed: vi.fn()
  }
  const spotlightStore = {
    open: false,
    query: '',
    results: [] as unknown[],
    activeIndex: -1,
    loading: false,
    openSpotlight: vi.fn(),
    closeSpotlight: vi.fn(),
    setQuery: vi.fn(),
    setActiveItem: vi.fn(),
    moveActiveItem: vi.fn(),
    executeItem: vi.fn(),
    executeActiveItem: vi.fn(),
    toggleSpotlight: vi.fn()
  }
  const agentStore = {
    setSelectedAgent: vi.fn()
  }
  let nextStartDeeplinkToken = 0
  const draftStore = reactive({
    pendingStartDeeplink: null as null | Record<string, unknown>,
    setPendingStartDeeplink: vi.fn((payload: Record<string, unknown>) => {
      draftStore.pendingStartDeeplink = {
        ...payload,
        token: ++nextStartDeeplinkToken
      }
    })
  })
  const sessionStore = {
    connect: vi.fn(() => vi.fn()),
    hasActiveSession,
    activeSessionId: hasActiveSession ? 'session-1' : null,
    startNewConversation: vi.fn().mockResolvedValue(undefined),
    closeSession: vi.fn().mockResolvedValue(undefined),
    selectSession: vi.fn(),
    fetchSessions: vi.fn().mockResolvedValue(undefined)
  }
  const providerStore = {
    ensureInitialized: vi.fn().mockResolvedValue(undefined)
  }
  const modelStore = {
    initialize: vi.fn().mockResolvedValue(undefined)
  }
  const ipcOn = vi.fn(() => vi.fn())
  const ipcRemoveAllListeners = vi.fn()

  ;(window as any).electron = {
    ipcRenderer: {
      on: ipcOn,
      removeAllListeners: ipcRemoveAllListeners,
      send: vi.fn()
    }
  }
  ;(window as any).deepchat = {
    invoke: vi.fn((routeName: string) => {
      switch (routeName) {
        case 'config.getEntries':
          return Promise.resolve({ version: 0, values: {} })
        case 'models.getProviderCatalog':
          return Promise.resolve({
            catalog: {
              providerModels: [],
              customModels: [],
              dbProviderModels: [],
              modelStatusMap: {}
            }
          })
        case 'models.getCapabilities':
          return Promise.resolve({
            capabilities: {
              supportsAudioInput: false,
              supportsReasoning: false,
              reasoningPortrait: null,
              thinkingBudgetRange: {},
              supportsSearch: false,
              searchDefaults: {},
              supportsTemperatureControl: true,
              temperatureCapability: true
            }
          })
        case 'models.getConfig':
          return Promise.resolve({
            config: {
              maxTokens: 4096,
              contextLength: 16000,
              temperature: 0.7,
              vision: false,
              functionCall: true,
              reasoning: false,
              type: 'chat'
            }
          })
        default:
          return Promise.resolve({})
      }
    }),
    on: ipcOn
  }

  vi.doMock('vue-router', async () => {
    const actual = await vi.importActual<typeof import('vue-router')>('vue-router')
    return {
      ...actual,
      useRoute: () => route,
      useRouter: () => router
    }
  })

  vi.doMock('vue-i18n', () => ({
    useI18n: () => ({
      t: (key: string) => key,
      locale: ref('zh-CN')
    })
  }))

  vi.doMock('@api/ConfigClient', () => ({
    createConfigClient: vi.fn(() => configService)
  }))
  vi.doMock('@api/OnboardingClient', () => ({
    createOnboardingClient: vi.fn(() => onboardingClient)
  }))
  vi.doMock('@/stores/ui/session', () => ({
    useSessionStore: () => sessionStore
  }))
  vi.doMock('@/features/chat-session/store', () => ({
    useChatSessionStore: () => sessionStore
  }))
  vi.doMock('@/stores/ui/agent', () => ({
    useAgentStore: () => agentStore
  }))
  vi.doMock('@/stores/ui/draft', () => ({
    useDraftStore: () => draftStore
  }))
  vi.doMock('@/stores/ui/pageRouter', () => ({
    usePageRouterStore: () => pageRouterStore
  }))
  vi.doMock('@/stores/ui/sidepanel', () => ({
    useSidepanelStore: () => sidepanelStore
  }))
  vi.doMock('@/stores/ui/sidebar', () => ({
    useSidebarStore: () => sidebarStore
  }))
  vi.doMock('@/stores/ui/spotlight', () => ({
    useSpotlightStore: () => spotlightStore
  }))
  vi.doMock('@/stores/uiSettingsStore', () => ({
    useUiSettingsStore: () => ({
      fontSizeClass: 'text-base',
      fontSizeLevel: 1,
      updateFontSizeLevel: vi.fn()
    })
  }))
  vi.doMock('@/stores/theme', () => ({
    useThemeStore: () => ({
      themeMode: 'light',
      isDark: false
    })
  }))
  vi.doMock('@/stores/language', () => ({
    useLanguageStore: () => ({
      dir: 'ltr'
    })
  }))
  vi.doMock('@/stores/modelCheck', () => ({
    useModelCheckStore: () => ({
      isDialogOpen: false,
      currentProviderId: null,
      closeDialog: vi.fn()
    })
  }))
  vi.doMock('@/stores/providerStore', () => ({
    useProviderStore: () => providerStore
  }))
  vi.doMock('@/stores/modelStore', () => ({
    useModelStore: () => modelStore
  }))
  vi.doMock('@/lib/storeInitializer', () => ({
    initAppStores: vi.fn().mockResolvedValue(undefined)
  }))
  if (trackRuntimeLifecycle) {
    vi.doMock('@/composables/useAppIpcRuntime', () => ({
      useAppIpcRuntime: () => ({
        setup: setupAppIpcRuntime,
        cleanup: cleanupAppIpcRuntime
      })
    }))
  }
  vi.doMock('@/composables/useFontManager', () => ({
    useFontManager: () => ({
      setupFontListener: vi.fn()
    })
  }))
  vi.doMock('@/composables/useDeviceVersion', () => ({
    useDeviceVersion: () => ({
      isWinMacOS: false
    })
  }))

  const App = (await import('@/App.vue')).default

  const wrapper = mount(App, {
    global: {
      stubs: {
        RouterView: true,
        AppBar: true,
        WindowSideBar: true,
        UpdateDialog: true,
        MessageDialog: true,
        McpSamplingDialog: true,
        McpElicitationDialog: true,
        AcpElicitationDialog: true,
        McpAppConsentDialog: true,
        SelectedTextContextMenu: true,
        TranslatePopup: true,
        SpotlightOverlay: true,
        ModelCheckDialog: {
          template: '<div />',
          props: ['open', 'providerId']
        },
        Toaster: true
      }
    }
  })

  await flushPromises()

  return {
    route,
    router,
    configService,
    onboardingClient,
    pageRouterStore,
    sidepanelStore,
    sidebarStore,
    agentStore,
    draftStore,
    sessionStore,
    ipcOn,
    spotlightStore,
    wrapper,
    setupAppIpcRuntime,
    cleanupAppIpcRuntime
  }
}

afterEach(() => {
  window.sessionStorage.removeItem(DEV_WELCOME_OVERRIDE_KEY)
  window.sessionStorage.removeItem(GUIDED_ONBOARDING_RESUME_STORAGE_KEY)
})

describe('App startup welcome flow', () => {
  it('returns to welcome when the main window refocuses with a pending onboarding resume', async () => {
    window.sessionStorage.setItem(
      GUIDED_ONBOARDING_RESUME_STORAGE_KEY,
      JSON.stringify({
        stepId: 'select-provider',
        trigger: 'window-focus',
        createdAt: Date.now()
      })
    )

    const { ipcOn, onboardingClient, route } = await mountApp({
      initComplete: true,
      routeName: 'chat',
      onboardingStatus: 'idle'
    })

    onboardingClient.getState.mockResolvedValue({
      version: 4,
      status: 'active',
      startedAt: 1,
      completedAt: null,
      lastActiveAt: 1,
      currentStepId: 'select-provider',
      steps: [
        {
          id: 'select-provider',
          required: true,
          status: 'in_progress',
          startedAt: 1,
          completedAt: null,
          skippedAt: null
        },
        {
          id: 'provider-api-key',
          required: false,
          status: 'pending',
          startedAt: null,
          completedAt: null,
          skippedAt: null
        },
        {
          id: 'provider-model',
          required: false,
          status: 'pending',
          startedAt: null,
          completedAt: null,
          skippedAt: null
        },
        {
          id: 'mcp',
          required: false,
          status: 'pending',
          startedAt: null,
          completedAt: null,
          skippedAt: null
        },
        {
          id: 'skills',
          required: false,
          status: 'pending',
          startedAt: null,
          completedAt: null,
          skippedAt: null
        },
        {
          id: 'switch-agent',
          required: true,
          status: 'pending',
          startedAt: null,
          completedAt: null,
          skippedAt: null
        },
        {
          id: 'switch-model',
          required: true,
          status: 'pending',
          startedAt: null,
          completedAt: null,
          skippedAt: null
        },
        {
          id: 'first-chat',
          required: true,
          status: 'pending',
          startedAt: null,
          completedAt: null,
          skippedAt: null
        }
      ]
    })

    const focusHandler = ipcOn.mock.calls.find(
      ([eventName]: [string]) => eventName === 'appRuntime.windowFocused'
    )?.[1]

    expect(focusHandler).toBeTypeOf('function')

    await focusHandler?.({})
    await flushPromises()

    expect(route.name).toBe('welcome')
    expect(window.sessionStorage.getItem(GUIDED_ONBOARDING_RESUME_STORAGE_KEY)).toBeNull()
  })

  it('does not let a replaced start deeplink overwrite the newer navigation intent', async () => {
    const { draftStore, pageRouterStore, sessionStore, ipcOn } = await mountApp({
      initComplete: true,
      routeName: 'chat',
      hasActiveSession: true
    })
    let releaseFirstClose: (() => void) | undefined
    const firstClose = new Promise<void>((resolve) => {
      releaseFirstClose = resolve
    })
    sessionStore.closeSession.mockImplementationOnce(() => firstClose)

    const startHandler = ipcOn.mock.calls.find(
      ([eventName]: [string]) => eventName === 'appRuntime.startDeeplinkRequested'
    )?.[1]

    expect(startHandler).toBeTypeOf('function')

    startHandler?.({ msg: 'A', autoSend: false })
    await flushPromises()
    expect(sessionStore.closeSession).toHaveBeenCalledTimes(1)

    sessionStore.hasActiveSession = false
    startHandler?.({ msg: 'B', autoSend: false })
    await flushPromises()

    expect(pageRouterStore.goToNewThread).toHaveBeenCalledTimes(1)
    expect(draftStore.pendingStartDeeplink).toMatchObject({ msg: 'B', token: 2 })

    releaseFirstClose?.()
    await flushPromises()

    expect(pageRouterStore.goToNewThread).toHaveBeenCalledTimes(1)
    expect(draftStore.pendingStartDeeplink).toMatchObject({ msg: 'B', token: 2 })
  })
})
