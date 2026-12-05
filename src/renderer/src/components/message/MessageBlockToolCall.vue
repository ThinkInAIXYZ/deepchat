<template>
  <div class="flex min-w-0 flex-col w-full">
    <LiveDelegationToolCallCard
      v-if="threadId && liveDelegationSpawn"
      :parent-session-id="threadId"
      :spawn="liveDelegationSpawn"
      :tool-status="block.status"
      :details-id="detailsId"
      :details-expanded="isExpanded"
      :read-only="readOnly"
      :permission-status="permissionStatus"
      @toggle-details="toggleExpanded"
    />
    <button
      v-else-if="renderMode !== 'app-only'"
      type="button"
      data-testid="tool-call-trigger"
      class="inline-flex w-fit max-w-full min-w-0 min-h-7 items-center gap-2 rounded-md border border-border bg-card px-2 py-1 text-start text-[0.8125rem] leading-5 text-card-foreground transition-colors duration-[var(--dc-motion-fast)] ease-[var(--dc-ease-out-soft)] select-none hover:bg-accent hover:text-accent-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-offset-2 motion-reduce:transition-none"
      :aria-expanded="isExpanded"
      :aria-controls="detailsId"
      @click="toggleExpanded"
    >
      <Icon
        :icon="
          statusVariant === 'error'
            ? 'lucide:circle-alert'
            : statusVariant === 'reviewing'
              ? 'lucide:shield'
              : tool.icon
        "
        :class="[
          'w-4 h-4 shrink-0',
          statusVariant === 'error' ? 'text-destructive' : 'text-muted-foreground'
        ]"
        aria-hidden="true"
      />
      <span class="tool-call-labels flex min-w-0 items-baseline gap-1.5">
        <span
          data-testid="tool-call-name"
          class="tool-call-name truncate"
          :title="functionLabel || t('toolCall.title')"
        >
          {{ functionLabel || t('toolCall.title') }}
        </span>
        <span
          v-if="summaryText"
          data-testid="tool-call-summary"
          class="tool-call-summary"
          :title="summaryText"
        >
          {{ summaryText }}
        </span>
      </span>
      <span
        v-if="statusVariant === 'running' || statusVariant === 'reviewing'"
        data-testid="tool-call-status"
        class="max-w-[45%] shrink-0 truncate text-xs text-muted-foreground"
        :class="{
          'text-[color:var(--dc-notification-warning-text)]': statusVariant === 'reviewing'
        }"
      >
        {{ t(statusVariant === 'running' ? 'toolCall.response' : 'toolCall.permission') }}
      </span>
      <span
        v-else-if="statusVariant === 'success' && !permissionStatus"
        class="shrink-0 text-xs text-muted-foreground"
      >
        {{ t('toolCall.end') }}
      </span>
      <span
        v-else-if="statusVariant === 'error' && permissionStatus !== 'denied'"
        class="shrink-0 text-xs text-destructive"
      >
        {{ t('toolCall.failed') }}
      </span>
      <span
        v-if="permissionStatus"
        data-testid="tool-call-permission-badge"
        :data-permission-status="permissionStatus"
        :class="[
          'shrink-0 text-xs',
          permissionStatus === 'granted'
            ? 'text-[color:var(--dc-notification-success-text)]'
            : 'text-destructive'
        ]"
      >
        {{
          permissionStatus === 'granted' ? t('toolCall.badge.allowed') : t('toolCall.badge.denied')
        }}
      </span>
      <span
        v-if="imagePreviews?.length"
        data-testid="tool-call-image-badge"
        class="inline-flex shrink-0 items-center gap-1 text-xs text-muted-foreground"
        :title="t('toolCall.imagePreviewCount', { count: imagePreviews.length })"
      >
        <Icon icon="lucide:image" class="h-3 w-3" />
        {{ imagePreviews.length }}
      </span>
      <Icon
        icon="lucide:chevron-right"
        class="h-3.5 w-3.5 shrink-0 text-muted-foreground transition-transform duration-[var(--dc-motion-fast)] ease-[var(--dc-ease-out-soft)] motion-reduce:transition-none"
        :class="isExpanded ? 'rotate-90' : 'rotate-0'"
        aria-hidden="true"
      />
    </button>

    <div
      v-if="renderMode !== 'app-only'"
      class="grid w-full overflow-clip transition-[grid-template-rows,opacity,margin-top,margin-bottom] duration-[var(--dc-motion-default)] ease-[var(--dc-ease-out-express)] motion-reduce:transition-none"
      :class="
        isExpanded
          ? 'mt-1 mb-2 grid-rows-[1fr] opacity-100'
          : 'mt-0 mb-0 grid-rows-[0fr] opacity-0 pointer-events-none'
      "
      :aria-hidden="!isExpanded"
      :inert="isExpanded ? undefined : true"
    >
      <div class="min-h-0 overflow-clip">
        <div
          v-if="shouldRenderDetails"
          :id="detailsId"
          :data-testid="isExpanded ? 'tool-call-details' : undefined"
          class="w-full min-w-0 rounded-md border border-border bg-card p-2.5 text-card-foreground"
        >
          <div v-if="details.kind === 'subagent'" class="flex flex-col gap-1.5">
            <button
              v-for="task in details.tasks"
              :key="task.normalizedId"
              data-testid="subagent-task-trigger"
              type="button"
              :disabled="!task.sessionId"
              :class="[
                'inline-flex w-full min-w-0 min-h-7 items-center gap-2 rounded-sm py-1 text-left text-xs leading-5 transition-colors duration-[var(--dc-motion-fast)] ease-[var(--dc-ease-out-soft)] overflow-hidden focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring',
                task.sessionId ? 'hover:bg-accent/40' : 'cursor-default opacity-70'
              ]"
              @click.stop="task.sessionId && void chatSessionStore.selectSession(task.sessionId)"
            >
              <Icon
                icon="lucide:git-fork"
                class="h-3.5 w-3.5 shrink-0 text-muted-foreground"
                aria-hidden="true"
              />
              <span :class="getSubagentStatusClass(task.status)" class="shrink-0 text-xs">
                {{ getSubagentStatusLabel(task.status, t) }}
              </span>
              <span
                class="min-w-0 max-w-[35%] truncate text-foreground/80"
                :title="task.targetAgentName"
              >
                {{ task.targetAgentName }}
              </span>
              <span class="text-muted-foreground">·</span>
              <span class="min-w-0 flex-1 truncate text-muted-foreground">
                {{ task.title || task.label }}
              </span>
              <Icon
                v-if="task.sessionId"
                icon="lucide:chevron-right"
                class="h-3.5 w-3.5 shrink-0 text-muted-foreground"
              />
            </button>
          </div>

          <div v-else-if="details.kind === 'plan'" data-testid="tool-call-plan" class="space-y-2">
            <div class="flex items-center gap-2 text-xs text-muted-foreground">
              <span class="font-medium">{{ t('chat.workspace.plan.section') }}</span>
              <span>
                {{
                  t('chat.workspace.plan.completedCount', {
                    completed: details.completed,
                    total: details.plan.length
                  })
                }}
              </span>
            </div>
            <p
              v-if="details.explanation"
              class="whitespace-pre-wrap break-words text-xs leading-5 text-muted-foreground"
            >
              {{ details.explanation }}
            </p>
            <ul v-if="details.plan.length" class="space-y-1">
              <li
                v-for="(entry, index) in details.plan"
                :key="index"
                class="flex items-start gap-1.5 py-1 text-[13px] leading-5 text-foreground"
                :aria-label="entryAriaLabel(t, entry)"
              >
                <span
                  class="flex h-5 w-5 shrink-0 items-center justify-center rounded-full border"
                  :class="stepPresentation[entry.status].badgeClass"
                >
                  <Icon
                    :icon="stepPresentation[entry.status].icon"
                    class="h-3 w-3 shrink-0"
                    :class="stepPresentation[entry.status].iconClass"
                    aria-hidden="true"
                  />
                </span>
                <span class="min-w-0 flex-1 whitespace-pre-wrap break-words">{{ entry.step }}</span>
              </li>
            </ul>
            <p v-else class="text-xs text-muted-foreground">{{ t('chat.workspace.plan.empty') }}</p>
          </div>

          <div v-else class="flex min-w-0 flex-col gap-3">
            <div
              v-if="details.title"
              data-testid="tool-call-expanded-title"
              class="truncate text-xs font-mono text-muted-foreground"
              :title="details.title"
            >
              {{ details.title }}
            </div>

            <div v-if="details.params.trim()" class="space-y-2 flex-1 min-w-0">
              <div class="flex items-center justify-between gap-2">
                <h5 class="text-xs font-medium text-muted-foreground">
                  {{ t('toolCall.params') }}
                </h5>
                <DcCopyButton
                  size="xs"
                  variant="ghost"
                  class="text-muted-foreground transition-colors duration-[var(--dc-motion-fast)] ease-[var(--dc-ease-out-soft)] hover:text-foreground"
                  :copy-text="details.params"
                  :label="t('common.copy')"
                  @click.stop
                />
              </div>
              <div
                data-testid="tool-call-params"
                class="rounded-md bg-muted/50 font-mono text-xs p-2 whitespace-pre-wrap break-words min-h-0 max-h-20 overflow-auto"
              >
                {{ details.params }}
              </div>
            </div>

            <div
              v-if="details.response.trim()"
              :class="
                diffData
                  ? 'flex-1 min-w-0 grid grid-rows-[auto_minmax(0,1fr)_auto] gap-2 min-h-72 max-h-72'
                  : 'space-y-2 flex-1 min-w-0'
              "
            >
              <div class="flex items-center justify-between gap-2">
                <h5 class="text-xs font-medium text-muted-foreground">
                  {{ tool.terminal ? t('toolCall.terminalOutput') : t('toolCall.responseData') }}
                </h5>
                <DcCopyButton
                  size="xs"
                  variant="ghost"
                  class="text-muted-foreground transition-colors duration-[var(--dc-motion-fast)] ease-[var(--dc-ease-out-soft)] hover:text-foreground"
                  :copy-text="details.response"
                  :label="t('common.copy')"
                  @click.stop
                />
              </div>
              <template v-if="diffData">
                <div class="markstream-vue min-h-0 overflow-auto">
                  <CodeBlockNode
                    :node="{
                      type: 'code_block',
                      language: diffLanguage,
                      code: diffData.updatedCode,
                      raw: diffData.updatedCode,
                      diff: true,
                      originalCode: diffData.originalCode,
                      updatedCode: diffData.updatedCode
                    }"
                    :is-dark="themeStore.isDark"
                    :loading="false"
                    :stream="false"
                    :show-header="false"
                    class="rounded-md bg-muted/50 text-xs p-2 h-full min-h-0"
                  />
                </div>
                <div
                  v-if="diffData.replacements !== undefined"
                  class="text-xs text-muted-foreground"
                >
                  {{ t('toolCall.replacementsCount', { count: diffData.replacements }) }}
                </div>
              </template>
              <pre
                v-else
                class="rounded-md bg-muted/50 text-xs p-2 whitespace-pre-wrap break-words max-h-64 overflow-auto"
                >{{ details.response }}</pre
              >
            </div>

            <MessageBlockToolCallImagePreview
              v-if="imagePreviews?.length"
              :previews="imagePreviews"
            />
          </div>
        </div>
      </div>
    </div>

    <McpAppView
      v-if="renderMode !== 'tool-only' && block.tool_call?.mcpResult?.app && appIdentity"
      :descriptor="block.tool_call.mcpResult.app"
      :result="block.tool_call.mcpResult"
      v-bind="appIdentity"
      :tool-input="toolInput"
    />
    <HtmlRenderView
      v-else-if="
        renderMode !== 'tool-only' &&
        block.tool_call?.htmlRender &&
        block.status === 'success' &&
        appIdentity
      "
      v-bind="appIdentity"
      :title="block.tool_call.htmlRender.title"
      :height="block.tool_call.htmlRender.height"
      :panel-id="block.tool_call.htmlRender.panelId"
    />
  </div>
</template>

<script setup lang="ts">
import { Icon } from '@iconify/vue'
import { useI18n } from 'vue-i18n'
import { useChatSessionStore } from '@/features/chat-session/store'
import { useThemeStore } from '@/stores/theme'
import { computed, ref, useId, watch, watchEffect } from 'vue'
import { summarizeToolCallPreview } from '@shared/lib/toolCallSummary'
import {
  LEGACY_UPDATE_PLAN_TOOL_NAME,
  normalizeLegacyPlanEntries,
  entryAriaLabel,
  stepPresentation
} from '@/lib/legacyAgentPlan'
import type { DisplayAssistantMessageBlock } from '@/features/chat-page/model/displayMessage'
import { parseLiveDelegationSpawnBlock } from '@/lib/liveDelegationToolCall'
import LiveDelegationToolCallCard from './LiveDelegationToolCallCard.vue'
import { HTML_RENDER_SECTION_TOOL_NAME, HTML_RENDER_TOOL_NAME } from '@shared/agentHtmlRenderTool'
import { CodeBlockNode } from 'markstream-vue'
import { DcCopyButton } from '@dc-ui/components'
import MessageBlockToolCallImagePreview from './MessageBlockToolCallImagePreview.vue'
import { getMarkstreamLanguageFromFilename } from '@/lib/markstreamLanguage'
import {
  HtmlRenderView,
  McpAppView,
  coerceNumericParam,
  getSubagentStatusClass,
  getSubagentStatusLabel,
  describeTool,
  normalizeOptionalText,
  normalizeSubagentTasks,
  parseToolDiff,
  htmlRenderSummary,
  parseSubagentProgress,
  parseToolParams,
  subagentModeLabel
} from './toolCallPresentation'

defineOptions({ components: { HtmlRenderView, McpAppView } })

const { t } = useI18n()
const themeStore = useThemeStore()
const chatSessionStore = useChatSessionStore()

const props = defineProps<{
  block: DisplayAssistantMessageBlock
  messageId?: string
  threadId?: string
  readOnly?: boolean
  renderMode?: 'full' | 'tool-only' | 'app-only'
  permissionStatus?: 'granted' | 'denied'
  initiallyExpanded?: boolean
}>()

const emit = defineEmits<{
  'manual-toggle': [expanded: boolean]
}>()

type ExpansionSource = 'auto' | 'manual' | null

const isExpanded = ref(Boolean(props.initiallyExpanded))
const shouldRenderDetails = ref(false)
let expansionSource: ExpansionSource = props.initiallyExpanded ? 'manual' : null
let autoExpandDismissed = false
const detailsId = `tool-call-details-${useId()}`
const DETAILS_UNMOUNT_DELAY_MS = 240

const liveDelegationSpawn = computed(() => {
  const parsed = parseLiveDelegationSpawnBlock(props.block)
  if (parsed?.delegation && parsed.delegation.parentSessionId !== props.threadId) return null
  return parsed
})

const statusVariant = computed(() => {
  if (props.block.status === 'error') return 'error'
  if (props.block.status === 'success') return 'success'
  if (props.block.extra?.autoApproveReviewStatus === 'reviewing') return 'reviewing'
  if (props.block.status === 'loading') return 'running'
  return 'neutral'
})

const functionLabel = computed(() => {
  const toolCall = props.block.tool_call
  if (toolCall?.name?.startsWith('deepchat_mcp_') && props.block.extra?.toolName)
    return props.block.extra.toolName
  return toolCall?.name ?? ''
})

const imagePreviews = computed(() =>
  props.block.tool_call?.imagePreviews?.filter(
    (preview) =>
      typeof preview.data === 'string' &&
      preview.data.trim().length > 0 &&
      typeof preview.mimeType === 'string' &&
      preview.mimeType.trim().length > 0
  )
)

const toolInput = computed(() => parseToolParams(props.block.tool_call?.params ?? '') ?? {})

const appIdentity = computed(() => {
  const conversationId = props.threadId?.trim()
  const messageId = props.messageId?.trim()
  const blockId = props.block.id?.trim() || props.block.tool_call?.id?.trim()
  return conversationId && messageId && blockId ? { conversationId, messageId, blockId } : null
})

const tool = computed(() => describeTool(props.block.tool_call?.name ?? ''))

const isUpdatePlan = computed(
  () => tool.value.name === LEGACY_UPDATE_PLAN_TOOL_NAME && props.block.extra?.toolSource !== 'mcp'
)

const subagentProgress = computed(
  () =>
    parseSubagentProgress(props.block.extra?.subagentProgress) ??
    parseSubagentProgress(props.block.extra?.subagentFinal)
)

const summaryText = computed(() => {
  if (isUpdatePlan.value) return ''
  const name = tool.value.name
  if (name === 'subagent_orchestrator') {
    const progress = subagentProgress.value
    if (progress) {
      return t('chat.toolCall.subagents.summary', {
        mode: subagentModeLabel(progress.mode, t),
        count: progress.tasks.length
      })
    }
  }

  const params = props.block.tool_call?.params ?? ''
  if (name === HTML_RENDER_TOOL_NAME || name === HTML_RENDER_SECTION_TOOL_NAME) {
    return htmlRenderSummary(params, props.block.status === 'loading')
  }
  return summarizeToolCallPreview(params, { toolName: functionLabel.value })
})

const details = computed(() => {
  if (tool.value.name === 'subagent_orchestrator') {
    return { kind: 'subagent' as const, tasks: normalizeSubagentTasks(subagentProgress.value, t) }
  }
  if (
    isUpdatePlan.value &&
    props.block.status === 'success' &&
    !props.block.extra?.needsUserAction
  ) {
    const args = toolInput.value
    if (Array.isArray(args.plan)) {
      const plan = normalizeLegacyPlanEntries(args.plan)
      if (plan.length === args.plan.length) {
        return {
          kind: 'plan' as const,
          plan,
          completed: plan.filter((entry) => entry.status === 'completed').length,
          explanation: normalizeOptionalText(args.explanation)
        }
      }
    }
  }
  const call = props.block.tool_call
  const toolName = functionLabel.value || t('toolCall.title')
  const server = call?.server_name?.trim().split('/').pop()
  const title = server && server !== toolName ? `${server}.${toolName}` : toolName
  return {
    kind: 'raw' as const,
    title: call ? title : '',
    params: call?.params ?? '',
    response: call?.response ?? ''
  }
})

const diffData = computed(() => parseToolDiff(props.block))
const diffLanguage = computed(() => {
  const path = toolInput.value.path
  return getMarkstreamLanguageFromFilename(typeof path === 'string' ? path : '')
})

const shouldAutoExpand = computed(() => {
  if (props.block.status !== 'loading') return false
  const { autoExpand } = tool.value
  if (autoExpand === 'always') return true
  if (autoExpand === 'never') return false
  const params = toolInput.value
  if (params.background === true) return true
  const timeoutMs = coerceNumericParam(params.timeoutMs)
  return timeoutMs !== null && timeoutMs >= 10000
})

const toggleExpanded = () => {
  if (isExpanded.value) {
    if (props.block.status === 'loading' && shouldAutoExpand.value) {
      autoExpandDismissed = true
    }
    isExpanded.value = false
    expansionSource = null
    emit('manual-toggle', false)
    return
  }

  isExpanded.value = true
  expansionSource = 'manual'
  emit('manual-toggle', true)
}

let previousIdentity: string | undefined
watchEffect(() => {
  const { tool_call: call, status } = props.block
  const identity = call?.id ?? `${call?.name ?? 'tool'}:${props.block.timestamp}`
  if (previousIdentity !== undefined && identity !== previousIdentity) {
    isExpanded.value = false
    expansionSource = null
    autoExpandDismissed = false
  }
  previousIdentity = identity

  if (status === 'loading' && shouldAutoExpand.value && !autoExpandDismissed && !expansionSource) {
    isExpanded.value = true
    expansionSource = 'auto'
  } else if (
    status === 'success' &&
    !props.block.extra?.needsUserAction &&
    expansionSource === 'auto'
  ) {
    isExpanded.value = false
    expansionSource = null
  }
  if (status !== 'loading' && expansionSource !== 'manual') autoExpandDismissed = false
})

watch(
  isExpanded,
  (expanded, _, onCleanup) => {
    if (expanded) {
      shouldRenderDetails.value = true
      return
    }

    if (!shouldRenderDetails.value) return

    const timeout = window.setTimeout(() => {
      if (!isExpanded.value) {
        shouldRenderDetails.value = false
      }
    }, DETAILS_UNMOUNT_DELAY_MS)
    onCleanup(() => window.clearTimeout(timeout))
  },
  { immediate: true }
)
</script>

<style scoped>
.tool-call-name {
  max-width: min(28ch, 100%);
  flex-shrink: 0;
}

.tool-call-summary {
  flex: 1 1 auto;
  min-width: 0;
  display: block;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

pre {
  font-family: var(--dc-code-font-family);
  font-size: 0.85em;
}
</style>
