import { beforeEach, describe, expect, it, vi } from 'vitest'
import { defineComponent, reactive } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'
import { WEBROUTER_PRESET_DESCRIPTION } from '@shared/mcpPresets'

const passthrough = (name: string) =>
  defineComponent({
    name,
    template: '<div><slot /></div>'
  })

const dialogStub = defineComponent({
  name: 'Dialog',
  props: {
    open: { type: Boolean, default: false }
  },
  template: '<div data-testid="dialog" :data-open="open"><slot /></div>'
})

const buttonStub = defineComponent({
  name: 'Button',
  props: {
    disabled: {
      type: Boolean,
      default: false
    }
  },
  emits: ['click'],
  template:
    '<button data-testid="action-button" :disabled="disabled" @click="$emit(\'click\')"><slot /></button>'
})

const serverCardStub = defineComponent({
  name: 'McpServerCard',
  props: {
    server: {
      type: Object,
      required: true
    }
  },
  emits: ['toggle', 'authenticate', 'remove', 'diagnostics', 'edit'],
  template: `
    <div>
      <button data-testid="server-card" @click="$emit('toggle')">{{ server.name }}:{{ server.enabled }}</button>
      <button data-testid="edit-server" @click="$emit('edit')">edit</button>
      <button data-testid="authenticate-server" @click="$emit('authenticate')">auth</button>
      <button data-testid="remove-server" @click="$emit('remove')">remove</button>
      <button data-testid="diagnostics-server" @click="$emit('diagnostics')">
        {{ server.name }} diagnostics
      </button>
    </div>
  `
})

const mcpServerFormStub = defineComponent({
  name: 'McpServerForm',
  props: {
    submitting: { type: Boolean, default: false },
    nameError: { type: String, default: undefined },
    submissionError: { type: String, default: undefined }
  },
  emits: ['submit', 'input-change', 'name-change'],
  template: `
    <div>
      <p v-if="nameError || submissionError" data-testid="add-server-error">
        {{ nameError || submissionError }}
      </p>
      <button
        data-testid="submit-server"
        :disabled="submitting"
        @click="$emit('submit', 'duplicate-server', { type: 'stdio', command: 'node' })"
      >
        submit
      </button>
      <button
        data-testid="change-server-name"
        @click="$emit('name-change'); $emit('input-change')"
      >
        change name
      </button>
      <button data-testid="change-server-command" @click="$emit('input-change')">
        change command
      </button>
    </div>
  `
})

type SetupOptions = {
  withServers?: boolean
  showFooterAddButton?: boolean
  serverList?: Array<Record<string, unknown> & { name: string }>
  config?: {
    mcpServers?: Record<string, Record<string, unknown>>
  }
  messages?: Record<string, string>
}

const createDiagnostics = (serverId: string) => ({
  serverId,
  serverName: 'fixture',
  owner: 'deepchat' as const,
  transport: 'http' as const,
  connectionState: 'running' as const,
  lifecycleStatus: 'connected' as const,
  era: 'modern' as const,
  protocolVersion: '2025-06-18',
  probe: {
    outcome: 'modern' as const
  },
  extensions: [],
  clientExtensions: [],
  cacheState: 'active' as const,
  subscriptions: [],
  auth: {
    state: 'none' as const
  },
  updatedAt: 1
})

const setup = async (options: SetupOptions = {}) => {
  vi.resetModules()

  const notifyRenderer = vi.fn()
  const defaultServerList = options.withServers
    ? [
        {
          name: 'running-server',
          icons: '',
          descriptions: '',
          command: '',
          args: [],
          enabled: true,
          isRunning: true
        },
        {
          name: 'stopped-server',
          icons: '',
          descriptions: '',
          command: '',
          args: [],
          enabled: false,
          isRunning: false
        }
      ]
    : []
  const defaultMcpServers = options.withServers
    ? {
        'running-server': { type: 'stdio' },
        'stopped-server': { type: 'stdio' }
      }
    : {}
  const serverList = options.serverList ?? defaultServerList
  const config = {
    mcpServers: {
      ...defaultMcpServers,
      ...(options.config?.mcpServers ?? {})
    }
  }
  const mcpStore = reactive({
    mcpInstallCache: '',
    clearMcpInstallCache: vi.fn(),
    serverList,
    config,
    configLoading: false,
    tools: [],
    visibleTools: [],
    prompts: [],
    visiblePrompts: [],
    resources: [],
    visibleResources: [],
    serverLoadingStates: {},
    serverAuthStatuses: {} as Record<string, any>,
    addServer: vi.fn().mockResolvedValue({ status: 'added' }),
    updateServer: vi.fn().mockResolvedValue(true),
    removeServer: vi.fn().mockResolvedValue(true),
    toggleServer: vi.fn().mockResolvedValue(true),
    startServerAuth: vi.fn().mockResolvedValue({
      serverName: 'running-server',
      state: 'authenticating',
      authenticated: false
    }),
    completeServerAuthFromCallbackUrl: vi.fn(),
    updateServerAuthStatus: vi.fn().mockResolvedValue(null),
    loadTools: vi.fn().mockResolvedValue(undefined),
    loadPrompts: vi.fn().mockResolvedValue(undefined),
    loadResources: vi.fn().mockResolvedValue(undefined)
  })

  vi.doMock('@/stores/mcp', () => ({
    useMcpStore: () => mcpStore
  }))
  vi.doMock('@renderer-notifications/rendererNotificationPort', () => ({
    notifyRenderer
  }))
  vi.doMock('vue-i18n', () => ({
    useI18n: () => ({
      t: (key: string) => options.messages?.[key] ?? key
    })
  }))

  const getServerDiagnostics = vi.fn()
  vi.doMock('@api/McpClient', () => ({
    createMcpClient: () => ({
      getServerDiagnostics
    })
  }))
  vi.doMock('@api/DeviceClient', () => ({
    createDeviceClient: () => ({
      copyText: vi.fn()
    })
  }))

  const McpServers = (await import('@/components/mcp-config/components/McpServers.vue')).default

  const wrapper = mount(McpServers, {
    props: {
      showFooterAddButton: options.showFooterAddButton
    },
    global: {
      stubs: {
        DcButton: buttonStub,
        ScrollArea: passthrough('ScrollArea'),
        Dialog: dialogStub,
        DialogTrigger: passthrough('DialogTrigger'),
        DialogContent: passthrough('DialogContent'),
        DialogHeader: passthrough('DialogHeader'),
        DialogTitle: passthrough('DialogTitle'),
        DialogDescription: passthrough('DialogDescription'),
        DialogFooter: passthrough('DialogFooter'),
        McpServerCard: serverCardStub,
        McpServerForm: mcpServerFormStub,
        McpToolPanel: true,
        McpPromptPanel: true,
        McpResourceViewer: true,
        McpEnterpriseProfiles: true,
        Icon: true
      }
    }
  })

  return {
    wrapper,
    mcpStore,
    notifyRenderer,
    getServerDiagnostics
  }
}

describe('McpServers', () => {
  beforeEach(() => {
    vi.clearAllMocks()
    vi.stubGlobal('open', vi.fn())
  })

  it('clears old diagnostics and rejects late results after switching servers', async () => {
    const { wrapper, getServerDiagnostics } = await setup({ withServers: true })
    let resolveStopped!: (value: ReturnType<typeof createDiagnostics>) => void
    let resolveRunning!: (value: ReturnType<typeof createDiagnostics>) => void
    getServerDiagnostics
      .mockResolvedValueOnce(createDiagnostics('initial-running'))
      .mockImplementationOnce(
        () =>
          new Promise<ReturnType<typeof createDiagnostics>>((resolve) => {
            resolveStopped = resolve
          })
      )
      .mockImplementationOnce(
        () =>
          new Promise<ReturnType<typeof createDiagnostics>>((resolve) => {
            resolveRunning = resolve
          })
      )

    expect(wrapper.text()).toContain('mcp.tools.refresh')
    expect(wrapper.text()).not.toContain('common.refresh')
    const buttons = wrapper.findAll('[data-testid="diagnostics-server"]')
    await buttons[0].trigger('click')
    await flushPromises()
    expect(wrapper.text()).toContain('initial-running')

    await buttons[1].trigger('click')
    expect(wrapper.text()).not.toContain('initial-running')
    await buttons[0].trigger('click')
    expect(wrapper.text()).not.toContain('initial-running')

    resolveRunning(createDiagnostics('current-running'))
    await flushPromises()
    expect(wrapper.text()).toContain('current-running')
    resolveStopped(createDiagnostics('stale-stopped'))
    await flushPromises()
    expect(wrapper.text()).toContain('current-running')
    expect(wrapper.text()).not.toContain('stale-stopped')
  })

  it('keeps duplicate add feedback inline until the server name changes', async () => {
    const { wrapper, mcpStore } = await setup()
    mcpStore.addServer.mockResolvedValueOnce({ status: 'duplicate' })

    ;(wrapper.vm as unknown as { openAddServerDialog: () => void }).openAddServerDialog()
    await wrapper.vm.$nextTick()
    await wrapper.find('[data-testid="submit-server"]').trigger('click')
    await flushPromises()

    expect(mcpStore.addServer).toHaveBeenCalledWith('duplicate-server', {
      type: 'stdio',
      command: 'node'
    })
    expect(wrapper.find('[data-testid="add-server-error"]').text()).toBe(
      'settings.mcp.serverForm.nameDuplicate'
    )
    expect(mcpStore.clearMcpInstallCache).not.toHaveBeenCalled()

    await wrapper.find('[data-testid="change-server-command"]').trigger('click')
    expect(wrapper.find('[data-testid="add-server-error"]').exists()).toBe(true)

    await wrapper.find('[data-testid="change-server-name"]').trigger('click')

    expect(wrapper.find('[data-testid="add-server-error"]').exists()).toBe(false)
  })

  it('allows agent-scoped toggles for DeepChat-managed servers without global toggles', async () => {
    const { wrapper, mcpStore } = await setup({
      serverList: [
        {
          name: 'Artifacts',
          icons: '',
          descriptions: '',
          command: '',
          args: [],
          enabled: true,
          isRunning: true
        }
      ],
      config: {
        mcpServers: {
          Artifacts: {
            type: 'inmemory',
            source: 'deepchat'
          }
        }
      }
    })

    await wrapper.setProps({
      agentScopedToggle: true,
      serverEnabledOverrides: {
        Artifacts: false
      }
    })
    await wrapper.find('[data-testid="server-card"]').trigger('click')

    expect(wrapper.find('[data-testid="server-card"]').text()).toContain('Artifacts:false')
    expect(mcpStore.toggleServer).not.toHaveBeenCalled()
    expect(wrapper.emitted('toggle-agent-server')?.[0]).toEqual(['Artifacts', true])
  })

  it('finds the WebRouter preset by its translated search label', async () => {
    const server = (name: string, descriptions: string) => ({
      name,
      icons: '',
      descriptions,
      command: '',
      args: [],
      enabled: false,
      isRunning: false
    })
    const { wrapper } = await setup({
      serverList: [
        server('braveSearch', 'DeepChat built-in Brave'),
        server('webrouter', WEBROUTER_PRESET_DESCRIPTION),
        server('notes', 'Notes')
      ],
      config: {
        mcpServers: {
          braveSearch: { type: 'inmemory' },
          webrouter: { type: 'stdio' },
          notes: { type: 'stdio' }
        }
      },
      messages: {
        'mcp.inmemory.braveSearch.name': 'Brave 搜索',
        'mcp.presets.webrouter.name': 'WebRouter — 无需 API Key 的网页搜索'
      }
    })

    await wrapper.find('input').setValue('搜索')

    const cards = wrapper.findAll('[data-testid="server-card"]').map((card) => card.text())
    expect(cards).toEqual(['braveSearch:false', 'webrouter:false'])
  })

  it('keeps the text of a custom server named webrouter', async () => {
    const { wrapper } = await setup({
      serverList: [
        {
          name: 'webrouter',
          icons: '',
          descriptions: 'Team notes',
          command: 'node',
          args: [],
          enabled: false,
          isRunning: false
        }
      ],
      config: { mcpServers: { webrouter: { type: 'stdio' } } },
      messages: { 'mcp.presets.webrouter.name': 'WebRouter — 无需 API Key 的网页搜索' }
    })

    await wrapper.find('input').setValue('搜索')
    expect(wrapper.findAll('[data-testid="server-card"]')).toHaveLength(0)

    await wrapper.find('input').setValue('team notes')
    expect(wrapper.findAll('[data-testid="server-card"]')).toHaveLength(1)
  })

  it('closes the removal dialog before a slow server shutdown finishes', async () => {
    const { wrapper, mcpStore } = await setup({ withServers: true })
    let resolveRemoval!: (value: boolean) => void
    mcpStore.removeServer.mockImplementationOnce(
      () =>
        new Promise<boolean>((resolve) => {
          resolveRemoval = resolve
        })
    )

    await wrapper.find('[data-testid="remove-server"]').trigger('click')
    const removeDialog = wrapper
      .findAll('[data-testid="dialog"]')
      .find((dialog) => dialog.text().includes('settings.mcp.removeServerDialog.title'))

    expect(removeDialog?.attributes('data-open')).toBe('true')
    const confirmButton = removeDialog
      ?.findAll('[data-testid="action-button"]')
      .find((button) => button.text().includes('common.confirm'))
    expect(confirmButton).toBeDefined()
    await confirmButton?.trigger('click')

    expect(mcpStore.removeServer).toHaveBeenCalledWith('running-server')
    expect(
      wrapper
        .findAll('[data-testid="dialog"]')
        .find((dialog) => dialog.text().includes('settings.mcp.removeServerDialog.title'))
        ?.attributes('data-open')
    ).toBe('false')

    resolveRemoval(true)
    await flushPromises()
  })

  it('refreshes auth status when returning to the callback dialog', async () => {
    const { wrapper, mcpStore } = await setup({ withServers: true })
    mcpStore.updateServerAuthStatus.mockResolvedValueOnce({
      serverName: 'running-server',
      state: 'authenticated',
      authenticated: true
    })

    await wrapper.find('[data-testid="authenticate-server"]').trigger('click')
    await flushPromises()
    window.dispatchEvent(new Event('focus'))
    await flushPromises()
    window.dispatchEvent(new Event('focus'))
    await flushPromises()

    expect(mcpStore.startServerAuth).toHaveBeenCalledWith('running-server')
    expect(mcpStore.updateServerAuthStatus).toHaveBeenCalledTimes(1)
    expect(mcpStore.updateServerAuthStatus).toHaveBeenCalledWith('running-server', true)
  })

  it('ignores duplicate callback URL submissions while one is pending', async () => {
    const { wrapper, mcpStore } = await setup({ withServers: true })
    mcpStore.completeServerAuthFromCallbackUrl.mockImplementation(() => new Promise(() => {}))

    await wrapper.find('[data-testid="authenticate-server"]').trigger('click')
    await flushPromises()

    const authCallbackInput = wrapper.findAll('input').at(-1)
    expect(authCallbackInput).toBeTruthy()

    await authCallbackInput!.setValue('http://localhost:3333/callback?code=code&state=state')
    await authCallbackInput!.trigger('keydown.enter')
    await authCallbackInput!.trigger('keydown.enter')

    expect(mcpStore.completeServerAuthFromCallbackUrl).toHaveBeenCalledTimes(1)
  })

  it('keeps edit failures in the dialog and closes only after a successful retry', async () => {
    const { wrapper, mcpStore } = await setup({ withServers: true })
    mcpStore.updateServer.mockResolvedValueOnce(false).mockResolvedValueOnce(true)
    const viewModel = wrapper.vm as unknown as {
      isEditServerDialogOpen: boolean
      openEditServerDialog(serverName: string): void
      handleEditServer(serverName: string, config: Record<string, unknown>): Promise<void>
    }

    viewModel.openEditServerDialog('running-server')
    await viewModel.handleEditServer('running-server', { command: 'node' })
    await wrapper.vm.$nextTick()

    expect(viewModel.isEditServerDialogOpen).toBe(true)
    expect(wrapper.get('[data-testid="add-server-error"]').text()).toBe(
      'common.error.requestFailed'
    )

    await wrapper.findAll('[data-testid="change-server-command"]').at(-1)!.trigger('click')
    expect(wrapper.find('[data-testid="add-server-error"]').exists()).toBe(false)

    await viewModel.handleEditServer('running-server', { command: 'node' })

    expect(viewModel.isEditServerDialogOpen).toBe(false)
  })

  it('keeps callback authentication failures beside the callback input', async () => {
    const { wrapper, mcpStore, notifyRenderer } = await setup({ withServers: true })
    mcpStore.completeServerAuthFromCallbackUrl.mockResolvedValueOnce(null)

    await wrapper.find('[data-testid="authenticate-server"]').trigger('click')
    await flushPromises()
    const authCallbackInput = wrapper.findAll('input').at(-1)!
    await authCallbackInput.setValue('http://localhost:3333/callback?code=bad')
    await authCallbackInput.trigger('keydown.enter')
    await flushPromises()

    expect(wrapper.get('#mcp-auth-callback-error').text()).toBe('common.error.requestFailed')
    expect(notifyRenderer).not.toHaveBeenCalled()
  })

  it('syncs auth status changes into the open callback dialog', async () => {
    const { wrapper, mcpStore } = await setup({ withServers: true })

    await wrapper.find('[data-testid="authenticate-server"]').trigger('click')
    await flushPromises()

    mcpStore.serverAuthStatuses['running-server'] = {
      serverName: 'running-server',
      state: 'error',
      authenticated: false,
      error: 'invalid_grant'
    }
    await flushPromises()
    expect(wrapper.get('#mcp-auth-callback-error').text()).toBe('invalid_grant')

    mcpStore.serverAuthStatuses['running-server'] = {
      serverName: 'running-server',
      state: 'authenticated',
      authenticated: true
    }
    await flushPromises()
    expect(wrapper.find('#mcp-auth-callback-error').exists()).toBe(false)
    expect(
      (wrapper.vm as unknown as { isAuthCallbackDialogOpen: boolean }).isAuthCallbackDialogOpen
    ).toBe(false)
  })

  it('keeps late callback completions scoped to their original dialog', async () => {
    const { wrapper, mcpStore } = await setup({ withServers: true })
    let resolveFirstSubmission!: (value: {
      serverName: string
      state: string
      authenticated: boolean
    }) => void
    mcpStore.startServerAuth
      .mockResolvedValueOnce({
        serverName: 'running-server',
        state: 'authenticating',
        authenticated: false
      })
      .mockResolvedValueOnce({
        serverName: 'stopped-server',
        state: 'authenticating',
        authenticated: false
      })
    mcpStore.completeServerAuthFromCallbackUrl.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveFirstSubmission = resolve
        })
    )

    const authButtons = wrapper.findAll('[data-testid="authenticate-server"]')
    await authButtons[0].trigger('click')
    await flushPromises()

    const authCallbackInput = wrapper.findAll('input').at(-1)!
    await authCallbackInput.setValue('http://localhost:3333/callback?code=first')
    await authCallbackInput.trigger('keydown.enter')

    mcpStore.serverAuthStatuses['running-server'] = {
      serverName: 'running-server',
      state: 'authenticated',
      authenticated: true
    }
    await flushPromises()

    await authButtons[1].trigger('click')
    await flushPromises()
    expect(authCallbackInput.attributes('disabled')).toBeUndefined()
    await authCallbackInput.setValue('http://localhost:3333/callback?code=second')

    resolveFirstSubmission({
      serverName: 'running-server',
      state: 'authenticated',
      authenticated: true
    })
    await flushPromises()

    expect(
      (wrapper.vm as unknown as { isAuthCallbackDialogOpen: boolean }).isAuthCallbackDialogOpen
    ).toBe(true)
    expect((authCallbackInput.element as HTMLInputElement).value).toBe(
      'http://localhost:3333/callback?code=second'
    )
  })
})
