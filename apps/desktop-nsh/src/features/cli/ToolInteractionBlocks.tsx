import { effect, Scroll, signal, Text, token, View } from 'nsh'
import {
  dimQuestions,
  staleDimInteractionMessages,
  type DimQuestion,
  type DimQuestionAnswer
} from '@shared/dimQuestions'
import type { ToolInteractionResponse } from '@shared/types/agent-interface'
import { coreStatus, createChatClient, createSessionClient } from '../../api'
import { Badge, Button, Checkbox, Icon, InlineError, Input, RadioGroup, tr } from '../../ui'

export function isStaleDimInteractionError(error: unknown): boolean {
  const message = error instanceof Error ? error.message : String(error ?? '')
  return Object.values(staleDimInteractionMessages).some(
    (stale) => message === stale || message.endsWith(stale) || message.includes(stale)
  )
}

export interface NormalizedQuestionOption {
  label: string
  rawLabel: string
  description?: string
}

interface AcpOption {
  optionId: string
  kind: string
  name: string
}

export function acpScopeLabel(kind?: string): string {
  switch (kind) {
    case 'allow_once':
      return tr('components.messageBlockPermissionRequest.allowOnce')
    case 'allow_always':
      return tr('components.messageBlockPermissionRequest.allowAlways')
    case 'reject_once':
      return tr('components.messageBlockPermissionRequest.denyOnce')
    case 'reject_always':
      return tr('components.messageBlockPermissionRequest.denyAlways')
    case 'cancelled':
      return tr('common.cancel')
    default:
      return ''
  }
}

function parseAcpOptions(raw: unknown): AcpOption[] {
  if (!Array.isArray(raw)) return []
  return raw.filter(
    (opt): opt is AcpOption =>
      typeof opt?.optionId === 'string' &&
      opt.optionId.trim().length > 0 &&
      raw.filter((other) => other?.optionId === opt.optionId).length === 1 &&
      ['allow_once', 'allow_always', 'reject_once', 'reject_always'].includes(opt.kind)
  )
}

export interface ToolInteractionBlockExtra {
  permissionResolution?: string
  actionType?: 'tool_call_permission' | 'question_request' | 'output_truncated'
  needsUserAction?: boolean
  interrupted?: boolean
  recoverable?: boolean
  interruptedReason?: string
  questionResolution?: string
  interactionStatus?: string
  unconfirmed?: boolean
  truncated?: boolean
  stopReason?: string
  canContinue?: boolean
  permissionRequestId?: string
  permissionRequestRaw?: string
  acpOptions?: AcpOption[]
  canRememberCommand?: boolean
  dimRequestId?: string
  dimQuestionsList?: DimQuestion[]
  questionHeader?: string
  questionText?: string
  questionOptionsList?: NormalizedQuestionOption[]
  questionMultiple?: boolean
  questionCustom?: boolean
  isSkillDraft?: boolean
  skillDraftPreview?: string
  answerText?: string
}

const INTERRUPTED_REASON_KEYS: Record<string, string> = {
  app_restarted_while_waiting_for_answer:
    'chat.interaction.reasons.app_restarted_while_waiting_for_answer',
  permission_interrupted: 'chat.interaction.reasons.permission_interrupted',
  turn_interrupted: 'chat.interaction.reasons.turn_interrupted'
}

export function formatInterruptedReason(reason?: string, kind?: 'question' | 'permission'): string {
  const normalized = reason?.trim()
  if (normalized && normalized in INTERRUPTED_REASON_KEYS) {
    return tr(INTERRUPTED_REASON_KEYS[normalized])
  }
  if (!normalized && kind === 'permission') {
    return tr('chat.interaction.reasons.permission_interrupted')
  }
  return tr('chat.interaction.reasons.turn_interrupted')
}

export function isInteractionInterrupted(input?: {
  status?: string
  interaction?: ToolInteractionBlockExtra
}): boolean {
  if (!input) return false
  const inter = input.interaction
  if (inter?.answerText) return false
  return (
    inter?.interrupted === true ||
    inter?.questionResolution === 'interrupted' ||
    inter?.interactionStatus === 'interrupted' ||
    input.status === 'interrupted' ||
    (inter?.actionType === 'question_request' &&
      input.status === 'error' &&
      inter.needsUserAction === false)
  )
}

function translateMaybeKey(value: string, vars?: Record<string, string | number>): string {
  return value.includes('.') ? tr(value, vars) : value
}

function parseQuestionOptions(raw: unknown): NormalizedQuestionOption[] {
  let list: unknown[] = []
  if (Array.isArray(raw)) {
    list = raw
  } else if (typeof raw === 'string' && raw.trim()) {
    try {
      const parsed = JSON.parse(raw) as unknown
      if (Array.isArray(parsed)) list = parsed
    } catch {
      list = []
    }
  }
  const result: NormalizedQuestionOption[] = []
  for (const item of list) {
    if (typeof item === 'string' && item.trim()) {
      const trimmed = item.trim()
      result.push({ label: translateMaybeKey(trimmed), rawLabel: trimmed })
      continue
    }
    if (item && typeof item === 'object') {
      const rec = item as { label?: unknown; description?: unknown }
      if (typeof rec.label === 'string' && rec.label.trim()) {
        const rawLabel = rec.label.trim()
        const desc =
          typeof rec.description === 'string' && rec.description.trim()
            ? translateMaybeKey(rec.description.trim())
            : undefined
        result.push({ label: translateMaybeKey(rawLabel), rawLabel, description: desc })
      }
    }
  }
  return result
}

/**
 * Extracts native tool permission and question metadata from raw Core message/stream blocks
 * so `chatStreamStore` can map `type: 'action'` (`tool_call_permission` | `question_request`)
 * cleanly without collapsing them into CLI approval channels or composer quotes.
 */
export function extractToolInteractionFields(
  rawBlock: Record<string, unknown>
): ToolInteractionBlockExtra {
  const rawType = typeof rawBlock.type === 'string' ? rawBlock.type : ''
  const rawActionType = typeof rawBlock.action_type === 'string' ? rawBlock.action_type : undefined
  const extra =
    rawBlock.extra && typeof rawBlock.extra === 'object' && !Array.isArray(rawBlock.extra)
      ? (rawBlock.extra as Record<string, unknown>)
      : {}
  const toolCall =
    rawBlock.tool_call &&
    typeof rawBlock.tool_call === 'object' &&
    !Array.isArray(rawBlock.tool_call)
      ? (rawBlock.tool_call as Record<string, unknown>)
      : undefined

  let actionType: 'tool_call_permission' | 'question_request' | 'output_truncated' | undefined
  if (rawActionType === 'tool_call_permission' || rawType === 'approval') {
    actionType = 'tool_call_permission'
  } else if (rawActionType === 'question_request' || rawType === 'question') {
    actionType = 'question_request'
  } else if (rawActionType === 'output_truncated') {
    actionType = 'output_truncated'
  }

  let parsedDimQuestions: DimQuestion[] = []
  if (extra.dimQuestions !== undefined) {
    try {
      const rawDim =
        typeof extra.dimQuestions === 'string' ? JSON.parse(extra.dimQuestions) : extra.dimQuestions
      parsedDimQuestions = dimQuestions(rawDim)
    } catch {
      parsedDimQuestions = []
    }
  }

  const skillDraftName = typeof extra.skillDraftName === 'string' ? extra.skillDraftName : ''
  const rawQuestionText = typeof extra.questionText === 'string' ? extra.questionText.trim() : ''
  const rawQuestionHeader =
    typeof extra.questionHeader === 'string' ? extra.questionHeader.trim() : ''
  const rawAnswerText = typeof extra.answerText === 'string' ? extra.answerText : undefined
  const toolName = typeof toolCall?.name === 'string' ? toolCall.name : ''
  const rawStatus = typeof rawBlock.status === 'string' ? rawBlock.status : ''
  const rawQuestionResolution =
    typeof extra.questionResolution === 'string' && extra.questionResolution.trim()
      ? extra.questionResolution.trim()
      : undefined
  const rawInteractionStatus =
    typeof extra.interactionStatus === 'string' && extra.interactionStatus.trim()
      ? extra.interactionStatus.trim()
      : undefined
  const rawInterruptedReason =
    typeof extra.interruptedReason === 'string' && extra.interruptedReason.trim()
      ? extra.interruptedReason.trim()
      : typeof extra.reason === 'string' && extra.reason.trim()
        ? extra.reason.trim()
        : undefined
  const interrupted =
    extra.interrupted === true ||
    rawQuestionResolution === 'interrupted' ||
    rawInteractionStatus === 'interrupted' ||
    rawStatus === 'interrupted' ||
    (actionType === 'question_request' &&
      rawStatus === 'error' &&
      extra.needsUserAction === false) ||
    (actionType === 'tool_call_permission' &&
      rawStatus === 'error' &&
      extra.needsUserAction === false &&
      (rawInterruptedReason === 'permission_interrupted' ||
        rawInterruptedReason === 'turn_interrupted'))
  const recoverable = extra.recoverable === true || (interrupted && extra.recoverable !== false)
  const truncated = extra.truncated === true || rawActionType === 'output_truncated'
  const stopReason =
    typeof extra.stopReason === 'string' && extra.stopReason.trim()
      ? extra.stopReason.trim()
      : typeof extra.stop_reason === 'string' && extra.stop_reason.trim()
        ? extra.stop_reason.trim()
        : undefined
  const canContinue = extra.canContinue !== false

  return {
    actionType,
    needsUserAction: extra.needsUserAction !== false && !interrupted && rawStatus !== 'error',
    ...(interrupted
      ? { interrupted: true, recoverable }
      : recoverable
        ? { recoverable: true }
        : {}),
    ...(rawInterruptedReason ? { interruptedReason: rawInterruptedReason } : {}),
    ...(rawQuestionResolution ? { questionResolution: rawQuestionResolution } : {}),
    ...(rawInteractionStatus ? { interactionStatus: rawInteractionStatus } : {}),
    ...(extra.unconfirmed === true ? { unconfirmed: true } : {}),
    ...(truncated ? { truncated: true, canContinue } : {}),
    ...(stopReason ? { stopReason } : {}),
    permissionRequestId:
      typeof extra.permissionRequestId === 'string' && extra.permissionRequestId
        ? extra.permissionRequestId
        : undefined,
    permissionRequestRaw:
      typeof extra.permissionRequest === 'string' ? extra.permissionRequest : undefined,
    acpOptions: extra.toolSource === 'acp' ? parseAcpOptions(extra.acpOptions) : undefined,
    permissionResolution:
      typeof extra.permissionResolution === 'string' ? extra.permissionResolution : undefined,
    canRememberCommand:
      actionType === 'tool_call_permission' &&
      toolName === 'exec' &&
      Boolean(extra.dimCommandShell),
    dimRequestId:
      typeof extra.dimRequestId === 'string' && extra.dimRequestId ? extra.dimRequestId : undefined,
    dimQuestionsList: parsedDimQuestions.length > 0 ? parsedDimQuestions : undefined,
    questionHeader: rawQuestionHeader ? translateMaybeKey(rawQuestionHeader) : undefined,
    questionText: rawQuestionText
      ? translateMaybeKey(rawQuestionText, { name: skillDraftName })
      : undefined,
    questionOptionsList: parseQuestionOptions(extra.questionOptions),
    questionMultiple: extra.questionMultiple === true,
    questionCustom: extra.questionCustom !== false,
    isSkillDraft: extra.skillDraftAction === 'confirm',
    skillDraftPreview:
      typeof extra.skillDraftPreview === 'string' && extra.skillDraftPreview
        ? extra.skillDraftPreview
        : undefined,
    answerText: rawAnswerText ? translateMaybeKey(rawAnswerText) : undefined
  }
}

/**
 * Resolves a native chat tool permission (`tool_call_permission`) strictly via
 * `chat.respondToolInteraction` — NEVER via CLI `approvals.resolve`.
 */
export async function respondNativeToolPermission(input: {
  sessionId: string
  messageId: string
  toolCallId: string
  granted: boolean
  remember?: boolean
  optionId?: string
  cancelled?: true
  permissionRequestId?: string
}): Promise<boolean> {
  if (coreStatus().state !== 'ready') return false
  const response: ToolInteractionResponse = {
    kind: 'permission',
    granted: input.granted,
    ...(input.optionId ? { optionId: input.optionId } : {}),
    ...(input.cancelled ? { cancelled: true as const } : {}),
    ...(input.remember ? { remember: true as const } : {}),
    ...(input.permissionRequestId ? { permissionRequestId: input.permissionRequestId } : {})
  }
  await createChatClient().respondToolInteraction({
    sessionId: input.sessionId,
    messageId: input.messageId,
    toolCallId: input.toolCallId,
    response
  })
  return true
}

/**
 * Submits an answer to a native `question_request` strictly via `chat.respondToolInteraction`
 * — never copying options into the chat composer.
 */
export async function respondNativeQuestionInteraction(input: {
  sessionId: string
  messageId: string
  toolCallId: string
  response: Exclude<ToolInteractionResponse, { kind: 'permission' }>
}): Promise<boolean> {
  if (coreStatus().state !== 'ready') return false
  await createChatClient().respondToolInteraction({
    sessionId: input.sessionId,
    messageId: input.messageId,
    toolCallId: input.toolCallId,
    response: input.response
  })
  return true
}

/**
 * Cancels / dismisses a pending native `question_request` by request identity.
 */
export async function dismissNativeQuestionInteraction(input: {
  sessionId: string
  messageId: string
  toolCallId: string
}): Promise<boolean> {
  if (coreStatus().state !== 'ready') return false
  const res = await createChatClient().dismissToolInteraction(input)
  return Boolean(res?.dismissed)
}

export function formatToolDisplayName(rawName?: string): string {
  if (!rawName) return ''
  return rawName.replace(/^deepchat_mcp_/, '')
}

export function formatPermissionDescription(
  content: string,
  toolName: string,
  permissionRequestRaw?: string
): string {
  if (!content.startsWith('components.messageBlockPermissionRequest.description.')) {
    return content
  }
  let parsed: {
    toolName?: string
    displayName?: string
    serverName?: string
    command?: string
    permissionType?: string
  } | null = null
  if (permissionRequestRaw?.trim()) {
    try {
      parsed = JSON.parse(permissionRequestRaw) as {
        toolName?: string
        displayName?: string
        serverName?: string
        command?: string
        permissionType?: string
      }
    } catch {
      parsed = null
    }
  }
  if (parsed?.permissionType === 'command') {
    return tr('components.messageBlockPermissionRequest.description.command', {
      command: parsed.command ?? ''
    })
  }
  return tr(content, {
    toolName: formatToolDisplayName(parsed?.displayName ?? parsed?.toolName ?? toolName),
    serverName: parsed?.serverName ?? ''
  })
}

export interface NativeToolPermissionCardProps {
  sessionId: string
  messageId: string
  toolCallId: string
  toolName?: string
  toolArgs?: string
  content: string
  status?:
    | 'streaming'
    | 'pending'
    | 'success'
    | 'error'
    | 'rejected'
    | 'unconfirmed'
    | 'interrupted'
  needsUserAction?: boolean
  interrupted?: boolean
  interruptedReason?: string
  permissionRequestId?: string
  permissionRequestRaw?: string
  acpOptions?: AcpOption[]
  canRememberCommand?: boolean
  embedded?: boolean
  processing?: boolean
  onRespond?: (response: Extract<ToolInteractionResponse, { kind: 'permission' }>) => Promise<void>
  onStale?: () => void
  onSettled?: (granted: boolean) => void
}

export function NativeToolPermissionCard(props: NativeToolPermissionCardProps) {
  const submitting = signal(false)
  const localDecision = signal<'granted' | 'denied' | null>(null)
  const errorMsg = signal<string | null>(null)

  let lastIdentity = ''
  effect(() => {
    const id = `${props.sessionId}:${props.messageId}:${props.toolCallId}:${props.permissionRequestId ?? ''}`
    if (id === lastIdentity) return
    lastIdentity = id
    queueMicrotask(() => {
      submitting.set(false)
      localDecision.set(null)
      errorMsg.set(null)
    })
  })

  const isBusy = () => submitting() || Boolean(props.processing)

  const isPending = () =>
    localDecision() === null &&
    props.needsUserAction !== false &&
    (props.status === 'pending' || !props.status)

  const descriptionText = () =>
    formatPermissionDescription(
      props.content,
      props.toolName ?? '',
      props.permissionRequestRaw
    ).trim()

  const formattedArgs = () => {
    const raw = props.toolArgs?.trim() ?? ''
    if (!raw) return ''
    try {
      return JSON.stringify(JSON.parse(raw), null, 2)
    } catch {
      return raw
    }
  }

  const handleDecision = async (granted: boolean, remember = false, optionId?: string) => {
    if (isBusy() || !isPending()) return
    submitting.set(true)
    errorMsg.set(null)
    try {
      const response: Extract<ToolInteractionResponse, { kind: 'permission' }> = {
        kind: 'permission',
        granted,
        ...(granted && remember ? { remember: true as const } : {}),
        ...(optionId ? { optionId } : props.acpOptions ? { cancelled: true as const } : {}),
        ...(props.permissionRequestId ? { permissionRequestId: props.permissionRequestId } : {})
      }
      if (props.onRespond) {
        await props.onRespond(response)
      } else {
        const sent = await respondNativeToolPermission({
          sessionId: props.sessionId,
          messageId: props.messageId,
          toolCallId: props.toolCallId,
          ...response
        })
        if (!sent) return
      }
      localDecision.set(granted ? 'granted' : 'denied')
      props.onSettled?.(granted)
    } catch (error) {
      if (isStaleDimInteractionError(error)) {
        props.onStale?.()
        return
      }
      errorMsg.set(error instanceof Error ? error.message : String(error))
    } finally {
      submitting.set(false)
    }
  }

  return (
    <View
      testID={`native-permission-block-${props.permissionRequestId ?? props.toolCallId}`}
      class={
        props.embedded
          ? 'w-full px-3 pb-3 pt-2 gap-2.5'
          : 'w-full rounded-lg border border-warning bg-warning-bg p-3 gap-2'
      }
    >
      <If when={!props.embedded}>
        <View class="flex-row items-center gap-2">
          <Icon name="shield-alert" size={16} color={token('warning')} />
          <Text class="text-sm font-semibold text-foreground">
            {tr('components.messageBlockPermissionRequest.title')}
            {props.toolName ? `: ${formatToolDisplayName(props.toolName)}` : ''}
          </Text>
        </View>
      </If>

      <If when={Boolean(descriptionText())}>
        <Text class="text-xs text-muted-foreground">{descriptionText()}</Text>
      </If>

      <Scroll style={{ maxHeight: props.embedded ? 200 : 240 }}>
        <View class="gap-2">
          <If when={Boolean(props.embedded && props.toolName)}>
            <View class="rounded-md border border-border bg-muted px-2.5 py-1.5 gap-0.5">
              <Text class="text-xs text-muted-foreground">{tr('toolCall.functionName')}</Text>
              <Text class="text-xs font-medium text-foreground">
                {formatToolDisplayName(props.toolName)}
              </Text>
            </View>
          </If>

          <If when={Boolean(formattedArgs())}>
            <View class="rounded-md border border-border bg-card px-2.5 py-2 gap-1">
              <If when={Boolean(props.embedded)}>
                <Text class="text-xs text-muted-foreground">{tr('toolCall.params')}</Text>
              </If>
              <Text class="text-xs font-mono text-foreground">{formattedArgs()}</Text>
            </View>
          </If>
        </View>
      </Scroll>

      <If when={Boolean(errorMsg())}>
        <InlineError message={errorMsg()!} />
      </If>

      <If when={isPending() && props.acpOptions !== undefined}>
        <View class="flex-row flex-wrap gap-2 pt-1">
          <Each of={props.acpOptions ?? []} key={(opt) => opt.optionId}>
            {(opt) => (
              <Button
                testID={`acp-permission-${opt().optionId}`}
                variant="outline"
                size="sm"
                label={
                  acpScopeLabel(opt().kind) +
                  (opt().name &&
                  opt().name !== opt().optionId &&
                  opt().name !== acpScopeLabel(opt().kind)
                    ? ` · ${opt().name}`
                    : '')
                }
                disabled={isBusy()}
                onPress={() =>
                  void handleDecision(opt().kind.startsWith('allow'), false, opt().optionId)
                }
              />
            )}
          </Each>
          <Button
            variant="outline"
            size="sm"
            label={tr('common.cancel')}
            disabled={isBusy()}
            onPress={() => void handleDecision(false)}
          />
        </View>
      </If>
      <If when={isPending() && props.acpOptions === undefined}>
        <View class="flex-row flex-wrap gap-2 pt-1">
          <Button
            testID={`native-permission-deny-${props.toolCallId}`}
            variant={props.embedded ? 'outline' : 'destructive'}
            size="sm"
            icon="x"
            label={tr('components.messageBlockPermissionRequest.deny')}
            disabled={isBusy()}
            onPress={() => void handleDecision(false)}
          />
          <Button
            testID={`native-permission-allow-${props.toolCallId}`}
            variant="primary"
            size="sm"
            icon="check"
            label={
              props.canRememberCommand
                ? tr('components.messageBlockPermissionRequest.allowOnce')
                : tr('components.messageBlockPermissionRequest.allow')
            }
            loading={isBusy()}
            onPress={() => void handleDecision(true, false)}
          />
          <If when={Boolean(props.canRememberCommand)}>
            <Button
              testID={`native-permission-remember-${props.toolCallId}`}
              variant="outline"
              size="sm"
              label={tr('components.messageBlockPermissionRequest.allowForSession')}
              disabled={isBusy()}
              onPress={() => void handleDecision(true, true)}
            />
          </If>
        </View>
      </If>

      <If
        when={
          !isPending() &&
          !localDecision() &&
          (Boolean(props.interrupted) || props.status === 'interrupted')
        }
      >
        <View class="flex-row items-center gap-2">
          <Badge label={tr('chat.interaction.interrupted')} variant="warning" />
          <Text class="text-xs text-muted-foreground flex-1">
            {formatInterruptedReason(props.interruptedReason, 'permission')}
          </Text>
        </View>
      </If>
      <If
        when={
          localDecision() === 'granted' ||
          (!isPending() && !props.interrupted && props.status === 'success')
        }
      >
        <Badge label={tr('toolCall.badge.allowed')} variant="success" />
      </If>
      <If
        when={
          localDecision() === 'denied' ||
          (!isPending() &&
            !props.interrupted &&
            props.status !== 'interrupted' &&
            (props.status === 'rejected' || props.status === 'error'))
        }
      >
        <Badge label={tr('toolCall.badge.denied')} variant="destructive" />
      </If>
    </View>
  )
}

export interface NativeQuestionRequestCardProps {
  sessionId: string
  messageId: string
  toolCallId: string
  content: string
  status?:
    | 'streaming'
    | 'pending'
    | 'success'
    | 'error'
    | 'rejected'
    | 'unconfirmed'
    | 'interrupted'
  needsUserAction?: boolean
  interrupted?: boolean
  recoverable?: boolean
  interruptedReason?: string
  questionResolution?: string
  interactionStatus?: string
  questionHeader?: string
  questionText?: string
  questionOptions?: NormalizedQuestionOption[]
  questionMultiple?: boolean
  questionCustom?: boolean
  isSkillDraft?: boolean
  skillDraftPreview?: string
  dimQuestionsList?: DimQuestion[]
  answerText?: string
  embedded?: boolean
  processing?: boolean
  onRespond?: (response: Exclude<ToolInteractionResponse, { kind: 'permission' }>) => Promise<void>
  onDismiss?: () => Promise<void>
  onRetry?: () => Promise<void> | void
  onStale?: () => void
  onSettled?: (answerSummary: string | null) => void
}

export function NativeQuestionRequestCard(props: NativeQuestionRequestCardProps) {
  const submitting = signal(false)
  const localAnswer = signal<string | null>(null)
  const localDismissed = signal(false)
  const errorMsg = signal<string | null>(null)

  // State for single/multi legacy question_request
  const singleSelected = signal<string>('')
  const multiSelected = signal<string[]>([])
  const customAnswer = signal('')

  // State for DimQuestionBatch (keyed by question.id)
  const batchAnswers = signal<
    Record<string, { selected: string[]; single: string; custom: string }>
  >({})

  let lastIdentity = ''
  effect(() => {
    const id = `${props.sessionId}:${props.messageId}:${props.toolCallId}`
    if (id === lastIdentity) return
    lastIdentity = id
    queueMicrotask(() => {
      submitting.set(false)
      localAnswer.set(null)
      localDismissed.set(false)
      errorMsg.set(null)
      singleSelected.set('')
      multiSelected.set([])
      customAnswer.set('')
      batchAnswers.set({})
    })
  })

  const isBusy = () => submitting() || Boolean(props.processing)
  const batchList = () => props.dimQuestionsList ?? []
  const hasBatch = () => batchList().length > 0
  const options = () => props.questionOptions ?? []
  const resolvedAnswer = () => localAnswer() ?? props.answerText ?? null
  const isInterrupted = () =>
    !resolvedAnswer() &&
    !localDismissed() &&
    (Boolean(props.interrupted) ||
      props.questionResolution === 'interrupted' ||
      props.interactionStatus === 'interrupted' ||
      props.status === 'interrupted' ||
      (props.needsUserAction === false && (props.status === 'error' || Boolean(props.recoverable))))
  const isPending = () =>
    localAnswer() === null &&
    !localDismissed() &&
    !isInterrupted() &&
    props.needsUserAction !== false &&
    (props.status === 'pending' || !props.status)

  const getBatchEntry = (questionId: string) =>
    batchAnswers()[questionId] ?? { selected: [], single: '', custom: '' }

  const updateBatchEntry = (
    questionId: string,
    patch: Partial<{ selected: string[]; single: string; custom: string }>
  ) => {
    batchAnswers.update((map) => ({
      ...map,
      [questionId]: { ...getBatchEntry(questionId), ...patch }
    }))
  }

  const getBatchSelectedFor = (q: DimQuestion): string[] => {
    const entry = getBatchEntry(q.id)
    if (q.multiSelect) return entry.selected
    if (entry.custom.trim()) return []
    return entry.single ? [entry.single] : []
  }

  const isBatchComplete = () =>
    batchList().every((q) => {
      const entry = getBatchEntry(q.id)
      return getBatchSelectedFor(q).length > 0 || entry.custom.trim().length > 0
    })

  const submitResponse = async (
    response: Exclude<ToolInteractionResponse, { kind: 'permission' }>,
    summary: string
  ) => {
    submitting.set(true)
    errorMsg.set(null)
    try {
      if (props.onRespond) {
        await props.onRespond(response)
      } else {
        await respondNativeQuestionInteraction({
          sessionId: props.sessionId,
          messageId: props.messageId,
          toolCallId: props.toolCallId,
          response
        })
      }
      localAnswer.set(summary)
      props.onSettled?.(summary)
    } catch (error) {
      if (isStaleDimInteractionError(error)) {
        props.onStale?.()
        return
      }
      errorMsg.set(error instanceof Error ? error.message : String(error))
    } finally {
      submitting.set(false)
    }
  }

  const submitBatch = async () => {
    if (isBusy() || !isPending() || !isBatchComplete()) return
    const answers: DimQuestionAnswer[] = batchList().map((q) => {
      const entry = getBatchEntry(q.id)
      const trimmedCustom = entry.custom.trim()
      return {
        questionId: q.id,
        selected: getBatchSelectedFor(q),
        ...(trimmedCustom ? { custom: trimmedCustom } : {})
      }
    })
    const summary = answers
      .map((a) => [...a.selected, a.custom].filter(Boolean).join(', '))
      .join('\n')
    await submitResponse({ kind: 'question_option', optionLabel: summary, answers }, summary)
  }

  const submitSingleOrMulti = async () => {
    if (isBusy() || !isPending()) return
    let optionLabel = ''
    if (props.questionMultiple) {
      const picked = options()
        .filter((opt) => multiSelected().includes(opt.rawLabel))
        .map((opt) => (props.isSkillDraft ? opt.rawLabel : opt.label))
      if (picked.length === 0) return
      optionLabel = picked.join(', ')
    } else {
      const picked = options().find((opt) => opt.rawLabel === singleSelected())
      if (!picked) return
      optionLabel = props.isSkillDraft ? picked.rawLabel : picked.label
    }
    await submitResponse({ kind: 'question_option', optionLabel }, optionLabel)
  }

  const submitCustom = async () => {
    const answerText = customAnswer().trim()
    if (!answerText || isBusy() || !isPending()) return
    await submitResponse({ kind: 'question_custom', answerText }, answerText)
  }

  const handleCancel = async () => {
    if (isBusy() || !isPending()) return
    submitting.set(true)
    errorMsg.set(null)
    try {
      if (props.onDismiss) {
        await props.onDismiss()
      } else {
        await dismissNativeQuestionInteraction({
          sessionId: props.sessionId,
          messageId: props.messageId,
          toolCallId: props.toolCallId
        })
      }
      localDismissed.set(true)
      props.onSettled?.(null)
    } catch (error) {
      if (isStaleDimInteractionError(error)) {
        props.onStale?.()
        return
      }
      errorMsg.set(error instanceof Error ? error.message : String(error))
    } finally {
      submitting.set(false)
    }
  }

  const handleRetry = async () => {
    if (isBusy()) return
    submitting.set(true)
    errorMsg.set(null)
    try {
      if (props.onRetry) {
        await props.onRetry()
      } else if (coreStatus().state === 'ready') {
        const result = await createSessionClient().retryMessage(props.sessionId, props.messageId)
        if (!result.accepted || !result.retried) throw new Error(tr('common.error.operationFailed'))
      }
    } catch (error) {
      errorMsg.set(error instanceof Error ? error.message : String(error))
    } finally {
      submitting.set(false)
    }
  }

  return (
    <View
      testID={`native-question-block-${props.toolCallId}`}
      class={
        props.embedded
          ? 'w-full px-3 pb-3 pt-2 gap-3'
          : 'w-full rounded-lg border border-border bg-info-bg p-3 gap-3'
      }
    >
      <If when={!props.embedded}>
        <View class="flex-row items-center gap-2">
          <Icon name="help-circle" size={15} color={token('primary')} />
          <Text class="text-xs font-semibold text-foreground">
            {props.questionHeader || tr('components.messageBlockQuestionRequest.title')}
          </Text>
        </View>
      </If>

      <If when={!hasBatch()}>
        <Text class="text-sm text-foreground">{props.questionText || props.content}</Text>
      </If>

      <If when={hasBatch() && isInterrupted()}>
        <View class="gap-1">
          <Each of={batchList()}>
            {(q) => <Text class="text-sm text-foreground">{q().question}</Text>}
          </Each>
        </View>
      </If>

      <If when={Boolean(props.isSkillDraft && props.skillDraftPreview)}>
        <Scroll style={{ maxHeight: 180 }}>
          <View class="rounded-md border border-border bg-background p-2.5">
            <Text class="text-xs font-mono text-foreground">{props.skillDraftPreview}</Text>
          </View>
        </Scroll>
      </If>

      <If when={Boolean(errorMsg())}>
        <InlineError message={errorMsg()!} />
      </If>

      <If when={isPending() && hasBatch()}>
        <Scroll style={{ maxHeight: props.embedded ? 280 : 360 }}>
          <View class="gap-4">
            <Each of={batchList()}>
              {(q) => (
                <View class="gap-2">
                  <Text class="text-sm font-medium text-foreground">{q().question}</Text>
                  <If when={q().multiSelect}>
                    <View class="gap-1.5">
                      <Each of={q().options}>
                        {(opt) => (
                          <Checkbox
                            checked={getBatchEntry(q().id).selected.includes(opt().label)}
                            disabled={isBusy()}
                            label={opt().label}
                            onChange={(checked) => {
                              const next = new Set(getBatchEntry(q().id).selected)
                              if (checked) next.add(opt().label)
                              else next.delete(opt().label)
                              updateBatchEntry(q().id, { selected: Array.from(next) })
                            }}
                          />
                        )}
                      </Each>
                    </View>
                  </If>
                  <If when={!q().multiSelect}>
                    <RadioGroup
                      value={getBatchEntry(q().id).single}
                      options={q().options.map((opt) => ({
                        value: opt.label,
                        label: opt.label,
                        description: opt.description,
                        disabled: isBusy()
                      }))}
                      onChange={(val) => updateBatchEntry(q().id, { single: val, custom: '' })}
                    />
                  </If>
                  <If when={q().allowCustom}>
                    <Input
                      value={getBatchEntry(q().id).custom}
                      readonly={isBusy()}
                      placeholder={tr('components.messageBlockQuestionRequest.customPlaceholder')}
                      onChange={(val) =>
                        updateBatchEntry(q().id, {
                          custom: val,
                          ...(!q().multiSelect && val.trim() ? { single: '' } : {})
                        })
                      }
                    />
                  </If>
                </View>
              )}
            </Each>
          </View>
        </Scroll>
        <View class="flex-row items-center gap-2">
          <Button
            testID={`native-question-submit-${props.toolCallId}`}
            variant="primary"
            size="sm"
            label={tr('common.confirm')}
            loading={isBusy()}
            disabled={!isBatchComplete()}
            onPress={() => void submitBatch()}
          />
          <Button
            testID={`native-question-cancel-${props.toolCallId}`}
            variant="ghost"
            size="sm"
            label={tr('common.cancel')}
            disabled={isBusy()}
            onPress={() => void handleCancel()}
          />
        </View>
      </If>

      <If when={isPending() && !hasBatch()}>
        <View class="gap-2.5">
          <If when={Boolean(props.questionMultiple) && options().length > 0}>
            <View class="gap-1.5">
              <Each of={options()}>
                {(opt) => (
                  <Checkbox
                    checked={multiSelected().includes(opt().rawLabel)}
                    disabled={isBusy()}
                    label={opt().label}
                    onChange={(checked) => {
                      multiSelected.update((prev) =>
                        checked
                          ? Array.from(new Set([...prev, opt().rawLabel]))
                          : prev.filter((item) => item !== opt().rawLabel)
                      )
                    }}
                  />
                )}
              </Each>
            </View>
          </If>

          <If when={!props.questionMultiple && options().length > 0}>
            <RadioGroup
              value={singleSelected()}
              options={options().map((opt) => ({
                value: opt.rawLabel,
                label: opt.label,
                description: opt.description,
                disabled: isBusy()
              }))}
              onChange={(val) => singleSelected.set(val)}
            />
          </If>

          <If when={props.questionCustom !== false}>
            <View class="flex-row items-center gap-2">
              <Input
                value={customAnswer()}
                readonly={isBusy()}
                placeholder={tr('components.messageBlockQuestionRequest.customPlaceholder')}
                class="flex-1"
                onChange={(val) => customAnswer.set(val)}
                onSubmit={() => void submitCustom()}
              />
              <Button
                variant="outline"
                size="sm"
                label={tr('components.messageBlockQuestionRequest.send')}
                disabled={isBusy() || !customAnswer().trim()}
                onPress={() => void submitCustom()}
              />
            </View>
          </If>

          <View class="flex-row items-center gap-2">
            <If when={options().length > 0}>
              <Button
                testID={`native-question-submit-${props.toolCallId}`}
                variant="primary"
                size="sm"
                label={tr('common.confirm')}
                loading={isBusy()}
                disabled={props.questionMultiple ? multiSelected().length === 0 : !singleSelected()}
                onPress={() => void submitSingleOrMulti()}
              />
            </If>
            <Button
              testID={`native-question-cancel-${props.toolCallId}`}
              variant="ghost"
              size="sm"
              label={tr('common.cancel')}
              disabled={isBusy()}
              onPress={() => void handleCancel()}
            />
          </View>
        </View>
      </If>

      <If when={isInterrupted()}>
        <View
          testID={`native-question-interrupted-${props.toolCallId}`}
          class="gap-2.5 pt-1 border-t border-border"
        >
          <View class="flex-row items-center gap-2">
            <Badge label={tr('chat.interaction.interrupted')} variant="warning" />
            <Text class="text-xs text-muted-foreground flex-1">
              {formatInterruptedReason(props.interruptedReason, 'question')}
            </Text>
          </View>
          <If when={props.recoverable !== false}>
            <View class="flex-row items-center gap-2">
              <Button
                testID={`native-question-retry-${props.toolCallId}`}
                variant="primary"
                size="sm"
                icon="refresh-cw"
                label={tr('common.retry')}
                loading={isBusy()}
                onPress={() => void handleRetry()}
              />
            </View>
          </If>
        </View>
      </If>

      <If when={!isPending() && !isInterrupted() && Boolean(resolvedAnswer())}>
        <View class="gap-1 pt-1 border-t border-border">
          <Text class="text-xs font-medium text-muted-foreground">
            {tr('components.messageBlockQuestionRequest.answerLabel')}
          </Text>
          <Text class="text-xs text-foreground">{resolvedAnswer()}</Text>
        </View>
      </If>

      <If when={!isPending() && !isInterrupted() && !resolvedAnswer()}>
        <Badge label={tr('components.messageBlockQuestionRequest.rejected')} variant="outline" />
      </If>
    </View>
  )
}
