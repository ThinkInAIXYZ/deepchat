import { computed, ref, shallowRef, watch, type ComputedRef, type Ref } from 'vue'
import type { useMessageStore } from '@/stores/ui/message'
import type { useSessionStore } from '@/stores/ui/session'
import type { useModelStore } from '@/stores/modelStore'
import type {
  DisplayAssistantMessageBlock,
  DisplayMessage,
  DisplayMessageUsage,
  UserMessageEdit
} from '@/features/chat-page/model/displayMessage'
import {
  filterRenderableAssistantBlocks,
  hasRenderableAssistantBlocks
} from '@/features/chat-page/model/displayMessage'
import type { ChatMessageRecord, MessageMetadata } from '@shared/types/agent-interface'
import { readRunStopReason } from '@shared/lib/runStopReason'

type MessageStore = ReturnType<typeof useMessageStore>
type SessionStore = ReturnType<typeof useSessionStore>
type ModelStore = ReturnType<typeof useModelStore>

const RATE_LIMIT_STREAM_MESSAGE_PREFIX = '__rate_limit__:'

type UseDisplayMessagesOptions = {
  sessionId: () => string
  messageStore: MessageStore
  sessionStore: SessionStore
  modelStore: ModelStore
  isGenerating: Ref<boolean>
  isSessionViewCommitted: ComputedRef<boolean>
  isCurrentSessionStreaming: ComputedRef<boolean>
}

export function useDisplayMessages(options: UseDisplayMessagesOptions) {
  const { messageStore, sessionStore, modelStore, isGenerating } = options
  const { isSessionViewCommitted, isCurrentSessionStreaming } = options
  const currentSessionId = () => options.sessionId()

  const pendingAssistantPlaceholder = shallowRef<{
    id: string
    sessionId: string
    baselineAssistantMessageIds: Set<string>
    baselineMessageOrderSeq: number
    baselineCreatedAt: number
    retry?: { renderKey: string; messages: DisplayMessage[] }
  } | null>(null)
  const assistantRenderKeyByMessageId = ref<Record<string, string>>({})
  let pendingAssistantPlaceholderSeq = 0

  const displayMessageCache = new Map<
    string,
    {
      updatedAt: number
      content: ChatMessageRecord['content']
      metadata: ChatMessageRecord['metadata']
      modelId: string
      providerId: string
      status: DisplayMessage['status']
      renderKey?: string
      message: DisplayMessage
    }
  >()

  function resolveAssistantModelName(modelId: string): string {
    if (!modelId) {
      return 'Assistant'
    }
    const found = modelStore.findModelByIdOrName(modelId)
    return found?.model?.name || modelId
  }

  function buildUsage(metadata: MessageMetadata): DisplayMessageUsage {
    return {
      context_usage: 0,
      tokens_per_second: metadata.tokensPerSecond ?? 0,
      total_tokens: metadata.totalTokens ?? 0,
      generation_time: metadata.generationTime ?? 0,
      first_token_time: metadata.firstTokenTime ?? 0,
      reasoning_start_time: metadata.reasoningStartTime ?? 0,
      reasoning_end_time: metadata.reasoningEndTime ?? 0,
      input_tokens: metadata.inputTokens ?? 0,
      output_tokens: metadata.outputTokens ?? 0
    }
  }

  function toDisplayMessage(record: ChatMessageRecord): DisplayMessage {
    const metadata = messageStore.getMessageMetadata(record)
    const modelId = metadata.model || sessionStore.activeSession?.modelId || ''
    const providerId = metadata.provider || sessionStore.activeSession?.providerId || ''
    const cached = displayMessageCache.get(record.id)
    if (
      cached &&
      cached.updatedAt === record.updatedAt &&
      cached.content === record.content &&
      cached.metadata === record.metadata &&
      cached.modelId === modelId &&
      cached.providerId === providerId &&
      cached.status === record.status &&
      cached.renderKey === assistantRenderKeyByMessageId.value[record.id]
    ) {
      return cached.message
    }

    const modelName = record.role === 'assistant' ? resolveAssistantModelName(modelId) : ''
    const baseMessage = {
      id: record.id,
      timestamp: record.createdAt,
      updatedAt: record.updatedAt,
      avatar: '',
      name: record.role === 'user' ? 'You' : 'Assistant',
      model_name: modelName,
      model_id: modelId,
      model_provider: providerId,
      status: record.status,
      error: '',
      usage: buildUsage(metadata),
      conversationId: record.sessionId,
      is_variant: 0,
      orderSeq: record.orderSeq,
      messageType: metadata.messageType === 'compaction' ? 'compaction' : 'normal',
      compactionStatus: metadata.compactionStatus,
      compactionBoundaryReason: metadata.compactionBoundaryReason ?? null,
      compactionSummary: metadata.compactionSummary,
      compactionError: metadata.compactionError,
      summaryUpdatedAt: metadata.summaryUpdatedAt ?? null
    } as const

    const streamingRenderKey = assistantRenderKeyByMessageId.value[record.id]
    const runStopReason = record.role === 'assistant' ? readRunStopReason(metadata) : undefined
    const nextMessage =
      record.role === 'assistant'
        ? ({
            ...baseMessage,
            ...(streamingRenderKey ? { renderKey: streamingRenderKey } : {}),
            role: 'assistant',
            content: filterRenderableAssistantBlocks(
              messageStore.getAssistantMessageBlocks(record)
            ),
            ...(runStopReason ? { runStopReason } : {})
          } as DisplayMessage)
        : ({
            ...baseMessage,
            role: 'user',
            content: messageStore.getUserMessageContent(record),
            ...(metadata.inputReceipt ? { inputReceipt: metadata.inputReceipt } : {})
          } as DisplayMessage)

    displayMessageCache.set(record.id, {
      updatedAt: record.updatedAt,
      content: record.content,
      metadata: record.metadata,
      modelId,
      providerId,
      status: record.status,
      renderKey: streamingRenderKey,
      message: nextMessage
    })

    return nextMessage
  }

  function toStreamingMessage(
    blocks: DisplayAssistantMessageBlock[],
    messageId?: string | null
  ): DisplayMessage {
    const modelId = sessionStore.activeSession?.modelId ?? ''
    const now = Date.now()
    const renderableBlocks = filterRenderableAssistantBlocks(blocks)
    return {
      id: messageId ?? '__streaming__',
      content: renderableBlocks,
      role: 'assistant',
      timestamp: now,
      updatedAt: now,
      avatar: '',
      name: 'Assistant',
      model_name: resolveAssistantModelName(modelId),
      model_id: modelId,
      model_provider: sessionStore.activeSession?.providerId ?? '',
      status: 'pending',
      error: '',
      usage: buildUsage({}),
      conversationId: currentSessionId(),
      is_variant: 0,
      orderSeq: Number.MAX_SAFE_INTEGER
    }
  }

  function shouldRenderDisplayMessage(message: DisplayMessage): boolean {
    if (message.role !== 'assistant') {
      return true
    }

    if (message.messageType === 'compaction') {
      return true
    }

    if (message.status === 'pending') {
      return true
    }

    return hasRenderableAssistantBlocks(message.content)
  }

  const hasInlineStreamingTarget = computed(() => {
    if (!isCurrentSessionStreaming.value) return false
    const messageId = messageStore.currentStreamMessageId
    if (!messageId) return false
    return messageStore.messageCache.get(messageId)?.sessionId === currentSessionId()
  })
  const hasFirstStreamingContent = computed(
    () => messageStore.streamingBlocks.length > 0 && hasInlineStreamingTarget.value
  )

  const ephemeralRateLimitMessageId = computed(() => {
    const messageId = messageStore.currentStreamMessageId
    if (
      !isCurrentSessionStreaming.value ||
      !messageId ||
      !messageId.startsWith(RATE_LIMIT_STREAM_MESSAGE_PREFIX)
    ) {
      return null
    }

    return messageId
  })

  const ephemeralRateLimitBlock = computed<DisplayAssistantMessageBlock | null>(() => {
    if (!ephemeralRateLimitMessageId.value || messageStore.streamingBlocks.length === 0) {
      return null
    }

    const [firstBlock] = messageStore.streamingBlocks as DisplayAssistantMessageBlock[]
    if (
      messageStore.streamingBlocks.length !== 1 ||
      firstBlock?.type !== 'action' ||
      firstBlock.action_type !== 'rate_limit'
    ) {
      return null
    }

    return firstBlock
  })

  const newAssistantMessageAfterPendingPlaceholder = computed(() => {
    const pending = pendingAssistantPlaceholder.value
    if (!pending || pending.sessionId !== currentSessionId()) return

    return messageStore.messages.find((message) => {
      if (
        message.role !== 'assistant' ||
        pending.baselineAssistantMessageIds.has(message.id) ||
        !isMessageAfterPendingAssistantBaseline(message, pending)
      )
        return false
      return (
        !pending.retry ||
        message.status !== 'pending' ||
        hasRenderableAssistantBlocks(messageStore.getAssistantMessageBlocks(message))
      )
    })
  })

  const shouldShowPendingAssistantPlaceholder = computed(() => {
    const pending = pendingAssistantPlaceholder.value
    return Boolean(
      pending &&
      pending.sessionId === currentSessionId() &&
      !pending.retry &&
      !hasFirstStreamingContent.value &&
      !newAssistantMessageAfterPendingPlaceholder.value &&
      !ephemeralRateLimitBlock.value
    )
  })

  const isRegenerating = computed(() => {
    const pending = pendingAssistantPlaceholder.value
    return pending?.sessionId === currentSessionId() && Boolean(pending.retry)
  })

  const hasPendingAssistantMessage = computed(() =>
    messageStore.messages.some(
      (message) => message.role === 'assistant' && message.status === 'pending'
    )
  )

  const shouldShowGeneratingAssistantPlaceholder = computed(
    () =>
      isGenerating.value &&
      !pendingAssistantPlaceholder.value &&
      !hasFirstStreamingContent.value &&
      !hasPendingAssistantMessage.value &&
      !ephemeralRateLimitBlock.value
  )

  const isSessionTurnActive = computed(
    () =>
      (sessionStore.activeSession?.id === currentSessionId() &&
        sessionStore.activeSession.status === 'working') ||
      isCurrentSessionStreaming.value
  )
  let startedRetryPlaceholderId: string | null = null

  watch(isSessionTurnActive, (active) => {
    const pending = pendingAssistantPlaceholder.value
    if (!pending?.retry || pending.sessionId !== currentSessionId()) return
    if (active) {
      startedRetryPlaceholderId = pending.id
      return
    }
    if (
      startedRetryPlaceholderId === pending.id &&
      !newAssistantMessageAfterPendingPlaceholder.value
    )
      pendingAssistantPlaceholder.value = null
  })

  watch(
    () =>
      Boolean(
        newAssistantMessageAfterPendingPlaceholder.value ||
        (!isRegenerating.value && hasFirstStreamingContent.value)
      ),
    (shouldClearPendingAssistant) => {
      if (shouldClearPendingAssistant) {
        bindPendingAssistantRenderKey()
        pendingAssistantPlaceholder.value = null
      }
    }
  )

  function createPendingAssistantPlaceholder(
    sessionId: string,
    retryTargetMessageId?: string,
    edit?: UserMessageEdit
  ): string {
    const id = `__pending_assistant_${Date.now()}_${++pendingAssistantPlaceholderSeq}`
    const loadedMessages = messageStore.messages
    const baselineAssistantMessageIds = new Set(
      loadedMessages.filter((message) => message.role === 'assistant').map((message) => message.id)
    )
    const target = retryTargetMessageId
      ? messageStore.messageCache.get(retryTargetMessageId)
      : undefined
    let baselineMessageOrderSeq: number
    let retry
    if (target?.sessionId === sessionId) {
      const prompt = loadedMessages.findLast(
        (message) => message.role === 'user' && message.orderSeq <= target.orderSeq
      )
      baselineMessageOrderSeq = prompt?.orderSeq ?? target.orderSeq - 1
      // Keep the prompt visible while the transcript is replaced, even during invalidation.
      const history = displayMessages.value
      const messages = history.filter((message) => message.orderSeq <= baselineMessageOrderSeq)
      const user = messages.at(-1)
      if (edit && user?.role === 'user' && user.id === edit.messageId) {
        const content = { ...user.content, text: edit.text, inlineItems: edit.inlineItems }
        if (content.content?.length) {
          const firstText = content.content.findIndex((block) => block.type === 'text')
          content.content = content.content.filter((block) => block.type !== 'text')
          content.content.splice(Math.max(0, firstText), 0, { type: 'text', content: edit.text })
        }
        messages[messages.length - 1] = { ...user, content }
      }
      const reply = history[messages.length]
      const renderKey = reply?.role === 'assistant' ? (reply.renderKey ?? reply.id) : id
      messages.push({ ...toStreamingMessage([], id), renderKey })
      retry = { renderKey, messages }
    } else {
      baselineMessageOrderSeq = Math.max(
        Number.NEGATIVE_INFINITY,
        ...loadedMessages.map((message) =>
          Number.isFinite(message.orderSeq) ? message.orderSeq : Number.NEGATIVE_INFINITY
        )
      )
    }
    pendingAssistantPlaceholder.value = {
      id,
      sessionId,
      baselineAssistantMessageIds,
      baselineMessageOrderSeq,
      baselineCreatedAt: Date.now(),
      retry
    }
    return id
  }

  function isMessageAfterPendingAssistantBaseline(
    message: ChatMessageRecord,
    pending: NonNullable<typeof pendingAssistantPlaceholder.value>
  ): boolean {
    if (Number.isFinite(pending.baselineMessageOrderSeq) && Number.isFinite(message.orderSeq)) {
      return message.orderSeq > pending.baselineMessageOrderSeq
    }

    return message.createdAt > pending.baselineCreatedAt
  }

  function clearPendingAssistantPlaceholder(id?: string): void {
    if (!id || pendingAssistantPlaceholder.value?.id === id) {
      pendingAssistantPlaceholder.value = null
    }
  }

  function bindPendingAssistantRenderKey(): void {
    const pending = pendingAssistantPlaceholder.value
    const messageId =
      newAssistantMessageAfterPendingPlaceholder.value?.id ??
      (!pending?.retry && hasInlineStreamingTarget.value
        ? messageStore.currentStreamMessageId
        : null)
    if (!pending || pending.sessionId !== currentSessionId() || !messageId) {
      return
    }
    const renderKey = pending.retry?.renderKey ?? pending.id
    if (assistantRenderKeyByMessageId.value[messageId] === renderKey) return
    assistantRenderKeyByMessageId.value = {
      ...assistantRenderKeyByMessageId.value,
      [messageId]: renderKey
    }
  }

  watch(
    () => [messageStore.currentStreamMessageId, hasInlineStreamingTarget.value] as const,
    bindPendingAssistantRenderKey
  )

  const displayMessages = computed(() => {
    void messageStore.lastPersistedRevision
    void messageStore.streamRevision
    if (!isSessionViewCommitted.value) {
      return []
    }

    const pending = pendingAssistantPlaceholder.value
    if (
      pending?.sessionId === currentSessionId() &&
      pending.retry &&
      !newAssistantMessageAfterPendingPlaceholder.value
    ) {
      return ephemeralRateLimitBlock.value
        ? pending.retry.messages.slice(0, -1)
        : pending.retry.messages
    }

    const messages: DisplayMessage[] = []
    const activeMessageIds = new Set<string>()
    const cache = messageStore.messageCache

    for (const id of messageStore.messageIds) {
      const message = cache.get(id)
      if (!message || message.sessionId !== currentSessionId()) continue

      activeMessageIds.add(message.id)
      const displayMessage = toDisplayMessage(message)
      if (shouldRenderDisplayMessage(displayMessage)) {
        messages.push(displayMessage)
      }
    }

    const streamMessageId = messageStore.currentStreamMessageId
    if (
      hasInlineStreamingTarget.value &&
      streamMessageId &&
      !activeMessageIds.has(streamMessageId)
    ) {
      const streamMessage = cache.get(streamMessageId)
      if (streamMessage?.sessionId === currentSessionId()) {
        activeMessageIds.add(streamMessage.id)
        const displayMessage = toDisplayMessage(streamMessage)
        if (shouldRenderDisplayMessage(displayMessage)) {
          messages.push(displayMessage)
        }
      }
    }

    for (const cachedId of displayMessageCache.keys()) {
      if (!activeMessageIds.has(cachedId)) {
        displayMessageCache.delete(cachedId)
      }
    }

    if (
      isCurrentSessionStreaming.value &&
      messageStore.streamingBlocks.length > 0 &&
      !hasInlineStreamingTarget.value &&
      !ephemeralRateLimitBlock.value
    ) {
      messages.push(
        toStreamingMessage(
          messageStore.streamingBlocks as DisplayAssistantMessageBlock[],
          streamMessageId
        )
      )
    }

    if (shouldShowPendingAssistantPlaceholder.value && pending) {
      messages.push(toStreamingMessage([], pending.id))
    } else if (shouldShowGeneratingAssistantPlaceholder.value) {
      messages.push(toStreamingMessage([], `__pending_assistant_generating_${currentSessionId()}`))
    }

    return messages
  })

  function resetForSessionChange(): void {
    displayMessageCache.clear()
    assistantRenderKeyByMessageId.value = {}
    pendingAssistantPlaceholder.value = null
  }

  return {
    displayMessages,
    ephemeralRateLimitBlock,
    ephemeralRateLimitMessageId,
    hasFirstStreamingContent,
    hasInlineStreamingTarget,
    pendingAssistantPlaceholder,
    isRegenerating,
    createPendingAssistantPlaceholder,
    clearPendingAssistantPlaceholder,
    resetForSessionChange
  }
}
