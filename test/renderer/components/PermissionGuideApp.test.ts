import { afterEach, describe, expect, it, vi } from 'vitest'
import { defineComponent } from 'vue'
import { flushPromises, shallowMount } from '@vue/test-utils'
import type {
  FreefallPermissionGuideState,
  FreefallPermissionsSnapshot
} from '../../../src/shared/freefallPermissions'

const buttonStub = defineComponent({
  name: 'DcButton',
  props: {
    disabled: { type: Boolean, default: false },
    loading: { type: Boolean, default: false }
  },
  emits: ['click'],
  template:
    '<button :disabled="disabled" :data-loading="String(loading)" @click="$emit(\'click\')"><slot /></button>'
})

const translations: Record<string, string> = {
  'settings.plugins.freefallPermissions.items.screenRecording.name':
    'Screen & System Audio Recording',
  'settings.plugins.freefallPermissions.items.screenRecording.shortName': 'Screen',
  'settings.plugins.freefallPermissions.items.accessibility.names.protectionOverride':
    'System & App Protection Override',
  'settings.plugins.freefallPermissions.items.accessibility.shortNames.protectionOverride':
    'Override',
  'settings.plugins.freefallPermissions.items.inputMonitoring.name': 'Input Monitoring',
  'settings.plugins.freefallPermissions.items.inputMonitoring.shortName': 'Input',
  'settings.plugins.freefallPermissions.guide.avoidAccessibility273':
    'On macOS 27.3+, do not use Accessibility.',
  'settings.plugins.freefallPermissions.guide.inputAutoGranted273':
    'Input Monitoring usually activates automatically on macOS 27.3+.',
  'settings.plugins.freefallPermissions.guide.finderPrompt': 'Cannot find {appName}?',
  'settings.plugins.freefallPermissions.guide.doneTitle': 'All 3 macOS permissions are ready',
  'settings.plugins.freefallPermissions.guide.returnToApp': 'Return to DeepChat',
  'settings.plugins.freefallPermissions.guide.feedbackGrantedNext':
    '{name} is granted. Moved to the next item.',
  'settings.plugins.freefallPermissions.guide.feedbackAllReady':
    'All 3 permissions are now granted.'
}

function createGuideBridge(initialState: FreefallPermissionGuideState) {
  let stateListener: ((state: FreefallPermissionGuideState) => void) | undefined
  const bridge = {
    getState: vi.fn().mockResolvedValue(initialState),
    getLanguage: vi.fn().mockResolvedValue('en-US'),
    getTheme: vi.fn().mockResolvedValue('light'),
    checkPermissions: vi.fn(),
    openSystemSettings: vi.fn().mockResolvedValue(undefined),
    revealHelper: vi.fn().mockResolvedValue(undefined),
    returnToApp: vi.fn().mockResolvedValue(undefined),
    close: vi.fn().mockResolvedValue(undefined),
    onStateUpdated: vi.fn((cb: (state: FreefallPermissionGuideState) => void) => {
      stateListener = cb
      return () => {
        stateListener = undefined
      }
    }),
    onLanguageChanged: vi.fn(() => () => {}),
    onThemeChanged: vi.fn(() => () => {})
  }
  return { bridge, emitState: (state: FreefallPermissionGuideState) => stateListener?.(state) }
}

describe('PermissionGuideApp', () => {
  afterEach(() => {
    delete (window as any).freefallPermissionGuide
    vi.restoreAllMocks()
  })

  it('switches permissions in any order, shows macOS 27.3+ warning, and advances to done on recheck', async () => {
    vi.resetModules()
    const initialSnapshot: FreefallPermissionsSnapshot = {
      platform: 'darwin',
      macosVersion: '27.3',
      accessibilityTier: 'protectionOverride',
      hostAppName: 'DeepChat',
      screenRecording: 'granted',
      accessibility: 'missing',
      inputMonitoring: 'missing'
    }
    const { bridge, emitState } = createGuideBridge({
      activePermission: 'accessibility',
      snapshot: initialSnapshot
    })
    ;(window as any).freefallPermissionGuide = bridge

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
        props: { icon: { type: String, required: true } },
        template: '<span :data-icon="icon" />'
      })
    }))

    const PermissionGuideApp = (
      await import('../../../src/renderer/permission-guide/PermissionGuideApp.vue')
    ).default
    const wrapper = shallowMount(PermissionGuideApp, {
      global: {
        stubs: { DcButton: buttonStub }
      }
    })
    await flushPromises()

    expect(wrapper.find('[data-testid="guide-progress-badge"]').text()).toBe('1/3')
    expect(wrapper.text()).toContain('Cannot find DeepChat?')
    expect(wrapper.find('[data-testid="guide-avoid-note"]').text()).toContain(
      'do not use Accessibility'
    )

    await wrapper.find('[data-testid="guide-tab-input_monitoring"]').trigger('click')
    expect(wrapper.find('[data-testid="guide-avoid-note"]').exists()).toBe(false)
    expect(wrapper.find('[data-testid="guide-info-note"]').text()).toContain(
      'Input Monitoring usually activates automatically'
    )
    emitState({
      activePermission: 'accessibility',
      snapshot: initialSnapshot,
      focusPermission: false
    })
    await flushPromises()
    expect(wrapper.find('[data-testid="guide-avoid-note"]').exists()).toBe(false)
    expect(wrapper.find('[data-testid="guide-info-note"]').exists()).toBe(true)
    await wrapper.find('[data-testid="guide-open-settings-btn"]').trigger('click')
    expect(bridge.openSystemSettings).toHaveBeenCalledWith('input_monitoring')

    bridge.checkPermissions.mockResolvedValueOnce({
      ...initialSnapshot,
      inputMonitoring: 'granted'
    })
    await wrapper.find('[data-testid="guide-recheck-btn"]').trigger('click')
    await flushPromises()

    expect(wrapper.find('[data-testid="guide-progress-badge"]').text()).toBe('2/3')
    expect(wrapper.find('[data-testid="guide-avoid-note"]').exists()).toBe(true)

    bridge.checkPermissions.mockResolvedValueOnce({
      ...initialSnapshot,
      accessibility: 'granted',
      inputMonitoring: 'granted'
    })
    await wrapper.find('[data-testid="guide-recheck-btn"]').trigger('click')
    await flushPromises()

    expect(wrapper.find('[data-testid="guide-done-view"]').exists()).toBe(true)
    await wrapper.find('[data-testid="guide-return-btn"]').trigger('click')
    expect(bridge.returnToApp).toHaveBeenCalledTimes(1)
  })
})
