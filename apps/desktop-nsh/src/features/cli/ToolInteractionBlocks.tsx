import { signal, Text, token, View } from 'nsh'
import { dimQuestions, type DimQuestion, type DimQuestionAnswer } from '@shared/dimQuestions'
import type { ToolInteractionResponse } from '@shared/types/agent-interface'
import { coreStatus, createChatClient } from '../../api'
import { Badge, Button, Checkbox, Icon, InlineError, Input, RadioGroup, tr } from '../../ui'

export interface NormalizedQuestionOption {
  label: string
  rawLabel: string
  description?: string
}

export interface ToolInteractionBlockExtra {
  actionType?: 'tool_call_permission' | 'question_request'
  needsUserAction?: boolean
  permissionRequestId?: string
  permissionRequestRaw?: string
  canRememberCommand?: boolean
  dimRequestId?: string
  dimQuestionsList?: DimQuestion[]
  questionHeader?: string
  questionText?: string
  questionOptionsList?: NormalizedQuestionOption[]
  questionMultiple?: boolean
  questionCustom?: boolean
  isSkillDraft?: boolean
  answerText?: string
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

  let actionType: 'tool_call_permission' | 'question_request' | undefined
  if (rawActionType === 'tool_call_permission' || rawType === 'approval') {
    actionType = 'tool_call_permission'
  } else if (rawActionType === 'question_request' || rawType === 'question') {
    actionType = 'question_request'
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

  return {
    actionType,
    needsUserAction: extra.needsUserAction !== false,
    permissionRequestId:
      typeof extra.permissionRequestId === 'string' && extra.permissionRequestId
        ? extra.permissionRequestId
        : undefined,
    permissionRequestRaw:
      typeof extra.permissionRequest === 'string' ? extra.permissionRequest : undefined,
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
  permissionRequestId?: string
}): Promise<boolean> {
  if (coreStatus().state !== 'ready') return false
  const response: ToolInteractionResponse = {
    kind: 'permission',
    granted: input.granted,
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

function formatPermissionDescription(
  content: string,
  toolName: string,
  permissionRequestRaw?: string
): string {
  if (!content.startsWith('components.messageBlockPermissionRequest.description.')) {
    return content
  }
  let parsed: {
    toolName?: string
    serverName?: string
    command?: string
    permissionType?: string
  } | null = null
  if (permissionRequestRaw?.trim()) {
    try {
      parsed = JSON.parse(permissionRequestRaw) as {
        toolName?: string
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
    toolName: parsed?.toolName ?? toolName,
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
  status?: 'streaming' | 'pending' | 'success' | 'error' | 'rejected'
  needsUserAction?: boolean
  permissionRequestId?: string
  permissionRequestRaw?: string
  canRememberCommand?: boolean
  onSettled?: (granted: boolean) => void
}

export function NativeToolPermissionCard(props: NativeToolPermissionCardProps) {
  const submitting = signal(false)
  const localDecision = signal<'granted' | 'denied' | null>(null)
  const errorMsg = signal<string | null>(null)

  const isPending = () =>
    localDecision() === null &&
    props.needsUserAction !== false &&
    (props.status === 'pending' || !props.status)

  const formattedArgs = () => {
    const raw = props.toolArgs?.trim() ?? ''
    if (!raw) return ''
    try {
      return JSON.stringify(JSON.parse(raw), null, 2)
    } catch {
      return raw
    }
  }

  const handleDecision = async (granted: boolean, remember = false) => {
    if (submitting() || !isPending()) return
    submitting.set(true)
    errorMsg.set(null)
    try {
      await respondNativeToolPermission({
        sessionId: props.sessionId,
        messageId: props.messageId,
        toolCallId: props.toolCallId,
        granted,
        remember: granted && remember,
        permissionRequestId: props.permissionRequestId
      })
      localDecision.set(granted ? 'granted' : 'denied')
      props.onSettled?.(granted)
    } catch (error) {
      errorMsg.set(error instanceof Error ? error.message : String(error))
    } finally {
      submitting.set(false)
    }
  }

  return (
    <View
      testID={`native-permission-block-${props.permissionRequestId ?? props.toolCallId}`}
      class="w-full rounded-lg border border-warning bg-warning-bg p-3 gap-2"
    >
      <View class="flex-row items-center gap-2">
        <Icon name="shield-alert" size={16} color={token('warning')} />
        <Text class="text-sm font-semibold text-foreground">
          {tr('components.messageBlockPermissionRequest.title')}
          {props.toolName ? `: ${props.toolName}` : ''}
        </Text>
      </View>

      <Text class="text-xs text-muted-foreground">
        {formatPermissionDescription(
          props.content,
          props.toolName ?? '',
          props.permissionRequestRaw
        )}
      </Text>

      <If when={Boolean(formattedArgs())}>
        <View class="rounded-md border border-border bg-card p-2">
          <Text class="text-xs font-mono text-foreground">{formattedArgs()}</Text>
        </View>
      </If>

      <If when={Boolean(errorMsg())}>
        <InlineError message={errorMsg()!} />
      </If>

      <If when={isPending()}>
        <View class="flex-row flex-wrap gap-2 pt-1">
          <Button
            testID={`native-permission-deny-${props.toolCallId}`}
            variant="destructive"
            size="sm"
            icon="x"
            label={tr('components.messageBlockPermissionRequest.deny')}
            disabled={submitting()}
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
            loading={submitting()}
            onPress={() => void handleDecision(true, false)}
          />
          <If when={Boolean(props.canRememberCommand)}>
            <Button
              testID={`native-permission-remember-${props.toolCallId}`}
              variant="outline"
              size="sm"
              label={tr('components.messageBlockPermissionRequest.allowForSession')}
              disabled={submitting()}
              onPress={() => void handleDecision(true, true)}
            />
          </If>
        </View>
      </If>

      <If when={localDecision() === 'granted' || (!isPending() && props.status === 'success')}>
        <Badge label={tr('toolCall.badge.allowed')} variant="success" />
      </If>
      <If
        when={
          localDecision() === 'denied' ||
          (!isPending() && (props.status === 'rejected' || props.status === 'error'))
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
  status?: 'streaming' | 'pending' | 'success' | 'error' | 'rejected'
  needsUserAction?: boolean
  questionHeader?: string
  questionText?: string
  questionOptions?: NormalizedQuestionOption[]
  questionMultiple?: boolean
  questionCustom?: boolean
  isSkillDraft?: boolean
  dimQuestionsList?: DimQuestion[]
  answerText?: string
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

  const batchList = () => props.dimQuestionsList ?? []
  const hasBatch = () => batchList().length > 0
  const options = () => props.questionOptions ?? []
  const isPending = () =>
    localAnswer() === null &&
    !localDismissed() &&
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

  const submitBatch = async () => {
    if (submitting() || !isPending() || !isBatchComplete()) return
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

    submitting.set(true)
    errorMsg.set(null)
    try {
      await respondNativeQuestionInteraction({
        sessionId: props.sessionId,
        messageId: props.messageId,
        toolCallId: props.toolCallId,
        response: { kind: 'question_option', optionLabel: summary, answers }
      })
      localAnswer.set(summary)
      props.onSettled?.(summary)
    } catch (error) {
      errorMsg.set(error instanceof Error ? error.message : String(error))
    } finally {
      submitting.set(false)
    }
  }

  const submitSingleOrMulti = async () => {
    if (submitting() || !isPending()) return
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

    submitting.set(true)
    errorMsg.set(null)
    try {
      await respondNativeQuestionInteraction({
        sessionId: props.sessionId,
        messageId: props.messageId,
        toolCallId: props.toolCallId,
        response: { kind: 'question_option', optionLabel }
      })
      localAnswer.set(optionLabel)
      props.onSettled?.(optionLabel)
    } catch (error) {
      errorMsg.set(error instanceof Error ? error.message : String(error))
    } finally {
      submitting.set(false)
    }
  }

  const submitCustom = async () => {
    const answerText = customAnswer().trim()
    if (!answerText || submitting() || !isPending()) return
    submitting.set(true)
    errorMsg.set(null)
    try {
      await respondNativeQuestionInteraction({
        sessionId: props.sessionId,
        messageId: props.messageId,
        toolCallId: props.toolCallId,
        response: { kind: 'question_custom', answerText }
      })
      localAnswer.set(answerText)
      props.onSettled?.(answerText)
    } catch (error) {
      errorMsg.set(error instanceof Error ? error.message : String(error))
    } finally {
      submitting.set(false)
    }
  }

  const handleCancel = async () => {
    if (submitting() || !isPending()) return
    submitting.set(true)
    errorMsg.set(null)
    try {
      await dismissNativeQuestionInteraction({
        sessionId: props.sessionId,
        messageId: props.messageId,
        toolCallId: props.toolCallId
      })
      localDismissed.set(true)
      props.onSettled?.(null)
    } catch (error) {
      errorMsg.set(error instanceof Error ? error.message : String(error))
    } finally {
      submitting.set(false)
    }
  }

  const resolvedAnswer = () => localAnswer() ?? props.answerText ?? null

  return (
    <View
      testID={`native-question-block-${props.toolCallId}`}
      class="w-full rounded-lg border border-border bg-info-bg p-3 gap-3"
    >
      <View class="flex-row items-center gap-2">
        <Icon name="help-circle" size={15} color={token('primary')} />
        <Text class="text-xs font-semibold text-foreground">
          {props.questionHeader || tr('components.messageBlockQuestionRequest.title')}
        </Text>
      </View>

      <If when={!hasBatch()}>
        <Text class="text-sm text-foreground">{props.questionText || props.content}</Text>
      </If>

      <If when={Boolean(errorMsg())}>
        <InlineError message={errorMsg()!} />
      </If>

      <If when={isPending() && hasBatch()}>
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
                          disabled={submitting()}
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
                      disabled: submitting()
                    }))}
                    onChange={(val) => updateBatchEntry(q().id, { single: val, custom: '' })}
                  />
                </If>
                <If when={q().allowCustom}>
                  <Input
                    value={getBatchEntry(q().id).custom}
                    readonly={submitting()}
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
          <View class="flex-row items-center gap-2">
            <Button
              testID={`native-question-submit-${props.toolCallId}`}
              variant="primary"
              size="sm"
              label={tr('common.confirm')}
              loading={submitting()}
              disabled={!isBatchComplete()}
              onPress={() => void submitBatch()}
            />
            <Button
              testID={`native-question-cancel-${props.toolCallId}`}
              variant="ghost"
              size="sm"
              label={tr('common.cancel')}
              disabled={submitting()}
              onPress={() => void handleCancel()}
            />
          </View>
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
                    disabled={submitting()}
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
                disabled: submitting()
              }))}
              onChange={(val) => singleSelected.set(val)}
            />
          </If>

          <If when={props.questionCustom !== false}>
            <View class="flex-row items-center gap-2">
              <Input
                value={customAnswer()}
                readonly={submitting()}
                placeholder={tr('components.messageBlockQuestionRequest.customPlaceholder')}
                class="flex-1"
                onChange={(val) => customAnswer.set(val)}
                onSubmit={() => void submitCustom()}
              />
              <Button
                variant="outline"
                size="sm"
                label={tr('components.messageBlockQuestionRequest.send')}
                disabled={submitting() || !customAnswer().trim()}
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
                loading={submitting()}
                disabled={props.questionMultiple ? multiSelected().length === 0 : !singleSelected()}
                onPress={() => void submitSingleOrMulti()}
              />
            </If>
            <Button
              testID={`native-question-cancel-${props.toolCallId}`}
              variant="ghost"
              size="sm"
              label={tr('common.cancel')}
              disabled={submitting()}
              onPress={() => void handleCancel()}
            />
          </View>
        </View>
      </If>

      <If when={!isPending() && Boolean(resolvedAnswer())}>
        <View class="gap-1 pt-1 border-t border-border">
          <Text class="text-xs font-medium text-muted-foreground">
            {tr('components.messageBlockQuestionRequest.answerLabel')}
          </Text>
          <Text class="text-xs text-foreground">{resolvedAnswer()}</Text>
        </View>
      </If>

      <If when={!isPending() && !resolvedAnswer()}>
        <Badge label={tr('components.messageBlockQuestionRequest.rejected')} variant="outline" />
      </If>
    </View>
  )
}
