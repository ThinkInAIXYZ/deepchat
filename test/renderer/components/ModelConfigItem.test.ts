import { shallowMount } from '@vue/test-utils'
import { describe, expect, it, vi } from 'vitest'
import ModelConfigItem from '@/components/settings/ModelConfigItem.vue'

vi.mock('vue-i18n', () => ({ useI18n: () => ({ t: (key: string) => key }) }))
vi.mock('@/components/settings/ModelConfigDialog.vue', () => ({ default: {} }))

describe('ModelConfigItem', () => {
  it.each([true, false])('uses the configured tool capability (%s)', (functionCall) => {
    const wrapper = shallowMount(ModelConfigItem, {
      props: {
        providerId: 'test-provider',
        modelId: 'test-model',
        modelName: 'Test model',
        enabled: true,
        functionCall
      },
      global: { renderStubDefaultSlot: true }
    })

    expect(wrapper.find('[icon="lucide:function-square"]').exists()).toBe(functionCall)
    expect(wrapper.find('[icon="lucide:triangle-alert"]').exists()).toBe(false)
  })
})
