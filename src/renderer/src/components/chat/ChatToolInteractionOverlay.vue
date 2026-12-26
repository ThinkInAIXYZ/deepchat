<template>
  <div
    ref="interactionRegion"
    role="region"
    tabindex="-1"
    :aria-label="headerText"
    :aria-describedby="questionId"
    :class="[
      'relative flex min-h-0 w-full flex-col overflow-hidden text-foreground',
      props.embedded
        ? 'px-2 pb-3 pt-2'
        : [
            'max-w-2xl rounded-xl border border-border bg-card p-4 shadow-[var(--dc-panel-shadow)]',
            isPermission ? 'max-h-[min(70vh,calc(100vh-12rem))]' : ''
          ]
    ]"
  >
    <div v-if="!props.embedded" class="mb-3 flex items-center gap-2 text-xs text-muted-foreground">
      <Icon :icon="headerIcon" class="h-4 w-4" />
      <span>{{ headerText }}</span>
    </div>

    <div
      :class="[
        props.embedded ? 'ps-2.5 pe-2.5 sm:ps-9' : '',
        !props.embedded && isPermission ? 'flex min-h-0 flex-1 flex-col' : ''
      ]"
    >
      <p
        v-if="!nativeQuestions.length"
        :id="questionId"
        class="text-sm whitespace-pre-wrap break-words"
      >
        {{ bodyText }}
      </p>

      <div
        v-if="isSkillDraft && skillDraftPreview"
        class="mt-3 rounded-md border bg-background p-3"
      >
        <div class="text-[11px] uppercase tracking-wide text-muted-foreground">
          {{ t('chat.skillDraft.previewTitle') }}
        </div>
        <pre
          class="dc-overscroll-contain mt-2 max-h-64 overflow-auto whitespace-pre-wrap break-words text-xs leading-5"
          >{{ skillDraftPreview }}</pre
        >
      </div>

      <div
        v-if="isPermission"
        data-testid="tool-interaction-scroll-region"
        :class="[
          'mt-3 space-y-2',
          props.embedded
            ? ''
            : 'dc-overscroll-contain min-h-0 flex-1 overflow-y-auto overscroll-contain pr-1'
        ]"
      >
        <div class="rounded-md border bg-muted px-3 py-2">
          <div class="text-xs text-muted-foreground">{{ t('toolCall.functionName') }}</div>
          <div class="text-xs font-medium break-all">{{ interaction.toolName || '-' }}</div>
        </div>
        <div v-if="formattedToolArgs" class="rounded-md border bg-card px-3 py-2">
          <div class="text-xs text-muted-foreground">{{ t('toolCall.params') }}</div>
          <pre class="mt-1 text-xs leading-5 whitespace-pre-wrap break-words">{{
            formattedToolArgs
          }}</pre>
        </div>
      </div>

      <DimQuestionBatch
        v-if="isQuestion && nativeQuestions.length"
        :id="questionId"
        :key="interaction.toolCallId"
        :questions="nativeQuestions"
        :processing="processing"
        @answer="
          (answers) =>
            emit('respond', {
              kind: 'question_option',
              optionLabel: answers
                .map((answer) => [...answer.selected, answer.custom].filter(Boolean).join(', '))
                .join('\n'),
              answers
            })
        "
      />
      <div v-else-if="isQuestion" class="mt-4">
        <DcCheckboxGroup
          v-if="isMultiple"
          v-model="multiSelected"
          :options="choiceOptions"
          :aria-labelledby="questionId"
          :disabled="processing"
        />
        <DcRadioGroup
          v-else
          v-model="singleSelected"
          :options="choiceOptions"
          :aria-labelledby="questionId"
          :disabled="processing"
        />

        <div v-if="allowOther" class="mt-3 flex items-center gap-2">
          <input
            v-model="customAnswer"
            type="text"
            :disabled="processing"
            :placeholder="t('components.messageBlockQuestionRequest.customPlaceholder')"
            :aria-label="t('components.messageBlockQuestionRequest.customPlaceholder')"
            class="h-8 min-w-0 flex-1 rounded-md border border-input bg-background px-2.5 text-xs outline-none transition-colors placeholder:text-muted-foreground focus-visible:border-ring focus-visible:ring-1 focus-visible:ring-ring/50 disabled:cursor-not-allowed disabled:opacity-50"
            @keydown.enter="onCustomEnter"
          />
          <DcButton
            :disabled="processing || !customAnswer.trim()"
            variant="outline"
            size="sm"
            class="h-8 shrink-0 px-3 text-xs"
            @click="onCustomSubmit"
          >
            {{ t('components.messageBlockQuestionRequest.send') }}
          </DcButton>
        </div>

        <div v-if="choiceOptions.length" class="mt-3 flex items-center gap-2">
          <DcButton
            :disabled="processing || (isMultiple ? multiSelected.length === 0 : !singleSelected)"
            size="sm"
            class="h-8 px-4 text-xs"
            @click="isMultiple ? onMultiConfirm() : onSingleConfirm()"
          >
            {{ t('common.confirm') }}
          </DcButton>
        </div>
      </div>

      <div v-else data-testid="tool-interaction-actions" class="mt-4 flex shrink-0 flex-wrap gap-2">
        <DcButton
          :disabled="processing"
          variant="outline"
          size="sm"
          class="h-8 flex-1 text-xs"
          @click="onPermission(false)"
        >
          {{ t('components.messageBlockPermissionRequest.deny') }}
        </DcButton>
        <DcButton
          :disabled="processing"
          size="sm"
          class="h-8 flex-1 text-xs"
          @click="onPermission(true)"
        >
          {{
            canRememberCommand
              ? t('components.messageBlockPermissionRequest.allowOnce')
              : t('components.messageBlockPermissionRequest.allow')
          }}
        </DcButton>
        <DcButton
          v-if="canRememberCommand"
          :disabled="processing"
          variant="outline"
          size="sm"
          class="h-8 flex-1 text-xs"
          :tooltip="t('components.messageBlockPermissionRequest.allowForSessionTooltip')"
          @click="emit('respond', { kind: 'permission', granted: true, remember: true })"
        >
          {{ t('components.messageBlockPermissionRequest.allowForSession') }}
        </DcButton>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, nextTick, onMounted, ref, useId, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { DcButton } from '@dc-ui/components/button'
import { DcCheckboxGroup, DcRadioGroup } from '@dc-ui/components/choice-group'
import type { DcChoiceOption } from '@dc-ui/components/choice-group'
import { Icon } from '@iconify/vue'
import type { ToolInteractionResponse } from '@shared/types/agent-interface'
import type { DisplayAssistantMessageBlock } from '@/features/chat-page/model/displayMessage'
import { dimQuestions } from '@shared/dimQuestions'
import DimQuestionBatch from './DimQuestionBatch.vue'

type PendingInteractionView = {
  messageId: string
  toolCallId: string
  actionType: 'question_request' | 'tool_call_permission'
  toolName: string
  toolArgs: string
  block: DisplayAssistantMessageBlock
}

const props = defineProps<{
  interaction: PendingInteractionView
  processing?: boolean
  embedded?: boolean
}>()

const emit = defineEmits<{
  respond: [response: ToolInteractionResponse]
}>()

const { t } = useI18n()
const questionId = useId()
const interactionRegion = ref<HTMLElement | null>(null)
const focusInteraction = () => void nextTick(() => interactionRegion.value?.focus())
onMounted(focusInteraction)

const isQuestion = computed(() => props.interaction.actionType === 'question_request')
const nativeQuestions = computed(() => {
  try {
    return dimQuestions(JSON.parse(String(props.interaction.block.extra?.dimQuestions ?? '[]')))
  } catch {
    return []
  }
})
const isPermission = computed(() => props.interaction.actionType === 'tool_call_permission')
const canRememberCommand = computed(
  () =>
    isPermission.value &&
    props.interaction.toolName === 'exec' &&
    !!props.interaction.block.extra?.dimCommandShell
)
const isSkillDraft = computed(() => props.interaction.block.extra?.skillDraftAction === 'confirm')

const translateMaybeKey = (value: string, params?: Record<string, unknown>) => {
  return value.includes('.') ? t(value, params ?? {}) : value
}

const headerIcon = computed(() =>
  isQuestion.value ? 'lucide:message-circle-question' : 'lucide:shield'
)
const headerText = computed(() => {
  if (isQuestion.value) {
    const raw = props.interaction.block.extra?.questionHeader
    if (typeof raw === 'string' && raw.trim()) {
      return translateMaybeKey(raw)
    }
    return t('components.messageBlockQuestionRequest.title')
  }

  return t('components.messageBlockPermissionRequest.title')
})

const skillDraftName = computed(() => {
  const raw = props.interaction.block.extra?.skillDraftName
  return typeof raw === 'string' ? raw : ''
})

const skillDraftPreview = computed(() => {
  const raw = props.interaction.block.extra?.skillDraftPreview
  return typeof raw === 'string' ? raw : ''
})

const questionText = computed(() => {
  const raw = props.interaction.block.extra?.questionText
  if (typeof raw === 'string' && raw.trim()) {
    return translateMaybeKey(raw, { name: skillDraftName.value })
  }
  return props.interaction.block.content || ''
})

type QuestionOptionView = { label: string; rawLabel: string; description?: string }

const parseQuestionOption = (value: unknown): QuestionOptionView | null => {
  if (!value || typeof value !== 'object') return null
  const candidate = value as { label?: unknown; description?: unknown }
  if (typeof candidate.label !== 'string') return null
  const label = candidate.label.trim()
  if (!label) return null
  const translatedLabel = translateMaybeKey(label)
  if (typeof candidate.description === 'string' && candidate.description.trim()) {
    return {
      label: translatedLabel,
      rawLabel: label,
      description: translateMaybeKey(candidate.description.trim())
    }
  }
  return { label: translatedLabel, rawLabel: label }
}

const parseQuestionOptionsPayload = (raw: unknown): unknown[] => {
  if (Array.isArray(raw)) {
    return raw
  }
  if (typeof raw === 'string' && raw.trim()) {
    try {
      const parsed = JSON.parse(raw) as unknown
      return Array.isArray(parsed) ? parsed : []
    } catch (error) {
      console.error('[ChatToolInteractionOverlay] parse question options failed:', error)
    }
  }
  return []
}

const questionOptions = computed(() =>
  parseQuestionOptionsPayload(props.interaction.block.extra?.questionOptions)
    .map((item) => parseQuestionOption(item))
    .filter((item): item is QuestionOptionView => Boolean(item))
)

const allowOther = computed(() => props.interaction.block.extra?.questionCustom !== false)

const isMultiple = computed(() => props.interaction.block.extra?.questionMultiple === true)

const choiceOptions = computed<DcChoiceOption[]>(() =>
  questionOptions.value.map((option) => ({
    value: option.rawLabel,
    label: option.label,
    description: option.description
  }))
)

const singleSelected = ref<string | null>(null)
const multiSelected = ref<string[]>([])
const customAnswer = ref('')

watch(
  () => props.interaction.toolCallId,
  () => {
    singleSelected.value = null
    multiSelected.value = []
    customAnswer.value = ''
    focusInteraction()
  }
)

const onSingleConfirm = () => {
  if (props.processing) return
  const option = questionOptions.value.find((entry) => entry.rawLabel === singleSelected.value)
  if (!option) return
  emit('respond', {
    kind: 'question_option',
    optionLabel: isSkillDraft.value ? option.rawLabel : option.label
  })
}

const onMultiConfirm = () => {
  const labels = questionOptions.value
    .filter((option) => multiSelected.value.includes(option.rawLabel))
    .map((option) => option.label)
  if (labels.length === 0) return
  emit('respond', { kind: 'question_option', optionLabel: labels.join(', ') })
}

const parsedPermissionRequest = computed(() => {
  const raw = props.interaction.block.extra?.permissionRequest
  if (typeof raw !== 'string' || !raw.trim()) {
    return null
  }
  try {
    return JSON.parse(raw) as {
      toolName?: string
      serverName?: string
      command?: string
      permissionType?: 'read' | 'write' | 'all' | 'command'
    }
  } catch (error) {
    console.error('[ChatToolInteractionOverlay] parse permission request failed:', error)
    return null
  }
})

const permissionText = computed(() => {
  const content = props.interaction.block.content || ''
  if (!content.startsWith('components.messageBlockPermissionRequest.description.')) {
    return content
  }

  const permissionType = parsedPermissionRequest.value?.permissionType || 'write'
  const command = parsedPermissionRequest.value?.command || ''
  const toolName = parsedPermissionRequest.value?.toolName || props.interaction.toolName || ''
  const serverName = parsedPermissionRequest.value?.serverName || ''

  if (permissionType === 'command') {
    return t('components.messageBlockPermissionRequest.description.command', { command })
  }

  return t(content, { toolName, serverName })
})

const bodyText = computed(() => (isQuestion.value ? questionText.value : permissionText.value))

const formattedToolArgs = computed(() => {
  const raw = props.interaction.toolArgs || ''
  if (!raw.trim()) return ''
  try {
    return JSON.stringify(JSON.parse(raw) as unknown, null, 2)
  } catch {
    return raw
  }
})

const onPermission = (granted: boolean) => {
  emit('respond', { kind: 'permission', granted })
}

const onCustomSubmit = () => {
  const answer = customAnswer.value.trim()
  if (!answer || props.processing) return
  emit('respond', { kind: 'question_custom', answerText: answer })
}

const onCustomEnter = (event: KeyboardEvent) => {
  if (event.isComposing || event.keyCode === 229) return
  event.preventDefault()
  onCustomSubmit()
}
</script>
