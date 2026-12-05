<template>
  <!-- The bar comes first in DOM (flex-col-reverse keeps it visually below the
       panel) so Tab moves forward from a chip into the panel it just opened. -->
  <div class="flex w-full flex-col-reverse items-center gap-2" data-testid="agent-interaction-dock">
    <div
      v-if="hasDockChips"
      class="pointer-events-auto flex h-10 w-full max-w-2xl shrink-0 items-center gap-1.5 rounded-xl border border-border bg-card px-2 shadow-[var(--dc-panel-shadow)]"
      data-testid="agent-interaction-dock-bar"
    >
      <button
        v-if="questionChipVisible"
        ref="questionChipRef"
        type="button"
        class="interaction-dock-chip"
        aria-expanded="false"
        aria-controls="agent-interaction-dock-panel"
        data-testid="agent-interaction-dock-question-chip"
        @click="expandQuestion"
      >
        <span class="flex h-5 w-5 shrink-0 items-center justify-center">
          <Icon
            icon="lucide:chevron-right"
            class="interaction-dock-chip__caret h-3.5 w-3.5"
            aria-hidden="true"
          />
        </span>
        <span class="flex h-5 w-5 shrink-0 items-center justify-center text-primary">
          <Icon :icon="questionChipIcon" class="h-3.5 w-3.5" aria-hidden="true" />
        </span>
        <span class="truncate text-xs font-medium">{{ questionChipText }}</span>
      </button>
    </div>

    <Transition name="interaction-dock-panel">
      <div
        v-if="questionExpanded"
        id="agent-interaction-dock-panel"
        class="interaction-dock-panel pointer-events-auto w-full max-w-2xl overflow-hidden rounded-xl border border-border bg-card text-card-foreground shadow-[var(--dc-panel-shadow)]"
        data-testid="agent-interaction-dock-panel"
      >
        <!-- Header mirrors the chip slot grid (chevron slot, icon slot, label) so
             collapsing swaps the panel for a chip in the same columns. -->
        <div class="flex items-center gap-1.5 px-2 pb-1 pt-2">
          <button
            ref="panelHeaderRef"
            type="button"
            class="interaction-dock-chip min-w-0 flex-1"
            aria-expanded="true"
            aria-controls="agent-interaction-dock-panel"
            data-testid="agent-interaction-dock-panel-header"
            @click="collapseExpandedPanel"
          >
            <span class="flex h-5 w-5 shrink-0 items-center justify-center">
              <Icon
                icon="lucide:chevron-right"
                class="interaction-dock-chip__caret h-3.5 w-3.5 rotate-90"
                aria-hidden="true"
              />
            </span>
            <span class="flex h-5 w-5 shrink-0 items-center justify-center text-primary">
              <Icon :icon="questionChipIcon" class="h-3.5 w-3.5" aria-hidden="true" />
            </span>
            <span class="truncate text-xs font-medium">{{ questionChipText }}</span>
          </button>
        </div>

        <div class="interaction-dock-panel__body dc-overscroll-contain border-t border-border/60">
          <AcpElicitationForm
            v-if="elicitation"
            :key="elicitation.requestId"
            :request="elicitation"
          />
          <ChatToolInteractionOverlay
            v-else-if="interaction"
            :embedded="true"
            :interaction="interaction"
            :processing="processing"
            @respond="emit('respond', $event)"
          />
        </div>
      </div>
    </Transition>
  </div>
</template>

<script setup lang="ts">
import type { AcpElicitationView } from '@shared/types/acp-elicitation'
import AcpElicitationForm from '@/components/acp/AcpElicitationForm.vue'
import { computed, nextTick, ref, watch } from 'vue'
import { Icon } from '@iconify/vue'
import { useI18n } from 'vue-i18n'
import type { ToolInteractionResponse } from '@shared/types/agent-interface'
import type { DisplayAssistantMessageBlock } from '@/features/chat-page/model/displayMessage'
import ChatToolInteractionOverlay from '@/components/chat/ChatToolInteractionOverlay.vue'

type PendingInteractionView = {
  sessionId: string
  messageId: string
  toolCallId: string
  actionType: 'question_request' | 'tool_call_permission'
  toolName: string
  toolArgs: string
  block: DisplayAssistantMessageBlock
}

const props = defineProps<{
  interaction: PendingInteractionView | null
  processing?: boolean
  elicitation?: AcpElicitationView | null
}>()

const emit = defineEmits<{
  respond: [response: ToolInteractionResponse]
}>()

const { t } = useI18n()

const hasQuestion = computed(() => Boolean(props.interaction || props.elicitation))

// Question expansion is transient per interaction, so it lives here instead of
// a persisted store: every new interaction re-derives its default state below.
const questionExpanded = ref(false)

const questionChipVisible = computed(() => hasQuestion.value && !questionExpanded.value)
const hasDockChips = computed(() => questionChipVisible.value)

const interactionKey = computed(() =>
  props.elicitation
    ? props.elicitation.requestId
    : props.interaction
      ? `${props.interaction.sessionId}:${props.interaction.messageId}:${props.interaction.toolCallId}`
      : null
)

// A pending question blocks the turn until the user responds, so it always
// opens expanded by default.
watch(
  interactionKey,
  (key) => {
    questionExpanded.value = Boolean(key)
  },
  { immediate: true }
)

// Expanding/collapsing unmounts the previously focused control, so move focus
// to its replacement explicitly instead of letting it fall to the document.
const panelHeaderRef = ref<HTMLButtonElement | null>(null)
const questionChipRef = ref<HTMLButtonElement | null>(null)

const focusSoon = (target: () => HTMLButtonElement | null) => {
  void nextTick(() => target()?.focus())
}

const expandQuestion = () => {
  questionExpanded.value = true
  focusSoon(() => panelHeaderRef.value)
}

const collapseExpandedPanel = () => {
  questionExpanded.value = false
  focusSoon(() => questionChipRef.value)
}

const isQuestion = computed(
  () => Boolean(props.elicitation) || props.interaction?.actionType === 'question_request'
)

const questionChipIcon = computed(() =>
  isQuestion.value ? 'lucide:message-circle-question' : 'lucide:shield'
)

const questionChipText = computed(() => {
  if (props.elicitation)
    return t('chat.acpExtensions.inputTitle', { agent: props.elicitation.agentName })
  if (!props.interaction) return ''
  if (!isQuestion.value) {
    return t('components.messageBlockPermissionRequest.title')
  }
  const raw = props.interaction.block.extra?.questionHeader
  if (typeof raw === 'string' && raw.trim()) {
    return raw.includes('.') ? t(raw) : raw
  }
  return t('components.messageBlockQuestionRequest.title')
})
</script>

<style scoped>
.interaction-dock-chip {
  display: inline-flex;
  align-items: center;
  gap: 0.375rem;
  height: 1.75rem;
  min-width: 0;
  padding: 0 0.625rem;
  border-radius: var(--radius-md);
  color: var(--card-foreground);
  transition:
    background-color var(--dc-motion-fast) var(--dc-ease-out-soft),
    transform var(--dc-motion-fast) var(--dc-ease-out-soft);
}

.interaction-dock-chip:hover {
  background: var(--accent);
}

.interaction-dock-chip:active {
  transform: translateY(1px);
}

.interaction-dock-chip:focus-visible {
  outline: 2px solid var(--ring);
  outline-offset: 2px;
}

.interaction-dock-chip__caret {
  color: var(--muted-foreground);
  transition: transform var(--dc-motion-fast) var(--dc-ease-out-soft);
}

/* Keep the collapse button in reach while long request arguments scroll. */
.interaction-dock-panel__body {
  max-height: min(60vh, calc(100vh - 14rem));
  overflow-x: hidden;
  overflow-y: auto;
  overscroll-behavior: contain;
}

.interaction-dock-panel-enter-active,
.interaction-dock-panel-leave-active {
  transition:
    opacity var(--dc-motion-fast) var(--dc-ease-out-soft),
    transform var(--dc-motion-default) var(--dc-ease-out-express);
}

.interaction-dock-panel-enter-from,
.interaction-dock-panel-leave-to {
  opacity: 0;
  transform: translateY(6px);
}

@media (prefers-reduced-motion: reduce) {
  .interaction-dock-panel-enter-active,
  .interaction-dock-panel-leave-active {
    transition: none;
  }
}
</style>
