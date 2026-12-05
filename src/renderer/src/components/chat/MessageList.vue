<template>
  <div data-testid="chat-message-list" class="chat-message-list w-full min-w-0">
    <div
      class="mx-auto w-full max-w-[var(--dc-chat-content-width)] px-6 py-6"
      @animationend="onRowAnimationEnd"
    >
      <div data-message-window-origin aria-hidden="true" class="h-0 w-full" />
      <div
        v-if="beforeSpacerHeight > 0"
        aria-hidden="true"
        :style="{ height: `${beforeSpacerHeight}px` }"
      />
      <div
        v-for="item in messages"
        :key="item.renderKey ?? item.id"
        v-measure-row="item.renderKey ?? item.id"
        class="message-list-row pb-1"
        :class="{ 'message-row-entrance': entranceIds?.has(item.id) }"
        :data-entrance-feedback="entranceIds?.has(item.id) || undefined"
        :data-message-id="item.id"
        :data-message-role="item.role"
      >
        <MessageListCompaction
          v-if="isCompactionMessageItem(item)"
          :item="item"
          v-model:expanded="disclosureFor(item.renderKey ?? item.id).expanded"
          :details-id="disclosureFor(item.renderKey ?? item.id).id"
          :disable-markdown-virtualization="shouldDisableMarkdownVirtualization"
        />
        <MessageItemUser
          v-else-if="item.role === 'user'"
          :message="item as DisplayUserMessage"
          :is-read-only="isReadOnly"
          :is-in-generating-thread="isGenerating"
          :save-edit="saveEdit"
          @retry="onRetry"
          @delete="onDelete"
        />
        <MessageItemAssistant
          v-else-if="item.role === 'assistant'"
          :message="item as DisplayAssistantMessage"
          :use-legacy-actions="false"
          :is-in-generating-thread="isGenerating"
          :is-streaming-message="item.id === streamingMessageId"
          :is-regenerating="item.id === regeneratingMessageId"
          :show-trace="traceMessageIdSet.has(item.id)"
          :is-capturing-image="isCapturing"
          :is-read-only="isReadOnly"
          :allow-guard-stop-continue="item.id === latestAssistantMessageId"
          :disable-markdown-virtualization="shouldDisableMarkdownVirtualization"
          @retry="onRetry"
          @delete="onDelete"
          @fork="onFork"
          @continue="onContinue"
          @trace="onTrace"
          @tape-inspector="onTapeInspector"
          @copy-image="handleCopyImage"
        />
      </div>
      <div
        v-if="afterSpacerHeight > 0"
        aria-hidden="true"
        :style="{ height: `${afterSpacerHeight}px` }"
      />

      <div v-if="ephemeralRateLimitBlock" data-rate-limit-indicator="true" class="pl-11 pr-11 pt-1">
        <MessageBlockAction
          :message-id="ephemeralRateLimitMessageId || '__rate_limit__'"
          :conversation-id="conversationId"
          :block="ephemeralRateLimitBlock"
          :is-read-only="isReadOnly"
        />
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, onMounted, reactive, ref, unref, useId, watch } from 'vue'
import MessageBlockAction from '@/components/message/MessageBlockAction.vue'
import MessageItemAssistant from '@/components/message/MessageItemAssistant.vue'
import MessageItemUser from '@/components/message/MessageItemUser.vue'
import { useMessageCapture } from '@/composables/message/useMessageCapture'
import {
  type DisplayAssistantMessage,
  type DisplayAssistantMessageBlock,
  type DisplayUserMessage,
  isCompactionMessageItem,
  type MessageListItem,
  type UserMessageEdit
} from '@/features/chat-page/model/displayMessage'
import MessageListCompaction from './MessageListCompaction.vue'
import { measureMessageRows } from './measureMessageRows'

const props = withDefaults(
  defineProps<{
    messages: MessageListItem[]
    conversationId?: string
    ephemeralRateLimitBlock?: DisplayAssistantMessageBlock | null
    ephemeralRateLimitMessageId?: string | null
    isGenerating?: boolean
    regeneratingMessageId?: string | null
    streamingMessageId?: string | null
    traceMessageIds?: string[]
    isReadOnly?: boolean
    saveEdit?: (payload: UserMessageEdit) => Promise<boolean>
    resolveCaptureParentId?: (messageId: string, parentId?: string) => string | undefined
    beforeSpacerHeight?: number
    afterSpacerHeight?: number
    disableMarkdownVirtualization?: boolean
    latestAssistantMessageId?: string | null
  }>(),
  {
    conversationId: '',
    ephemeralRateLimitBlock: null,
    ephemeralRateLimitMessageId: null,
    isGenerating: false,
    streamingMessageId: null,
    traceMessageIds: () => [],
    isReadOnly: false,
    beforeSpacerHeight: 0,
    afterSpacerHeight: 0,
    disableMarkdownVirtualization: false,
    latestAssistantMessageId: null
  }
)

const emit = defineEmits<{
  retry: [messageId: string]
  delete: [messageId: string]
  fork: [messageId: string]
  continue: [conversationId: string, messageId: string]
  trace: [messageId: string]
  tapeInspector: [messageId: string]
  measure: [payload: { messageId: string; height: number }]
}>()

const traceMessageIdSet = computed(() => new Set(props.traceMessageIds))
const { isCapturing, captureMessage } = useMessageCapture()
const shouldDisableMarkdownVirtualization = computed(
  () => props.disableMarkdownVirtualization || unref(isCapturing)
)
const seenMessageIds = new Set<string>()
const animatingMessageIds = ref(new Set<string>())
const entranceIds = computed(() =>
  animatingMessageIds.value.size ? animatingMessageIds.value : undefined
)

const resetEntranceTracking = (messages: MessageListItem[]) => {
  seenMessageIds.clear()
  animatingMessageIds.value.clear()
  for (const message of messages) {
    seenMessageIds.add(message.id)
  }
}

onMounted(() => resetEntranceTracking(props.messages))

watch(
  () => props.conversationId,
  () => resetEntranceTracking(props.messages)
)

watch(
  () => props.messages,
  (messages, previousMessages) => {
    if (!previousMessages) return

    const isAppend =
      messages.length >= previousMessages.length &&
      previousMessages.every((message, index) => messages[index]?.id === message.id)
    if (!isAppend) {
      resetEntranceTracking(messages)
      return
    }

    for (const message of messages.slice(previousMessages.length)) {
      if (seenMessageIds.has(message.id)) continue

      seenMessageIds.add(message.id)
      if (message.role === 'user' && message.id !== props.streamingMessageId) {
        animatingMessageIds.value.add(message.id)
      }
    }
  }
)

const onRowAnimationEnd = (event: AnimationEvent) => {
  const row = event.target
  if (
    row instanceof HTMLElement &&
    row.parentElement === event.currentTarget &&
    row.dataset.messageId
  ) {
    animatingMessageIds.value.delete(row.dataset.messageId)
  }
}

const onRetry = (messageId: string) => emit('retry', messageId)
const onDelete = (messageId: string) => emit('delete', messageId)
const onFork = (messageId: string) => emit('fork', messageId)
const onContinue = (conversationId: string, messageId: string) =>
  emit('continue', conversationId, messageId)
const onTrace = (messageId: string) => emit('trace', messageId)
const onTapeInspector = (messageId: string) => emit('tapeInspector', messageId)
const disclosurePrefix = `compaction-details-${useId()}`
const disclosures = new Map<string, { id: string; expanded: boolean }>()
let nextDisclosureId = 0
function disclosureFor(key: string) {
  let disclosure = disclosures.get(key)
  if (!disclosure) {
    disclosure = reactive({ id: `${disclosurePrefix}-${nextDisclosureId++}`, expanded: false })
    disclosures.set(key, disclosure)
  }
  return disclosure
}

const vMeasureRow = measureMessageRows(
  (measurement) => emit('measure', measurement),
  (key) => disclosures.delete(key)
)

const resolveVisibleCaptureParentId = (
  messageId: string,
  parentId?: string
): string | undefined => {
  if (parentId) {
    const parentMessage = props.messages.find((msg) => msg.id === parentId)
    if (parentMessage?.role === 'user') return parentId
  }
  const messageIndex = props.messages.findIndex((msg) => msg.id === messageId)
  if (messageIndex <= 0) return undefined
  for (let index = messageIndex - 1; index >= 0; index -= 1) {
    const candidate = props.messages[index]
    if (candidate.role === 'user') return candidate.id
  }
  return undefined
}

const handleCopyImage = async (
  messageId: string,
  parentId: string | undefined,
  fromTop: boolean,
  modelInfo: { model_name: string; model_provider: string }
) => {
  const resolvedParentId = props.resolveCaptureParentId
    ? props.resolveCaptureParentId(messageId, parentId)
    : resolveVisibleCaptureParentId(messageId, parentId)
  await captureMessage({ messageId, parentId: resolvedParentId, fromTop, modelInfo })
}
</script>

<style scoped>
.message-row-entrance {
  animation: message-row-in 140ms var(--dc-ease-out-soft);
}

@keyframes message-row-in {
  from {
    opacity: 0;
    transform: translateY(4px);
  }

  to {
    opacity: 1;
    transform: translateY(0);
  }
}

@media (prefers-reduced-motion: reduce) {
  .message-row-entrance {
    animation: none;
  }
}
</style>
