import { computed, nextTick, reactive, ref } from 'vue'
import { describe, expect, it } from 'vitest'
import { useDisplayMessages } from '@/features/chat-page/composables/useDisplayMessages'
import { findLatestAssistantMessageId } from '@/features/chat-page/model/displayMessage'
import type { AssistantMessageBlock, ChatMessageRecord } from '@shared/types/agent-interface'

type DisplayMessageOptions = Parameters<typeof useDisplayMessages>[0]

function assistantRecord(
  id: string,
  orderSeq: number,
  content: string,
  status: ChatMessageRecord['status'] = 'sent',
  updatedAt = orderSeq
): ChatMessageRecord {
  return {
    id,
    sessionId: 's1',
    orderSeq,
    role: 'assistant',
    content: JSON.stringify([
      {
        type: 'content',
        content,
        status: status === 'pending' ? 'pending' : 'success',
        timestamp: orderSeq
      }
    ]),
    status,
    isContextEdge: 0,
    metadata: '{}',
    traceCount: 0,
    createdAt: orderSeq,
    updatedAt
  }
}

function createHarness(
  messageOrder: string[],
  seededRecords: ChatMessageRecord[] = [
    assistantRecord('history', 1, 'settled'),
    assistantRecord('stream', 2, 'first snapshot', 'pending')
  ]
) {
  const streaming = reactive({ active: true })
  const initialBlock: AssistantMessageBlock = {
    type: 'content',
    content: 'first snapshot',
    status: 'pending',
    timestamp: 2
  }
  const records = reactive(
    new Map<string, ChatMessageRecord>(seededRecords.map((record) => [record.id, record]))
  )
  const messageStore = reactive({
    lastPersistedRevision: 1,
    streamRevision: 1,
    currentStreamMessageId: 'stream' as string | null,
    streamingBlocks: [initialBlock] as AssistantMessageBlock[],
    messageIds: [...messageOrder],
    messageCache: records,
    get messages() {
      return this.messageIds
        .map((id) => this.messageCache.get(id))
        .filter((record): record is ChatMessageRecord => Boolean(record))
    },
    getAssistantMessageBlocks(record: ChatMessageRecord) {
      return JSON.parse(record.content)
    },
    getUserMessageContent() {
      return {
        text: '',
        files: [],
        links: [],
        search: false,
        think: false
      }
    },
    getMessageMetadata() {
      return {}
    }
  })
  const sessionStore = reactive({
    activeSession: {
      id: 's1',
      modelId: 'model-1',
      providerId: 'provider-1',
      status: 'idle' as 'idle' | 'working'
    }
  })
  const modelStore = {
    findModelByIdOrName: () => ({ model: { name: 'Model 1' } })
  }
  const display = useDisplayMessages({
    sessionId: () => 's1',
    messageStore: messageStore as unknown as DisplayMessageOptions['messageStore'],
    sessionStore: sessionStore as unknown as DisplayMessageOptions['sessionStore'],
    modelStore: modelStore as unknown as DisplayMessageOptions['modelStore'],
    isGenerating: ref(false),
    isSessionViewCommitted: computed(() => true),
    isCurrentSessionStreaming: computed(() => streaming.active)
  })

  return { display, messageStore, records, sessionStore, streaming }
}

describe('useDisplayMessages', () => {
  it('ignores a non-string persisted runStopReason without failing the session list', () => {
    const record = assistantRecord('history', 1, 'settled')
    record.metadata = JSON.stringify({ runStopReason: 123 })
    const { display, messageStore } = createHarness(['history'], [record])
    messageStore.getMessageMetadata = (entry: ChatMessageRecord) => JSON.parse(entry.metadata)

    expect(() => display.displayMessages.value).not.toThrow()
    const history = display.displayMessages.value.find((message) => message.id === 'history')
    expect(history).toBeDefined()
    expect(history).not.toHaveProperty('runStopReason')
  })

  it('preserves a middle stream order and hands the pending row render key to it', async () => {
    const user = {
      ...assistantRecord('user', 1, 'prompt'),
      role: 'user' as const
    }
    const middleStream = assistantRecord('stream', 2, 'first snapshot', 'pending')
    const later = assistantRecord('later', 3, 'settled')
    const { display, messageStore, records } = createHarness(
      ['user', 'stream', 'later'],
      [user, middleStream, later]
    )
    messageStore.currentStreamMessageId = null
    messageStore.streamingBlocks = []
    const placeholderId = display.createPendingAssistantPlaceholder('s1')

    await nextTick()
    expect(display.pendingAssistantPlaceholder.value?.id).toBe(placeholderId)

    records.set('stream', assistantRecord('stream', 2, 'second snapshot', 'pending', 4))
    messageStore.currentStreamMessageId = 'stream'
    messageStore.streamingBlocks = [
      { type: 'content', content: 'second snapshot', status: 'pending', timestamp: 4 }
    ]
    messageStore.streamRevision += 1
    await nextTick()

    expect(display.displayMessages.value.map((message) => message.id)).toEqual([
      'user',
      'stream',
      'later'
    ])
    expect(display.displayMessages.value[1]?.renderKey).toBe(placeholderId)
  })

  it('retains the old reply until regenerated content is ready and reuses its row', async () => {
    const user = { ...assistantRecord('user', 1, 'Prompt'), role: 'user' as const }
    const oldReply = assistantRecord('old', 2, 'Previous answer')
    const { display, messageStore, records, streaming } = createHarness(
      ['user', 'old'],
      [user, oldReply]
    )
    streaming.active = false
    messageStore.currentStreamMessageId = null
    messageStore.streamingBlocks = []

    display.createPendingAssistantPlaceholder('s1', oldReply.id)
    expect(display.regeneratingMessageId.value).toBe(oldReply.id)
    expect(display.displayMessages.value.map(({ id }) => id)).toEqual([user.id, oldReply.id])

    records.delete(oldReply.id)
    messageStore.messageIds = [user.id]
    await nextTick()
    expect(display.displayMessages.value.at(-1)).toMatchObject({
      id: oldReply.id,
      status: 'sent',
      content: [{ content: 'Previous answer' }]
    })

    records.set('new', { ...assistantRecord('new', 2, '', 'pending'), content: '[]' })
    messageStore.messageIds = ['user', 'new']
    await nextTick()
    expect(display.displayMessages.value.map(({ id }) => id)).toEqual([user.id, oldReply.id])

    records.set('new', assistantRecord('new', 2, 'New answer', 'pending'))
    messageStore.messageIds = ['new']
    messageStore.currentStreamMessageId = 'new'
    streaming.active = true
    await nextTick()
    expect(display.displayMessages.value.at(-1)).toMatchObject({
      id: 'new',
      renderKey: oldReply.id,
      status: 'pending'
    })
  })

  it('releases the regeneration snapshot when the turn ends without a replacement', async () => {
    const user = { ...assistantRecord('user', 1, 'Prompt'), role: 'user' as const }
    const oldReply = assistantRecord('old', 2, 'Previous answer')
    const { display, messageStore, records, sessionStore, streaming } = createHarness(
      ['user', 'old'],
      [user, oldReply]
    )
    streaming.active = false
    messageStore.currentStreamMessageId = null
    messageStore.streamingBlocks = []

    display.createPendingAssistantPlaceholder('s1', oldReply.id)
    records.delete(oldReply.id)
    messageStore.messageIds = [user.id]
    await nextTick()
    expect(display.regeneratingMessageId.value).toBe(oldReply.id)
    expect(display.displayMessages.value.map(({ id }) => id)).toEqual([user.id, oldReply.id])

    sessionStore.activeSession.status = 'working'
    await nextTick()
    expect(display.displayMessages.value.map(({ id }) => id)).toEqual([user.id, oldReply.id])

    sessionStore.activeSession.status = 'idle'
    await nextTick()
    expect(display.pendingAssistantPlaceholder.value).toBeNull()
    expect(display.regeneratingMessageId.value).toBeNull()
    expect(display.displayMessages.value.map(({ id }) => id)).toEqual([user.id])
  })

  it('excludes compaction indicators when finding the latest assistant message', () => {
    expect(
      findLatestAssistantMessageId([
        { id: 'u1', role: 'user' },
        { id: 'a1', role: 'assistant', messageType: 'normal' },
        { id: 'c1', role: 'assistant', messageType: 'compaction' }
      ])
    ).toBe('a1')
    expect(
      findLatestAssistantMessageId([
        { id: 'u1', role: 'user' },
        { id: 'c1', role: 'assistant', messageType: 'compaction' }
      ])
    ).toBeNull()
  })
})
