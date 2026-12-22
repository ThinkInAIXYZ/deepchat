import { flushPromises, shallowMount } from '@vue/test-utils'
import { defineComponent } from 'vue'
import { describe, expect, it, vi } from 'vitest'
import SettingsOverview from '../../../src/renderer/settings/components/SettingsOverview.vue'

const push = vi.hoisted(() => vi.fn())

vi.mock('vue-router', () => ({
  useRouter: () => ({ push, hasRoute: () => false }),
  useRoute: () => ({ query: {} })
}))
vi.mock('vue-i18n', () => ({
  useI18n: () => ({ t: (key: string) => key, locale: { value: 'en-US' } })
}))
vi.mock('@api/SettingsClient', () => ({
  createSettingsClient: () => ({ listRecentActivity: async () => [] })
}))
vi.mock('@api/runtime', () => ({
  getRuntimeArch: () => 'x64',
  getRuntimePlatform: () => 'linux'
}))
vi.mock('@/stores/providerStore', () => ({ useProviderStore: () => ({ providers: [] }) }))
vi.mock('@/stores/modelStore', () => ({ useModelStore: () => ({ enabledModels: [] }) }))
vi.mock('@/stores/sync', () => ({ useSyncStore: () => ({}) }))
vi.mock('@/stores/ui/agent', () => ({
  useAgentStore: () => ({ enabledAgents: [], fetchAgents: async () => {} })
}))

const passthrough = defineComponent({ template: '<div><slot /></div>' })

describe('SettingsOverview search', () => {
  it('does not navigate on Enter while an IME composition is active', async () => {
    const wrapper = shallowMount(SettingsOverview, {
      global: {
        stubs: {
          SettingsPageShell: passthrough,
          InputGroup: passthrough,
          InputGroupInput: defineComponent({ template: '<input />' })
        }
      }
    })
    await flushPromises()
    const input = wrapper.get('input')
    ;(wrapper.vm as unknown as { searchQuery: string }).searchQuery = 'a'
    await flushPromises()

    await input.trigger('keydown', { key: 'Enter', isComposing: true })
    await input.trigger('keydown', { key: 'Enter', keyCode: 229 })
    expect(push).not.toHaveBeenCalled()

    await input.trigger('keydown', { key: 'Enter' })
    expect(push).toHaveBeenCalledTimes(1)
  })
})
