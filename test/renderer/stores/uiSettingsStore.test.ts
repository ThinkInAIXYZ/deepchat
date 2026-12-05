import { defineComponent } from 'vue'
import { flushPromises, mount } from '@vue/test-utils'

describe('uiSettingsStore', () => {
  let invoke: ReturnType<typeof vi.fn>
  let on: ReturnType<typeof vi.fn>
  let unsubscribe: ReturnType<typeof vi.fn>
  let mountedWrappers: Array<{ unmount: () => void }>

  const mountStoreHost = async () => {
    const { createPinia, setActivePinia } = await vi.importActual<typeof import('pinia')>('pinia')
    const { useUiSettingsStore } = await import('../../../src/renderer/src/stores/uiSettingsStore')
    let store: ReturnType<typeof useUiSettingsStore> | null = null
    const pinia = createPinia()
    setActivePinia(pinia)

    const Host = defineComponent({
      setup() {
        store = useUiSettingsStore()
        return () => null
      }
    })

    const wrapper = mount(Host, {
      global: {
        plugins: [pinia]
      }
    })
    mountedWrappers.push(wrapper)

    if (!store) {
      throw new Error('Failed to initialize uiSettingsStore in test host')
    }

    return { wrapper, store }
  }

  beforeEach(() => {
    vi.doUnmock('pinia')
    vi.resetModules()
    mountedWrappers = []

    unsubscribe = vi.fn()
    invoke = vi.fn(async (routeName: string, input: any) => {
      if (routeName === 'settings.getSnapshot') {
        return {
          version: 1,
          values: {
            fontSizeLevel: 3,
            fontFamily: 'Inter',
            codeFontFamily: 'JetBrains Mono',
            autoScrollEnabled: false,
            privacyModeEnabled: true,
            notificationsEnabled: false,
            launchAtLoginEnabled: true
          }
        }
      }

      if (routeName === 'settings.listSystemFonts') {
        return {
          fonts: ['Inter', 'JetBrains Mono']
        }
      }

      if (routeName === 'settings.update') {
        return {
          version: 2,
          changedKeys: input.changes.map((change: { key: string }) => change.key),
          values: Object.fromEntries(
            input.changes.map((change: { key: string; value: unknown }) => [
              change.key,
              change.value
            ])
          )
        }
      }

      throw new Error(`Unexpected route in test: ${routeName}`)
    })
    on = vi.fn(() => unsubscribe)

    Object.assign(window, {
      deepchat: {
        invoke,
        on
      },
      electron: undefined
    })
  })

  afterEach(() => {
    for (const wrapper of mountedWrappers.splice(0)) {
      wrapper.unmount()
    }
  })

  it('uses typed routes for settings updates and system font loading', async () => {
    const { store } = await mountStoreHost()

    await flushPromises()

    await store.fetchSystemFonts()
    await store.updateFontSizeLevel(10)
    await store.setPrivacyModeEnabled(true)
    await store.setLaunchAtLoginEnabled(false)

    expect(invoke).toHaveBeenNthCalledWith(2, 'settings.listSystemFonts', {})
    expect(invoke).toHaveBeenNthCalledWith(3, 'settings.update', {
      changes: [{ key: 'fontSizeLevel', value: 4 }]
    })
    expect(invoke).toHaveBeenNthCalledWith(4, 'settings.update', {
      changes: [{ key: 'privacyModeEnabled', value: true }]
    })
    expect(invoke).toHaveBeenNthCalledWith(5, 'settings.update', {
      changes: [{ key: 'launchAtLoginEnabled', value: false }]
    })
    expect(store.systemFonts).toEqual(['Inter', 'JetBrains Mono'])
    expect(store.fontSizeLevel).toBe(4)
    expect(store.privacyModeEnabled).toBe(true)
  })

  it('keeps privacy mode unchanged when the typed settings update fails', async () => {
    invoke = vi.fn(async (routeName: string, input: any) => {
      if (routeName === 'settings.getSnapshot') {
        return {
          version: 1,
          values: {
            privacyModeEnabled: false
          }
        }
      }

      if (routeName === 'settings.listSystemFonts') {
        return {
          fonts: ['Inter', 'JetBrains Mono']
        }
      }

      if (routeName === 'settings.update') {
        throw new Error('IPC failed')
      }

      throw new Error(`Unexpected route in test: ${routeName}`)
    })
    window.deepchat.invoke = invoke

    const { store } = await mountStoreHost()

    await flushPromises()

    await expect(store.setPrivacyModeEnabled(true)).rejects.toThrow('IPC failed')
    expect(store.privacyModeEnabled).toBe(false)
  })
})
