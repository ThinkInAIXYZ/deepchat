import { flushPromises } from '@vue/test-utils'
import { reactive } from 'vue'
import { describe, expect, it, vi } from 'vitest'

const setupStore = async (options?: {
  hasActiveSession?: boolean
  historyHits?: Array<Record<string, unknown>>
  selectedAgent?: {
    type: 'deepchat' | 'acp'
    agentType?: 'deepchat' | 'acp'
  }
}) => {
  vi.resetModules()

  const sessionClient = {
    searchHistory: vi.fn().mockResolvedValue(options?.historyHits ?? [])
  }
  const settingsClient = {
    openSettings: vi.fn().mockResolvedValue({ windowId: 9 })
  }
  const router = {
    push: vi.fn().mockResolvedValue(undefined)
  }
  const providerStore = reactive({
    sortedProviders: [
      {
        id: 'openai',
        name: 'OpenAI',
        apiType: 'openai',
        baseUrl: 'https://api.openai.com/v1'
      },
      {
        id: 'acp',
        name: 'ACP',
        apiType: 'acp',
        baseUrl: 'https://acp.example.com'
      }
    ]
  })
  const sessionStore = reactive({
    sessions: [],
    hasActiveSession: options?.hasActiveSession ?? false,
    startNewConversation: vi.fn().mockResolvedValue(undefined),
    closeSession: vi.fn().mockResolvedValue(undefined),
    selectSession: vi.fn()
  })
  const agentStore = reactive({
    enabledAgents: [],
    selectedAgent: options?.selectedAgent,
    setSelectedAgent: vi.fn()
  })
  const pageRouterStore = reactive({
    goToNewThread: vi.fn()
  })

  vi.doMock('pinia', async () => {
    const actual = await vi.importActual<typeof import('pinia')>('pinia')
    return {
      ...actual,
      defineStore: (_id: string, setup: () => unknown) => setup
    }
  })

  vi.doMock('@vueuse/core', () => ({
    useDebounceFn: (fn: (...args: unknown[]) => unknown) => fn
  }))

  vi.doMock('@api/SessionClient', () => ({
    createSessionClient: vi.fn(() => sessionClient)
  }))
  vi.doMock('@api/SettingsClient', () => ({
    createSettingsClient: vi.fn(() => settingsClient)
  }))
  vi.doMock('vue-router', () => ({
    useRouter: () => router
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

  vi.doMock('@/stores/ui/pageRouter', () => ({
    usePageRouterStore: () => pageRouterStore
  }))

  vi.doMock('@/stores/providerStore', () => ({
    useProviderStore: () => providerStore
  }))

  vi.doMock('@shared/settingsNavigation', () => ({
    SETTINGS_NAVIGATION_ITEMS: []
  }))

  const { useSpotlightStore } = await import('@/stores/ui/spotlight')
  const store = useSpotlightStore()

  return {
    store,
    providerStore,
    sessionStore,
    pageRouterStore,
    sessionClient,
    settingsClient,
    router
  }
}

describe('spotlightStore new-chat action', () => {
  it('lists a session once when its title and a message match', async () => {
    const { store } = await setupStore({
      historyHits: [
        {
          kind: 'session',
          sessionId: 'session-1',
          title: 'OpenAI setup',
          projectDir: '/tmp/demo',
          updatedAt: 10
        },
        {
          kind: 'message',
          sessionId: 'session-1',
          messageId: 'message-1',
          title: 'OpenAI key snippet',
          snippet: 'Here is the message content',
          updatedAt: 20
        }
      ]
    })

    store.setOpen(true)
    store.setQuery('openai')
    await flushPromises()

    expect(store.results.value).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          id: 'session:session-1',
          kind: 'session',
          title: 'OpenAI setup'
        })
      ])
    )
    expect(store.results.value).not.toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          kind: 'message'
        })
      ])
    )
  })

  // Hits as SessionHistorySearch returns them: whole-token matches first, then substring matches
  it.each([
    ['天气', ['天气 怎么样', '北京天气预报怎么样？', '今天天气很好']],
    ['deploy', ['deploy the app', 'redeploy please', 'our deployment failed']]
  ])('lists every session with a message that contains %s', async (query, snippets) => {
    const { store } = await setupStore({
      historyHits: snippets.map((snippet, index) => ({
        kind: 'message',
        sessionId: `session-${index}`,
        messageId: `message-${index}`,
        title: 'New Chat',
        role: 'user',
        snippet,
        updatedAt: 10 - index
      }))
    })

    store.setOpen(true)
    store.setQuery(query)
    await flushPromises()

    expect(store.results.value.map(({ id, kind, snippet }) => ({ id, kind, snippet }))).toEqual(
      snippets.map((snippet, index) => ({
        id: `session:session-${index}`,
        kind: 'session',
        snippet
      }))
    )
  })

  it('puts title matches first and lists a session with many matching messages once', async () => {
    const message = (sessionId: string, index: number, updatedAt: number) => ({
      kind: 'message',
      sessionId,
      messageId: `${sessionId}-${index}`,
      title: 'New Chat',
      role: 'user',
      snippet: `deploy ${index}`,
      updatedAt
    })
    const { store, sessionClient } = await setupStore({
      historyHits: [
        ...Array.from({ length: 20 }, (_, index) => message('chatty', index, 100)),
        message('other', 0, 50),
        {
          kind: 'session',
          sessionId: 'titled',
          title: 'How to deploy',
          projectDir: null,
          updatedAt: 1
        }
      ]
    })

    store.setOpen(true)
    store.setQuery('deploy')
    await flushPromises()

    expect(sessionClient.searchHistory).toHaveBeenCalledWith('deploy', { limit: 50 })
    expect(store.results.value.map((item) => [item.sessionId, item.snippet])).toEqual([
      ['titled', undefined],
      ['chatty', 'deploy 0'],
      ['other', 'deploy 0']
    ])
  })

  it('reruns an active query when provider matches change', async () => {
    const { store, providerStore } = await setupStore()

    providerStore.sortedProviders = [
      {
        id: 'acp',
        name: 'ACP',
        apiType: 'acp',
        baseUrl: 'https://acp.example.com'
      }
    ]

    store.setOpen(true)
    store.setQuery('openai')
    await flushPromises()

    expect(store.results.value).not.toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          id: 'setting:provider:openai'
        })
      ])
    )

    providerStore.sortedProviders = [
      ...providerStore.sortedProviders,
      {
        id: 'openai',
        name: 'OpenAI',
        apiType: 'openai',
        baseUrl: 'https://api.openai.com/v1',
        enable: false
      }
    ]

    await flushPromises()
    await flushPromises()

    expect(store.results.value).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          id: 'setting:provider:openai',
          routeParams: {
            providerId: 'openai'
          }
        })
      ])
    )
  })
})
