import { describe, expect, it, vi } from 'vitest'
import { createPinia } from 'pinia'
import { defineComponent } from 'vue'
import { flushPromises, shallowMount } from '@vue/test-utils'

vi.mock('pinia', async () => vi.importActual<typeof import('pinia')>('pinia'))

const passthrough = (name: string) =>
  defineComponent({
    name,
    template: '<div><slot /></div>'
  })

const dcSectionCardStub = defineComponent({
  name: 'DcSectionCard',
  template: '<section><slot name="header" /><slot name="actions" /><slot /></section>'
})

const buttonStub = defineComponent({
  name: 'Button',
  props: {
    disabled: { type: Boolean, default: false },
    loading: { type: Boolean, default: false }
  },
  emits: ['click'],
  template:
    '<button :disabled="disabled" :data-loading="String(loading)" @click="$emit(\'click\')"><slot /></button>'
})

const remoteSettingsStub = defineComponent({
  name: 'RemoteSettings',
  props: {
    channel: { type: String, default: '' },
    hideChannelToggle: { type: Boolean, default: false },
    hideHeader: { type: Boolean, default: false }
  },
  template:
    '<div data-testid="remote-settings" :data-channel="channel" :data-hide-toggle="String(hideChannelToggle)" :data-hide-header="String(hideHeader)"></div>'
})

const translations: Record<string, string> = {
  'chat.sidebar.remoteControlStatus.disabled': 'Remote disabled',
  'chat.sidebar.remoteControlStatus.running': 'Remote running',
  'common.back': 'Back',
  'common.disabled': 'Disabled',
  'settings.plugins.disable': 'Disable',
  'settings.plugins.enable': 'Enable',
  'settings.plugins.quarantineDescription': 'Runtime was quarantined after an unclean exit.',
  'settings.plugins.retryRuntime': 'Retry runtime',
  'settings.plugins.retryingRuntime': 'Retrying...',
  'settings.plugins.testRuntime': 'Test runtime',
  'settings.plugins.testingRuntime': 'Testing...',
  'settings.plugins.runtimeTestPassed': 'Runtime test passed',
  'settings.plugins.runtimeTestMeta': '{ms} ms · {time}',
  'settings.plugins.freefallPermissions.title': 'macOS Permissions',
  'settings.plugins.freefallPermissions.openSettings': 'Open settings',
  'settings.plugins.freefallPermissions.items.screenRecording.name':
    'Screen & System Audio Recording',
  'settings.plugins.freefallPermissions.items.accessibility.names.protectionOverride':
    'System & App Protection Override',
  'settings.plugins.freefallPermissions.items.inputMonitoring.name': 'Input Monitoring',
  'settings.plugins.freefallPermissions.runtimeOkButMissingPermissions':
    'Runtime passed, {missing} permission(s) missing',
  'settings.plugins.runtimeStates.error': 'Error',
  'settings.plugins.runtimeStates.installed': 'Installed',
  'settings.plugins.runtimeStates.quarantined': 'Quarantined',
  'settings.plugins.runtimeStates.readyOnDemand': 'Ready on demand',
  'settings.plugins.runtimeStates.running': 'Running',
  'settings.plugins.status.disabled': 'Disabled',
  'settings.plugins.status.enabled': 'Enabled',
  'settings.pluginsHub.actionResult': 'Action result',
  'settings.pluginsHub.capabilities': 'Capabilities',
  'settings.pluginsHub.cuaDescription': 'CUA localized description',
  'settings.pluginsHub.freefallDescription': 'Freefall localized description',
  'settings.plugins.runtime': 'Runtime',
  'settings.plugins.runtimeState': 'State',
  'settings.plugins.version': 'Version',
  'settings.remote.feishu.description': 'Feishu localized description',
  'settings.remote.feishu.title': 'Feishu localized title',
  'settings.remote.telegram.description': 'Telegram localized description',
  'settings.remote.telegram.title': 'Telegram localized title'
}

const defaultFeishuSettings = (remoteEnabled: boolean) => ({
  brand: 'feishu',
  appId: 'cli_a',
  appSecret: 'secret',
  verificationToken: '',
  encryptKey: '',
  remoteEnabled,
  defaultAgentId: 'feishu-bot',
  defaultWorkdir: '',
  pairedUserOpenIds: []
})

const defaultTelegramSettings = (remoteEnabled: boolean) => ({
  botToken: 'token',
  remoteEnabled,
  defaultAgentId: 'telegram-bot',
  defaultWorkdir: '',
  allowedUserIds: []
})

const findRemoteSettingsKey = (wrapper: ReturnType<typeof shallowMount>) =>
  wrapper.findComponent(remoteSettingsStub).vm.$.vnode.key

async function mountDetail(
  options: {
    activationError?: string
    enabled?: boolean
    mcpServer?: {
      integrityError?: string
      lifecycleState?: string
      lastError?: string
      running?: boolean
    }
    pluginId?: string
    remoteEnabled?: boolean
    runtimeState?: 'missing' | 'installed' | 'running' | 'error'
  } = {}
) {
  vi.resetModules()
  vi.clearAllMocks()

  const pluginId = options.pluginId ?? 'com.deepchat.plugins.feishu'
  const remoteChannel = pluginId.startsWith('remote:') ? pluginId.slice('remote:'.length) : 'feishu'
  let remoteEnabled = options.remoteEnabled ?? false
  const freefall = pluginId === 'com.deepchat.plugins.freefall'
  const runtimeId = freefall ? 'freefall' : 'cua-driver'
  const pluginName = freefall
    ? 'Freefall'
    : pluginId === 'com.deepchat.plugins.cua'
      ? 'CUA Computer Use Runtime'
      : 'Feishu/Lark Integration'
  const pluginRecord = {
    id: pluginId,
    name: pluginName,
    publisher: 'DeepChat',
    version: '1.0.4',
    enabled: options.enabled ?? false,
    activationError: options.activationError,
    capabilities: ['runtime.manage'],
    runtime: options.runtimeState
      ? {
          runtimeId,
          displayName: pluginName,
          state: options.runtimeState
        }
      : undefined,
    mcpServers: options.mcpServer
      ? [
          {
            serverId: runtimeId,
            enabled: options.enabled ?? false,
            running: false,
            ...options.mcpServer
          }
        ]
      : []
  }
  const pluginClient = {
    getPlugin: vi.fn().mockResolvedValue(pluginRecord),
    enablePlugin: vi.fn().mockResolvedValue({ ok: true }),
    disablePlugin: vi.fn().mockResolvedValue({ ok: true }),
    invokeAction: vi.fn().mockResolvedValue({
      ok: true,
      status: {
        ...pluginRecord,
        mcpServers: pluginRecord.mcpServers.map((server) => ({
          ...server,
          running: false,
          lifecycleState: 'stopped',
          lastError: undefined
        }))
      }
    })
  }
  const remoteControlClient = {
    getChannelSettings: vi.fn(async () =>
      remoteChannel === 'telegram'
        ? defaultTelegramSettings(remoteEnabled)
        : defaultFeishuSettings(remoteEnabled)
    ),
    getChannelStatus: vi.fn(async () => ({
      channel: remoteChannel,
      enabled: remoteEnabled,
      state: remoteEnabled ? 'running' : 'disabled',
      bindingCount: 1,
      allowedUserCount: 1,
      lastError: null
    })),
    saveChannelSettings: vi.fn(async (_channel: string, settings: { remoteEnabled: boolean }) => {
      remoteEnabled = settings.remoteEnabled
      return settings
    })
  }
  const router = {
    push: vi.fn()
  }

  vi.doMock('@api/PluginClient', () => ({
    createPluginClient: () => pluginClient
  }))
  vi.doMock('@api/RemoteControlClient', () => ({
    createRemoteControlClient: () => remoteControlClient
  }))
  vi.doMock('vue-router', async () => {
    const actual = await vi.importActual<typeof import('vue-router')>('vue-router')
    return {
      ...actual,
      useRoute: () => ({
        params: { pluginId }
      }),
      useRouter: () => router
    }
  })
  vi.doMock('vue-i18n', () => ({
    useI18n: () => ({
      t: (key: string, params?: Record<string, unknown>) => {
        let text = translations[key] ?? key
        if (params) {
          for (const [paramKey, value] of Object.entries(params)) {
            text = text.replace(`{${paramKey}}`, String(value))
          }
        }
        return text
      }
    })
  }))
  vi.doMock('@iconify/vue', () => ({
    Icon: defineComponent({
      name: 'Icon',
      props: {
        icon: { type: String, required: true }
      },
      template: '<span :data-icon="icon" />'
    })
  }))
  vi.doMock('../../../src/renderer/settings/components/RemoteSettings.vue', () => ({
    default: remoteSettingsStub
  }))
  vi.doMock('../../../settings/components/RemoteSettings.vue', () => ({
    default: remoteSettingsStub
  }))

  const OfficialPluginDetailPage = (await import('@/pages/plugins/OfficialPluginDetailPage.vue'))
    .default
  const wrapper = shallowMount(OfficialPluginDetailPage, {
    global: {
      plugins: [createPinia()],
      stubs: {
        DcButton: buttonStub,
        ScrollArea: passthrough('ScrollArea'),
        RemoteSettings: remoteSettingsStub,
        Alert: passthrough('Alert'),
        AlertTitle: passthrough('AlertTitle'),
        AlertDescription: passthrough('AlertDescription'),
        DcSectionCard: dcSectionCardStub,
        FreefallPermissionsCard: false
      }
    }
  })
  await flushPromises()

  return { wrapper, pluginClient, remoteControlClient }
}

describe('OfficialPluginDetailPage', () => {
  it.each(['com.deepchat.plugins.cua', 'com.deepchat.plugins.freefall'])(
    'can retry the quarantined runtime for %s',
    async (pluginId) => {
      const { wrapper, pluginClient } = await mountDetail({
        pluginId,
        enabled: true,
        mcpServer: {
          lifecycleState: 'quarantined',
          lastError: 'unclean exit'
        }
      })

      expect(wrapper.text()).toContain(
        pluginId.endsWith('.freefall')
          ? 'Freefall localized description'
          : 'CUA localized description'
      )
      expect(wrapper.text()).toContain('Quarantined')
      expect(wrapper.text()).toContain('Runtime was quarantined after an unclean exit.')
      expect(wrapper.find('[data-testid="runtime-test"]').exists()).toBe(false)
      expect(wrapper.find('[data-testid="runtime-retry"]').exists()).toBe(true)

      await wrapper.find('[data-testid="runtime-retry"]').trigger('click')
      await flushPromises()

      expect(pluginClient.invokeAction).toHaveBeenCalledWith({
        pluginId,
        actionId: 'runtime.retry'
      })
      expect(wrapper.find('[data-testid="runtime-retry"]').exists()).toBe(false)
      expect(wrapper.find('[data-testid="runtime-test"]').exists()).toBe(true)
    }
  )

  it('refreshes action eligibility when retry discovers an integrity block', async () => {
    const { wrapper, pluginClient } = await mountDetail({
      pluginId: 'com.deepchat.plugins.cua',
      enabled: true,
      mcpServer: { lifecycleState: 'quarantined' }
    })
    const initialPlugin = await pluginClient.getPlugin.mock.results[0].value
    pluginClient.invokeAction.mockResolvedValueOnce({
      ok: false,
      error: 'CUA runtime integrity mismatch'
    })
    pluginClient.getPlugin.mockResolvedValueOnce({
      ...initialPlugin,
      mcpServers: initialPlugin.mcpServers.map((server) => ({
        ...server,
        integrityError: 'CUA runtime integrity mismatch'
      }))
    })

    await wrapper.find('[data-testid="runtime-retry"]').trigger('click')
    await flushPromises()

    expect(pluginClient.getPlugin).toHaveBeenCalledTimes(2)
    expect(wrapper.text()).toContain('CUA runtime integrity mismatch')
    expect(wrapper.find('[data-testid="runtime-test"]').exists()).toBe(true)
    expect(wrapper.find('[data-testid="runtime-retry"]').exists()).toBe(false)
  })

  it('uses the plugin enable button to start Feishu remote too', async () => {
    const { wrapper, pluginClient, remoteControlClient } = await mountDetail()

    expect(wrapper.find('[data-testid="remote-settings"]').attributes('data-hide-toggle')).toBe(
      'true'
    )
    expect(findRemoteSettingsKey(wrapper)).toBe('feishu:0')

    await wrapper
      .findAll('button')
      .find((button) => button.text() === 'Enable')!
      .trigger('click')
    await flushPromises()

    expect(pluginClient.enablePlugin).toHaveBeenCalledWith('com.deepchat.plugins.feishu')
    expect(remoteControlClient.saveChannelSettings).toHaveBeenCalledWith(
      'feishu',
      expect.objectContaining({ remoteEnabled: true })
    )
    expect(pluginClient.getPlugin).toHaveBeenCalledTimes(1)
    expect(wrapper.findAll('button').some((button) => button.text() === 'Disable')).toBe(true)
    expect(findRemoteSettingsKey(wrapper)).toBe('feishu:1')
  })

  it('uses the top detail button to start remote virtual plugins', async () => {
    const { wrapper, pluginClient, remoteControlClient } = await mountDetail({
      pluginId: 'remote:telegram'
    })

    expect(pluginClient.getPlugin).not.toHaveBeenCalled()
    expect(wrapper.find('[data-testid="remote-settings"]').attributes()).toMatchObject({
      'data-channel': 'telegram',
      'data-hide-toggle': 'true',
      'data-hide-header': 'true'
    })

    await wrapper
      .findAll('button')
      .find((button) => button.text() === 'Enable')!
      .trigger('click')
    await flushPromises()

    expect(remoteControlClient.saveChannelSettings).toHaveBeenCalledWith(
      'telegram',
      expect.objectContaining({ remoteEnabled: true })
    )
    expect(wrapper.findAll('button').some((button) => button.text() === 'Disable')).toBe(true)
  })

  it('auto-checks Freefall permissions, adapts macOS 27.3+ naming, and shows runtime test feedback', async () => {
    const { wrapper, pluginClient } = await mountDetail({
      pluginId: 'com.deepchat.plugins.freefall',
      enabled: true,
      runtimeState: 'installed',
      mcpServer: { running: false }
    })

    expect(pluginClient.invokeAction).toHaveBeenCalledWith({
      pluginId: 'com.deepchat.plugins.freefall',
      actionId: 'runtime.checkPermissions'
    })

    pluginClient.invokeAction.mockResolvedValueOnce({
      ok: true,
      data: {
        platform: 'darwin',
        macosVersion: '27.3',
        accessibilityTier: 'protectionOverride',
        helperAppPath: '/Applications/DeepChat.app/Contents/Helpers/DeepChat Freefall.app',
        screenRecording: 'granted',
        accessibility: 'missing',
        inputMonitoring: 'missing',
        checkedAt: Date.now()
      }
    })
    await wrapper.find('[data-testid="freefall-permissions-recheck"]').trigger('click')
    await flushPromises()

    expect(pluginClient.invokeAction).toHaveBeenCalledWith({
      pluginId: 'com.deepchat.plugins.freefall',
      actionId: 'runtime.checkPermissions',
      payload: { fresh: true }
    })
    expect(wrapper.text()).toContain('System & App Protection Override')
    await wrapper.find('[data-testid="freefall-open-permission-accessibility"]').trigger('click')
    await flushPromises()

    expect(pluginClient.invokeAction).toHaveBeenCalledWith({
      pluginId: 'com.deepchat.plugins.freefall',
      actionId: 'runtime.openPermissionGuide',
      payload: {
        permission: 'accessibility',
        openFloatingGuide: true,
        requestSystemRegistration: true
      }
    })

    pluginClient.invokeAction.mockResolvedValueOnce({
      ok: true,
      data: {
        durationMs: 142,
        checkedAt: 1_700_000_000_000
      }
    })
    await wrapper.find('[data-testid="runtime-test"]').trigger('click')
    await flushPromises()

    expect(wrapper.find('[data-testid="runtime-test-feedback"]').text()).toContain(
      'Runtime test passed'
    )
    expect(wrapper.find('[data-testid="runtime-test-feedback"]').text()).toContain('142 ms')
    expect(wrapper.find('[data-testid="runtime-permission-cross-hint"]').text()).toContain(
      '2 permission(s) missing'
    )
  })
})
