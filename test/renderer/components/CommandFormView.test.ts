import { defineComponent } from 'vue'
import { mount } from '@vue/test-utils'
import { describe, expect, it, vi } from 'vitest'
import type { NodeViewProps } from '@tiptap/vue-3'
import CommandFormView from '@/components/chat/nodes/CommandFormView.vue'
import { INPUT_NODE_ACTIONS } from '@/components/chat/nodes/symbols'

vi.mock('vue-i18n', () => ({
  useI18n: () => ({ t: (key: string) => key })
}))
vi.mock('@tiptap/vue-3', () => ({
  NodeViewWrapper: defineComponent({ template: '<div><slot /></div>' })
}))

describe('CommandFormView', () => {
  it('does not submit on Enter while an IME composition is active', async () => {
    const deleteNode = vi.fn()
    const submitCommandForm = vi.fn()
    const wrapper = mount(CommandFormView, {
      props: {
        node: {
          attrs: {
            mode: 'command',
            commandName: 'review',
            fields: JSON.stringify([{ name: 'topic', label: 'Topic', required: true }])
          }
        },
        deleteNode
      } as unknown as NodeViewProps,
      global: {
        provide: {
          [INPUT_NODE_ACTIONS as symbol]: { prepareCommandFormSubmit: vi.fn(), submitCommandForm }
        },
        stubs: { DcButton: true }
      }
    })
    const input = wrapper.get('input')
    await input.setValue('中文')

    await input.trigger('keydown', { key: 'Enter', isComposing: true })
    await input.trigger('keydown', { key: 'Enter', keyCode: 229 })
    expect(submitCommandForm).not.toHaveBeenCalled()
    expect(deleteNode).not.toHaveBeenCalled()

    await input.trigger('keydown', { key: 'Enter' })
    expect(submitCommandForm).toHaveBeenCalledExactlyOnceWith({ topic: '中文' })
  })
})
