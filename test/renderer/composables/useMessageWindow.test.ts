import { describe, expect, it } from 'vitest'
import { ref } from 'vue'
import { useMessageWindow } from '@/composables/message/useMessageWindow'
import type {
  MessageListItem,
  DisplayMessageUsage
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

const createUserMessage = (id: string, orderSeq: number, text = 'hello'): MessageListItem => ({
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
  content: {
    files: [],
    links: [],
    think: false,
    search: false,
    text
  }
})

const createMessages = (count: number): MessageListItem[] =>
  Array.from({ length: count }, (_, index) => createUserMessage(`message-${index}`, index))

describe('useMessageWindow', () => {
  it('returns height delta when measurements change', () => {
    const messages = ref(createMessages(1))
    const window = useMessageWindow({ messages })

    const initialEstimate = window.getEntry('message-0')?.estimatedHeight ?? 0
    const firstDelta = window.setMeasuredHeight('message-0', initialEstimate + 20)
    const secondDelta = window.setMeasuredHeight('message-0', initialEstimate + 35)
    const unchangedDelta = window.setMeasuredHeight('message-0', initialEstimate + 35)

    expect(firstDelta).toBe(20)
    expect(secondDelta).toBe(15)
    expect(unchangedDelta).toBe(0)
  })

  it('captures and restores an immutable measurement snapshot', () => {
    const messages = ref(createMessages(2))
    const firstWindow = useMessageWindow({ messages })
    firstWindow.setMeasuredHeight('message-0', 200)
    firstWindow.setMeasuredHeight('message-1', 240)

    const snapshot = firstWindow.captureMeasurements()
    const restoredWindow = useMessageWindow({ messages })
    restoredWindow.restoreMeasurements(snapshot)

    expect(restoredWindow.getEntry('message-0')?.bottom).toBe(200)
    expect(restoredWindow.getEntry('message-1')?.top).toBe(200)
    expect(restoredWindow.getEntry('message-1')?.bottom).toBe(440)
    expect(Object.isFrozen(snapshot)).toBe(true)
  })
})
