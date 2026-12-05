import { mount } from '@vue/test-utils'
import { describe, it, expect, vi } from 'vitest'
import MessageActionButtons from '@/components/message/MessageActionButtons.vue'

vi.mock('vue-i18n', () => ({
  useI18n: () => ({
    t: (key: string) => key
  })
}))

describe('MessageActionButtons', () => {
  it('emits events on clicks', async () => {
    const wrapper = mount(MessageActionButtons, {
      props: { showCleanButton: true, showScrollButton: true, showWorkspaceButton: true }
    })

    const buttons = wrapper.findAll('button')

    await buttons[0].trigger('click')
    expect(wrapper.emitted()['open-workspace']).toBeTruthy()

    await buttons[1].trigger('click')
    expect(wrapper.emitted().clean).toBeTruthy()

    await buttons[2].trigger('click')
    expect(wrapper.emitted()['scroll-to-bottom']).toBeTruthy()
  })
})
