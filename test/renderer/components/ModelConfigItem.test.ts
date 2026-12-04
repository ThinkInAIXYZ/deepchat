import { shallowMount } from '@vue/test-utils'
import { describe, expect, it, vi } from 'vitest'
import ModelConfigItem from '@/components/settings/ModelConfigItem.vue'

vi.mock('vue-i18n', () => ({ useI18n: () => ({ t: (key: string) => key }) }))
vi.mock('@/components/settings/ModelConfigDialog.vue', () => ({ default: {} }))

describe('ModelConfigItem', () => {
  it.each([
    ['zenmux', 'openai/gpt-5-nano', true],
    ['openrouter', 'openai/gpt-5-nano', true],
    ['ollama', 'gemma3', false]
  ])('shows the configured tool capability for %s', (providerId, modelId, functionCall) => {
    const wrapper = shallowMount(ModelConfigItem, {
      props: { providerId, modelId, modelName: modelId, enabled: true, functionCall },
      global: { renderStubDefaultSlot: true }
    })

    expect(wrapper.find('[icon="lucide:function-square"]').exists()).toBe(functionCall)
    expect(wrapper.find('[icon="lucide:triangle-alert"]').exists()).toBe(false)
  })
})
