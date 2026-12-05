import { mount } from '@vue/test-utils'
import { defineComponent } from 'vue'
import { afterEach, describe, expect, it, vi } from 'vitest'
import MessageList from '@/components/chat/MessageList.vue'
import type { DisplayAssistantMessage } from '@/features/chat-page/model/displayMessage'

vi.mock('@/composables/message/useMessageCapture', () => ({
  useMessageCapture: () => ({ isCapturing: false, captureMessage: vi.fn() })
}))

vi.mock('vue-i18n', () => ({
  useI18n: () => ({
    t: (key: string) => key,
    te: (key: string) => key.startsWith('common.')
  })
}))

vi.mock('@/components/markdown/MarkdownRenderer.vue', () => ({
  default: defineComponent({
    props: ['content'],
    template: '<div data-testid="markdown-content">{{ content }}</div>'
  })
}))

vi.mock('@/components/message/MessageItemAssistant.vue', () => ({
  default: defineComponent({
    name: 'MessageItemAssistant',
    template: '<div data-testid="assistant-row" />'
  })
}))

vi.mock('@/components/message/MessageItemUser.vue', () => ({
  default: defineComponent({
    name: 'MessageItemUser',
    template: '<div data-testid="user-row" />'
  })
}))

const baseItem: DisplayAssistantMessage = {
  id: 'm1',
  role: 'assistant',
  timestamp: 1,
  updatedAt: 1,
  avatar: '',
  name: 'Assistant',
  model_name: 'Model',
  model_id: 'model',
  model_provider: 'provider',
  status: 'sent',
  error: '',
  usage: {
    context_usage: 0,
    tokens_per_second: 0,
    total_tokens: 0,
    generation_time: 0,
    first_token_time: 0,
    reasoning_start_time: 0,
    reasoning_end_time: 0,
    input_tokens: 0,
    output_tokens: 0
  },
  conversationId: 's1',
  is_variant: 0,
  orderSeq: 1,
  content: []
}

describe('MessageList compaction rows', () => {
  afterEach(() => {
    vi.restoreAllMocks()
    delete (globalThis as { IntersectionObserver?: unknown }).IntersectionObserver
  })

  it('opens the completed compaction summary and resets disclosure when a row is recycled', async () => {
    const item: DisplayAssistantMessage = {
      ...baseItem,
      messageType: 'compaction',
      compactionStatus: 'compacting'
    }
    const wrapper = mount(MessageList, { props: { messages: [item] }, attachTo: document.body })
    const trigger = wrapper.get<HTMLButtonElement>('[data-testid="compaction-trigger"]')
    expect(trigger.element.disabled).toBe(true)
    expect(wrapper.find('[data-testid="compaction-details"]').exists()).toBe(false)

    await wrapper.setProps({
      messages: [
        { ...item, compactionStatus: 'compacted', compactionSummary: '## Summary\nSaved work.' }
      ]
    })
    expect(trigger.element.disabled).toBe(false)
    trigger.element.focus()
    await trigger.trigger('click')
    expect(trigger.attributes('aria-expanded')).toBe('true')
    expect(wrapper.get('[data-testid="markdown-content"]').text()).toBe('## Summary\nSaved work.')
    expect(wrapper.get('[data-testid="compaction-details"]').attributes('id')).toBe(
      trigger.attributes('aria-controls')
    )
    expect(document.activeElement).toBe(trigger.element)

    await trigger.trigger('click')
    expect(wrapper.find('[data-testid="compaction-details"]').exists()).toBe(false)
    expect(trigger.attributes('aria-controls')).toBeUndefined()
    await trigger.trigger('click')
    await wrapper.setProps({
      messages: [
        {
          ...item,
          id: 'another-compaction',
          compactionStatus: 'compacted',
          compactionSummary: 'Another summary.'
        }
      ]
    })
    expect(wrapper.get('[data-testid="compaction-trigger"]').attributes('aria-expanded')).toBe(
      'false'
    )
    expect(wrapper.text()).not.toContain('Saved work.')
    wrapper.unmount()
  })

  it.each([
    ['summary_unavailable', 'chat.compaction.compactedWithoutSummary'],
    ['summary_rejected_larger', 'chat.compaction.compactedWithoutLargerSummary'],
    [null, 'common.noContent']
  ] as const)('explains a compaction without a summary (%s)', async (reason, copy) => {
    const wrapper = mount(MessageList, {
      props: {
        messages: [
          {
            ...baseItem,
            messageType: 'compaction',
            compactionStatus: 'compacted',
            compactionBoundaryReason: reason
          }
        ]
      }
    })
    await wrapper.get('[data-testid="compaction-trigger"]').trigger('click')
    expect(wrapper.get('[data-testid="compaction-details"]').text()).toBe(copy)
    wrapper.unmount()
  })
})
