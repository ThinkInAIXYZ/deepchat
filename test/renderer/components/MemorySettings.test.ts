import { afterEach, describe, expect, it, vi } from 'vitest'
import { defineComponent } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'
import type { Agent } from '../../../src/shared/types/agent-interface'
import type { MemoryStatusDto } from '../../../src/shared/contracts/routes'

const passthrough = (name: string) => defineComponent({ name, template: '<div><slot /></div>' })

const PropStub = (name: string, props: string[], template = '<div />') =>
  defineComponent({
    name,
    props,
    template
  })

const stubs = {
  SettingsPageShell: passthrough('SettingsPageShell'),
  Tabs: passthrough('Tabs'),
  TabsList: passthrough('TabsList'),
  TabsTrigger: passthrough('TabsTrigger'),
  TabsContent: passthrough('TabsContent'),
  Select: passthrough('Select'),
  SelectContent: passthrough('SelectContent'),
  SelectItem: passthrough('SelectItem'),
  SelectTrigger: passthrough('SelectTrigger'),
  SelectValue: passthrough('SelectValue'),
  DcButton: passthrough('Button'),
  Badge: passthrough('Badge'),
  Icon: passthrough('Icon'),
  MemoryConfigInlinePanel: PropStub(
    'MemoryConfigInlinePanel',
    ['open', 'agentId'],
    '<div v-if="open" data-testid="settings-memory-config-panel" :data-agent-id="agentId"><button data-testid="settings-memory-config-close" @click="$emit(\'update:open\', false)" /></div>'
  ),
  MemoryDiagnosticsPanel: PropStub('MemoryDiagnosticsPanel', ['agentId', 'status', 'refreshToken']),
  MemoryInboxBar: PropStub('MemoryInboxBar', [
    'agentId',
    'conflictCount',
    'draftCount',
    'directiveDraftCount',
    'refreshToken'
  ]),
  MemoryDirectivesPanel: PropStub('MemoryDirectivesPanel', [
    'agentId',
    'memoryEnabled',
    'refreshToken'
  ]),
  MemoryListView: PropStub('MemoryListView', ['agentId', 'memoryEnabled', 'refreshToken']),
  MemoryPersonaPanel: PropStub('MemoryPersonaPanel', [
    'agentId',
    'personaEvolutionEnabled',
    'refreshToken'
  ])
}

const deepchat: Agent = { id: 'deepchat', name: 'DeepChat', type: 'deepchat', enabled: true }
const other: Agent = { id: 'other', name: 'Other', type: 'deepchat', enabled: true }
const baseStatus: MemoryStatusDto = {
  total: 0,
  pendingEmbedding: 0,
  hasPersona: false,
  activeMemoryCount: 0,
  archivedMemoryCount: 0,
  conflictCount: 0,
  personaDraftCount: 0,
  directiveDraftCount: 0,
  activeDirectiveCount: 0,
  personaVersionCount: 0
}

afterEach(() => {
  vi.useRealTimers()
  vi.restoreAllMocks()
})

async function setup(
  agents: Agent[],
  options: {
    query?: Record<string, string>
    resolveImpl?: (agentId: string) => Promise<unknown>
    statusImpl?: (agentId: string) => Promise<MemoryStatusDto>
  } = {}
) {
  vi.resetModules()
  let updatedHandler: ((payload: { agentId: string }) => void) | null = null
  const configClient = {
    listAgents: vi.fn().mockResolvedValue(agents),
    resolveDeepChatAgentConfig: options.resolveImpl
      ? vi.fn(options.resolveImpl)
      : vi.fn().mockResolvedValue({})
  }
  const memoryClient = {
    getStatus: options.statusImpl
      ? vi.fn(options.statusImpl)
      : vi.fn().mockResolvedValue(baseStatus),
    onUpdated: vi.fn((handler: (payload: { agentId: string }) => void) => {
      updatedHandler = handler
      return vi.fn()
    })
  }
  const router = { push: vi.fn(), replace: vi.fn() }
  vi.doMock('@api/ConfigClient', () => ({ createConfigClient: () => configClient }))
  vi.doMock('@api/MemoryClient', () => ({ createMemoryClient: () => memoryClient }))
  vi.doMock('vue-i18n', () => ({
    useI18n: () => ({
      t: (key: string, params?: Record<string, unknown>) => {
        if (key === 'settings.memory.redesign.memoryCount') {
          return `${params?.active} active · ${params?.archived} archived`
        }
        if (key === 'settings.memory.redesign.embeddingModel') {
          return `Embedding: ${params?.model}`
        }
        return key
      }
    })
  }))
  vi.doMock('vue-router', () => ({
    useRoute: () => ({ query: options.query ?? {} }),
    useRouter: () => router
  }))

  const MemorySettings = (
    await import('../../../src/renderer/settings/components/MemorySettings.vue')
  ).default
  const wrapper = mount(MemorySettings, { global: { stubs } })
  await flushPromises()
  return {
    wrapper,
    configClient,
    memoryClient,
    router,
    emitUpdated: (payload: { agentId: string }) => updatedHandler?.(payload)
  }
}

function listView(wrapper: Awaited<ReturnType<typeof setup>>['wrapper']) {
  return wrapper.findComponent({ name: 'MemoryListView' })
}

function configPanel(wrapper: Awaited<ReturnType<typeof setup>>['wrapper']) {
  return wrapper.findComponent({ name: 'MemoryConfigInlinePanel' })
}

function statusSummary(wrapper: Awaited<ReturnType<typeof setup>>['wrapper']) {
  return wrapper.find('[data-testid="settings-memory-status-summary"]')
}

function inboxBar(wrapper: Awaited<ReturnType<typeof setup>>['wrapper']) {
  return wrapper.findComponent({ name: 'MemoryInboxBar' })
}

describe('MemorySettings redesign shell', () => {
  it('shows a sanitized inline error when selected-agent state cannot be loaded', async () => {
    const consoleError = vi.spyOn(console, 'error').mockImplementation(() => undefined)
    const { wrapper } = await setup([deepchat], {
      resolveImpl: async () => {
        throw new Error('secret config failure')
      }
    })

    const feedback = wrapper.get('[data-testid="memory-inline-feedback"]')
    expect(feedback.attributes('data-tone')).toBe('error')
    expect(feedback.text()).toContain('settings.deepchatAgents.memoryManager.actionFailed')
    expect(feedback.text()).not.toContain('secret config failure')
    expect(statusSummary(wrapper).text()).toContain('settings.memory.redesign.statusDisabled')
    expect(consoleError).toHaveBeenCalledWith('[MemorySettings] Action failed', expect.any(Error))
    consoleError.mockRestore()
  })

  it('guards configuration entry and in-page tab changes before hiding the editor surface', async () => {
    const { wrapper } = await setup([deepchat])
    const { settingsLeaveGuard } =
      await import('../../../src/renderer/settings/services/settingsLeaveGuard')
    const lease = settingsLeaveGuard.register({
      id: 'memory-settings-test-editor',
      onDiscard: () => undefined
    })
    lease.setRisk('dirty')

    await wrapper.find('[data-testid="settings-memory-configure"]').trigger('click')
    await flushPromises()
    expect(configPanel(wrapper).props('open')).toBe(false)
    expect(settingsLeaveGuard.getSnapshot().promptOpen).toBe(true)

    expect(settingsLeaveGuard.discardAndLeave()).toBe(true)
    await flushPromises()
    expect(configPanel(wrapper).props('open')).toBe(true)

    configPanel(wrapper).vm.$emit('update:open', false)
    await flushPromises()
    lease.setRisk('dirty')
    wrapper.findComponent({ name: 'Tabs' }).vm.$emit('update:model-value', 'directives')
    await flushPromises()
    expect(wrapper.findComponent({ name: 'Tabs' }).attributes('model-value')).toBe('memories')

    expect(settingsLeaveGuard.discardAndLeave()).toBe(true)
    await flushPromises()
    expect(wrapper.findComponent({ name: 'Tabs' }).attributes('model-value')).toBe('directives')
    lease.release()
  })

  it('clears status counts while the next agent status is pending', async () => {
    let resolveOtherStatus!: (value: MemoryStatusDto) => void
    const otherStatusPending = new Promise<MemoryStatusDto>((resolve) => {
      resolveOtherStatus = resolve
    })
    const { wrapper } = await setup([deepchat, other], {
      resolveImpl: async () => ({
        memoryEnabled: true,
        memoryEmbedding: { providerId: 'p', modelId: 'm' }
      }),
      statusImpl: (id) =>
        id === 'deepchat'
          ? Promise.resolve({
              ...baseStatus,
              activeMemoryCount: 7,
              archivedMemoryCount: 3,
              conflictCount: 5,
              personaDraftCount: 4,
              directiveDraftCount: 3
            })
          : otherStatusPending
    })

    expect(statusSummary(wrapper).text()).toContain('7 active · 3 archived')
    expect(inboxBar(wrapper).props('conflictCount')).toBe(5)
    expect(inboxBar(wrapper).props('draftCount')).toBe(4)
    expect(inboxBar(wrapper).props('directiveDraftCount')).toBe(3)

    wrapper.findComponent({ name: 'Select' }).vm.$emit('update:model-value', 'other')
    await flushPromises()

    expect(statusSummary(wrapper).text()).not.toContain('7 active · 3 archived')
    expect(statusSummary(wrapper).text()).toContain('0 active · 0 archived')
    expect(inboxBar(wrapper).props('conflictCount')).toBe(0)
    expect(inboxBar(wrapper).props('draftCount')).toBe(0)
    expect(inboxBar(wrapper).props('directiveDraftCount')).toBe(0)

    resolveOtherStatus(baseStatus)
    await flushPromises()
  })

  it('uses memory.updated as the single refresh path instead of child changed events', async () => {
    vi.useFakeTimers()
    const { wrapper, emitUpdated, memoryClient } = await setup([deepchat])
    const before = Number(listView(wrapper).props('refreshToken'))
    const statusCallsBefore = memoryClient.getStatus.mock.calls.length

    listView(wrapper).vm.$emit('changed')
    await flushPromises()
    expect(listView(wrapper).props('refreshToken')).toBe(before)

    emitUpdated({ agentId: 'deepchat' })
    emitUpdated({ agentId: 'deepchat' })
    emitUpdated({ agentId: 'deepchat' })
    await vi.advanceTimersByTimeAsync(99)
    await flushPromises()
    expect(Number(listView(wrapper).props('refreshToken'))).toBe(before)

    await vi.advanceTimersByTimeAsync(1)
    await flushPromises()
    expect(Number(listView(wrapper).props('refreshToken'))).toBeGreaterThan(before)
    expect(memoryClient.getStatus).toHaveBeenCalledTimes(statusCallsBefore + 1)
  })
})
