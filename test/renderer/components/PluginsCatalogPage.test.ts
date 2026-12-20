import { describe, expect, it, vi } from 'vitest'
import { createPinia } from 'pinia'
import { defineComponent } from 'vue'
import { flushPromises, shallowMount } from '@vue/test-utils'
import type { OcrRuntimeStatus } from '../../../src/shared/contracts/routes/ocr.routes'

vi.mock('pinia', async () => vi.importActual<typeof import('pinia')>('pinia'))

const passthrough = (name: string) =>
  defineComponent({
    name,
    template: '<div><slot /></div>'
  })

const buttonStub = defineComponent({
  name: 'Button',
  props: {
    disabled: { type: Boolean, default: false }
  },
  emits: ['click'],
  template: '<button :disabled="disabled" @click="$emit(\'click\')"><slot /></button>'
})

const translations: Record<string, string> = {
  'routes.plugins': 'Plugins',
  'routes.settings-ocr': 'OCR',
  'settings.ocr.available': 'Available',
  'settings.ocr.description': 'Extract image text locally.',
  'settings.ocr.statusLoadFailed': 'OCR status could not be loaded.',
  'settings.ocr.unavailable': 'Unavailable',
  'settings.ocr.unavailableReasons.unsupported_platform': 'OCR is unsupported on this platform.',
  'settings.pluginsHub.add': 'Add',
  'settings.pluginsHub.available': 'Available plugins',
  'settings.pluginsHub.builtinCapability': 'Built-in capability',
  'settings.pluginsHub.cuaDescription': 'CUA localized description',
  'settings.pluginsHub.manage': 'Manage',
  'settings.pluginsHub.subtitle': 'Manage DeepChat plugins.',
  'settings.plugins.status.disabled': 'Disabled',
  'settings.plugins.status.enabled': 'Enabled',
  'settings.plugins.freefallPermissions.catalogMissingBadge': '{missing}/3 needed',
  'settings.pluginsHub.freefallDescription': 'Freefall localized description',
  'settings.remote.feishu.description': 'Feishu localized description',
  'settings.remote.feishu.title': 'Feishu localized title'
}

const AVAILABLE_OCR_STATUS: OcrRuntimeStatus = {
  platform: 'darwin',
  arch: 'arm64',
  availability: {
    status: 'available',
    lightOcrVersion: '0.5.5',
    bundleId: 'ppocrv6-small-native-20260719.1'
  },
  process: null,
  cache: null
}

async function mountCatalog(options?: {
  ocrStatus?: OcrRuntimeStatus | Error
  plugins?: Array<Record<string, unknown>>
  invokeActionResult?: Record<string, unknown>
}) {
  vi.resetModules()
  vi.clearAllMocks()

  const pluginClient = {
    listPlugins: vi.fn().mockResolvedValue(
      options?.plugins ?? [
        {
          id: 'com.deepchat.plugins.feishu',
          name: 'Feishu/Lark Integration',
          publisher: 'DeepChat',
          version: '1.0.4',
          enabled: false,
          capabilities: [],
          mcpServers: []
        },
        {
          id: 'com.deepchat.plugins.cua',
          name: 'CUA Computer Use Runtime',
          publisher: 'DeepChat',
          version: '1.0.4',
          enabled: true,
          capabilities: [],
          mcpServers: []
        }
      ]
    ),
    enablePlugin: vi.fn().mockResolvedValue({ ok: true }),
    invokeAction: vi.fn().mockResolvedValue(options?.invokeActionResult ?? { ok: true })
  }
  const remoteControlClient = {
    listRemoteChannels: vi.fn().mockResolvedValue([
      {
        id: 'feishu',
        titleKey: 'settings.remote.feishu.title',
        descriptionKey: 'settings.remote.feishu.description',
        supportsCronDelivery: true
      }
    ]),
    getChannelStatus: vi.fn().mockResolvedValue({
      channel: 'feishu',
      enabled: false,
      state: 'disabled',
      bindingCount: 0,
      pairedUserCount: 0,
      lastError: null
    })
  }
  const ocrStatus = options?.ocrStatus ?? AVAILABLE_OCR_STATUS
  const ocrClient = {
    getRuntimeStatus:
      ocrStatus instanceof Error
        ? vi.fn().mockRejectedValue(ocrStatus)
        : vi.fn().mockResolvedValue(ocrStatus)
  }
  const router = {
    push: vi.fn()
  }

  vi.doMock('@api/OcrClient', () => ({
    createOcrClient: () => ocrClient
  }))
  vi.doMock('@api/PluginClient', () => ({
    createPluginClient: () => pluginClient
  }))
  vi.doMock('@api/RemoteControlClient', () => ({
    createRemoteControlClient: () => remoteControlClient
  }))
  vi.doMock('vue-router', () => ({
    useRouter: () => router
  }))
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

  const PluginsCatalogPage = (await import('@/pages/plugins/PluginsCatalogPage.vue')).default
  const wrapper = shallowMount(PluginsCatalogPage, {
    global: {
      plugins: [createPinia()],
      stubs: {
        DcButton: buttonStub,
        ScrollArea: passthrough('ScrollArea')
      }
    }
  })
  await flushPromises()

  return { wrapper, ocrClient, pluginClient, remoteControlClient, router }
}

describe('PluginsCatalogPage', () => {
  it('keeps built-in OCR first while sorting enabled extensions before disabled ones', async () => {
    const { wrapper } = await mountCatalog()
    const cards = wrapper.findAll('article')

    expect(cards).toHaveLength(3)
    expect(cards[0].text()).toContain('OCR')
    expect(cards[0].text()).toContain('Manage')
    expect(cards[0].text()).toContain('Built-in capability')
    expect(cards[0].text()).toContain('Available')
    const ocrBadges = cards[0].findAll('span.rounded-full')
    expect(ocrBadges).toHaveLength(2)
    expect(ocrBadges[1].classes()).toContain('bg-emerald-500/10')
    expect(cards[1].text()).toContain('CUA Computer Use Runtime')
    expect(cards[1].text()).toContain('Manage')
    expect(cards[1].text()).toContain('Enabled')
    expect(cards[2].text()).toContain('Feishu localized title')
    expect(cards[2].text()).toContain('Add')
    expect(cards[2].text()).toContain('Disabled')
  })

  it('keeps OCR visible on unsupported OCR targets so the reason is discoverable', async () => {
    const { wrapper, router } = await mountCatalog({
      ocrStatus: {
        platform: 'linux',
        arch: 'arm64',
        availability: {
          status: 'unavailable',
          reason: 'unsupported_platform',
          lightOcrVersion: '0.5.5',
          bundleId: 'ppocrv6-small-native-20260719.1'
        },
        process: null,
        cache: null
      }
    })
    const ocrCard = wrapper.findAll('article')[0]

    expect(ocrCard.text()).toContain('OCR')
    expect(ocrCard.text()).toContain('Unavailable')
    expect(ocrCard.text()).toContain('OCR is unsupported on this platform.')

    await ocrCard.get('button').trigger('click')

    expect(router.push).toHaveBeenCalledWith({ name: 'plugins-builtin-ocr' })
  })

  it('marks a cached OCR status as stale when refresh fails', async () => {
    const { wrapper, ocrClient } = await mountCatalog()
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => undefined)
    const ocrCard = wrapper.findAll('article')[0]

    expect(ocrCard.text()).toContain('Available')
    ocrClient.getRuntimeStatus.mockRejectedValueOnce(new Error('OCR refresh unavailable'))

    await (wrapper.vm as any).loadCatalog()
    await flushPromises()

    expect(ocrCard.text()).toContain('OCR status could not be loaded.')
    expect(ocrCard.text()).not.toContain('Available')
    expect(ocrCard.findAll('span.rounded-full')).toHaveLength(1)
    expect(wrapper.find('.text-destructive').exists()).toBe(false)
    warn.mockRestore()
  })

  it('navigates straight to Freefall detail after enabling it from catalog', async () => {
    const { wrapper, pluginClient, router } = await mountCatalog({
      plugins: [
        {
          id: 'com.deepchat.plugins.freefall',
          name: 'Freefall',
          publisher: 'DeepChat',
          version: '1.0.0',
          enabled: false,
          capabilities: [],
          mcpServers: []
        }
      ]
    })

    const freefallCard = wrapper.findAll('article')[1]
    await freefallCard.get('button').trigger('click')
    await flushPromises()

    expect(pluginClient.enablePlugin).toHaveBeenCalledWith('com.deepchat.plugins.freefall')
    expect(router.push).toHaveBeenCalledWith({
      name: 'plugins-detail',
      params: { pluginId: 'com.deepchat.plugins.freefall' }
    })
  })

  it('shows a pending permission badge for enabled Freefall and refreshes it on explicit reload', async () => {
    const { wrapper, pluginClient } = await mountCatalog({
      plugins: [
        {
          id: 'com.deepchat.plugins.freefall',
          name: 'Freefall',
          publisher: 'DeepChat',
          version: '1.0.0',
          enabled: true,
          capabilities: [],
          runtime: { runtimeId: 'freefall', displayName: 'Freefall', state: 'installed' },
          mcpServers: [{ serverId: 'freefall', enabled: true, running: false }]
        }
      ],
      invokeActionResult: {
        ok: true,
        data: {
          platform: 'darwin',
          screenRecording: 'granted',
          accessibility: 'missing',
          inputMonitoring: 'missing'
        }
      }
    })

    const freefallCard = wrapper.findAll('article')[1]
    expect(freefallCard.text()).toContain('2/3 needed')

    pluginClient.invokeAction.mockResolvedValueOnce({
      ok: false,
      error: 'Helper busy'
    })
    await (wrapper.vm as any).loadCatalog(true)
    await flushPromises()

    expect(wrapper.findAll('article')[1].text()).not.toContain('needed')

    pluginClient.invokeAction.mockResolvedValueOnce({
      ok: true,
      data: {
        platform: 'darwin',
        screenRecording: 'granted',
        accessibility: 'granted',
        inputMonitoring: 'granted'
      }
    })
    await (wrapper.vm as any).loadCatalog(true)
    await flushPromises()

    expect(wrapper.findAll('article')[1].text()).not.toContain('needed')
    expect(pluginClient.invokeAction).toHaveBeenLastCalledWith({
      pluginId: 'com.deepchat.plugins.freefall',
      actionId: 'runtime.checkPermissions',
      payload: { fresh: true }
    })
  })
})
