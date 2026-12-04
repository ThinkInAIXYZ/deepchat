import { computed, ref } from 'vue'
import { describe, expect, it } from 'vitest'
import { useMessageWindow } from '@/composables/message/useMessageWindow'
import { useMessageVirtualization } from '@/features/chat-page/composables/useMessageVirtualization'
import type {
  DisplayMessageUsage,
  MessageListItem
} from '@/features/chat-page/model/displayMessage'

const usage: DisplayMessageUsage = {
  context_usage: 0,
  tokens_per_second: 0,
  total_tokens: 0,
  generation_time: 0,
  first_token_time: 0,
  reasoning_start_time: 0,
  reasoning_end_time: 0,
  input_tokens: 0,
  output_tokens: 0
}

function createUserMessage(id: string, orderSeq: number): MessageListItem {
  return {
    id,
    role: 'user',
    timestamp: orderSeq,
    updatedAt: orderSeq,
    avatar: '',
    name: 'You',
    model_name: '',
    model_id: '',
    model_provider: '',
    status: 'sent',
    error: '',
    usage,
    conversationId: 'session-1',
    is_variant: 0,
    orderSeq,
    content: { files: [], links: [], think: false, search: false, text: 'hello' }
  }
}

function createVirtualization(
  messages: ReturnType<typeof ref<MessageListItem[]>>,
  disableWindowing = ref(false)
) {
  const displayMessages = computed(() => messages.value)
  const messageWindow = useMessageWindow({ messages: displayMessages })
  const virtualization = useMessageVirtualization({
    viewport: ref(null),
    displayMessages,
    messageWindow,
    disableWindowing,
    windowingThreshold: 160,
    initialWindowCount: 90,
    overscanPx: 2400,
    getWindowOriginTop: () => null,
    isListScrolling: ref(false),
    isBottomFollowingMode: () => false,
    scrollToBottom: () => undefined,
    requestAnchorScroll: () => undefined,
    currentScrollMode: () => 'idle'
  })

  return { messageWindow, virtualization }
}

describe('useMessageVirtualization', () => {
  it('counts the loaded messages that reach below the viewport', () => {
    const messages = ref<MessageListItem[]>(
      Array.from({ length: 200 }, (_, index) => createUserMessage(`message-${index}`, index))
    )
    const { messageWindow, virtualization } = createVirtualization(messages)

    const entries = messageWindow.entries.value
    expect(entries).toHaveLength(200)

    // Without viewport geometry nothing can be claimed to be below.
    expect(virtualization.messagesBelowViewport.value).toEqual([])

    // Park the viewport so its bottom edge sits one pixel above entry 150's top. Entry 149 is then
    // cut off by the fold, so it counts: the list starts there, oldest first.
    virtualization.scrollViewportHeight.value = 400
    virtualization.scrollViewportTop.value = entries[150].top - 401
    expect(virtualization.messagesBelowViewport.value).toHaveLength(51)
    expect(virtualization.messagesBelowViewport.value[0]?.id).toBe('message-149')
    expect(virtualization.messagesBelowViewport.value.at(-1)?.id).toBe('message-199')

    // One pixel lower, entry 149 ends exactly at the fold: fully visible, so it is excluded.
    virtualization.scrollViewportTop.value = entries[150].top - 400
    expect(virtualization.messagesBelowViewport.value).toHaveLength(50)
    expect(virtualization.messagesBelowViewport.value[0]?.id).toBe('message-150')

    // At the bottom nothing reaches below the viewport.
    virtualization.scrollViewportTop.value = messageWindow.totalHeight.value
    expect(virtualization.messagesBelowViewport.value).toEqual([])
  })
})
