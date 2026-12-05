import { beforeEach, describe, expect, it, vi } from 'vitest'
import { defineComponent } from 'vue'
import { mount } from '@vue/test-utils'
import type { DisplayMessage } from '@/features/chat-page/model/displayMessage'

vi.mock('vue-i18n', () => ({
  useI18n: () => ({
    t: (key: string) => {
      if (key === 'chat.compaction.compacting') return '正在压缩上下文...'
      if (key === 'chat.compaction.compacted') return '上下文已压缩'
      if (key === 'chat.compaction.compactedWithoutSummary') return '上下文已压缩，但未生成摘要'
      if (key === 'chat.compaction.compactedWithoutLargerSummary') {
        return '上下文已压缩，未采用更大的摘要'
      }
      return key
    }
  })
}))

vi.mock('@/components/message/MessageItemUser.vue', () => ({
  default: defineComponent({
    name: 'MessageItemUser',
    props: {
      message: {
        type: Object,
        required: true
      },
      isReadOnly: {
        type: Boolean,
        default: false
      }
    },
    template: '<div class="user-item" :data-read-only="String(isReadOnly)">{{ message.id }}</div>'
  })
}))

vi.mock('@/components/message/MessageItemAssistant.vue', () => ({
  default: defineComponent({
    name: 'MessageItemAssistant',
    props: {
      message: {
        type: Object,
        required: true
      },
      isReadOnly: {
        type: Boolean,
        default: false
      },
      isInGeneratingThread: {
        type: Boolean,
        default: false
      },
      isStreamingMessage: {
        type: Boolean,
        default: false
      },
      disableMarkdownVirtualization: {
        type: Boolean,
        default: false
      },
      allowGuardStopContinue: {
        type: Boolean,
        default: true
      }
    },
    template:
      '<div class="assistant-item" :data-read-only="String(isReadOnly)" :data-generating="String(isInGeneratingThread)" :data-streaming="String(isStreamingMessage)" :data-disable-markdown-virtualization="String(disableMarkdownVirtualization)" :data-allow-guard-stop-continue="String(allowGuardStopContinue)">{{ message.id }}</div>'
  })
}))

vi.mock('@/components/message/MessageBlockAction.vue', () => ({
  default: defineComponent({
    name: 'MessageBlockAction',
    props: {
      block: {
        type: Object,
        required: true
      }
    },
    template: '<div class="rate-limit-block-stub">{{ block.action_type || "unknown" }}</div>'
  })
}))

const { captureMessageMock, isCapturingRef } = vi.hoisted(() => ({
  captureMessageMock: vi.fn().mockResolvedValue(undefined),
  isCapturingRef: { current: undefined as undefined | import('vue').Ref<boolean> }
}))

vi.mock('@/composables/message/useMessageCapture', async () => {
  const { ref } = await import('vue')
  const isCapturing = ref(false)
  isCapturingRef.current = isCapturing
  return {
    useMessageCapture: () => ({
      isCapturing,
      captureMessage: captureMessageMock
    })
  }
})

import MessageList from '@/components/chat/MessageList.vue'

function createMessage(id: string, role: 'user' | 'assistant', orderSeq: number): DisplayMessage {
  return {
    id,
    role,
    orderSeq,
    content:
      role === 'user'
        ? {
            text: id,
            files: [],
            links: [],
            search: false,
            think: false
          }
        : [],
    timestamp: orderSeq,
    updatedAt: orderSeq,
    avatar: '',
    name: role === 'user' ? 'You' : 'Assistant',
    model_name: '',
    model_id: '',
    model_provider: '',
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
    messageType: 'normal',
    summaryUpdatedAt: null
  }
}

function createCompactionMessage(
  id: string,
  orderSeq: number,
  status: 'compacting' | 'compacted',
  boundaryReason?: 'summary_unavailable' | 'summary_rejected_larger'
): DisplayMessage {
  return {
    ...createMessage(id, 'assistant', orderSeq),
    messageType: 'compaction',
    compactionStatus: status,
    compactionBoundaryReason: boundaryReason
  }
}

describe('MessageList', () => {
  beforeEach(() => {
    captureMessageMock.mockClear()
    if (isCapturingRef.current) {
      isCapturingRef.current.value = false
    }
  })

  it.each([
    ['summary_unavailable', '上下文已压缩，但未生成摘要'],
    ['summary_rejected_larger', '上下文已压缩，未采用更大的摘要']
  ] as const)('renders the persisted boundary-only reason %s', (reason, expectedCopy) => {
    const wrapper = mount(MessageList, {
      props: {
        messages: [createCompactionMessage('c1', 1, 'compacted', reason)]
      }
    })

    expect(wrapper.text()).toContain(expectedCopy)
    expect(wrapper.get('[data-compaction-indicator="true"]').attributes()).toMatchObject({
      'data-compaction-boundary-reason': reason
    })
  })

  it('provides entrance feedback for an optimistic user message in a batched send', async () => {
    const wrapper = mount(MessageList, {
      props: {
        messages: []
      }
    })

    await wrapper.setProps({
      messages: [createMessage('u1', 'user', 1), createMessage('a1', 'assistant', 2)]
    })

    const userRow = wrapper.find('[data-message-id="u1"]')
    expect(userRow.attributes('data-entrance-feedback')).toBe('true')
    expect(
      wrapper.find('[data-message-id="a1"]').attributes('data-entrance-feedback')
    ).toBeUndefined()

    await userRow.get('.user-item').trigger('animationend')
    expect(userRow.classes()).toContain('message-row-entrance')
    await userRow.trigger('animationend', { animationName: 'message-row-in' })
    expect(userRow.attributes('data-entrance-feedback')).toBeUndefined()
  })
})
