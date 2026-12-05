<template>
  <TooltipProvider :delay-duration="200">
    <div
      data-testid="chat-page-shell"
      :data-generating="String(isGenerating)"
      class="chat-page-shell relative grid h-full min-h-0 w-full min-w-0 grid-rows-[auto_minmax(0,1fr)_auto] overflow-hidden"
    >
      <div
        data-testid="chat-generation-status"
        role="status"
        aria-live="polite"
        aria-atomic="true"
        class="sr-only"
      >
        {{ generationAnnouncement }}
      </div>
      <ChatTopBar
        class="chat-capture-hide"
        :session-id="props.sessionId"
        :title="sessionTitle"
        :project="sessionProject"
        :is-read-only="isReadOnlySession"
      />
      <div
        v-if="isChatSearchOpen"
        class="pointer-events-none absolute inset-x-0 top-3 px-6"
        style="z-index: var(--dc-z-float)"
      >
        <div class="mx-auto flex w-full max-w-[var(--dc-chat-content-width)] justify-end">
          <ChatSearchBar
            :ref="setChatSearchBarRef"
            v-model="chatSearchQuery"
            class="pointer-events-auto"
            :active-match="activeChatSearchIndex"
            :total-matches="chatSearchResults.length"
            @previous="goToPreviousChatSearchMatch"
            @next="goToNextChatSearchMatch"
            @close="closeChatSearch"
          />
        </div>
      </div>
      <div
        data-testid="chat-viewport-region"
        class="chat-viewport-region relative grid min-h-0 min-w-0"
      >
        <div
          ref="scrollContainer"
          data-testid="chat-page"
          role="region"
          :aria-label="sessionTitle"
          tabindex="0"
          class="message-list-container relative col-span-full row-start-1 h-full min-h-0 min-w-0 overflow-y-auto"
          :class="{ 'dc-list-scrolling': isListScrolling }"
          @scroll.passive="onScroll"
          @scrollend.passive="listGestures.onListScrollEnd"
          @wheel.passive="onWheel"
          @touchstart.passive="listGestures.onListTouchStart"
          @touchmove.passive="listGestures.onListTouchMove"
          @touchend.passive="listGestures.onListTouchEnd"
          @touchcancel.passive="listGestures.onListTouchCancel"
          @pointerdown.passive="listGestures.onListPointerDown"
          @pointermove.passive="listGestures.onListPointerMove"
          @pointerup.passive="listGestures.onListPointerEnd"
          @pointercancel.passive="listGestures.onListPointerEnd"
        >
          <div
            ref="messageSearchRoot"
            class="min-h-full"
            :class="{ 'pr-16': showChatMinimap }"
            @click.capture="onMessageDisclosureClick"
          >
            <div
              v-if="messageStore.isLoadingHistory"
              data-testid="history-loading-indicator"
              class="pointer-events-none sticky top-14 z-10 h-0 overflow-visible px-6 text-center"
            >
              <span
                data-testid="history-loading-label"
                class="inline-flex rounded-md border bg-card px-3 py-1 text-xs text-muted-foreground shadow-[var(--dc-panel-shadow)]"
              >
                {{ t('common.loading') }}
              </span>
            </div>
            <div
              v-else-if="messageStore.historyLoadError"
              data-testid="history-load-error"
              class="sticky top-14 z-10 h-0 overflow-visible px-6 text-center"
              role="alert"
            >
              <div
                class="inline-flex items-center gap-2 rounded-md border bg-card px-2 py-1 text-xs text-card-foreground shadow-[var(--dc-panel-shadow)]"
              >
                <span>{{ t('common.error.requestFailed') }}</span>
                <DcButton
                  data-testid="history-load-retry"
                  type="button"
                  size="sm"
                  variant="ghost"
                  class="h-6 px-2 text-xs"
                  @click="void retryOlderMessages()"
                >
                  {{ t('thread.toolbar.retry') }}
                </DcButton>
              </div>
            </div>
            <div v-if="messageStore.hasMoreHistory" class="px-6 pt-3 text-center">
              <DcButton
                type="button"
                variant="outline"
                size="sm"
                data-testid="history-load-earlier"
                :disabled="messageStore.isLoadingHistory"
                :aria-busy="messageStore.isLoadingHistory"
                @click="loadEarlierMessagesForReading"
              >
                {{ t('chat.messages.loadEarlier') }}
              </DcButton>
            </div>
            <MessageList
              ref="messageListRef"
              :messages="visibleDisplayMessages"
              :resolve-capture-parent-id="resolveCaptureParentId"
              :before-spacer-height="messageWindowBeforeHeight"
              :after-spacer-height="messageWindowAfterHeight"
              :conversation-id="props.sessionId"
              :ephemeral-rate-limit-block="ephemeralRateLimitBlock"
              :ephemeral-rate-limit-message-id="ephemeralRateLimitMessageId"
              :is-generating="isGenerating || isRetryingAttachments"
              :regenerating-message-id="regeneratingMessageId"
              :streaming-message-id="streamingMessageId"
              :trace-message-ids="traceMessageIds"
              :is-read-only="isReadOnlySession"
              :latest-assistant-message-id="latestAssistantMessageId"
              :disable-markdown-virtualization="isChatSearchOpen"
              @retry="onMessageRetry"
              @delete="onMessageDelete"
              @fork="onMessageFork"
              @continue="onMessageContinue"
              @trace="onMessageTrace"
              @tape-inspector="onMessageTapeInspector"
              :save-edit="onMessageEditSave"
              @measure="onMessageMeasure"
            />
            <div class="h-px w-full" aria-hidden="true" />
          </div>
        </div>
        <!-- The rail stays fixed in the reserved space before the transcript's scrollbar. -->
        <ChatMinimap
          class="col-start-2 row-start-1"
          :visible="showChatMinimap"
          :ticks="minimapTicks"
          :viewport="minimapViewport"
          :preview-text="minimapPreviewText"
          @jump="jumpToPendingMessage"
          @hover="onMinimapHover"
        />
        <div
          v-if="isSessionViewPreparing"
          data-testid="chat-session-loading-overlay"
          class="pointer-events-none absolute inset-0 overflow-hidden bg-background"
          style="z-index: var(--dc-z-sticky)"
          role="status"
          aria-live="polite"
          aria-busy="true"
          :aria-label="t('common.loading')"
        >
          <ChatSessionSkeleton />
        </div>
      </div>
      <div
        v-if="isReadOnlySession && activePendingInteraction"
        data-testid="chat-read-only-interaction-region"
        class="chat-capture-hide relative w-full px-6 pb-3 pt-3"
        style="z-index: var(--dc-z-sticky)"
      >
        <ChatToolInteractionOverlay
          class="pointer-events-auto mx-auto"
          :interaction="activePendingInteraction"
          :processing="isHandlingInteraction"
          @respond="onToolInteractionRespond"
        />
      </div>
      <!-- Composer is outside message scroll geometry. -->
      <div
        v-if="!isReadOnlySession"
        data-testid="chat-composer-region"
        class="chat-capture-hide relative w-full min-w-0 px-4 pb-4 pt-3 sm:px-6"
        style="z-index: var(--dc-z-sticky)"
      >
        <div
          class="mx-auto flex w-full max-w-[var(--dc-chat-content-width)] min-w-0 flex-col items-center"
        >
          <div class="relative w-full">
            <PendingInputLane
              :queue-items="pendingInputStore.queueItems"
              :disable-steer-action="pendingInputStore.isAtCapacity"
              :disable-queue-steer-action="disableQueueSteerAction"
              :show-resume-action="showPendingQueueResume"
              :resume-disabled="disablePendingQueueResume"
              :resume-loading="pendingInputStore.resumingQueue"
              :retrying-item-id="pendingInputStore.retryingItemId"
              class="mx-auto mb-1.5 max-w-[var(--dc-chat-content-width)]"
              :save-edit="onPendingInputUpdate"
              @move-queue="onPendingInputMove"
              @steer-queue="onPendingInputSteer"
              @delete-queue="onPendingInputDelete"
              @resume-queue="onPendingInputResume"
              @retry-queue="onPendingInputRetry"
              @resolve-blocked="onPendingInputResolve"
            />
            <!-- Anchor the plan/question float to the outer .relative (which includes the queue lane)
                 so bottom:calc(100%+0.75rem) lifts it above PendingInputLane instead of covering it. -->
            <div>
              <!-- Always mounted: unmounting this container in the same tick the pill hides would
                   skip the pill's leave transition. Its children are conditional and it has no size
                   of its own while they are all hidden. -->
              <div
                class="pointer-events-none absolute inset-x-0 bottom-[calc(100%+0.75rem)] flex w-full flex-col items-center gap-2"
                style="z-index: var(--dc-z-float)"
                data-testid="chat-interaction-layer"
              >
                <!-- Slim dock bar with Question chip. -->
                <ChatInteractionDock
                  :interaction="activePendingInteraction"
                  :elicitation="acpElicitation"
                  :processing="isHandlingInteraction"
                  @respond="onToolInteractionRespond"
                />
                <!-- Last child of the bottom-anchored column, so the pill stays directly above the
                     composer instead of riding to the top of an expanded interaction panel. -->
                <ScrollToLatestPill
                  :visible="showScrollToLatest"
                  :count="messagesBelowViewport.length"
                  @return="returnToLatest"
                />
              </div>
              <div
                ref="chatInputHeroHostRef"
                data-testid="chat-input-memory-host"
                class="mx-auto flex w-full max-w-[var(--dc-chat-content-width)] flex-col"
              >
                <!-- Keep input/status mounted during permission/question so TipTap draft, IME,
                     and StatusBar watchers are not torn down. Hide with v-show + inert. -->
                <div
                  v-show="!activePendingInteraction"
                  class="flex w-full flex-col"
                  :aria-hidden="activePendingInteraction ? 'true' : undefined"
                  :inert="activePendingInteraction ? true : undefined"
                >
                  <MemoryUpdateChip :visible="!activePendingInteraction" />
                  <ChatInputBox
                    ref="chatInputRef"
                    v-model="message"
                    max-width-class="max-w-[var(--dc-chat-content-width)]"
                    :files="attachedFiles"
                    :session-id="props.sessionId"
                    :agent-id="sessionStore.activeSession?.agentId ?? 'deepchat'"
                    :workspace-path="sessionStore.activeSession?.projectDir ?? null"
                    :is-acp-session="sessionStore.activeSession?.providerId === 'acp'"
                    :supports-vision="composerSupportsVision"
                    :is-generating="isGenerating"
                    :submit-disabled="isInputSubmitDisabled"
                    :queue-submit-enabled="isGenerating && hasDraftInput"
                    :queue-submit-disabled="isQueueSubmitDisabled"
                    :is-attachment-preparation-pending="isPreparingAttachments"
                    @update:files="onFilesChange"
                    @command-submit="onCommandSubmit"
                    @draft-change="recordComposerDocumentChange"
                    @pending-skills-change="recordComposerSkillsChange"
                    @queue-submit="onQueueSubmit"
                    @submit="onSubmit"
                    @switch-vision-model="switchToVisionModel"
                    @toggle-voice-input="onToggleVoiceInput"
                  >
                    <template #toolbar>
                      <ChatInputToolbar
                        :is-generating="isGenerating"
                        :has-input="hasDraftInput"
                        :send-disabled="isInputSubmitDisabled"
                        :queue-disabled="isQueueSubmitDisabled"
                        :steer-disabled="disableQueueSteerAction"
                        :is-stopping="isStopping"
                        :show-voice-input="isVoiceInputEnabled"
                        :is-voice-input-listening="isVoiceInputListening"
                        :is-voice-input-transcribing="isVoiceInputTranscribing"
                        :is-preparing-attachments="isPreparingAttachments"
                        :show-search="isSearchAvailable"
                        :search-enabled="isSearchEnabled"
                        @attach="onAttach"
                        @toggle-search="toggleSearch"
                        @voice-input="onToggleVoiceInput"
                        @queue="onQueueSubmit"
                        @steer="onSteer"
                        @send="onSubmit"
                        @cancel-preparation="cancelAttachmentPreparation"
                        @stop="onStop"
                      >
                        <template #settings>
                          <ChatStatusBar ref="chatStatusBarRef" max-width-class="max-w-none" />
                        </template>
                      </ChatInputToolbar>
                    </template>
                  </ChatInputBox>
                </div>
              </div>
            </div>
          </div>
        </div>
      </div>
    </div>
    <TraceDialog :message-id="traceMessageId" @close="traceMessageId = null" />
    <MemoryTurnDialog :read-only="isReadOnlySession" />
    <AttachmentPreparationDialog
      :open="Boolean(composerAttachmentPreparationSummary)"
      :summary="composerAttachmentPreparationSummary"
      :processing="isPreparingAttachments"
      :cancel-while-processing="true"
      @cancel="cancelAttachmentPreparation"
      @retry="retryAttachmentPreparation"
      @send-without-image-content="sendWithoutImageContent"
      @switch-model="switchToVisionModel"
    />
    <AttachmentPreparationDialog
      :open="Boolean(retryAttachmentPreparationSummary)"
      :summary="retryAttachmentPreparationSummary"
      :processing="isRetryingAttachments"
      @cancel="cancelBlockedMessageRetry"
      @retry="retryBlockedMessage"
      @send-without-image-content="retryBlockedMessageWithoutImageContent"
      @switch-model="switchRetryToVisionModel"
    />
    <DcConfirmDialog
      :open="showDeleteMessageDialog"
      :title="t('dialog.deleteMessage.title')"
      :description="t('dialog.deleteMessage.description')"
      :danger="true"
      :confirm-label="t('dialog.deleteMessage.confirm')"
      :cancel-label="t('dialog.cancel')"
      @update:open="onDeleteMessageDialogOpenChange"
      @confirm="confirmMessageDelete"
      @cancel="cancelMessageDelete"
    />
  </TooltipProvider>
</template>

<script setup lang="ts">
import { useChatSessionStore } from '@/features/chat-session/store'
import type { ToolInteractionResponse } from '@shared/types/agent-interface'
import {
  ref,
  computed,
  watch,
  nextTick,
  onBeforeUnmount,
  onMounted,
  onUnmounted,
  inject,
  provide
} from 'vue'
import {
  HTML_RENDER_SECTIONS_KEY,
  createHtmlRenderSectionCollector
} from '@/components/mcp/htmlRenderSections'
import type { JSONContent } from '@tiptap/core'
import { useI18n } from 'vue-i18n'
import { useAccessibilitySupport } from '@/composables/useAccessibilitySupport'
import { TooltipProvider } from '@shadcn/components/ui/tooltip'
import { DcButton } from '@dc-ui/components/button'
import { DcConfirmDialog } from '@dc-ui/components/confirm-dialog'
import ChatTopBar from '@/components/chat/ChatTopBar.vue'
import ChatSearchBar from '@/components/chat/ChatSearchBar.vue'
import ChatSessionSkeleton from '@/components/chat/ChatSessionSkeleton.vue'
import MessageList from '@/components/chat/MessageList.vue'
import ChatInputBox from '@/components/chat/ChatInputBox.vue'
import ChatInputToolbar from '@/components/chat/ChatInputToolbar.vue'
import AttachmentPreparationDialog from '@/components/chat/AttachmentPreparationDialog.vue'
import {
  openChatStatusBarModelPicker,
  type ChatStatusBarModelPicker
} from '@/components/chat/attachmentModelPicker'
import { useAcpExtensionsStore } from '@/stores/acpExtensions'
import ChatInteractionDock from '@/components/chat/ChatInteractionDock.vue'
import ChatMinimap from '@/components/chat/ChatMinimap.vue'
import PendingInputLane from '@/components/chat/PendingInputLane.vue'
import ScrollToLatestPill from '@/components/chat/ScrollToLatestPill.vue'
import {
  canAttemptMessageJump,
  isSupersededMessageJump,
  shouldRetryMessageJump
} from './model/messageJumpRetry'
import ChatStatusBar from '@/components/chat/ChatStatusBar.vue'
import ChatToolInteractionOverlay from '@/components/chat/ChatToolInteractionOverlay.vue'
import MemoryTurnDialog from '@/components/chat/MemoryTurnDialog.vue'
import MemoryUpdateChip from '@/components/chat/MemoryUpdateChip.vue'
import TraceDialog from '@/components/trace/TraceDialog.vue'
import { notifyRenderer } from '@renderer-notifications/rendererNotificationPort'
import { createChatClient } from '../../../api/ChatClient'
import { createModelClient } from '@api/ModelClient'
import { createProviderClient } from '@api/ProviderClient'
import { useUiSettingsStore } from '@/stores/uiSettingsStore'
import { useSessionStore } from '@/stores/ui/session'
import { useMessageStore } from '@/stores/ui/message'
import { usePendingInputStore } from '@/stores/ui/pendingInput'
import { useAttachmentPreparationStore } from '@/stores/ui/attachmentPreparation'
import { useSpotlightStore } from '@/stores/ui/spotlight'
import { useSidepanelStore } from '@/stores/ui/sidepanel'
import { useModelStore } from '@/stores/modelStore'
import { createSessionClient } from '@api/SessionClient'

import { WORKSPACE_EVENTS } from '@/events'
import {
  useMessageWindow,
  type MessageMeasurementSnapshot
} from '@/composables/message/useMessageWindow'
import { recentMessageMeasurementCache } from '@/composables/message/recentMessageMeasurementCache'
import { useChatScrollController } from '@/composables/chat/useChatScrollController'
import { markChatSessionPerformance } from '@/composables/chat/chatSessionPerformance'
import {
  RENDERER_PERFORMANCE_REPORTER,
  type RendererPerformanceReporter
} from '@/platform/performance/rendererPerformance'
import { type ChatScrollReason, type ChatScrollTarget } from '@/composables/chat/chatScrollState'
import { playChatInputHeroFlight } from '@/lib/chatInputHero'
import { useDisplayMessages } from './composables/useDisplayMessages'
import { useChatSearch } from './composables/useChatSearch'
import { useListGestures } from './composables/useListGestures'
import { extractDisplayContentText } from '@/lib/chatSearch'
import { useMessageVirtualization } from './composables/useMessageVirtualization'
import { buildMinimapTicks, buildMinimapViewportWindow } from './model/minimapTicks'
import { useComposerSubmit } from './composables/useComposerSubmit'
import { useSessionRestore } from './composables/useSessionRestore'
import { useVoiceInput } from './composables/useVoiceInput'
import { useToolInteraction } from './composables/useToolInteraction'
import { useMessageActions } from './composables/useMessageActions'
import { usePendingInputActions } from './composables/usePendingInputActions'
import { useChatPageEventBridge } from './composables/useChatPageEventBridge'
import {
  useComposerInputRouting,
  type ComposerInputHandle
} from './composables/useComposerInputRouting'
import { isEditableKeyboardTarget } from '@/lib/keyboardFocus'
import type { UserMessageInlineItem } from '@shared/types/agent-interface'
import { findLatestAssistantMessageId } from '@/features/chat-page/model/displayMessage'

const props = defineProps<{
  focusComposerOnMount?: boolean
  sessionId: string
}>()

const performanceReporter = inject<RendererPerformanceReporter | null>(
  RENDERER_PERFORMANCE_REPORTER,
  null
)

function recordChatSessionPerformance(
  phase: Parameters<typeof markChatSessionPerformance>[0],
  sessionId: string,
  sessionEpoch: number
): void {
  markChatSessionPerformance(phase, sessionId, sessionEpoch)
  performanceReporter?.recordChatSession(phase, sessionEpoch)
}

const uiSettingsStore = useUiSettingsStore()
const sessionStore = useSessionStore()
const messageStore = useMessageStore()
const pendingInputStore = usePendingInputStore()
const attachmentPreparationStore = useAttachmentPreparationStore()
const spotlightStore = useSpotlightStore()
const modelStore = useModelStore()
const chatClient = createChatClient()
const modelClient = createModelClient()
const providerClient = createProviderClient()
const sessionClient = createSessionClient()
const { t } = useI18n()
const { accessibilityEnabled } = useAccessibilitySupport()
const isSessionViewCommitted = computed(
  () =>
    messageStore.currentSessionId === props.sessionId &&
    messageStore.committedSessionId === props.sessionId
)
const isSessionViewPreparing = computed(() =>
  Boolean(props.sessionId && !isSessionViewCommitted.value)
)
const isCurrentSessionStreaming = computed(
  () => messageStore.isStreaming && messageStore.currentStreamSessionId === props.sessionId
)

const sessionTitle = computed(() => sessionStore.activeSession?.title ?? t('common.newChat'))
const sessionProject = computed(() => sessionStore.activeSession?.projectDir ?? '')
const isReadOnlySession = computed(() => sessionStore.activeSession?.sessionKind === 'subagent')
const isGenerating = computed(
  () => sessionStore.activeSession?.status === 'working' || isCurrentSessionStreaming.value
)
const stoppingSessionIds = ref<Set<string>>(new Set())
const manualCompactionSessionIds = ref<Set<string>>(new Set())
const isStopping = computed(() => stoppingSessionIds.value.has(props.sessionId))
const streamingMessageId = computed(() =>
  isCurrentSessionStreaming.value ? messageStore.currentStreamMessageId : null
)
const INITIAL_MESSAGE_RESTORE_COUNT = 100
const MESSAGE_WINDOWING_THRESHOLD = 160
const MESSAGE_INITIAL_WINDOW_COUNT = 90
const MESSAGE_WINDOW_OVERSCAN_PX = 2400
/** After the user stops scrolling, wait this long before resuming windowing/measure. */
const SCROLL_IDLE_MS = 140
const isAcpWorkdirMissing = computed(() => {
  const activeSession = sessionStore.activeSession
  if (!activeSession || activeSession.providerId !== 'acp') {
    return false
  }
  return !activeSession.projectDir?.trim()
})

const {
  applyRestoredSessionSummary,
  loadMessagesForSession,
  currentRestoreRequestId,
  canWriteSessionView,
  beginSessionChange,
  scheduleRestore,
  deactivate: deactivateSessionRestore
} = useSessionRestore({
  sessionId: () => props.sessionId,
  messageStore,
  sessionStore,
  pendingInputStore,
  initialRestoreCount: INITIAL_MESSAGE_RESTORE_COUNT,
  onSecondaryStateReady: (id) =>
    recordChatSessionPerformance('secondary-state-ready', id, chatScrollSessionEpoch)
})

// --- Auto-scroll ---
const scrollContainer = ref<HTMLDivElement | null>(null)
const messageSearchRoot = ref<HTMLDivElement | null>(null)
const chatInputHeroHostRef = ref<HTMLDivElement | null>(null)
let chatScrollSessionEpoch = 0

const chatScrollController = useChatScrollController({
  viewport: scrollContainer,
  canAutoFollow: () => uiSettingsStore.autoScrollEnabled,
  resolveMessageTop(messageId) {
    const container = scrollContainer.value
    const entry = messageWindow.getEntry(messageId)
    if (!container || !entry) return null
    const originTop = getMessageWindowOriginTop(container)
    return originTop === null ? null : originTop + entry.top
  },
  onCommitted(_, request) {
    if (request.reason !== 'auto-follow') syncMessageViewportMetrics()
  }
})
const TOP_HISTORY_THRESHOLD = 80
const MESSAGE_JUMP_RETRY_INTERVAL = 80
const MESSAGE_HIGHLIGHT_DURATION = 2000
const MAX_MESSAGE_JUMP_RETRIES = 8
// Space is intentionally absent: it is composer input now (type-to-focus claims
// it and prevents the native scroll), so it must not mark restore-time scroll
// intent either.
const SESSION_RESTORE_SCROLL_INTENT_KEYS = new Set([
  'ArrowUp',
  'ArrowDown',
  'PageUp',
  'PageDown',
  'Home',
  'End'
])
const traceMessageId = ref<string | null>(null)
const sidepanelStore = useSidepanelStore()
/**
 * Scheduled retries, keyed by message. Each entry carries the resolver of the promise the caller is
 * awaiting, so cancelling a retry can report "not reached" instead of leaving that caller waiting
 * forever for a timer that will never fire.
 */
const messageJumpTimers = new Map<string, { timer: number; resolve: (reached: boolean) => void }>()

/**
 * Generation counter for message jumps. Every fresh jump bumps it, and a jump that awaited the DOM
 * compares it before acting, so a superseded jump stops instead of dragging the viewport back.
 */
let messageJumpSeq = 0

/**
 * Ends every pending jump: cancels the scheduled retries, tells their callers the target was not
 * reached, and moves the generation on so a jump still awaiting the DOM stops acting.
 */
function cancelPendingMessageJumps(): void {
  messageJumpSeq += 1
  for (const pending of messageJumpTimers.values()) {
    window.clearTimeout(pending.timer)
    pending.resolve(false)
  }
  messageJumpTimers.clear()
}

/**
 * Counts user gestures on the message list. `jumpToMessage` compares this before retrying so a
 * retry can never override a gesture that already cancelled the pending navigation.
 */
let userGestureSeq = 0
let scrollReadFrame: number | null = null
// The immediate session watcher can call clearMessageWindowMeasurements before
// messageWindow exists; keep this no-op forward reference and rebind it to
// messageWindow.clearMeasurements after useMessageWindow is created below.
let clearMessageWindowMeasurements = () => {}
let captureMessageWindowMeasurements = (): MessageMeasurementSnapshot => ({})
let pendingMessageWindowMeasurements: MessageMeasurementSnapshot | null = null
let restoreMessageWindowMeasurements = (snapshot: MessageMeasurementSnapshot) => {
  pendingMessageWindowMeasurements = snapshot
}
// Rebound after useChatSearch is created below (it needs the message window, which
// is set up after the session-change watch that calls these on first run).
let clearChatSearchStateRef = () => {}
let clearMessageActionsForSessionChange = () => {}
let switchComposerSessionDraft = (_previousSessionId: string | undefined, _sessionId: string) => {}
let measurementSessionId = ''
let handledCommittedSessionId: string | null = null
type HistoryLayoutAnchor = {
  messageId: string
  layoutTop: number
}
let viewportResizeObserver: ResizeObserver | null = null

const resolveChatInputBoxElement = () =>
  (chatInputHeroHostRef.value?.querySelector(
    '[data-testid="chat-input-box"]'
  ) as HTMLElement | null) ?? null

function isSessionRestoreKeyboardScrollIntent(event: KeyboardEvent): boolean {
  return (
    !event.defaultPrevented &&
    !event.metaKey &&
    !event.ctrlKey &&
    !event.altKey &&
    SESSION_RESTORE_SCROLL_INTENT_KEYS.has(event.key) &&
    !isEditableKeyboardTarget(event.target)
  )
}

function messageIdSelector(messageId: string): string {
  const escapedMessageId =
    typeof CSS !== 'undefined' && typeof CSS.escape === 'function'
      ? CSS.escape(messageId)
      : messageId.replace(/["\\]/g, '\\$&')
  return `[data-message-id="${escapedMessageId}"]`
}

function isBottomFollowingMode(): boolean {
  return (
    uiSettingsStore.autoScrollEnabled &&
    !chatScrollController.state.value.userOwned &&
    (chatScrollController.state.value.mode === 'restoring' ||
      chatScrollController.state.value.mode === 'following')
  )
}

/**
 * The indicator appears whenever the viewport is not at the bottom. `nearBottom` is the controller's
 * own 80px proximity flag, so the indicator cannot disagree with auto-follow about where "the
 * bottom" is. Message count is separate because a single tall message can leave the viewport far
 * from the bottom with nothing below it.
 */
const showScrollToLatest = computed(
  () => displayMessages.value.length > 0 && !chatScrollController.state.value.nearBottom
)

/**
 * Explicit user action: hand ownership back to the controller as a bottom request. `bottom` targets
 * always resolve, so unlike message targets this cannot be accepted and then dropped without a
 * write, which is why no retry loop is needed here.
 */
function returnToLatest(): void {
  // A pending jump retry would re-issue an explicit navigation, which the controller accepts
  // unconditionally, and pull the viewport away from the bottom the user just asked for.
  cancelPendingMessageJumps()
  requestChatScroll('user-return-to-bottom', { kind: 'bottom' })
}

/**
 * Starts a new jump generation. Any jump still awaiting the DOM becomes superseded the moment this
 * is called, which is what keeps a rapid sequence of clicks on the message map from being undone by
 * a retry that belongs to an earlier one.
 */
function startMessageJump(messageId: string, reason: ChatScrollReason): Promise<boolean> {
  cancelPendingMessageJumps()
  return jumpToMessage(messageId, reason, 0, userGestureSeq, messageJumpSeq)
}

function jumpToPendingMessage(messageId: string): void {
  void startMessageJump(messageId, 'indicator-navigation')
}

function requestChatScroll(
  reason: ChatScrollReason,
  target: ChatScrollTarget,
  immediate = false
): number | null {
  const request = immediate ? chatScrollController.requestImmediate : chatScrollController.request
  return request({
    sessionEpoch: chatScrollSessionEpoch,
    reason,
    target
  })
}

function waitForNextAnimationFrame(): Promise<void> {
  return new Promise((resolve) => {
    window.requestAnimationFrame(() => resolve())
  })
}

function getMessageWindowOriginTop(el: HTMLElement): number | null {
  const origin = messageSearchRoot.value?.querySelector<HTMLElement>('[data-message-window-origin]')
  if (!origin) return null

  const containerRect = el.getBoundingClientRect()
  const originRect = origin.getBoundingClientRect()
  return el.scrollTop + originRect.top - containerRect.top
}

function syncMessageViewportMetrics(el: HTMLElement | null | undefined = scrollContainer.value) {
  if (!el) {
    scrollViewportTop.value = 0
    scrollViewportHeight.value = 0
    messageWindowOriginTop.value = 0
    return
  }

  scrollViewportTop.value = el.scrollTop
  scrollViewportHeight.value = el.clientHeight
  const originTop = getMessageWindowOriginTop(el)
  if (originTop !== null) {
    messageWindowOriginTop.value = originTop
  }
}

function connectChatGeometryObserver(): void {
  viewportResizeObserver?.disconnect()
  viewportResizeObserver = null
  if (typeof ResizeObserver === 'undefined') return

  const viewport = scrollContainer.value
  const messageRoot = messageSearchRoot.value
  if (!viewport || !messageRoot) return

  viewportResizeObserver = new ResizeObserver(() => {
    if (!regeneratingMessageId.value) chatScrollController.notifyViewportResize()
    scheduleScrollMetricsRead()
  })
  viewportResizeObserver.observe(viewport)
  viewportResizeObserver.observe(messageRoot)
}

function scrollDomToBottom(reason: ChatScrollReason): void {
  requestChatScroll(reason, { kind: 'bottom' })
}

function scrollToBottom(force = false, reason: ChatScrollReason = 'auto-follow') {
  if (reason === 'auto-follow' && regeneratingMessageId.value) return
  if (!force && !isBottomFollowingMode()) {
    return
  }
  scrollDomToBottom(reason)
  if (force) scheduleScrollMetricsRead()
}

function schedulePostSubmitScrollToBottom() {
  void nextTick(() => {
    scrollToBottom(true, 'submit')
  })
}

function scheduleScrollMetricsRead() {
  if (scrollReadFrame !== null) return
  scrollReadFrame = window.requestAnimationFrame(() => {
    scrollReadFrame = null
    const el = scrollContainer.value
    if (!el) return

    syncMessageViewportMetrics(el)
  })
}

function onWheel(event: WheelEvent) {
  if (event.deltaY === 0) return
  listGestures.markWheelScrollIntent(event.deltaY < 0)
}

function onMessageDisclosureClick(event: MouseEvent) {
  const button =
    event.target instanceof Element &&
    event.target.closest('button[aria-expanded]:not([aria-haspopup])')
  if (!button || !button.closest('[data-message-id]')) return
  userGestureSeq += 1
  chatScrollController.notifyUserGestureStart('pointer')
  chatScrollController.notifyUserGestureEnd()
}

function onScroll() {
  const el = scrollContainer.value
  if (!el) return

  const source = chatScrollController.notifyViewportScroll()
  const userInitiatedScroll = source === 'user'
  const hadUpwardPaginationIntent =
    userInitiatedScroll && chatScrollController.state.value.userOwned

  scheduleScrollMetricsRead()
  if (userInitiatedScroll && chatScrollController.state.value.activeGesture) {
    listGestures.markListScrolling()
  }

  if (el.scrollTop <= TOP_HISTORY_THRESHOLD && hadUpwardPaginationIntent) {
    if (!listGestures.consumeUpwardPaginationIntent()) {
      return
    }
    if (chatScrollController.state.value.activeGesture || isListScrolling.value) {
      listGestures.armPendingHistoryLoadAtIdle()
    } else {
      void loadOlderMessagesAtTop()
    }
  }
}

async function retryOlderMessages(): Promise<void> {
  await loadOlderMessagesAtTop({ force: true })
}

async function loadEarlierMessagesForReading() {
  const sessionId = props.sessionId
  await loadOlderMessagesAtTop({ force: true })
  if (sessionId !== props.sessionId || messageStore.historyLoadError) return
  requestChatScroll('history-navigation', { kind: 'absolute', top: 0 }, true)
  await nextTick()
  scrollContainer.value?.focus({ preventScroll: true })
}

async function loadOlderMessagesAtTop(options: { force?: boolean } = {}): Promise<void> {
  if (chatScrollController.activeOperation.value?.reason === 'history-prepend') {
    return
  }
  if (
    messageStore.isLoadingHistory ||
    !messageStore.hasMoreHistory ||
    (!options.force && messageStore.messageIds.length < INITIAL_MESSAGE_RESTORE_COUNT)
  ) {
    return
  }

  const el = scrollContainer.value
  if (!el) {
    return
  }
  if (!options.force && el.scrollTop > TOP_HISTORY_THRESHOLD) {
    return
  }
  if (!options.force && el.scrollHeight - el.clientHeight <= TOP_HISTORY_THRESHOLD) {
    return
  }

  const sessionId = props.sessionId
  const requestId = currentRestoreRequestId()
  const previousScrollHeight = el.scrollHeight
  const previousEntryCount = messageWindow.entries.value.length
  // Use a stable row in the virtual layout as the pagination anchor. DOM scrollHeight
  // is not stable here: prepending changes the virtual window before it changes the
  // viewport, so the old and new DOM can contain different rows with different
  // estimate errors.
  const firstExistingEntry = messageWindow.entries.value[0]
  const historyAnchor: HistoryLayoutAnchor | null = firstExistingEntry
    ? { messageId: firstExistingEntry.id, layoutTop: firstExistingEntry.top }
    : null
  const loadedCount = await messageStore.loadOlderMessages()
  if (
    loadedCount === 0 ||
    props.sessionId !== sessionId ||
    currentRestoreRequestId() !== requestId
  ) {
    return
  }

  const container = scrollContainer.value
  if (!container) {
    return
  }
  const nextAnchorEntry = historyAnchor
    ? messageWindow.getEntry(historyAnchor.messageId)
    : undefined
  const usesWindowedMessages =
    !accessibilityEnabled.value &&
    (previousEntryCount > MESSAGE_WINDOWING_THRESHOLD ||
      messageWindow.entries.value.length > MESSAGE_WINDOWING_THRESHOLD)

  if (!usesWindowedMessages || !historyAnchor || !nextAnchorEntry) {
    await nextTick()
    if (props.sessionId !== sessionId || currentRestoreRequestId() !== requestId) {
      return
    }

    const updatedContainer = scrollContainer.value
    if (!updatedContainer) return

    // A short list renders every row, so its DOM height delta is exact and avoids
    // using estimated heights before media and rich content finish layout.
    requestChatScroll(
      'history-prepend',
      {
        kind: 'absolute',
        top: updatedContainer.scrollTop + (updatedContainer.scrollHeight - previousScrollHeight)
      },
      true
    )
    return
  }

  const layoutDelta = nextAnchorEntry.top - historyAnchor.layoutTop
  const targetScrollTop = container.scrollTop + layoutDelta

  // Point windowing at the post-prepend viewport before Vue commits the new DOM.
  // This avoids rendering the newly prepended top window for one frame and then
  // swapping back to the user's reading window after scroll compensation.
  scrollViewportTop.value = targetScrollTop
  scrollViewportHeight.value = container.clientHeight

  await nextTick()
  if (props.sessionId !== sessionId || currentRestoreRequestId() !== requestId) {
    return
  }

  const updatedContainer = scrollContainer.value
  if (!updatedContainer) return

  requestChatScroll('history-prepend', { kind: 'absolute', top: targetScrollTop }, true)
}

/**
 * Requests a controller navigation to a message and highlights it once it is on screen.
 *
 * Shared by the Spotlight deep link and the "scroll to latest" indicator. Returns whether the
 * target was reached: a caller with its own pending state keeps it until this resolves true.
 * Retries are keyed by message so a repeated request cannot stack timers.
 */
async function jumpToMessage(
  messageId: string,
  reason: ChatScrollReason,
  attempt = 0,
  gestureSeqAtStart: number = userGestureSeq,
  jumpSeqAtStart: number = messageJumpSeq
): Promise<boolean> {
  // Checked before any request: a retry that arrives after the user gestured must not re-issue an
  // explicit navigation, which the controller would accept and use to pull the viewport back.
  if (!canAttemptMessageJump({ attempt, gestureSeqAtStart, currentGestureSeq: userGestureSeq })) {
    return false
  }

  await nextTick()

  // Cancelling the pending jumps only covers the timers that existed at that moment. This jump may
  // have been awaiting the DOM while a newer one started, so it re-checks its generation before it
  // acts — otherwise it would register a fresh timer below and drag the viewport back to its own
  // message.
  if (isSupersededMessageJump({ jumpSeqAtStart, currentJumpSeq: messageJumpSeq })) {
    return false
  }

  const entry = messageWindow.getEntry(messageId)
  if (entry) {
    const requestId = requestChatScroll(reason, {
      kind: 'message',
      messageId,
      align: 'one-third'
    })
    if (requestId === null) return false
    await waitForNextAnimationFrame()
    await nextTick()
    if (isSupersededMessageJump({ jumpSeqAtStart, currentJumpSeq: messageJumpSeq })) {
      return false
    }
  }

  const target = messageSearchRoot.value?.querySelector<HTMLElement>(messageIdSelector(messageId))

  if (!target) {
    // Retry briefly while virtualized / async-rendered message content settles after session switch,
    // but never after the user has taken the viewport back: re-issuing an explicit navigation would
    // override the cancellation their gesture just performed.
    if (
      !shouldRetryMessageJump({
        attempt,
        maxAttempts: MAX_MESSAGE_JUMP_RETRIES,
        gestureSeqAtStart,
        currentGestureSeq: userGestureSeq
      })
    ) {
      return false
    }

    // The caller keeps its own pending state until this resolves, so a retry reports the outcome of
    // the whole chain rather than an immediate "not yet" — otherwise a jump that succeeds on a later
    // attempt leaves that pending state behind forever.
    const scheduled = messageJumpTimers.get(messageId)
    if (scheduled) {
      window.clearTimeout(scheduled.timer)
      scheduled.resolve(false)
    }

    return new Promise<boolean>((resolve) => {
      messageJumpTimers.set(messageId, {
        timer: window.setTimeout(() => {
          messageJumpTimers.delete(messageId)
          void jumpToMessage(
            messageId,
            reason,
            attempt + 1,
            gestureSeqAtStart,
            jumpSeqAtStart
          ).then(resolve)
        }, MESSAGE_JUMP_RETRY_INTERVAL),
        resolve
      })
    })
  }

  target.classList.add('message-highlight')

  window.setTimeout(() => {
    target.classList.remove('message-highlight')
  }, MESSAGE_HIGHLIGHT_DURATION)

  return true
}

async function focusPendingSpotlightMessageJump(): Promise<void> {
  const pendingJump = spotlightStore.pendingMessageJump
  if (!pendingJump || pendingJump.sessionId !== props.sessionId) {
    return
  }

  if (await startMessageJump(pendingJump.messageId, 'spotlight-navigation')) {
    spotlightStore.clearPendingMessageJump()
  }
}

function cacheCurrentMessageMeasurements(): void {
  if (!measurementSessionId) return
  recentMessageMeasurementCache.set(measurementSessionId, captureMessageWindowMeasurements())
}

const {
  displayMessages,
  ephemeralRateLimitBlock,
  ephemeralRateLimitMessageId,
  createPendingAssistantPlaceholder,
  clearPendingAssistantPlaceholder,
  regeneratingMessageId,
  resetForSessionChange: resetDisplayMessagesForSessionChange
} = useDisplayMessages({
  sessionId: () => props.sessionId,
  messageStore,
  sessionStore,
  modelStore,
  // Compaction keeps the session busy without starting an assistant reply.
  isGenerating: computed(
    () =>
      isGenerating.value &&
      !manualCompactionSessionIds.value.has(props.sessionId) &&
      sessionStore.activeCompactionState?.status !== 'compacting'
  ),
  isSessionViewCommitted,
  isCurrentSessionStreaming
})
const collectHtmlRenderSections = createHtmlRenderSectionCollector()
provide(
  HTML_RENDER_SECTIONS_KEY,
  computed(() => collectHtmlRenderSections(displayMessages.value))
)
const latestAssistantMessageId = computed(() => findLatestAssistantMessageId(displayMessages.value))

const resolveCaptureParentId = (messageId: string, parentId?: string): string | undefined => {
  const messages = displayMessages.value
  if (parentId) {
    const parentMessage = messages.find((message) => message.id === parentId)
    if (parentMessage?.role === 'user') {
      return parentId
    }
  }

  const messageIndex = messages.findIndex((message) => message.id === messageId)
  if (messageIndex <= 0) {
    return undefined
  }

  for (let index = messageIndex - 1; index >= 0; index -= 1) {
    if (messages[index]?.role === 'user') {
      return messages[index].id
    }
  }

  return undefined
}

const messageWindow = useMessageWindow({ messages: displayMessages })
clearMessageWindowMeasurements = messageWindow.clearMeasurements
captureMessageWindowMeasurements = messageWindow.captureMeasurements
restoreMessageWindowMeasurements = messageWindow.restoreMeasurements
if (pendingMessageWindowMeasurements) {
  restoreMessageWindowMeasurements(pendingMessageWindowMeasurements)
  pendingMessageWindowMeasurements = null
}

const listGestures = useListGestures({
  viewport: scrollContainer,
  scrollIdleMs: SCROLL_IDLE_MS,
  topHistoryThreshold: TOP_HISTORY_THRESHOLD,
  onGestureStart: (kind) => {
    userGestureSeq += 1
    chatScrollController.notifyUserGestureStart(kind)
  },
  onGestureEnd: () => chatScrollController.notifyUserGestureEnd(),
  onScrollingStart: () => virtualization.pinWindowToViewport(),
  onScrollingSettled: () => {
    const el = scrollContainer.value
    if (el) syncMessageViewportMetrics(el)
    virtualization.flushPendingMeasures()
  },
  onIdleHistoryLoad: () => {
    void loadOlderMessagesAtTop()
  }
})
const isListScrolling = listGestures.isListScrolling

const virtualization = useMessageVirtualization({
  viewport: scrollContainer,
  displayMessages,
  messageWindow,
  disableWindowing: accessibilityEnabled,
  windowingThreshold: MESSAGE_WINDOWING_THRESHOLD,
  initialWindowCount: MESSAGE_INITIAL_WINDOW_COUNT,
  overscanPx: MESSAGE_WINDOW_OVERSCAN_PX,
  getWindowOriginTop: getMessageWindowOriginTop,
  isListScrolling,
  isBottomFollowingMode,
  scrollToBottom: (force) => scrollToBottom(Boolean(force)),
  requestAnchorScroll: (top) => {
    requestChatScroll('measurement-anchor', { kind: 'absolute', top }, true)
  },
  currentScrollMode: () => chatScrollController.state.value.mode
})
const {
  scrollViewportTop,
  scrollViewportHeight,
  messageWindowOriginTop,
  visibleDisplayMessages,
  messageWindowBeforeHeight,
  messageWindowAfterHeight,
  onMessageMeasure,
  messagesBelowViewport
} = virtualization

const minimapTicks = computed(() =>
  buildMinimapTicks({
    entries: messageWindow.entries.value,
    totalHeight: messageWindow.totalHeight.value
  })
)

const minimapViewport = computed(() =>
  buildMinimapViewportWindow({
    // Entries live in message-window coordinates, so the scroll offset is rebased exactly like the
    // windowing range and the below-viewport count rebase it.
    viewportTop: Math.max(scrollViewportTop.value - messageWindowOriginTop.value, 0),
    viewportHeight: scrollViewportHeight.value,
    totalHeight: messageWindow.totalHeight.value
  })
)

/**
 * The rail is worth a column of its own as soon as there is more than one message to navigate. It
 * scrolls itself when the marks no longer fit, so it does not need the conversation to overflow the
 * viewport first.
 */
const showChatMinimap = computed(() => minimapTicks.value.length > 0)

/**
 * Text for the map's hover card. Only the hovered message is projected, so the preview costs one
 * message no matter how long the conversation is.
 */
const hoveredMinimapMessageId = ref<string | null>(null)
const minimapPreviewText = computed(() => {
  const messageId = hoveredMinimapMessageId.value
  if (!messageId) return null

  const message = displayMessages.value.find((candidate) => candidate.id === messageId)
  return message ? extractDisplayContentText(message.content) : null
})

function onMinimapHover(messageId: string | null): void {
  hoveredMinimapMessageId.value = messageId
}

const {
  isChatSearchOpen,
  chatSearchQuery,
  activeChatSearchIndex,
  setChatSearchBarRef,
  chatSearchResults,
  closeChatSearch,
  clearChatSearchState,
  goToNextChatSearchMatch,
  goToPreviousChatSearchMatch,
  handleSearchKeydown,
  disposeChatSearch
} = useChatSearch({
  messageSearchRoot,
  displayMessages,
  visibleDisplayMessages,
  hasWindowEntry: (messageId) => Boolean(messageWindow.getEntry(messageId)),
  requestChatScroll,
  waitForNextAnimationFrame
})
clearChatSearchStateRef = clearChatSearchState

// Load messages when sessionId changes, then scroll to bottom
watch(
  () => props.sessionId,
  async (id, previousId) => {
    handledCommittedSessionId = null
    if (measurementSessionId && measurementSessionId !== id) {
      cacheCurrentMessageMeasurements()
    }
    measurementSessionId = id
    listGestures.resetIntentForSessionChange()
    clearMessageActionsForSessionChange()
    switchComposerSessionDraft(previousId, id)
    clearChatSearchStateRef()
    resetDisplayMessagesForSessionChange()
    beginSessionChange()
    chatScrollSessionEpoch = chatScrollController.beginSession(id)
    recordChatSessionPerformance('selected', id, chatScrollSessionEpoch)
    recordChatSessionPerformance('preparation-started', id, chatScrollSessionEpoch)
    clearMessageWindowMeasurements()
    const activatedFromCache = id ? (messageStore.activateRecentSessionView?.(id) ?? false) : false
    const cachedMeasurements = activatedFromCache ? recentMessageMeasurementCache.get(id) : null
    if (cachedMeasurements) {
      restoreMessageWindowMeasurements(cachedMeasurements)
    }
    messageStore.clearStreamingStateForOtherSession(id)
    if (activatedFromCache) {
      recordChatSessionPerformance('cache-committed', id, chatScrollSessionEpoch)
    }
    pendingInputStore.clear()
    if (id) {
      scheduleRestore(id)
      return
    }
  },
  { immediate: true }
)

watch(
  [() => props.sessionId, () => messageStore.committedSessionId],
  async ([id, committedSessionId]) => {
    if (!id || committedSessionId !== id || handledCommittedSessionId === id) {
      return
    }

    handledCommittedSessionId = id
    recordChatSessionPerformance('messages-prepared', id, chatScrollSessionEpoch)
    recordChatSessionPerformance('messages-committed', id, chatScrollSessionEpoch)
    if (messageStore.committedSession?.id === id) {
      applyRestoredSessionSummary(messageStore.committedSession)
    }

    await nextTick()
    if (
      props.sessionId !== id ||
      messageStore.currentSessionId !== id ||
      messageStore.committedSessionId !== id
    ) {
      return
    }

    window.requestAnimationFrame(() => {
      if (
        props.sessionId === id &&
        messageStore.currentSessionId === id &&
        messageStore.committedSessionId === id
      ) {
        recordChatSessionPerformance('first-message-paint', id, chatScrollSessionEpoch)
      }
    })
    if (spotlightStore.pendingMessageJump?.sessionId === id) {
      void focusPendingSpotlightMessageJump()
      return
    }
    requestChatScroll('session-restore', { kind: 'bottom' })
  },
  { immediate: true, flush: 'post' }
)

const traceMessageIds = computed(() =>
  messageStore.messages
    .filter(
      (msg) =>
        msg.role === 'assistant' &&
        ((msg.traceCount ?? 0) > 0 || msg.hasNestedExecutionAudit === true)
    )
    .map((msg) => msg.id)
)

watch(
  [
    () => messageStore.messageIds.length,
    () => messageStore.currentStreamMessageId,
    () => (typeof ResizeObserver === 'undefined' ? messageStore.streamRevision : 0),
    () => messageStore.lastPersistedRevision,
    () => ephemeralRateLimitMessageId.value,
    () => regeneratingMessageId.value
  ],
  () => {
    if (spotlightStore.pendingMessageJump?.sessionId === props.sessionId) {
      void focusPendingSpotlightMessageJump()
      return
    }

    if (chatScrollController.state.value.mode === 'restoring') {
      scrollToBottom(true)
    } else if (chatScrollController.state.value.mode === 'following') {
      scrollToBottom(false)
    } else {
      scheduleScrollMetricsRead()
    }
  },
  { flush: 'post' }
)

function handleWindowKeydown(event: KeyboardEvent) {
  if (isSessionRestoreKeyboardScrollIntent(event)) {
    listGestures.markKeyboardScrollIntent(
      event.key === 'ArrowUp' || event.key === 'PageUp' || event.key === 'Home'
    )
  }

  handleSearchKeydown(event)
}

const chatInputRef = ref<
  | (ComposerInputHandle & {
      triggerAttach: () => void
      insertRecognizedText?: (text: string) => void
      insertWorkspaceReference?: (targetPath: string) => boolean
      getInlineItemsSnapshot?: () => UserMessageInlineItem[]
      getPendingSkillsSnapshot?: () => string[]
      consumePendingSkills?: () => string[]
      clearPendingSkills?: () => void
      setPendingSkills?: (skillNames: string[]) => void
      getDocumentSnapshot?: () => JSONContent
      restoreDocumentSnapshot?: (document: JSONContent) => void
    })
  | null
>(null)
const acpExtensions = useAcpExtensionsStore()
const acpElicitation = computed(
  () => acpExtensions.requests.find((request) => request.conversationId === props.sessionId) ?? null
)
watch(
  () => (isReadOnlySession.value ? null : props.sessionId),
  (id) => {
    acpExtensions.dockedConversationId = id
  },
  { immediate: true }
)
onUnmounted(() => {
  if (acpExtensions.dockedConversationId === props.sessionId)
    acpExtensions.dockedConversationId = null
})
const chatStatusBarRef = ref<ChatStatusBarModelPicker | null>(null)

function openAttachmentModelPicker(): void {
  openChatStatusBarModelPicker(chatStatusBarRef, 'ChatPage')
}

const {
  activePendingInteraction,
  isHandlingInteraction,
  onToolInteractionRespond: submitToolInteraction
} = useToolInteraction({
  sessionId: () => props.sessionId,
  messageStore,
  chatClient,
  loadMessagesForSession,
  applyRestoredSessionSummary,
  currentRestoreRequestId,
  canWriteSessionView,
  onResponseFailed: (interaction) => {
    notifyRenderer({
      kind: 'error',
      code: 'chat.toolInteraction.responseFailed',
      title: t(
        interaction.actionType === 'question_request'
          ? 'components.messageBlockQuestionRequest.title'
          : 'components.messageBlockPermissionRequest.title'
      ),
      description: t('common.error.operationFailed')
    })
  }
})

async function onToolInteractionRespond(response: ToolInteractionResponse) {
  const sessionId = props.sessionId
  await submitToolInteraction(response)
  await nextTick()
  if (sessionId !== props.sessionId || activePendingInteraction.value) return
  // Do not steal focus if the user moved elsewhere while the response was saving.
  const active = document.activeElement
  if (active !== document.body && !active?.closest('[data-testid="agent-interaction-dock"]')) {
    return
  }
  if (isReadOnlySession.value) scrollContainer.value?.focus({ preventScroll: true })
  else chatInputRef.value?.focusInput?.()
}

let composerFocusRequested = props.focusComposerOnMount === true
watch(
  isSessionViewPreparing,
  async (preparing) => {
    if (preparing || !composerFocusRequested) return
    composerFocusRequested = false
    await nextTick()
    if (
      !activePendingInteraction.value &&
      !isReadOnlySession.value &&
      document.activeElement === document.body
    ) {
      chatInputRef.value?.focusInput?.()
    }
  },
  { immediate: true, flush: 'post' }
)

/**
 * Type-to-focus only when the composer can actually take focus: a read-only
 * (subagent) session does not render it at all, and a pending tool interaction
 * leaves it inert.
 */
const isComposerInputRoutingEnabled = computed(
  () =>
    !isReadOnlySession.value &&
    !isSessionViewPreparing.value &&
    !activePendingInteraction.value &&
    !isHandlingInteraction.value
)
useComposerInputRouting({
  isEnabled: () => isComposerInputRoutingEnabled.value,
  chatInputRef
})

// Announce state transitions, not token updates; users read response content in the transcript.
const generationAnnouncement = computed(() => {
  if (isSessionViewPreparing.value) return ''
  if (activePendingInteraction.value) {
    return activePendingInteraction.value.actionType === 'tool_call_permission'
      ? t('chat.toolCall.subagents.status.waiting_permission')
      : t('chat.toolCall.subagents.status.waiting_question')
  }
  if (isGenerating.value || regeneratingMessageId.value) {
    return t('chat.toolCall.subagents.status.running')
  }
  const latestResponse = displayMessages.value.find(
    (message) => message.id === latestAssistantMessageId.value
  )
  if (latestResponse?.role === 'assistant' && latestResponse.runStopReason === 'user_stop') {
    return t('common.error.userCanceledGeneration')
  }
  if (sessionStore.activeSession?.status === 'error' || latestResponse?.status === 'error') {
    return t('chat.notify.generationError')
  }
  return latestResponse?.status === 'sent' ? t('chat.notify.generationComplete') : ''
})

function getActiveModelSelection(): { providerId: string; modelId: string } | null {
  const activeSession = sessionStore.activeSession
  if (!activeSession?.providerId || !activeSession?.modelId) {
    return null
  }

  return {
    providerId: activeSession.providerId,
    modelId: activeSession.modelId
  }
}

const composerSupportsVision = computed<boolean | null>(() => {
  const selection = getActiveModelSelection()
  if (!selection || selection.providerId === 'acp' || !modelStore.initialized) {
    return null
  }
  return (
    modelStore.findChatSelectableModel(selection.providerId, selection.modelId)?.model.vision ??
    null
  )
})

const {
  isVoiceInputEnabled,
  isVoiceInputListening,
  isVoiceInputTranscribing,
  toggleVoiceInput,
  cleanup: cleanupVoiceInput
} = useVoiceInput({
  chatInputRef,
  getActiveModelSelection,
  modelClient,
  notify: notifyRenderer,
  t
})

const {
  message,
  attachedFiles,
  attachmentPreparationSummary: composerAttachmentPreparationSummary,
  isPreparingAttachments,
  hasDraftInput,
  isQueueSubmitDisabled,
  isInputSubmitDisabled,
  disableQueueSteerAction,
  isSearchAvailable,
  isSearchEnabled,
  toggleSearch,
  onSubmit,
  onCommandSubmit,
  onQueueSubmit,
  onSteer,
  onFilesChange,
  recordComposerDocumentChange,
  recordComposerSkillsChange,
  switchComposerSession,
  restoreInitialBlockedDraft,
  cancelAttachmentPreparation,
  retryAttachmentPreparation,
  sendWithoutImageContent,
  switchToVisionModel,
  dispose: disposeComposerSubmit
} = useComposerSubmit({
  sessionId: () => props.sessionId,
  currentRestoreRequestId,
  canWriteSessionView,
  messageStore,
  sessionStore,
  modelStore,
  pendingInputStore,
  chatClient,
  sessionClient,
  modelClient,
  providerClient,
  chatInputRef,
  isReadOnlySession,
  isSessionViewPreparing,
  isAcpWorkdirMissing,
  isGenerating,
  setManualCompacting: (sessionId, compacting) => {
    if (compacting) manualCompactionSessionIds.value.add(sessionId)
    else manualCompactionSessionIds.value.delete(sessionId)
  },
  hasBlockingInteraction: () =>
    Boolean(activePendingInteraction.value) || isHandlingInteraction.value,
  getActiveModelSelection,
  createPendingAssistantPlaceholder,
  clearPendingAssistantPlaceholder,
  schedulePostSubmitScrollToBottom,
  loadMessagesForSession,
  applyRestoredSessionSummary,
  openModelPicker: openAttachmentModelPicker,
  notify: notifyRenderer,
  t
})

switchComposerSessionDraft = switchComposerSession

watch(
  [() => props.sessionId, isSessionViewPreparing],
  ([sessionId, preparing]) => {
    if (preparing) return
    const recovery = attachmentPreparationStore.consumeInitialDraftRecovery(sessionId)
    if (recovery) {
      restoreInitialBlockedDraft(recovery.input, recovery.summary)
    }
  },
  { immediate: true }
)

const {
  showDeleteMessageDialog,
  retryAttachmentPreparationSummary,
  isRetryingAttachments,
  onMessageRetry,
  onMessageDelete,
  confirmMessageDelete,
  cancelMessageDelete,
  onDeleteMessageDialogOpenChange,
  onMessageEditSave,
  onMessageFork,
  onMessageContinue,
  retryBlockedMessage,
  retryBlockedMessageWithoutImageContent,
  cancelBlockedMessageRetry,
  switchRetryToVisionModel,
  clearForSessionChange
} = useMessageActions({
  sessionId: () => props.sessionId,
  isReadOnlySession,
  isGenerating,
  hasBlockingInteraction: () =>
    Boolean(activePendingInteraction.value) || isHandlingInteraction.value,
  messageStore,
  sessionStore,
  selectSession: useChatSessionStore().selectSession,
  sessionClient,
  chatClient,
  loadMessagesForSession,
  applyRestoredSessionSummary,
  currentRestoreRequestId,
  canWriteSessionView,
  openModelPicker: openAttachmentModelPicker,
  createPendingAssistantPlaceholder,
  clearPendingAssistantPlaceholder,
  notify: notifyRenderer,
  t
})
clearMessageActionsForSessionChange = clearForSessionChange

const {
  onPendingInputUpdate,
  onPendingInputMove,
  onPendingInputDelete,
  onPendingInputSteer,
  onPendingInputResume,
  onPendingInputRetry,
  onPendingInputResolve
} = usePendingInputActions({
  sessionId: () => props.sessionId,
  isReadOnlySession,
  isGenerating,
  isAcpWorkdirMissing,
  hasBlockingInteraction: () =>
    Boolean(activePendingInteraction.value) || isHandlingInteraction.value,
  pendingInputStore,
  notify: notifyRenderer,
  t
})

const showPendingQueueResume = computed(() => {
  const activeSession = sessionStore.activeSession
  return (
    activeSession?.id === props.sessionId &&
    activeSession.providerId !== 'acp' &&
    isSessionViewCommitted.value &&
    !isGenerating.value &&
    pendingInputStore.currentSessionId === props.sessionId &&
    pendingInputStore.resumeAvailable
  )
})
const disablePendingQueueResume = computed(
  () =>
    pendingInputStore.resumingQueue ||
    pendingInputStore.queueItems.some((item) => item.state === 'blocked') ||
    Boolean(activePendingInteraction.value) ||
    isHandlingInteraction.value
)

const { start: startChatPageEventBridge, stop: stopChatPageEventBridge } = useChatPageEventBridge({
  sessionId: () => props.sessionId,
  isReadOnlySession,
  chatInputRef,
  setMessage: (text) => {
    message.value = text
  },
  onWindowKeydown: handleWindowKeydown,
  workspaceInsertReferenceEvent: WORKSPACE_EVENTS.INSERT_REFERENCE_REQUESTED
})

function onAttach() {
  chatInputRef.value?.triggerAttach()
}

function onToggleVoiceInput() {
  if (!isVoiceInputEnabled.value) {
    return
  }

  void toggleVoiceInput()
}

async function onStop() {
  if (isReadOnlySession.value) return
  if (!isGenerating.value) return
  const sessionId = props.sessionId
  if (stoppingSessionIds.value.has(sessionId)) return

  stoppingSessionIds.value = new Set(stoppingSessionIds.value).add(sessionId)
  try {
    const result = await chatClient.stopStream({ sessionId })
    if (!result.stopped) {
      throw new Error('Generation could not be stopped')
    }
  } catch (error) {
    console.error('[ChatPage] cancel generation failed:', error)
    if (props.sessionId === sessionId) {
      notifyRenderer({
        kind: 'error',
        code: 'chat.generation.cancelFailed',
        title: t('chat.input.stop'),
        description: t('common.error.requestFailed')
      })
    }
  } finally {
    const next = new Set(stoppingSessionIds.value)
    next.delete(sessionId)
    stoppingSessionIds.value = next
  }
}

function onMessageTrace(messageId: string) {
  traceMessageId.value = messageId
}

function onMessageTapeInspector(messageId: string) {
  sidepanelStore.openTapeInspector(props.sessionId, { messageId })
}

onMounted(() => {
  startChatPageEventBridge()
  // 初始化滚动状态
  const el = scrollContainer.value
  if (el) {
    syncMessageViewportMetrics(el)
    chatScrollController.notifyViewportScroll()
  }
  connectChatGeometryObserver()
  void nextTick(async () => {
    recordChatSessionPerformance('input-ready', props.sessionId, chatScrollSessionEpoch)
    await playChatInputHeroFlight(resolveChatInputBoxElement())
  })
})

onBeforeUnmount(() => {
  disposeComposerSubmit()
})

onUnmounted(() => {
  deactivateSessionRestore()
  cacheCurrentMessageMeasurements()
  cleanupVoiceInput()
  stopChatPageEventBridge()
  disposeChatSearch()
  cancelPendingMessageJumps()
  chatScrollController.dispose()
  viewportResizeObserver?.disconnect()
  viewportResizeObserver = null
  if (scrollReadFrame !== null) {
    window.cancelAnimationFrame(scrollReadFrame)
    scrollReadFrame = null
  }
  listGestures.reset()
  virtualization.cancelPendingMeasureFlush()
  pendingInputStore.clear()
})
</script>

<style>
.chat-viewport-region {
  --chat-scrollbar-width: 8px;
  grid-template: minmax(0, 1fr) / minmax(0, 1fr) auto var(--chat-scrollbar-width);
}

.message-list-container::-webkit-scrollbar {
  width: var(--chat-scrollbar-width);
}

.message-list-container {
  scrollbar-gutter: stable both-edges;
  /* Avoid will-change: scroll-position — it promotes a huge layer and hurts
     scroll performance with windowed message rows. */
  overscroll-behavior: contain;
  overflow-anchor: none;
  scroll-behavior: auto;
}

.message-highlight {
  border-radius: 0.5rem;
  background: color-mix(in srgb, var(--primary) 14%, transparent);
  box-shadow: 0 0 0 1px color-mix(in srgb, var(--primary) 20%, transparent);
  transition:
    background-color 180ms ease,
    box-shadow 180ms ease;
}

.chat-search-highlight {
  border-radius: 0.32rem;
  background: color-mix(in srgb, var(--primary) 12%, transparent);
  color: inherit;
  padding: 0 0.08rem;
}

.chat-search-highlight--active {
  background: color-mix(in srgb, var(--primary) 22%, transparent);
  box-shadow: 0 0 0 1px color-mix(in srgb, var(--primary) 18%, transparent);
}
</style>
