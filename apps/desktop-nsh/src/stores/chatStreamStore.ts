import { computed, signal, type JSX } from 'nsh'
import { normalizeToolModeOverride, type ToolModeOverride } from '@shared/toolMode'
import type {
  MessageFile,
  PendingSessionInputRecord,
  ToolInteractionResponse,
  UserMessageInlineItem
} from '@shared/types/agent-interface'
import type { PersistedMcpToolResult } from '@shared/types/mcp'
import {
  coreStatus,
  createApprovalClient,
  createChatClient,
  createFileClient,
  createSessionClient,
  offlinePreviewMode
} from '../api'
import {
  extractToolInteractionFields,
  isInteractionInterrupted,
  isStaleDimInteractionError,
  type ToolInteractionBlockExtra
} from '../features/cli/ToolInteractionBlocks'
import { extractMcpToolResult } from '../features/mcp/McpAppView'
import { pushToast, tr } from '../ui'
import {
  activeSessionId,
  clearComposerDraft,
  consumeNewThreadDraftSession,
  createNewSession,
  discardNewThreadDraftSession,
  getComposerDraft,
  getMatchingNewThreadDraftSessionId,
  newThreadDraftSessionId,
  onActiveSessionChange,
  selectSession,
  sessions,
  updateComposerDraft,
  waitPendingNewThreadDraftSession,
  type PendingAttachment,
  type SessionSummary
} from './sessionStore'
import { chatSearchOpen } from './uiLayoutStore'
import {
  applyAcpCommandsReady,
  applyAcpConfigOptionsReady,
  applyAcpModesReady,
  cancelAcpWarmup,
  clearAcpDraftSession,
  draftDisabledAgentTools,
  draftToolModeOverride,
  ensureAcpComposerState,
  getFirstTurnGenerationSettings,
  getMatchingAcpDraftSession,
  getSessionToolModeWriteSeq,
  hydrateSessionDisabledAgentTools,
  hydrateSessionGenerationSettings,
  hydrateSessionPermissionMode,
  hydrateSessionToolMode,
  permissionMode,
  recordSessionDisabledAgentTools,
  recordSessionPermissionMode,
  recordSessionToolModeOverride,
  refreshActiveModelCapabilities,
  resetDraftDisabledAgentTools,
  resetDraftGenerationOverrides,
  resetDraftPermissionModeOverride,
  resetDraftToolModeOverride,
  resolveModelDisplayName,
  selectedModelId,
  selectedProviderId,
  selectModel,
  waitPendingSessionConfigUpdates
} from './modelCatalogStore'
import {
  agents,
  defaultChatWorkspacePath,
  selectedAgentId,
  selectedProjectPath,
  subscribeAgentsChangedEvents
} from './projectStore'

export type { PendingAttachment }

export type MessageBlockType =
  | 'content'
  | 'reasoning'
  | 'tool_call'
  | 'activity_group'
  | 'action'
  | 'approval'
  | 'question'
  | 'image'
  | 'audio'
  | 'video'
  | 'error'
  | 'guard_stop'

export interface ChatMessageBlock {
  id: string
  type: MessageBlockType
  content: string
  status?:
    | 'streaming'
    | 'pending'
    | 'success'
    | 'error'
    | 'rejected'
    | 'unconfirmed'
    | 'interrupted'
  unconfirmed?: boolean
  timestamp?: number
  toolId?: string
  toolName?: string
  toolServer?: string
  toolArgs?: string
  toolResponse?: string
  durationMs?: number
  approvalId?: string
  approvalReason?: string
  questionId?: string
  questionOptions?: string[]
  questionMultiple?: boolean
  questionCustom?: boolean
  mediaUri?: string
  mediaMime?: string
  activities?: Array<{ label: string; status: string }>
  htmlRender?: {
    title: string
    height?: number
    panelId?: string
  }
  mcpResult?: PersistedMcpToolResult
  actionType?: 'tool_call_permission' | 'question_request' | 'rate_limit' | 'output_truncated'
  interaction?: ToolInteractionBlockExtra
  truncationInfo?: {
    stopReason?: string
    canContinue?: boolean
  }
  retryInfo?: {
    attempt?: number
    maxAttempts?: number
    retryAtMs?: number
    kind?: string
    reason?: string
  }
  subagentProgress?: string
}

export interface ChatMessageItem {
  id: string
  /** Stable UI row key preserved across optimistic -> persisted handoff to prevent list flicker. */
  renderKey?: string
  sessionId: string
  role: 'user' | 'assistant'
  status?: 'pending' | 'sent' | 'error'
  truncated?: boolean
  stopReason?: string
  orderSeq?: number
  createdAt: number
  updatedAt?: number
  isStreaming?: boolean
  modelId?: string
  modelName?: string
  providerId?: string
  agentId?: string
  traceCount?: number
  variantGroupId?: string
  /** Editable text excludes the attachment labels rendered as content blocks. */
  userText?: string
  hasAttachments?: boolean
  inlineItems?: UserMessageInlineItem[]
  inputReceipt?: {
    mode: 'steer'
    readAt: number | null
    delivery?: 'accepted' | 'applied' | 'failed' | 'unknown'
  }
  variants?: ChatMessageItem[]
  blocks: ChatMessageBlock[]
}

export interface PendingApprovalItem {
  id: string
  sessionId: string
  toolName: string
  summary: string
  scope?: string
  expiresAt?: number
}

export type MermaidRendererFn = (code: string, blockId: string) => JSX.Element

const OPTIMISTIC_USER_PREFIX = '__optimistic_user_'
const OPTIMISTIC_ASSISTANT_PREFIX = '__optimistic_assistant_'
const INITIAL_MESSAGE_PAGE_SIZE = 40
const OLDER_MESSAGE_PAGE_SIZE = 40
const MAX_CACHED_MESSAGE_SESSIONS = 20

export interface MessagePaginationState {
  nextCursor: { orderSeq: number; id: string } | null
  hasMore: boolean
  loadingOlder: boolean
  error: boolean
}

export const messagesBySession = signal<Record<string, ChatMessageItem[]>>({})
export const messagePaginationBySession = signal<Record<string, MessagePaginationState>>({})
export const loadingMessagesBySession = signal<Record<string, boolean>>({})
export const streamingSessionIds = signal<Record<string, boolean>>({})
export const isSubmittingNewTurn = signal<boolean>(false)
let newTurnSubmitInFlight = false
export const autoFollow = signal(true)
export const scrollToBottomTick = signal(0)
export const chatSearchQuery = signal('')
export const chatSearchActiveIndex = signal(0)
export const chatSearchJumpTick = signal(0)

let lastChatSearchSessionId: string | null = activeSessionId()

export function resetChatSearchState(): void {
  chatSearchQuery.set('')
  chatSearchActiveIndex.set(0)
  chatSearchOpen.set(false)
}

export function syncChatSearchSession(sessionId: string | null): void {
  if (sessionId === lastChatSearchSessionId) return
  lastChatSearchSessionId = sessionId
  resetChatSearchState()
}

onActiveSessionChange((sessionId) => {
  syncChatSearchSession(sessionId)
})
export const pendingQueue = signal<string[]>([])
export const pendingInputsBySession = signal<Record<string, PendingSessionInputRecord[]>>({})
export const pendingResumeAvailableBySession = signal<Record<string, boolean>>({})
export const pendingApprovals = signal<PendingApprovalItem[]>([])
export const mermaidCustomRenderer = signal<MermaidRendererFn | null>(null)
export const infographicCustomRenderer = signal<MermaidRendererFn | null>(null)
export const htmlRenderSectionRevision = signal<Record<string, number>>({})
export const selectedVariantByMessageId = signal<Record<string, number>>({})
const acknowledgedInteractionKeys = signal<Record<string, string>>({})
const staleInteractionKeys = signal<Record<string, string>>({})
const inFlightInteractionKeys = signal<Record<string, string>>({})
const dismissedInterruptedQuestionKeys = signal<Record<string, string>>({})

export interface InterruptedQuestionInteraction {
  key: string
  sessionId: string
  messageId: string
  toolCallId: string
  content: string
  interaction: ToolInteractionBlockExtra
}

export interface PendingChatInteraction {
  key: string
  sessionId: string
  displaySessionId: string
  messageId: string
  toolCallId: string
  actionType: 'tool_call_permission' | 'question_request'
  toolName: string
  toolArgs: string
  content: string
  interaction: ToolInteractionBlockExtra
  isSubagent?: boolean
}

interface SubagentProgressPayload {
  tasks?: Array<{
    sessionId?: string | null
    waitingInteraction?: {
      type: 'permission' | 'question'
      messageId: string
      toolCallId: string
      actionBlock: Record<string, unknown>
    } | null
  }>
}

function parseSubagentProgressPayload(raw?: string): SubagentProgressPayload | null {
  if (!raw?.trim()) return null
  try {
    const parsed = JSON.parse(raw) as SubagentProgressPayload
    return Array.isArray(parsed?.tasks) ? parsed : null
  } catch {
    return null
  }
}

function buildPendingInteractionKey(parts: {
  sessionId: string
  messageId: string
  toolCallId: string
  requestIdentity?: string
}): string {
  return JSON.stringify([
    parts.sessionId,
    parts.messageId,
    parts.toolCallId,
    parts.requestIdentity ?? null
  ])
}

function pruneInteractionKeysForSession(sessionId: string): void {
  const prune = (map: Record<string, string>) => {
    let changed = false
    const next: Record<string, string> = {}
    for (const [key, ownerSid] of Object.entries(map)) {
      if (ownerSid === sessionId) {
        changed = true
      } else {
        next[key] = ownerSid
      }
    }
    return changed ? next : map
  }
  acknowledgedInteractionKeys.update(prune)
  staleInteractionKeys.update(prune)
  inFlightInteractionKeys.update(prune)
  dismissedInterruptedQuestionKeys.update(prune)
}

export function dismissInterruptedQuestion(key: string, sessionId: string): void {
  dismissedInterruptedQuestionKeys.update((map) => ({ ...map, [key]: sessionId }))
}

export interface ChatSearchMatch {
  messageIndex: number
  messageId: string
  blockId: string
  occurrenceInBlock: number
}

export const activePendingInputs = computed<PendingSessionInputRecord[]>(() => {
  const sid = activeSessionId()
  if (!sid) return []
  return (pendingInputsBySession()[sid] ?? []).filter(
    (item) => item.mode === 'queue' && item.state !== 'consumed' && item.state !== 'claimed'
  )
})

export const activePendingResumeAvailable = computed<boolean>(() => {
  const sid = activeSessionId()
  if (!sid) return false
  if (isActiveStreaming()) return false
  if (pendingResumeAvailableBySession()[sid]) return true
  return activePendingInputs().some((item) => item.state === 'pending')
})

export function resolveAgentOrModelDisplayName(options: {
  agentId?: string | null
  providerId?: string | null
  modelId?: string | null
}): string {
  const agent = options.agentId
    ? agents().find((a) => a.id === options.agentId)
    : options.modelId
      ? agents().find((a) => a.id === options.modelId)
      : undefined
  if (agent && (agent.type === 'acp' || options.providerId === 'acp')) {
    return agent.name || 'ACP Agent'
  }
  const byModel = resolveModelDisplayName(options.modelId, options.providerId)
  if (byModel) {
    const acpById = agents().find((a) => a.type === 'acp' && a.id === byModel)
    if (acpById) return acpById.name
    return byModel
  }
  return agent?.name || 'DeepChat'
}

export function requestScrollToBottom(): void {
  autoFollow.set(true)
  scrollToBottomTick.update((n) => n + 1)
}

function setSessionGeneratingState(
  sessionId: string,
  generating: boolean,
  status?: SessionSummary['status']
): void {
  streamingSessionIds.update((m) => ({ ...m, [sessionId]: generating }))
  const nextStatus: SessionSummary['status'] = status ?? (generating ? 'generating' : 'idle')
  sessions.update((list) =>
    list.map((s) =>
      s.id === sessionId
        ? {
            ...s,
            status: nextStatus,
            isGenerating: generating
          }
        : s
    )
  )
}

function clearStreamingFlagsOnMessages(
  sessionId: string,
  options?: { cancelPendingInteractions?: boolean }
): void {
  messagesBySession.update((map) => {
    const list = map[sessionId]
    if (!list || list.length === 0) return map
    let changed = false
    const cleaned: ChatMessageItem[] = []
    for (const msg of list) {
      if (msg.id.startsWith(OPTIMISTIC_ASSISTANT_PREFIX) && msg.blocks.length === 0) {
        changed = true
        continue
      }
      let nextBlocks = msg.blocks
      if (options?.cancelPendingInteractions) {
        let blocksChanged = false
        const updatedBlocks = msg.blocks.map((blk) => {
          const isPendingAction =
            (blk.type === 'approval' ||
              blk.type === 'question' ||
              (blk.type === 'action' &&
                (blk.actionType === 'tool_call_permission' ||
                  blk.actionType === 'question_request'))) &&
            blk.status === 'pending' &&
            blk.interaction?.needsUserAction !== false
          if (!isPendingAction) return blk
          blocksChanged = true
          return {
            ...blk,
            status: 'rejected' as const,
            interaction: {
              ...blk.interaction,
              needsUserAction: false
            }
          }
        })
        if (blocksChanged) {
          nextBlocks = updatedBlocks
          changed = true
        }
      }
      if (msg.isStreaming || nextBlocks !== msg.blocks) {
        changed = true
        cleaned.push({ ...msg, isStreaming: false, blocks: nextBlocks })
      } else {
        cleaned.push(msg)
      }
    }
    return changed ? { ...map, [sessionId]: cleaned } : map
  })
}

const sessionMutationRevisions = new Map<string, number>()
/** Tracks client-initiated turns awaiting Core's `generating` / `turn/start` ack so pre-turn `idle` echoes never drop the optimistic assistant row. */
const pendingTurnAckBySession = new Map<string, number>()
const PENDING_TURN_ACK_TTL_MS = 30_000

function markPendingTurnAck(sessionId: string): void {
  pendingTurnAckBySession.set(sessionId, Date.now())
}

function clearPendingTurnAck(sessionId: string): void {
  pendingTurnAckBySession.delete(sessionId)
}

function isAwaitingCoreTurnAck(sessionId: string): boolean {
  const startedAt = pendingTurnAckBySession.get(sessionId)
  if (startedAt === undefined) return false
  if (Date.now() - startedAt > PENDING_TURN_ACK_TTL_MS) {
    pendingTurnAckBySession.delete(sessionId)
    return false
  }
  return true
}

export function handleSessionStatusEvent(payload: {
  sessionId: string
  status: SessionSummary['status']
}): void {
  const sid = payload.sessionId
  if (!sid) return
  const prev = sessions().find((s) => s.id === sid)
  const isGenerating = payload.status === 'generating'
  if (isGenerating) {
    clearPendingTurnAck(sid)
  } else if (payload.status === 'idle' && isAwaitingCoreTurnAck(sid)) {
    // Ignore Core's initial/pre-turn `idle` echo (e.g. DimDesktopProjection's undefined -> idle
    // on input-representation before turn/start) so the loading assistant card never vanishes.
    return
  } else {
    clearPendingTurnAck(sid)
  }
  const nextStatus: SessionSummary['status'] =
    !isGenerating && payload.status === 'idle' && prev?.isGenerating && sid !== activeSessionId()
      ? 'completed'
      : payload.status
  setSessionGeneratingState(sid, isGenerating, nextStatus)
  if (!isGenerating) {
    clearStreamingFlagsOnMessages(sid)
  }
}

function getSessionMutationRevision(sessionId: string): number {
  return sessionMutationRevisions.get(sessionId) ?? 0
}

function bumpSessionMutationRevision(sessionId: string): number {
  const next = getSessionMutationRevision(sessionId) + 1
  sessionMutationRevisions.set(sessionId, next)
  return next
}

interface StreamSessionTracker {
  currentRequestId: string | null
  currentUpdatedAt: number
  currentRevision: number
  settledRequestIds: Set<string>
}

const streamTrackers = new Map<string, StreamSessionTracker>()

function getStreamTracker(sessionId: string): StreamSessionTracker {
  let tracker = streamTrackers.get(sessionId)
  if (!tracker) {
    tracker = {
      currentRequestId: null,
      currentUpdatedAt: 0,
      currentRevision: -1,
      settledRequestIds: new Set()
    }
    streamTrackers.set(sessionId, tracker)
  }
  return tracker
}

function acceptStreamSnapshot(
  sessionId: string,
  requestId: string | undefined,
  updatedAt: number,
  revision: number | undefined
): boolean {
  if (!requestId) return true
  const tracker = getStreamTracker(sessionId)
  if (tracker.settledRequestIds.has(requestId)) {
    return false
  }
  if (tracker.currentRequestId === requestId) {
    if (typeof revision === 'number' && revision < tracker.currentRevision) {
      return false
    }
    if (typeof revision !== 'number' && updatedAt > 0 && updatedAt < tracker.currentUpdatedAt) {
      return false
    }
  }
  tracker.currentRequestId = requestId
  tracker.currentUpdatedAt = updatedAt
  tracker.currentRevision = typeof revision === 'number' ? revision : tracker.currentRevision + 1
  return true
}

function settleStreamRequest(sessionId: string, requestId: string | undefined): void {
  if (!requestId) return
  const tracker = getStreamTracker(sessionId)
  tracker.settledRequestIds.add(requestId)
  if (tracker.settledRequestIds.size > 64) {
    const oldest = tracker.settledRequestIds.values().next().value
    if (oldest) tracker.settledRequestIds.delete(oldest)
  }
  if (tracker.currentRequestId === requestId) {
    tracker.currentRequestId = null
    tracker.currentUpdatedAt = 0
    tracker.currentRevision = -1
  }
}

function isEphemeralStreamMessageId(messageId?: string | null): boolean {
  return Boolean(messageId && messageId.startsWith('__rate_limit__:'))
}

const cachedSessionTouchOrder: string[] = []

function touchCachedSession(sessionId: string): void {
  const idx = cachedSessionTouchOrder.indexOf(sessionId)
  if (idx !== -1) cachedSessionTouchOrder.splice(idx, 1)
  cachedSessionTouchOrder.push(sessionId)
  while (cachedSessionTouchOrder.length > MAX_CACHED_MESSAGE_SESSIONS) {
    const oldest = cachedSessionTouchOrder.shift()
    if (!oldest || oldest === activeSessionId() || streamingSessionIds()[oldest]) continue
    messagesBySession.update((map) => {
      if (!(oldest in map)) return map
      const next = { ...map }
      delete next[oldest]
      return next
    })
    messagePaginationBySession.update((map) => {
      if (!(oldest in map)) return map
      const next = { ...map }
      delete next[oldest]
      return next
    })
  }
}

function hasRenderableAssistantBlocks(blocks: readonly ChatMessageBlock[]): boolean {
  return blocks.some(
    (b) =>
      b.type === 'tool_call' ||
      b.type === 'activity_group' ||
      b.type === 'action' ||
      b.type === 'approval' ||
      b.type === 'question' ||
      b.type === 'image' ||
      b.type === 'audio' ||
      b.type === 'video' ||
      b.type === 'error' ||
      b.type === 'guard_stop' ||
      b.content.trim().length > 0
  )
}

export function groupAssistantVariants(list: ChatMessageItem[]): ChatMessageItem[] {
  const result: ChatMessageItem[] = []
  for (const msg of list) {
    const prev = result.length > 0 ? result[result.length - 1] : null
    const sharesExplicitVariantGroup = Boolean(
      msg.role === 'assistant' &&
        prev &&
        prev.role === 'assistant' &&
        msg.variantGroupId &&
        prev.variantGroupId &&
        msg.variantGroupId === prev.variantGroupId &&
        !msg.id.startsWith(OPTIMISTIC_ASSISTANT_PREFIX) &&
        !prev.id.startsWith(OPTIMISTIC_ASSISTANT_PREFIX)
    )
    if (sharesExplicitVariantGroup && prev) {
      const prevVariants = prev.variants ? [...prev.variants] : [prev]
      prevVariants.push(msg)
      result[result.length - 1] = {
        ...msg,
        variants: prevVariants
      }
      continue
    }
    result.push(msg)
  }
  return result
}

export function shouldRenderAssistantErrorFallback(msg: ChatMessageItem): boolean {
  if (msg.role !== 'assistant') return false
  if (msg.isStreaming) return false
  if (msg.status !== 'error') return false
  return !msg.blocks.some(
    (b) => b.type === 'error' || b.type === 'guard_stop' || isInteractionInterrupted(b)
  )
}

export const activeMessages = computed<ChatMessageItem[]>(() => {
  const sid = activeSessionId()
  if (!sid) return []
  const filtered = (messagesBySession()[sid] ?? []).filter(
    (m) =>
      m.role !== 'assistant' ||
      Boolean(m.isStreaming) ||
      m.status === 'error' ||
      hasRenderableAssistantBlocks(m.blocks)
  )
  return groupAssistantVariants(filtered)
})

export const activePendingInteractions = computed<PendingChatInteraction[]>(() => {
  const sid = activeSessionId()
  if (!sid) return []
  const ack = acknowledgedInteractionKeys()
  const stale = staleInteractionKeys()
  const selectedVariants = selectedVariantByMessageId()
  const list: PendingChatInteraction[] = []

  for (const rawMsg of activeMessages()) {
    if (rawMsg.role !== 'assistant') continue
    const variants = rawMsg.variants
    const variantIdx = variants
      ? typeof selectedVariants[rawMsg.id] === 'number' &&
        selectedVariants[rawMsg.id] >= 0 &&
        selectedVariants[rawMsg.id] < variants.length
        ? selectedVariants[rawMsg.id]
        : variants.length - 1
      : 0
    const msg = variants ? (variants[variantIdx] ?? rawMsg) : rawMsg

    for (const blk of msg.blocks) {
      const isPermission =
        blk.type === 'approval' ||
        (blk.type === 'action' && blk.actionType === 'tool_call_permission')
      const isQuestion =
        blk.type === 'question' || (blk.type === 'action' && blk.actionType === 'question_request')
      if (!isPermission && !isQuestion) continue
      if (
        blk.status !== 'pending' ||
        blk.interaction?.needsUserAction === false ||
        blk.interaction?.interrupted === true
      ) {
        continue
      }

      const actionType: 'tool_call_permission' | 'question_request' = isQuestion
        ? 'question_request'
        : 'tool_call_permission'
      const toolCallId = isQuestion
        ? (blk.questionId ?? blk.toolId ?? blk.id)
        : (blk.toolId ?? blk.id)
      if (!toolCallId) continue

      const interaction: ToolInteractionBlockExtra = blk.interaction ?? {
        actionType,
        needsUserAction: true,
        permissionRequestId: blk.approvalId,
        questionOptionsList: (blk.questionOptions ?? []).map((label) => ({
          label,
          rawLabel: label
        })),
        questionMultiple: blk.questionMultiple,
        questionCustom: blk.questionCustom
      }
      const key = buildPendingInteractionKey({
        sessionId: msg.sessionId,
        messageId: msg.id,
        toolCallId,
        requestIdentity: interaction.dimRequestId ?? interaction.permissionRequestId
      })
      if (ack[key] || stale[key]) continue

      list.push({
        key,
        sessionId: msg.sessionId,
        displaySessionId: sid,
        messageId: msg.id,
        toolCallId,
        actionType,
        toolName: blk.toolName ?? '',
        toolArgs: blk.toolArgs ?? '',
        content: blk.content,
        interaction
      })
    }

    for (const blk of msg.blocks) {
      if (blk.type !== 'tool_call' || blk.toolName !== 'subagent_orchestrator') continue
      const progress = parseSubagentProgressPayload(blk.subagentProgress)
      if (!progress?.tasks?.length) continue
      for (const task of progress.tasks) {
        const waiting = task.waitingInteraction
        if (!waiting?.actionBlock || !task.sessionId) continue
        const rawBlock = waiting.actionBlock
        const rawToolCall =
          rawBlock.tool_call &&
          typeof rawBlock.tool_call === 'object' &&
          !Array.isArray(rawBlock.tool_call)
            ? (rawBlock.tool_call as Record<string, unknown>)
            : undefined
        const actionType: 'tool_call_permission' | 'question_request' =
          waiting.type === 'question' ? 'question_request' : 'tool_call_permission'
        const interaction = extractToolInteractionFields({
          ...rawBlock,
          type: 'action',
          action_type: actionType
        })
        if (
          (typeof rawBlock.status === 'string' && rawBlock.status !== 'pending') ||
          interaction.needsUserAction === false ||
          interaction.interrupted === true
        ) {
          continue
        }
        const key = buildPendingInteractionKey({
          sessionId: task.sessionId,
          messageId: waiting.messageId,
          toolCallId: waiting.toolCallId,
          requestIdentity: interaction.dimRequestId ?? interaction.permissionRequestId
        })
        if (ack[key] || stale[key]) continue
        list.push({
          key,
          sessionId: task.sessionId,
          displaySessionId: sid,
          messageId: waiting.messageId,
          toolCallId: waiting.toolCallId,
          actionType,
          toolName:
            typeof rawToolCall?.name === 'string' && rawToolCall.name
              ? rawToolCall.name
              : (blk.toolName ?? ''),
          toolArgs: typeof rawToolCall?.params === 'string' ? rawToolCall.params : '',
          content:
            actionType === 'question_request' && interaction.questionText
              ? interaction.questionText
              : typeof rawBlock.content === 'string'
                ? rawBlock.content
                : '',
          interaction,
          isSubagent: true
        })
      }
    }
  }

  return list
})

export const activePendingInteraction = computed<PendingChatInteraction | null>(
  () => activePendingInteractions()[0] ?? null
)

export const activeInterruptedQuestion = computed<InterruptedQuestionInteraction | null>(() => {
  const sid = activeSessionId()
  if (!sid) return null
  if (isActiveStreaming()) return null
  if (activePendingInteractions().length > 0) return null
  const msgs = activeMessages()
  if (msgs.length === 0) return null
  const lastMsg = msgs[msgs.length - 1]
  if (!lastMsg || lastMsg.role !== 'assistant' || lastMsg.isStreaming) return null
  const selectedVariants = selectedVariantByMessageId()
  const variants = lastMsg.variants
  const variantIdx = variants
    ? typeof selectedVariants[lastMsg.id] === 'number' &&
      selectedVariants[lastMsg.id] >= 0 &&
      selectedVariants[lastMsg.id] < variants.length
      ? selectedVariants[lastMsg.id]
      : variants.length - 1
    : 0
  const msg = variants ? (variants[variantIdx] ?? lastMsg) : lastMsg
  if (msg.isStreaming) return null
  const dismissed = dismissedInterruptedQuestionKeys()

  for (let i = msg.blocks.length - 1; i >= 0; i -= 1) {
    const blk = msg.blocks[i]
    const isQuestion =
      blk.type === 'question' || (blk.type === 'action' && blk.actionType === 'question_request')
    if (!isQuestion) continue
    if (blk.interaction?.answerText) continue
    const isInterrupted = isInteractionInterrupted(blk) || blk.interaction?.recoverable === true
    if (!isInterrupted) continue
    if (blk.interaction?.recoverable === false) continue
    const toolCallId = blk.questionId ?? blk.toolId ?? blk.id
    if (!toolCallId) continue
    const key = buildPendingInteractionKey({
      sessionId: msg.sessionId,
      messageId: msg.id,
      toolCallId,
      requestIdentity: blk.interaction?.dimRequestId
    })
    if (dismissed[key]) continue
    return {
      key,
      sessionId: msg.sessionId,
      messageId: msg.id,
      toolCallId,
      content: blk.content,
      interaction: {
        ...blk.interaction,
        actionType: 'question_request',
        needsUserAction: false,
        interrupted: true,
        recoverable: true
      }
    }
  }
  return null
})

export const isHandlingPendingInteraction = computed<boolean>(() => {
  const sid = activeSessionId()
  if (!sid) return false
  const inFlight = inFlightInteractionKeys()
  const active = activePendingInteraction()
  if (active && inFlight[active.key]) return true
  return Object.values(inFlight).some((ownerSid) => ownerSid === sid)
})

function settleLocalInteractionBlock(
  interaction: PendingChatInteraction,
  patch: { status: 'success' | 'rejected'; answerText?: string; permissionResolution?: string }
): void {
  if (interaction.isSubagent) return
  messagesBySession.update((map) => {
    const list = map[interaction.displaySessionId]
    if (!list) return map
    let changed = false
    const nextList = list.map((msg) => {
      if (msg.id !== interaction.messageId) return msg
      let msgChanged = false
      const nextBlocks = msg.blocks.map((blk) => {
        const matchId =
          interaction.actionType === 'question_request'
            ? (blk.questionId ?? blk.toolId ?? blk.id)
            : (blk.toolId ?? blk.id)
        if (matchId !== interaction.toolCallId) return blk
        const matchesKind =
          interaction.actionType === 'question_request'
            ? blk.type === 'question' ||
              (blk.type === 'action' && blk.actionType === 'question_request')
            : blk.type === 'approval' ||
              (blk.type === 'action' && blk.actionType === 'tool_call_permission')
        if (!matchesKind) return blk
        if (
          interaction.interaction.permissionRequestId &&
          interaction.interaction.permissionRequestId !==
            (blk.interaction?.permissionRequestId ?? blk.approvalId)
        )
          return blk
        msgChanged = true
        return {
          ...blk,
          status: patch.status,
          interaction: {
            ...blk.interaction,
            needsUserAction: false,
            ...(patch.permissionResolution
              ? { permissionResolution: patch.permissionResolution }
              : {}),
            ...(patch.answerText !== undefined ? { answerText: patch.answerText } : {})
          }
        }
      })
      if (!msgChanged) return msg
      changed = true
      return { ...msg, blocks: nextBlocks }
    })
    return changed ? { ...map, [interaction.displaySessionId]: nextList } : map
  })
}

export function markPendingInteractionStale(interaction: PendingChatInteraction): void {
  staleInteractionKeys.update((map) => ({
    ...map,
    [interaction.key]: interaction.displaySessionId
  }))
  if (coreStatus().state === 'ready' && interaction.displaySessionId === activeSessionId()) {
    void loadSessionMessages(interaction.displaySessionId)
  }
}

export async function respondToPendingInteraction(
  interaction: PendingChatInteraction,
  response: ToolInteractionResponse
): Promise<boolean> {
  if (inFlightInteractionKeys()[interaction.key]) return false
  const isNativeQuestion =
    interaction.actionType === 'question_request' &&
    typeof interaction.interaction.dimRequestId === 'string'

  inFlightInteractionKeys.update((map) => ({
    ...map,
    [interaction.key]: interaction.displaySessionId
  }))
  try {
    if (coreStatus().state === 'ready') {
      const permissionRequestId = interaction.interaction.permissionRequestId
      const payloadResponse: ToolInteractionResponse =
        response.kind === 'permission' && permissionRequestId
          ? { ...response, permissionRequestId }
          : response
      const result = await createChatClient().respondToolInteraction({
        sessionId: interaction.sessionId,
        messageId: interaction.messageId,
        toolCallId: interaction.toolCallId,
        response: payloadResponse
      })
      if (interaction.interaction.acpOptions && !result.resumed && !result.handledInline) {
        markPendingInteractionStale(interaction)
        return false
      }
      if (
        isNativeQuestion ||
        (interaction.actionType === 'tool_call_permission' &&
          (result.resumed || result.handledInline))
      ) {
        acknowledgedInteractionKeys.update((map) => ({
          ...map,
          [interaction.key]: interaction.displaySessionId
        }))
      }
    } else if (offlinePreviewMode()) {
      acknowledgedInteractionKeys.update((map) => ({
        ...map,
        [interaction.key]: interaction.displaySessionId
      }))
    } else {
      throw new Error('Headless Core is unavailable.')
    }

    const resolvedStatus: 'success' | 'rejected' =
      response.kind === 'permission'
        ? response.granted
          ? 'success'
          : 'rejected'
        : response.kind === 'question_other'
          ? 'rejected'
          : 'success'
    const answerText =
      response.kind === 'question_option'
        ? response.optionLabel
        : response.kind === 'question_custom'
          ? response.answerText
          : undefined
    const permissionResolution =
      response.kind === 'permission' && interaction.interaction.acpOptions
        ? response.cancelled
          ? 'cancelled'
          : interaction.interaction.acpOptions.find((o) => o.optionId === response.optionId)?.kind
        : undefined
    settleLocalInteractionBlock(interaction, {
      status: resolvedStatus,
      answerText,
      permissionResolution
    })
    return true
  } catch (error) {
    if (isStaleDimInteractionError(error)) {
      markPendingInteractionStale(interaction)
      return false
    }
    throw error
  } finally {
    inFlightInteractionKeys.update((map) => {
      if (!(interaction.key in map)) return map
      const next = { ...map }
      delete next[interaction.key]
      return next
    })
    if (
      coreStatus().state === 'ready' &&
      !isNativeQuestion &&
      interaction.displaySessionId === activeSessionId()
    ) {
      void loadSessionMessages(interaction.displaySessionId)
    }
  }
}

export async function dismissPendingInteraction(
  interaction: PendingChatInteraction
): Promise<boolean> {
  if (inFlightInteractionKeys()[interaction.key]) return false
  inFlightInteractionKeys.update((map) => ({
    ...map,
    [interaction.key]: interaction.displaySessionId
  }))
  try {
    if (coreStatus().state === 'ready') {
      await createChatClient().dismissToolInteraction({
        sessionId: interaction.sessionId,
        messageId: interaction.messageId,
        toolCallId: interaction.toolCallId
      })
    } else if (!offlinePreviewMode()) {
      throw new Error('Headless Core is unavailable.')
    }
    acknowledgedInteractionKeys.update((map) => ({
      ...map,
      [interaction.key]: interaction.displaySessionId
    }))
    settleLocalInteractionBlock(interaction, { status: 'rejected' })
    return true
  } catch (error) {
    if (isStaleDimInteractionError(error)) {
      markPendingInteractionStale(interaction)
      return false
    }
    throw error
  } finally {
    inFlightInteractionKeys.update((map) => {
      if (!(interaction.key in map)) return map
      const next = { ...map }
      delete next[interaction.key]
      return next
    })
    if (coreStatus().state === 'ready' && interaction.displaySessionId === activeSessionId()) {
      void loadSessionMessages(interaction.displaySessionId)
    }
  }
}

export const activeSearchMatches = computed<ChatSearchMatch[]>(() => {
  const q = chatSearchQuery().trim().toLowerCase()
  if (!q) return []
  const matches: ChatSearchMatch[] = []
  const msgs = activeMessages()
  for (let mIdx = 0; mIdx < msgs.length; mIdx += 1) {
    const msg = msgs[mIdx]
    for (const blk of msg.blocks) {
      const text = (blk.content || '').toLowerCase()
      if (!text) continue
      let pos = 0
      let occ = 0
      while (pos <= text.length - q.length) {
        const hit = text.indexOf(q, pos)
        if (hit === -1) break
        matches.push({
          messageIndex: mIdx,
          messageId: msg.id,
          blockId: blk.id,
          occurrenceInBlock: occ
        })
        occ += 1
        pos = hit + Math.max(1, q.length)
      }
    }
  }
  return matches
})

export function stepChatSearchMatch(delta: 1 | -1): void {
  const total = activeSearchMatches().length
  if (total === 0) {
    if (chatSearchActiveIndex() !== 0) {
      chatSearchActiveIndex.set(0)
    }
    return
  }
  const current = chatSearchActiveIndex()
  const base = current >= 0 && current < total ? current : 0
  const next = (base + delta + total) % total
  chatSearchActiveIndex.set(next)
  chatSearchJumpTick.update((n) => n + 1)
}

export const isActiveMessagesLoading = computed<boolean>(() => {
  const sid = activeSessionId()
  return sid ? Boolean(loadingMessagesBySession()[sid]) : false
})

export const activeMessagesHasMore = computed<boolean>(() => {
  const sid = activeSessionId()
  return sid ? Boolean(messagePaginationBySession()[sid]?.hasMore) : false
})

export const isActiveLoadingOlderMessages = computed<boolean>(() => {
  const sid = activeSessionId()
  return sid ? Boolean(messagePaginationBySession()[sid]?.loadingOlder) : false
})

export const activeOlderMessagesError = computed<boolean>(() => {
  const sid = activeSessionId()
  return sid ? Boolean(messagePaginationBySession()[sid]?.error) : false
})

export const isActiveStreaming = computed<boolean>(() => {
  const sid = activeSessionId()
  return sid ? Boolean(streamingSessionIds()[sid]) : false
})

function sortChatMessages(list: ChatMessageItem[]): ChatMessageItem[] {
  return [...list].sort((a, b) => {
    const aSeq = typeof a.orderSeq === 'number' ? a.orderSeq : Number.MAX_SAFE_INTEGER
    const bSeq = typeof b.orderSeq === 'number' ? b.orderSeq : Number.MAX_SAFE_INTEGER
    if (aSeq !== bSeq) return aSeq - bSeq
    if (a.createdAt !== b.createdAt) return a.createdAt - b.createdAt
    return a.id < b.id ? -1 : a.id > b.id ? 1 : 0
  })
}

function nextOrderSeqFor(list: ChatMessageItem[]): number {
  let max = 0
  for (const item of list) {
    if (typeof item.orderSeq === 'number' && Number.isFinite(item.orderSeq)) {
      max = Math.max(max, item.orderSeq)
    }
  }
  return max + 1
}

export function appendMessage(sessionId: string, msg: ChatMessageItem): void {
  messagesBySession.update((map) => {
    const current = map[sessionId] ?? []
    const withSeq: ChatMessageItem =
      typeof msg.orderSeq === 'number' ? msg : { ...msg, orderSeq: nextOrderSeqFor(current) }
    return {
      ...map,
      [sessionId]: sortChatMessages([...current, withSeq])
    }
  })
}

export function updateAssistantMessage(
  sessionId: string,
  messageId: string,
  updater: (msg: ChatMessageItem) => ChatMessageItem
): void {
  messagesBySession.update((map) => {
    const list = map[sessionId] ?? []
    return {
      ...map,
      [sessionId]: list.map((m) => (m.id === messageId ? updater(m) : m))
    }
  })
}

function parseJsonRecord(raw: unknown): Record<string, unknown> {
  if (!raw) return {}
  if (typeof raw === 'object' && !Array.isArray(raw)) {
    return raw as Record<string, unknown>
  }
  if (typeof raw === 'string') {
    try {
      const parsed = JSON.parse(raw)
      if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
        return parsed as Record<string, unknown>
      }
    } catch {
      return {}
    }
  }
  return {}
}

function extractRetryInfo(
  extra?: Record<string, unknown>
): ChatMessageBlock['retryInfo'] | undefined {
  if (!extra) return undefined
  const attempt =
    typeof extra.retryAttempt === 'number' && Number.isFinite(extra.retryAttempt)
      ? extra.retryAttempt
      : undefined
  const maxAttempts =
    typeof extra.retryMaxAttempts === 'number' && Number.isFinite(extra.retryMaxAttempts)
      ? extra.retryMaxAttempts
      : undefined
  const retryAtMs =
    typeof extra.retryAtMs === 'number' && Number.isFinite(extra.retryAtMs)
      ? extra.retryAtMs
      : undefined
  const kind = typeof extra.retryKind === 'string' ? extra.retryKind : undefined
  const reason = typeof extra.retryReason === 'string' ? extra.retryReason : undefined
  if (
    attempt === undefined &&
    maxAttempts === undefined &&
    retryAtMs === undefined &&
    !kind &&
    !reason
  ) {
    return undefined
  }
  return { attempt, maxAttempts, retryAtMs, kind, reason }
}

function extractTruncationInfo(
  extra?: Record<string, unknown>,
  actionType?: string
): ChatMessageBlock['truncationInfo'] | undefined {
  if (actionType !== 'output_truncated' && extra?.truncated !== true) return undefined
  const stopReason =
    typeof extra?.stopReason === 'string' && extra.stopReason.trim()
      ? extra.stopReason.trim()
      : typeof extra?.stop_reason === 'string' && extra.stop_reason.trim()
        ? extra.stop_reason.trim()
        : undefined
  const canContinue = extra?.canContinue !== false
  return { stopReason, canContinue }
}

function normalizeBlockStatus(raw: unknown): ChatMessageBlock['status'] {
  if (raw === 'error') return 'error'
  if (raw === 'unconfirmed') return 'unconfirmed'
  if (raw === 'interrupted') return 'interrupted'
  if (raw === 'rejected' || raw === 'denied') return 'rejected'
  if (raw === 'loading' || raw === 'streaming') return 'streaming'
  if (raw === 'pending') return 'pending'
  if (raw === 'granted') return 'success'
  return 'success'
}

interface RawMessageLike {
  id: string
  role: string
  content: unknown
  status?: string
  orderSeq?: number
  createdAt?: number
  updatedAt?: number
  metadata?: unknown
  traceCount?: number
}

function settleTerminalBlocks(blocks: ChatMessageBlock[], isError: boolean): ChatMessageBlock[] {
  let changed = false
  const next = blocks.map((blk) => {
    if (blk.status !== 'streaming' && blk.status !== 'pending') return blk
    changed = true
    const isQuestion =
      blk.type === 'question' || (blk.type === 'action' && blk.actionType === 'question_request')
    const isPermission =
      blk.type === 'approval' ||
      (blk.type === 'action' && blk.actionType === 'tool_call_permission')
    if (isQuestion) {
      return {
        ...blk,
        status: isError ? ('error' as const) : ('rejected' as const),
        interaction: {
          ...blk.interaction,
          needsUserAction: false,
          ...(isError ? { interrupted: true, recoverable: true } : {})
        }
      }
    }
    if (isPermission) {
      return {
        ...blk,
        status: 'rejected' as const,
        interaction: {
          ...blk.interaction,
          needsUserAction: false
        }
      }
    }
    if (blk.type === 'tool_call') {
      return {
        ...blk,
        status: isError && !blk.toolResponse ? ('error' as const) : ('success' as const)
      }
    }
    return {
      ...blk,
      status: 'success' as const
    }
  })
  return changed ? next : blocks
}

export function mapPersistedMessageRecord(
  raw: RawMessageLike,
  sessionId: string,
  fallbackMeta?: { providerId?: string | null; modelId?: string | null; agentId?: string | null }
): ChatMessageItem {
  const role: 'user' | 'assistant' = raw.role === 'user' ? 'user' : 'assistant'
  const msgStatus: ChatMessageItem['status'] =
    raw.status === 'pending' || raw.status === 'sent' || raw.status === 'error'
      ? raw.status
      : undefined
  const isTerminalAssistant =
    role === 'assistant' && (msgStatus === 'error' || msgStatus === 'sent')
  const meta = parseJsonRecord(raw.metadata)
  const metaModelId =
    (typeof meta.model === 'string' && meta.model) ||
    (typeof meta.modelId === 'string' && meta.modelId) ||
    (typeof meta.model_id === 'string' && meta.model_id) ||
    fallbackMeta?.modelId ||
    undefined
  const metaProviderId =
    (typeof meta.provider === 'string' && meta.provider) ||
    (typeof meta.providerId === 'string' && meta.providerId) ||
    fallbackMeta?.providerId ||
    undefined
  const modelName =
    role === 'assistant'
      ? resolveAgentOrModelDisplayName({
          agentId: fallbackMeta?.agentId,
          providerId: metaProviderId,
          modelId: metaModelId
        })
      : undefined

  let blocks: ChatMessageBlock[] = []
  let userText: string | undefined
  let hasAttachments = false
  let inlineItems: UserMessageInlineItem[] | undefined
  try {
    const parsed = typeof raw.content === 'string' ? JSON.parse(raw.content) : raw.content
    if (Array.isArray(parsed)) {
      for (let idx = 0; idx < parsed.length; idx += 1) {
        const b = parsed[idx] as Record<string, unknown>
        const rawType = typeof b.type === 'string' ? b.type : 'content'
        const isReasoning =
          rawType === 'reasoning_content' ||
          rawType === 'artifact-thinking' ||
          rawType === 'reasoning'
        const contentStr =
          typeof b.content === 'string' ? b.content : b.content ? JSON.stringify(b.content) : ''
        if (isReasoning && contentStr.trim().length === 0) {
          continue
        }
        const toolCall = (b.tool_call as Record<string, unknown> | undefined) ?? undefined
        const extra = (b.extra as Record<string, unknown> | undefined) ?? undefined
        const actionType =
          typeof b.action_type === 'string'
            ? (b.action_type as ChatMessageBlock['actionType'])
            : undefined
        const imageData = b.image_data as { data?: string; mimeType?: string } | undefined
        const reasoningTime = b.reasoning_time as { start?: number; end?: number } | undefined
        const durationMs =
          reasoningTime &&
          typeof reasoningTime.start === 'number' &&
          typeof reasoningTime.end === 'number' &&
          reasoningTime.end >= reasoningTime.start
            ? reasoningTime.end - reasoningTime.start
            : undefined
        const rawHtmlRender = toolCall?.htmlRender as
          | { title?: string; height?: number; panelId?: string }
          | undefined
        const htmlRender =
          rawHtmlRender && typeof rawHtmlRender.title === 'string'
            ? {
                title: rawHtmlRender.title,
                height: typeof rawHtmlRender.height === 'number' ? rawHtmlRender.height : undefined,
                panelId:
                  typeof rawHtmlRender.panelId === 'string' ? rawHtmlRender.panelId : undefined
              }
            : undefined

        let resolvedType: MessageBlockType = isReasoning
          ? 'reasoning'
          : (rawType as MessageBlockType)
        let questionOptions: string[] | undefined
        if (rawType === 'action' && actionType === 'question_request') {
          resolvedType = 'question'
          const rawOpts = extra?.questionOptions
          if (Array.isArray(rawOpts)) {
            questionOptions = rawOpts.map((o) =>
              typeof o === 'string' ? o : String((o as { label?: string }).label ?? '')
            )
          } else if (typeof rawOpts === 'string') {
            try {
              const arr = JSON.parse(rawOpts) as Array<{ label?: string } | string>
              if (Array.isArray(arr)) {
                questionOptions = arr.map((o) =>
                  typeof o === 'string' ? o : String(o.label ?? '')
                )
              }
            } catch {
              // ignore
            }
          }
        } else if (rawType === 'action' && actionType === 'tool_call_permission') {
          resolvedType = 'approval'
        }

        const mediaUri =
          typeof b.mediaUri === 'string'
            ? b.mediaUri
            : imageData?.data
              ? imageData.data.startsWith('data:') ||
                imageData.data.startsWith('http') ||
                imageData.data.startsWith('imgcache://') ||
                imageData.data.startsWith('file://')
                ? imageData.data
                : `data:${imageData.mimeType || 'image/png'};base64,${imageData.data}`
              : undefined

        const isUnconfirmedTool =
          resolvedType === 'tool_call' &&
          (b.status === 'unconfirmed' || extra?.unconfirmed === true)
        let blockStatus = isUnconfirmedTool ? 'unconfirmed' : normalizeBlockStatus(b.status)
        let blockInteraction =
          resolvedType === 'approval' || resolvedType === 'question' || rawType === 'action'
            ? extractToolInteractionFields(b)
            : undefined
        if (isTerminalAssistant && (blockStatus === 'streaming' || blockStatus === 'pending')) {
          if (
            resolvedType === 'approval' ||
            resolvedType === 'question' ||
            (rawType === 'action' &&
              (actionType === 'tool_call_permission' || actionType === 'question_request'))
          ) {
            blockStatus = 'rejected'
            blockInteraction = {
              ...blockInteraction,
              needsUserAction: false
            }
          } else if (resolvedType === 'tool_call') {
            blockStatus =
              msgStatus === 'error' &&
              !(typeof toolCall?.response === 'string' && toolCall.response)
                ? 'error'
                : 'success'
          } else {
            blockStatus = 'success'
          }
        }

        blocks.push({
          id: typeof b.id === 'string' ? b.id : `${raw.id}-b-${idx}`,
          type: resolvedType,
          content:
            resolvedType === 'question' && typeof extra?.questionText === 'string'
              ? extra.questionText
              : contentStr,
          status: blockStatus,
          ...(isUnconfirmedTool ? { unconfirmed: true } : {}),
          timestamp: typeof b.timestamp === 'number' ? b.timestamp : raw.createdAt,
          durationMs,
          toolId: typeof toolCall?.id === 'string' ? toolCall.id : undefined,
          toolName:
            typeof toolCall?.name === 'string'
              ? toolCall.name
              : typeof extra?.toolName === 'string'
                ? extra.toolName
                : undefined,
          toolServer: typeof toolCall?.server_name === 'string' ? toolCall.server_name : undefined,
          toolArgs: typeof toolCall?.params === 'string' ? toolCall.params : undefined,
          toolResponse: typeof toolCall?.response === 'string' ? toolCall.response : undefined,
          approvalId:
            typeof extra?.permissionRequestId === 'string' ? extra.permissionRequestId : undefined,
          questionId: typeof toolCall?.id === 'string' ? toolCall.id : undefined,
          questionOptions,
          questionMultiple: Boolean(extra?.questionMultiple),
          questionCustom: Boolean(extra?.questionCustom),
          mediaUri,
          mediaMime: imageData?.mimeType,
          htmlRender,
          mcpResult: extractMcpToolResult(toolCall),
          actionType,
          interaction: blockInteraction,
          truncationInfo: extractTruncationInfo(extra, actionType),
          retryInfo: actionType === 'rate_limit' ? extractRetryInfo(extra) : undefined,
          subagentProgress:
            resolvedType === 'tool_call' &&
            toolCall?.name === 'subagent_orchestrator' &&
            typeof extra?.subagentProgress === 'string'
              ? extra.subagentProgress
              : undefined
        })
      }
    } else if (
      parsed &&
      typeof parsed === 'object' &&
      typeof (parsed as { text?: unknown }).text === 'string'
    ) {
      const userPayload = parsed as {
        text: string
        files?: Array<{
          name?: string
          path?: string
          mimeType?: string
          thumbnail?: string
        }>
        inlineItems?: UserMessageInlineItem[]
      }
      userText = userPayload.text
      hasAttachments = Boolean(userPayload.files?.length)
      if (Array.isArray(userPayload.inlineItems) && userPayload.inlineItems.length > 0) {
        inlineItems = userPayload.inlineItems
      }
      if (userPayload.text.trim().length > 0) {
        blocks.push({ id: `${raw.id}-text`, type: 'content', content: userPayload.text })
      }
      for (const [idx, f] of (userPayload.files ?? []).entries()) {
        const mime = f.mimeType || ''
        const isImg = mime.startsWith('image/')
        const isAudio = mime.startsWith('audio/')
        const isVideo = mime.startsWith('video/')
        blocks.push({
          id: `${raw.id}-file-${idx}`,
          type: isImg ? 'image' : isAudio ? 'audio' : isVideo ? 'video' : 'content',
          content: f.name || f.path || 'attachment',
          mediaUri: f.thumbnail || f.path,
          mediaMime: f.mimeType
        })
      }
    } else if (typeof raw.content === 'string' && raw.content.trim().length > 0) {
      blocks = [{ id: `${raw.id}-raw`, type: 'content', content: raw.content }]
    }
  } catch {
    blocks = [{ id: `${raw.id}-raw`, type: 'content', content: String(raw.content ?? '') }]
  }

  const variantGroupId =
    (typeof meta.variantGroupId === 'string' && meta.variantGroupId) ||
    (typeof meta.retryGroupId === 'string' && meta.retryGroupId) ||
    (typeof meta.retryOfMessageId === 'string' && meta.retryOfMessageId) ||
    undefined

  const rawReceipt =
    meta.inputReceipt && typeof meta.inputReceipt === 'object'
      ? (meta.inputReceipt as Record<string, unknown>)
      : null
  const inputReceipt: ChatMessageItem['inputReceipt'] =
    rawReceipt && rawReceipt.mode === 'steer'
      ? {
          mode: 'steer',
          readAt: typeof rawReceipt.readAt === 'number' ? rawReceipt.readAt : null,
          ...(rawReceipt.delivery === 'accepted' ||
          rawReceipt.delivery === 'applied' ||
          rawReceipt.delivery === 'failed' ||
          rawReceipt.delivery === 'unknown'
            ? { delivery: rawReceipt.delivery }
            : {})
        }
      : undefined

  const truncated = meta.truncated === true ? true : undefined
  const stopReason =
    typeof meta.stopReason === 'string' && meta.stopReason.trim()
      ? meta.stopReason.trim()
      : typeof meta.stop_reason === 'string' && meta.stop_reason.trim()
        ? meta.stop_reason.trim()
        : undefined

  return {
    id: raw.id,
    sessionId,
    role,
    status: msgStatus,
    ...(truncated ? { truncated } : {}),
    ...(stopReason ? { stopReason } : {}),
    orderSeq: typeof raw.orderSeq === 'number' ? raw.orderSeq : undefined,
    createdAt: raw.createdAt ?? Date.now(),
    updatedAt: raw.updatedAt ?? raw.createdAt ?? Date.now(),
    isStreaming: raw.status === 'pending',
    modelId: metaModelId,
    modelName,
    providerId: metaProviderId,
    agentId: fallbackMeta?.agentId ?? undefined,
    traceCount: typeof raw.traceCount === 'number' ? raw.traceCount : undefined,
    variantGroupId,
    userText,
    hasAttachments,
    inlineItems,
    inputReceipt,
    blocks
  }
}

export async function loadSessionMessages(sessionId: string): Promise<void> {
  if (coreStatus().state !== 'ready') return
  if (sessionId === activeSessionId()) {
    autoFollow.set(true)
  }
  const revAtStart = getSessionMutationRevision(sessionId)
  const hasCached = (messagesBySession()[sessionId]?.length ?? 0) > 0
  if (!hasCached) {
    loadingMessagesBySession.update((m) => ({ ...m, [sessionId]: true }))
  }
  try {
    const client = createSessionClient()
    const toolModeWriteSeqBeforeRestore = getSessionToolModeWriteSeq(sessionId)
    let rawMessages: RawMessageLike[] = []
    let nextCursor: { orderSeq: number; id: string } | null = null
    let hasMore = false
    let restoredSession: {
      providerId?: string | null
      modelId?: string | null
      status?: string
      toolModeOverride?: ToolModeOverride
    } | null = null

    try {
      const restored = await client.restore(sessionId, INITIAL_MESSAGE_PAGE_SIZE)
      rawMessages = (restored.messages ?? []) as RawMessageLike[]
      nextCursor = restored.nextCursor ?? null
      hasMore = Boolean(restored.hasMore)
      restoredSession = restored.session ?? null
    } catch {
      const page = await client.listMessagesPage(sessionId, { limit: INITIAL_MESSAGE_PAGE_SIZE })
      rawMessages = (page.messages ?? []) as RawMessageLike[]
      nextCursor = page.nextCursor ?? null
      hasMore = Boolean(page.hasMore)
    }

    // Do not clobber live optimistic/streaming messages if a newer mutation landed during restore.
    if (
      getSessionMutationRevision(sessionId) !== revAtStart &&
      (messagesBySession()[sessionId]?.length ?? 0) > 0
    ) {
      return
    }

    const existingSession = sessions().find((s) => s.id === sessionId)
    const sessionProviderId = restoredSession?.providerId ?? existingSession?.providerId ?? null
    const sessionModelId = restoredSession?.modelId ?? existingSession?.modelId ?? null
    const sessionAgentId = existingSession?.agentId ?? 'deepchat'

    if (restoredSession) {
      const normalizedStatus: SessionSummary['status'] =
        restoredSession.status === 'error'
          ? 'error'
          : restoredSession.status === 'generating'
            ? 'generating'
            : 'idle'
      sessions.update((list) =>
        list.map((s) =>
          s.id === sessionId
            ? {
                ...s,
                providerId: sessionProviderId,
                modelId: sessionModelId,
                status: normalizedStatus,
                isGenerating: normalizedStatus === 'generating'
              }
            : s
        )
      )
      streamingSessionIds.update((m) => ({
        ...m,
        [sessionId]: normalizedStatus === 'generating'
      }))
      if (sessionId === activeSessionId() && sessionProviderId && sessionModelId) {
        const sessionAgent = agents().find((a) => a.id === sessionAgentId)
        selectModel(sessionProviderId, sessionModelId, false, {
          deferCapabilities: sessionAgent?.type !== 'acp'
        })
      }
    }

    const isGeneratingSession = restoredSession?.status === 'generating'
    const prevRenderKeys = new Map<string, string>()
    for (const existingMsg of messagesBySession()[sessionId] ?? []) {
      if (existingMsg.renderKey) {
        prevRenderKeys.set(existingMsg.id, existingMsg.renderKey)
      }
    }
    const mapped = sortChatMessages(
      rawMessages.map((raw) => {
        const mappedMsg = mapPersistedMessageRecord(raw, sessionId, {
          providerId: sessionProviderId,
          modelId: sessionModelId,
          agentId: sessionAgentId
        })
        const renderKey = prevRenderKeys.get(mappedMsg.id)
        const withRenderKey = renderKey ? { ...mappedMsg, renderKey } : mappedMsg
        if (restoredSession && !isGeneratingSession && withRenderKey.isStreaming) {
          const hasPendingQuestion = withRenderKey.blocks.some(
            (b) =>
              (b.type === 'question' ||
                (b.type === 'action' && b.actionType === 'question_request')) &&
              b.status === 'pending'
          )
          const nextStatus =
            restoredSession.status === 'error' ||
            hasPendingQuestion ||
            withRenderKey.status === 'pending'
              ? 'error'
              : withRenderKey.status
          return {
            ...withRenderKey,
            isStreaming: false,
            status: nextStatus,
            blocks: settleTerminalBlocks(withRenderKey.blocks, nextStatus === 'error')
          }
        }
        return withRenderKey
      })
    )
    messagesBySession.update((map) => ({ ...map, [sessionId]: mapped }))
    messagePaginationBySession.update((map) => ({
      ...map,
      [sessionId]: {
        nextCursor,
        hasMore,
        loadingOlder: false,
        error: false
      }
    }))
    touchCachedSession(sessionId)

    if (sessionId === activeSessionId()) {
      void refreshPendingInputs(sessionId)
      void hydrateSessionPermissionMode(sessionId)
      const sessionAgent = agents().find((a) => a.id === sessionAgentId)
      if (sessionAgent?.type === 'acp') {
        void ensureAcpComposerState({
          agentId: sessionAgent.id,
          projectDir: existingSession?.projectDir ?? null,
          sessionId
        })
      } else {
        cancelAcpWarmup({ discardRemote: true })
        void hydrateSessionGenerationSettings(sessionId).then(() => {
          if (sessionId === activeSessionId() && sessionProviderId && sessionModelId) {
            void refreshActiveModelCapabilities(sessionProviderId, sessionModelId)
          }
        })
        void hydrateSessionToolMode(sessionId, {
          knownOverride:
            restoredSession && 'toolModeOverride' in restoredSession
              ? restoredSession.toolModeOverride
              : undefined,
          writeSeqAtStart: toolModeWriteSeqBeforeRestore
        })
        void hydrateSessionDisabledAgentTools(sessionId)
      }
    }
  } catch (error) {
    console.warn('[ChatStreamStore] getMessages failed:', error)
  } finally {
    loadingMessagesBySession.update((m) => ({ ...m, [sessionId]: false }))
  }
}

export async function loadOlderMessages(sessionId: string): Promise<number> {
  if (coreStatus().state !== 'ready') return 0
  const pageState = messagePaginationBySession()[sessionId]
  if (!pageState || !pageState.hasMore || !pageState.nextCursor || pageState.loadingOlder) {
    return 0
  }
  const cursor = pageState.nextCursor
  messagePaginationBySession.update((map) => ({
    ...map,
    [sessionId]: { ...pageState, loadingOlder: true, error: false }
  }))
  try {
    const page = await createSessionClient().listMessagesPage(sessionId, {
      cursor,
      limit: OLDER_MESSAGE_PAGE_SIZE
    })
    const sessionMeta = sessions().find((s) => s.id === sessionId)
    const incoming = ((page.messages ?? []) as RawMessageLike[]).map((raw) =>
      mapPersistedMessageRecord(raw, sessionId, {
        providerId: sessionMeta?.providerId,
        modelId: sessionMeta?.modelId
      })
    )
    let added = 0
    messagesBySession.update((map) => {
      const existing = map[sessionId] ?? []
      const byId = new Map<string, ChatMessageItem>()
      for (const item of existing) byId.set(item.id, item)
      for (const item of incoming) {
        if (!byId.has(item.id)) {
          added += 1
        }
        byId.set(item.id, item)
      }
      return {
        ...map,
        [sessionId]: sortChatMessages(Array.from(byId.values()))
      }
    })
    messagePaginationBySession.update((map) => ({
      ...map,
      [sessionId]: {
        nextCursor: page.nextCursor ?? null,
        hasMore: Boolean(page.hasMore),
        loadingOlder: false,
        error: false
      }
    }))
    touchCachedSession(sessionId)
    return added
  } catch (error) {
    console.warn('[ChatStreamStore] loadOlderMessages failed:', error)
    messagePaginationBySession.update((map) => {
      const current = map[sessionId]
      if (!current) return map
      return {
        ...map,
        [sessionId]: { ...current, loadingOlder: false, error: true }
      }
    })
    return 0
  }
}

function normalizeLocalAttachmentPath(rawPath?: string | null): string {
  const trimmed = rawPath?.trim() ?? ''
  if (!trimmed) return ''
  if (!trimmed.startsWith('file://')) return trimmed
  try {
    const url = new URL(trimmed)
    const decoded = decodeURIComponent(url.pathname)
    return /^\/[A-Za-z]:\//.test(decoded) ? decoded.slice(1) : decoded
  } catch {
    return trimmed
  }
}

function normalizePreparedMessageFile(
  file: Partial<MessageFile> & Record<string, unknown>,
  fallback: PendingAttachment,
  normalizedPath: string
): MessageFile {
  const next: MessageFile = {
    name: typeof file.name === 'string' && file.name.trim() ? file.name : fallback.name,
    path:
      typeof file.path === 'string' && file.path.trim()
        ? normalizeLocalAttachmentPath(file.path)
        : normalizedPath
  }
  const mimeType =
    typeof file.mimeType === 'string' && file.mimeType.trim()
      ? file.mimeType
      : fallback.mimeType || undefined
  if (mimeType) next.mimeType = mimeType
  if (typeof file.type === 'string' && file.type.trim()) next.type = file.type
  if (typeof file.size === 'number' && Number.isFinite(file.size)) {
    next.size = file.size
  } else if (typeof fallback.size === 'number' && Number.isFinite(fallback.size)) {
    next.size = fallback.size
  }
  if (typeof file.content === 'string') next.content = file.content
  if (typeof file.token === 'number' && Number.isFinite(file.token)) next.token = file.token
  const thumbnail =
    typeof file.thumbnail === 'string' && file.thumbnail.trim()
      ? file.thumbnail
      : fallback.previewUri || undefined
  if (thumbnail) next.thumbnail = thumbnail
  if (file.metadata && typeof file.metadata === 'object' && !Array.isArray(file.metadata)) {
    next.metadata = file.metadata as MessageFile['metadata']
  }
  if (file.pdfTextCoverage && typeof file.pdfTextCoverage === 'object') {
    next.pdfTextCoverage = file.pdfTextCoverage as MessageFile['pdfTextCoverage']
  }
  if (typeof file.requestedRepresentation === 'string') {
    next.requestedRepresentation =
      file.requestedRepresentation as MessageFile['requestedRepresentation']
  }
  return next
}

async function prepareOutgoingFiles(attachments: PendingAttachment[]): Promise<MessageFile[]> {
  if (attachments.length === 0) return []
  const fileClient = coreStatus().state === 'ready' ? createFileClient() : null
  const prepared: MessageFile[] = []
  for (const att of attachments) {
    const normalizedPath = normalizeLocalAttachmentPath(att.path)
    if (att.preparedFile) {
      prepared.push(
        normalizePreparedMessageFile(
          att.preparedFile as Partial<MessageFile> & Record<string, unknown>,
          att,
          normalizedPath
        )
      )
      continue
    }
    if (
      fileClient &&
      normalizedPath &&
      (normalizedPath.startsWith('/') || /^[A-Za-z]:[\\/]/.test(normalizedPath))
    ) {
      try {
        const ready = await fileClient.prepareFile(normalizedPath, att.mimeType)
        if (ready) {
          prepared.push(
            normalizePreparedMessageFile(
              ready as Partial<MessageFile> & Record<string, unknown>,
              att,
              normalizedPath
            )
          )
          continue
        }
      } catch {
        // fall through to minimal descriptor preserving path/mimeType/thumbnail
      }
    }
    prepared.push(normalizePreparedMessageFile({}, att, normalizedPath))
  }
  return prepared
}

export async function refreshPendingInputs(sessionId: string): Promise<void> {
  if (coreStatus().state !== 'ready') return
  try {
    const res = await createSessionClient().listPendingInputs(sessionId)
    const items = Array.isArray(res?.items) ? (res.items as PendingSessionInputRecord[]) : []
    pendingInputsBySession.update((map) => ({ ...map, [sessionId]: items }))
    pendingResumeAvailableBySession.update((map) => ({
      ...map,
      [sessionId]: Boolean(res?.resumeAvailable)
    }))
    if (sessionId === activeSessionId()) {
      pendingQueue.set(
        items
          .filter((it) => it.mode === 'queue' && it.state !== 'consumed' && it.state !== 'claimed')
          .map((it) => it.payload?.text || '[Attachment]')
      )
    }
  } catch {
    // ignore
  }
}

export async function resumeQueuedInputs(sessionId: string): Promise<void> {
  if (coreStatus().state !== 'ready') return
  try {
    await createSessionClient().resumePendingQueue(sessionId)
    await refreshPendingInputs(sessionId)
    if (sessionId === activeSessionId()) {
      autoFollow.set(true)
      scrollToBottomTick.update((n) => n + 1)
    }
  } catch (error) {
    pushToast({
      title: tr('chat.pendingInput.resumeFailed'),
      description: error instanceof Error ? error.message : String(error),
      tone: 'error'
    })
  }
}

export async function deleteQueuedInputItem(sessionId: string, itemId: string): Promise<void> {
  if (coreStatus().state !== 'ready') return
  try {
    await createSessionClient().deletePendingInput(sessionId, itemId)
    await refreshPendingInputs(sessionId)
  } catch (error) {
    pushToast({
      title: tr('common.error.operationFailed'),
      description: error instanceof Error ? error.message : String(error),
      tone: 'error'
    })
  }
}

export async function steerQueuedInputItem(sessionId: string, itemId: string): Promise<void> {
  if (coreStatus().state !== 'ready') return
  try {
    await createSessionClient().steerPendingInput(sessionId, itemId)
    await refreshPendingInputs(sessionId)
    if (sessionId === activeSessionId()) {
      autoFollow.set(true)
      scrollToBottomTick.update((n) => n + 1)
    }
  } catch (error) {
    pushToast({
      title: tr('chat.pendingInput.steerFailed'),
      description: error instanceof Error ? error.message : String(error),
      tone: 'error'
    })
  }
}

export async function moveQueuedInputItem(
  sessionId: string,
  itemId: string,
  toIndex: number
): Promise<void> {
  if (coreStatus().state !== 'ready') return
  try {
    await createSessionClient().moveQueuedInput(sessionId, itemId, toIndex)
    await refreshPendingInputs(sessionId)
  } catch (error) {
    pushToast({
      title: tr('common.error.operationFailed'),
      description: error instanceof Error ? error.message : String(error),
      tone: 'error'
    })
  }
}

export async function retryQueuedInputItem(sessionId: string, itemId: string): Promise<void> {
  if (coreStatus().state !== 'ready') return
  try {
    await createSessionClient().retryPendingQueueInput(sessionId, itemId)
    await refreshPendingInputs(sessionId)
  } catch (error) {
    pushToast({
      title: tr('common.error.operationFailed'),
      description: error instanceof Error ? error.message : String(error),
      tone: 'error'
    })
  }
}

export function mergeRestoredComposerDraft(
  restored: {
    text: string
    attachments: PendingAttachment[]
    inlineItems: UserMessageInlineItem[]
  },
  prev: {
    text: string
    attachments: PendingAttachment[]
    inlineItems: UserMessageInlineItem[]
  }
): {
  text: string
  attachments: PendingAttachment[]
  inlineItems: UserMessageInlineItem[]
} {
  const restoredText = restored.text
  const existingText = prev.text
  const hasExistingText = existingText.trim().length > 0
  const mergedText = !hasExistingText
    ? restoredText
    : restoredText
      ? `${restoredText}\n${existingText}`
      : existingText

  const existingPrefixShift = !hasExistingText
    ? restoredText.length
    : restoredText
      ? restoredText.length + 1
      : 0

  const existingAttIds = new Set(prev.attachments.map((att) => att.id))
  const mergedAttachments = [
    ...restored.attachments.filter((att) => !existingAttIds.has(att.id)),
    ...prev.attachments
  ]

  const clampedRestoredInline = restored.inlineItems.map((item) => ({
    ...item,
    offset: Math.max(0, Math.min(mergedText.length, item.offset))
  }))
  const shiftedPrevInline = prev.inlineItems.map((item) => ({
    ...item,
    offset: Math.max(0, Math.min(mergedText.length, item.offset + existingPrefixShift))
  }))

  return {
    text: mergedText,
    attachments: mergedAttachments,
    inlineItems: [...clampedRestoredInline, ...shiftedPrevInline]
  }
}

function inlineItemsForTrimmedText(text: string, items: UserMessageInlineItem[]) {
  const leadingWhitespace = text.length - text.trimStart().length
  const length = text.trim().length
  return items.map((item) => ({
    ...item,
    offset: Math.max(0, Math.min(length, item.offset - leadingWhitespace))
  }))
}

export async function sendChatMessage(
  text: string,
  attachments: PendingAttachment[] = [],
  inlineItems: UserMessageInlineItem[] = []
): Promise<boolean> {
  const trimmed = text.trim()
  if (!trimmed && attachments.length === 0) return false

  if (coreStatus().state !== 'ready' && !offlinePreviewMode()) {
    pushToast({
      title: tr('common.error.operationFailed'),
      description:
        coreStatus().error || 'Headless Core is unavailable. Reconnect and retry sending.',
      tone: 'error',
      durationMs: 3600
    })
    return false
  }

  let sessionId = activeSessionId()
  const startedFromNewThread = !sessionId
  if (startedFromNewThread && newTurnSubmitInFlight) {
    return false
  }
  if (startedFromNewThread) {
    newTurnSubmitInFlight = true
    isSubmittingNewTurn.set(true)
  }

  const submittedAttachmentIds = new Set(attachments.map((att) => att.id))
  const submittedInlineCount = inlineItems.length
  const normalizedInlineItems = inlineItemsForTrimmedText(text, inlineItems)

  const existingSessionMeta = sessionId ? sessions().find((s) => s.id === sessionId) : undefined
  const skillProjectDir = normalizedInlineItems.some((item) => item.type === 'skill')
    ? (existingSessionMeta?.projectDir ?? null)
    : undefined
  const activeAgentId = existingSessionMeta?.agentId ?? (selectedAgentId() || 'deepchat')
  const effectiveAgent = agents().find((a) => a.id === activeAgentId) ?? {
    id: activeAgentId,
    name: activeAgentId,
    type: 'deepchat' as const,
    enabled: true
  }
  const isAcpAgent = effectiveAgent.type === 'acp'
  const effectiveProjectDir =
    selectedProjectPath() || (isAcpAgent ? defaultChatWorkspacePath() : null) || null
  const chosenProviderId = isAcpAgent ? 'acp' : selectedProviderId() || undefined
  const chosenModelId = isAcpAgent ? activeAgentId : selectedModelId() || undefined

  let createdViaSessionsCreate = false

  try {
    const preparedFiles = attachments.length > 0 ? await prepareOutgoingFiles(attachments) : []

    if (!sessionId) {
      if (coreStatus().state === 'ready') {
        const sessionClient = createSessionClient()
        const chosenPermissionMode = permissionMode()

        if (isAcpAgent) {
          const matchingAcpDraft = getMatchingAcpDraftSession(activeAgentId, effectiveProjectDir)
          if (matchingAcpDraft) {
            try {
              const targetAcpSessionId = matchingAcpDraft.sessionId
              if (chosenPermissionMode !== matchingAcpDraft.permissionMode) {
                await sessionClient.setPermissionMode(targetAcpSessionId, chosenPermissionMode)
              }
              await sessionClient.activate(targetAcpSessionId)
              // A08: Clear ONLY the local draft reference when promoting the warmed-up ACP draft;
              // NEVER call sessions.discardDraft on the promoted session ID!
              clearAcpDraftSession(targetAcpSessionId)
              const existing = sessions().find((s) => s.id === targetAcpSessionId)
              const promoted: SessionSummary = {
                id: targetAcpSessionId,
                title: trimmed.slice(0, 50) || existing?.title || 'New Chat',
                agentId: activeAgentId,
                projectDir: effectiveProjectDir ?? existing?.projectDir ?? null,
                providerId: 'acp',
                modelId: activeAgentId,
                isPinned: Boolean(existing?.isPinned),
                updatedAt: Date.now(),
                status: 'generating',
                isGenerating: true
              }
              sessions.update((list) => [promoted, ...list.filter((s) => s.id !== promoted.id)])
              activeSessionId.set(targetAcpSessionId)
              syncChatSearchSession(targetAcpSessionId)
              sessionId = targetAcpSessionId
              const currentNewThreadDraft = newThreadDraftSessionId()
              if (currentNewThreadDraft === targetAcpSessionId) {
                consumeNewThreadDraftSession(targetAcpSessionId)
              } else if (currentNewThreadDraft) {
                void discardNewThreadDraftSession()
              }
              resetDraftGenerationOverrides()
              recordSessionPermissionMode(targetAcpSessionId, chosenPermissionMode)
              resetDraftPermissionModeOverride()
            } catch (error) {
              pushToast({
                title: tr('common.error.operationFailed'),
                description: error instanceof Error ? error.message : String(error),
                tone: 'error',
                durationMs: 3600
              })
              return false
            }
          } else {
            try {
              cancelAcpWarmup({ discardRemote: true })
              const res = await sessionClient.create({
                agentId: activeAgentId,
                message: trimmed,
                files: preparedFiles.length > 0 ? preparedFiles : undefined,
                inlineItems: normalizedInlineItems.length > 0 ? normalizedInlineItems : undefined,
                projectDir: effectiveProjectDir ?? undefined,
                providerId: 'acp',
                modelId: activeAgentId,
                permissionMode: chosenPermissionMode
              })
              const created: SessionSummary = {
                id: res.session.id,
                title: res.session.title || trimmed.slice(0, 36) || 'New Chat',
                agentId: res.session.agentId ?? activeAgentId,
                projectDir: res.session.projectDir ?? effectiveProjectDir ?? null,
                providerId: res.session.providerId ?? 'acp',
                modelId: res.session.modelId ?? activeAgentId,
                isPinned: Boolean(res.session.isPinned),
                updatedAt: res.session.updatedAt ?? Date.now(),
                status: 'generating',
                isGenerating: true
              }
              sessions.update((list) => [created, ...list.filter((s) => s.id !== created.id)])
              activeSessionId.set(created.id)
              syncChatSearchSession(created.id)
              sessionId = created.id
              createdViaSessionsCreate = true
              if (newThreadDraftSessionId()) {
                void discardNewThreadDraftSession()
              }
              resetDraftGenerationOverrides()
              recordSessionPermissionMode(created.id, chosenPermissionMode)
              resetDraftPermissionModeOverride()
              void ensureAcpComposerState({
                agentId: created.agentId,
                projectDir: created.projectDir,
                sessionId: created.id
              })
            } catch (error) {
              pushToast({
                title: tr('common.error.operationFailed'),
                description: error instanceof Error ? error.message : String(error),
                tone: 'error',
                durationMs: 3600
              })
              return false
            }
          }
        } else {
          try {
            await waitPendingNewThreadDraftSession()
            const matchingDraftSessionId = getMatchingNewThreadDraftSessionId(activeAgentId)
            const genSettings = getFirstTurnGenerationSettings()
            const chosenDisabledAgentTools = [...draftDisabledAgentTools()]
            const chosenToolModeOverride = draftToolModeOverride()
            const res = await sessionClient.create({
              agentId: activeAgentId,
              ...(matchingDraftSessionId ? { draftSessionId: matchingDraftSessionId } : {}),
              message: trimmed,
              files: preparedFiles.length > 0 ? preparedFiles : undefined,
              inlineItems: normalizedInlineItems.length > 0 ? normalizedInlineItems : undefined,
              projectDir: effectiveProjectDir,
              providerId: chosenProviderId,
              modelId: chosenModelId,
              permissionMode: chosenPermissionMode,
              disabledAgentTools: chosenDisabledAgentTools,
              toolModeOverride: chosenToolModeOverride,
              generationSettings: genSettings
            })
            const created: SessionSummary = {
              id: res.session.id,
              title: res.session.title || trimmed.slice(0, 36) || 'New Chat',
              agentId: res.session.agentId ?? activeAgentId,
              projectDir: res.session.projectDir ?? effectiveProjectDir,
              providerId: res.session.providerId ?? chosenProviderId ?? null,
              modelId: res.session.modelId ?? chosenModelId ?? null,
              isPinned: Boolean(res.session.isPinned),
              updatedAt: res.session.updatedAt ?? Date.now(),
              status: 'generating',
              isGenerating: true
            }
            sessions.update((list) => [created, ...list.filter((s) => s.id !== created.id)])
            activeSessionId.set(created.id)
            syncChatSearchSession(created.id)
            if (matchingDraftSessionId) {
              consumeNewThreadDraftSession(matchingDraftSessionId)
            } else if (newThreadDraftSessionId()) {
              void discardNewThreadDraftSession()
            }
            sessionId = created.id
            createdViaSessionsCreate = true
            const persistedToolModeOverride =
              res.session && 'toolModeOverride' in res.session
                ? normalizeToolModeOverride(res.session.toolModeOverride)
                : chosenToolModeOverride
            recordSessionToolModeOverride(created.id, persistedToolModeOverride)
            recordSessionDisabledAgentTools(created.id, chosenDisabledAgentTools)
            resetDraftGenerationOverrides()
            resetDraftToolModeOverride()
            resetDraftDisabledAgentTools()
            recordSessionPermissionMode(created.id, chosenPermissionMode)
            resetDraftPermissionModeOverride()
          } catch (error) {
            pushToast({
              title: tr('common.error.operationFailed'),
              description: error instanceof Error ? error.message : String(error),
              tone: 'error',
              durationMs: 3600
            })
            return false
          }
        }
      } else if (offlinePreviewMode()) {
        const matchingDraftSessionId = getMatchingNewThreadDraftSessionId(activeAgentId)
        const created = await createNewSession({
          id: matchingDraftSessionId ?? undefined,
          title: trimmed.slice(0, 36) || 'New Chat'
        })
        if (!created) return false
        if (matchingDraftSessionId) {
          consumeNewThreadDraftSession(matchingDraftSessionId)
        } else if (newThreadDraftSessionId()) {
          void discardNewThreadDraftSession()
        }
        sessionId = created.id
      } else {
        return false
      }
    }

    requestScrollToBottom()
    const targetDraftSessionId = startedFromNewThread ? null : sessionId
    const latestDraft = getComposerDraft(targetDraftSessionId, activeAgentId)
    const submittedRawText = text
    const hasPostSnapshotText =
      Boolean(latestDraft.text) &&
      latestDraft.text !== submittedRawText &&
      latestDraft.text.trim() !== trimmed
    const remainingAttachments = latestDraft.attachments.filter(
      (att) => !submittedAttachmentIds.has(att.id)
    )
    const remainingInlineItems = latestDraft.inlineItems.slice(submittedInlineCount)

    if (
      !hasPostSnapshotText &&
      remainingAttachments.length === 0 &&
      remainingInlineItems.length === 0
    ) {
      clearComposerDraft(targetDraftSessionId, activeAgentId)
    } else {
      let nextText = latestDraft.text
      let shiftDelta = 0
      if (submittedRawText && latestDraft.text.startsWith(submittedRawText)) {
        nextText = latestDraft.text.slice(submittedRawText.length)
        shiftDelta = submittedRawText.length
      } else if (trimmed && latestDraft.text.startsWith(trimmed)) {
        nextText = latestDraft.text.slice(trimmed.length)
        shiftDelta = trimmed.length
      } else if (!hasPostSnapshotText) {
        nextText = ''
        shiftDelta = latestDraft.text.length
      }
      const trimmedLeading = nextText.length - nextText.trimStart().length
      const finalText = nextText.trimStart()
      const totalShift = shiftDelta + trimmedLeading
      updateComposerDraft(
        targetDraftSessionId,
        () => ({
          text: finalText,
          attachments: remainingAttachments,
          inlineItems: remainingInlineItems.map((item) => ({
            ...item,
            offset: Math.max(0, Math.min(finalText.length, item.offset - totalShift))
          }))
        }),
        activeAgentId
      )
    }
    bumpSessionMutationRevision(sessionId)

    const wasAlreadyStreaming =
      !createdViaSessionsCreate && Boolean(streamingSessionIds()[sessionId])
    const sessionMeta = sessions().find((s) => s.id === sessionId)
    const effectiveProviderId = chosenProviderId ?? sessionMeta?.providerId ?? undefined
    const effectiveModelId = chosenModelId ?? sessionMeta?.modelId ?? undefined
    const effectiveAgentId = sessionMeta?.agentId ?? activeAgentId
    const effectiveModelName = resolveAgentOrModelDisplayName({
      agentId: effectiveAgentId,
      providerId: effectiveProviderId,
      modelId: effectiveModelId
    })

    const now = Date.now()
    const userId = `${OPTIMISTIC_USER_PREFIX}${now}`
    const assistantId = `${OPTIMISTIC_ASSISTANT_PREFIX}${now}`

    if (!wasAlreadyStreaming) {
      messagesBySession.update((map) => {
        const current = map[sessionId!] ?? []
        const hasLiveUser = createdViaSessionsCreate && current.some((m) => m.role === 'user')
        const hasLiveAssistant =
          createdViaSessionsCreate && current.some((m) => m.role === 'assistant')
        const baseSeq = nextOrderSeqFor(current)
        const additions: ChatMessageItem[] = []
        if (!hasLiveUser) {
          additions.push({
            id: userId,
            renderKey: userId,
            sessionId: sessionId!,
            role: 'user',
            status: 'sent',
            orderSeq: baseSeq,
            createdAt: now,
            userText: trimmed,
            hasAttachments: attachments.length > 0,
            inlineItems: normalizedInlineItems.length > 0 ? normalizedInlineItems : undefined,
            blocks: [
              ...(trimmed
                ? [{ id: `blk-u-${now}`, type: 'content' as const, content: trimmed }]
                : []),
              ...attachments.map((att, idx) => ({
                id: `blk-att-${now}-${idx}`,
                type: (att.mimeType.startsWith('image/')
                  ? 'image'
                  : att.mimeType.startsWith('audio/')
                    ? 'audio'
                    : att.mimeType.startsWith('video/')
                      ? 'video'
                      : 'content') as MessageBlockType,
                content: att.name,
                mediaUri: att.previewUri || att.path,
                mediaMime: att.mimeType
              }))
            ]
          })
        }
        if (!hasLiveAssistant) {
          additions.push({
            id: assistantId,
            renderKey: assistantId,
            sessionId: sessionId!,
            role: 'assistant',
            status: 'pending',
            orderSeq: baseSeq + additions.length,
            createdAt: now + 1,
            isStreaming: true,
            providerId: effectiveProviderId,
            modelId: effectiveModelId,
            modelName: effectiveModelName,
            agentId: effectiveAgentId,
            blocks: []
          })
        }
        if (additions.length === 0) return map
        return {
          ...map,
          [sessionId!]: sortChatMessages([...current, ...additions])
        }
      })
      markPendingTurnAck(sessionId!)
      setSessionGeneratingState(sessionId!, true, 'generating')
    }

    if (coreStatus().state === 'ready') {
      if (createdViaSessionsCreate) {
        return true
      }
      const payload = {
        text: trimmed,
        files: preparedFiles.length > 0 ? preparedFiles : undefined,
        skillProjectDir,
        inlineItems: normalizedInlineItems.length > 0 ? normalizedInlineItems : undefined
      }
      try {
        await waitPendingSessionConfigUpdates(sessionId)
        if (wasAlreadyStreaming) {
          await createSessionClient().queuePendingInput(sessionId, payload)
          await refreshPendingInputs(sessionId)
          return true
        }
        await createChatClient().sendMessage(sessionId, payload)
        return true
      } catch (error) {
        if (!wasAlreadyStreaming) {
          clearPendingTurnAck(sessionId!)
          messagesBySession.update((map) => {
            const list = map[sessionId!] ?? []
            const targetIdx = findStreamingAssistantIndex(list, assistantId)
            if (targetIdx === -1) return map
            const target = list[targetIdx]
            const hasErr = target.blocks.some((b) => b.type === 'error')
            const next = [...list]
            next[targetIdx] = {
              ...target,
              isStreaming: false,
              status: 'error',
              blocks: hasErr
                ? target.blocks
                : [
                    ...target.blocks.filter(
                      (b) => !(b.type === 'content' && b.content.trim().length === 0)
                    ),
                    {
                      id: `${target.id}-err`,
                      type: 'error',
                      content: error instanceof Error ? error.message : String(error),
                      status: 'error'
                    }
                  ]
            }
            return { ...map, [sessionId!]: next }
          })
          setSessionGeneratingState(sessionId!, false, 'error')
        } else {
          const currentProject = sessions().find((s) => s.id === sessionId)?.projectDir ?? null
          updateComposerDraft(
            sessionId,
            (prev) =>
              mergeRestoredComposerDraft(
                {
                  text: trimmed,
                  attachments,
                  inlineItems:
                    skillProjectDir !== undefined && skillProjectDir !== currentProject
                      ? normalizedInlineItems.filter((item) => item.type !== 'skill')
                      : normalizedInlineItems
                },
                prev
              ),
            effectiveAgentId
          )
          pushToast({
            title: tr('common.error.operationFailed'),
            description: error instanceof Error ? error.message : String(error),
            tone: 'error',
            durationMs: 3600
          })
        }
        return false
      }
    }

    if (!offlinePreviewMode()) {
      return false
    }

    // Standalone offline UI test echo (strictly gated on TestApp `offlinePreviewMode`).
    clearPendingTurnAck(sessionId!)
    const replyText = `Echo (${selectedProviderId()}/${selectedModelId()}): ${trimmed}`
    updateAssistantMessage(sessionId, assistantId, (msg) => ({
      ...msg,
      isStreaming: false,
      status: 'sent',
      blocks: [{ id: `${assistantId}-c`, type: 'content', content: replyText, status: 'success' }]
    }))
    setSessionGeneratingState(sessionId!, false, 'idle')
    return true
  } finally {
    if (startedFromNewThread) {
      newTurnSubmitInFlight = false
      isSubmittingNewTurn.set(false)
    }
  }
}

export async function editAndResubmitUserMessage(
  sessionId: string,
  messageId: string,
  nextText: string,
  inlineItems: UserMessageInlineItem[]
): Promise<boolean> {
  const trimmed = nextText.trim()
  if (coreStatus().state !== 'ready') return false
  try {
    await createSessionClient().editUserMessage(
      sessionId,
      messageId,
      trimmed,
      inlineItemsForTrimmedText(nextText, inlineItems)
    )
    bumpSessionMutationRevision(sessionId)
    await loadSessionMessages(sessionId)
    return true
  } catch (error) {
    pushToast({
      title: tr('common.error.operationFailed'),
      description: error instanceof Error ? error.message : String(error),
      tone: 'error'
    })
    return false
  }
}

export async function retryAssistantMessage(
  sessionId: string,
  messageId: string
): Promise<boolean> {
  if (streamingSessionIds()[sessionId] || coreStatus().state !== 'ready') return false
  try {
    markPendingTurnAck(sessionId)
    setSessionGeneratingState(sessionId, true, 'generating')
    const result = await createSessionClient().retryMessage(sessionId, messageId)
    if (!result.accepted || !result.retried) throw new Error(tr('common.error.operationFailed'))
    return true
  } catch (error) {
    clearPendingTurnAck(sessionId)
    setSessionGeneratingState(sessionId, false, 'error')
    pushToast({
      title: tr('common.error.operationFailed'),
      description: error instanceof Error ? error.message : String(error),
      tone: 'error'
    })
    return false
  }
}

export async function forkFromMessage(sessionId: string, messageId: string): Promise<boolean> {
  if (coreStatus().state !== 'ready') return false
  try {
    const forked = await createSessionClient().forkSession(sessionId, messageId)
    const created: SessionSummary = {
      id: forked.id,
      title: forked.title || 'Forked Chat',
      agentId: forked.agentId ?? 'deepchat',
      projectDir: forked.projectDir ?? null,
      providerId: (forked as { providerId?: string | null }).providerId ?? null,
      modelId: (forked as { modelId?: string | null }).modelId ?? null,
      isPinned: Boolean(forked.isPinned),
      updatedAt: forked.updatedAt ?? Date.now(),
      status: 'idle'
    }
    sessions.update((list) => [created, ...list.filter((s) => s.id !== created.id)])
    selectSession(created.id)
    void loadSessionMessages(created.id)
    pushToast({ title: tr('thread.toolbar.fork'), description: created.title, tone: 'success' })
    return true
  } catch (error) {
    pushToast({
      title: tr('common.error.operationFailed'),
      description: error instanceof Error ? error.message : String(error),
      tone: 'error'
    })
    return false
  }
}

export async function deleteMessagesFrom(sessionId: string, messageId: string): Promise<boolean> {
  if (coreStatus().state === 'ready') {
    try {
      await createSessionClient().deleteMessage(sessionId, messageId)
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
      return false
    }
  } else if (!offlinePreviewMode()) {
    return false
  }
  bumpSessionMutationRevision(sessionId)
  messagesBySession.update((map) => {
    const rows = map[sessionId] ?? []
    const first = rows.findIndex((message) => message.id === messageId)
    // The native removal event may already have applied the same cut.
    return first < 0 ? map : { ...map, [sessionId]: rows.slice(0, first) }
  })
  return true
}

export async function clearSessionMessages(sessionId: string): Promise<boolean> {
  if (coreStatus().state === 'ready') {
    try {
      await createSessionClient().clearSessionMessages(sessionId)
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
      return false
    }
  } else if (!offlinePreviewMode()) {
    pushToast({
      title: tr('common.error.operationFailed'),
      description: coreStatus().error || 'Headless Core is unavailable.',
      tone: 'error'
    })
    return false
  }
  bumpSessionMutationRevision(sessionId)
  pruneInteractionKeysForSession(sessionId)
  messagesBySession.update((map) => ({ ...map, [sessionId]: [] }))
  if (sessionId === activeSessionId() && chatSearchActiveIndex() !== 0) {
    chatSearchActiveIndex.set(0)
  }
  messagePaginationBySession.update((map) => ({
    ...map,
    [sessionId]: { nextCursor: null, hasMore: false, loadingOlder: false, error: false }
  }))
  return true
}

export async function stopActiveGeneration(): Promise<void> {
  const sid = activeSessionId()
  if (!sid) return
  clearPendingTurnAck(sid)
  bumpSessionMutationRevision(sid)
  pruneInteractionKeysForSession(sid)
  setSessionGeneratingState(sid, false, 'idle')
  clearStreamingFlagsOnMessages(sid, { cancelPendingInteractions: true })
  if (coreStatus().state === 'ready') {
    try {
      await createChatClient().stopStream({ sessionId: sid })
    } catch (error) {
      console.warn('[ChatStreamStore] stopStream failed:', error)
    } finally {
      if (sid === activeSessionId()) {
        void loadSessionMessages(sid)
      }
    }
  }
}

export async function resolveApprovalDecision(
  approvalId: string,
  decision: 'allow_once' | 'allow_session' | 'deny'
): Promise<void> {
  pendingApprovals.update((list) => list.filter((item) => item.id !== approvalId))
  const sid = activeSessionId()
  if (sid) {
    messagesBySession.update((map) => ({
      ...map,
      [sid]: (map[sid] ?? []).map((msg) => ({
        ...msg,
        blocks: msg.blocks.map((blk) =>
          blk.approvalId === approvalId
            ? {
                ...blk,
                status: decision === 'deny' ? 'rejected' : 'success'
              }
            : blk
        )
      }))
    }))
  }
  if (coreStatus().state === 'ready') {
    try {
      await createApprovalClient().resolve(approvalId, decision === 'deny' ? 'denied' : 'approved')
    } catch (error) {
      console.warn('[ChatStreamStore] resolve approval failed:', error)
    }
  }
}

function findStreamingAssistantIndex(list: ChatMessageItem[], messageId?: string | null): number {
  if (messageId) {
    const exactIdx = list.findIndex((m) => m.id === messageId && m.role === 'assistant')
    if (exactIdx !== -1) return exactIdx
  }
  for (let i = list.length - 1; i >= 0; i -= 1) {
    if (list[i].role === 'assistant' && list[i].id.startsWith(OPTIMISTIC_ASSISTANT_PREFIX)) {
      return i
    }
  }
  for (let i = list.length - 1; i >= 0; i -= 1) {
    if (list[i].role === 'assistant' && list[i].isStreaming) {
      return i
    }
  }
  return -1
}

function keepOptimisticMessagesAtTail(list: ChatMessageItem[]): ChatMessageItem[] {
  const persisted = list.filter(
    (m) => !m.id.startsWith(OPTIMISTIC_USER_PREFIX) && !m.id.startsWith(OPTIMISTIC_ASSISTANT_PREFIX)
  )
  let tailSeq = nextOrderSeqFor(persisted)
  const normalized = list.map((m) => {
    if (m.id.startsWith(OPTIMISTIC_USER_PREFIX) || m.id.startsWith(OPTIMISTIC_ASSISTANT_PREFIX)) {
      const next = { ...m, orderSeq: Math.max(m.orderSeq ?? 0, tailSeq) }
      tailSeq = (next.orderSeq ?? tailSeq) + 1
      return next
    }
    return m
  })
  return sortChatMessages(normalized)
}

export function subscribeChatStreamEvents(): () => void {
  const unsubs: Array<() => void> = []
  try {
    const chatClient = createChatClient()
    const sessionClient = createSessionClient()

    unsubs.push(
      sessionClient.onMessagesChanged((payload) => {
        const sid = payload.sessionId
        if (!sid) return
        bumpSessionMutationRevision(sid)
        const sessionMeta = sessions().find((s) => s.id === sid)
        const removed = new Set(payload.removedMessageIds ?? [])
        const incoming = ((payload.messages ?? []) as RawMessageLike[]).map((raw) =>
          mapPersistedMessageRecord(raw, sid, {
            providerId: sessionMeta?.providerId,
            modelId: sessionMeta?.modelId,
            agentId: sessionMeta?.agentId
          })
        )
        for (const msg of incoming) {
          for (const blk of msg.blocks) {
            if (blk.toolName === 'html_render_section' && blk.toolArgs) {
              try {
                const parsed = JSON.parse(blk.toolArgs) as { panelId?: string }
                if (parsed.panelId) {
                  htmlRenderSectionRevision.update((rev) => ({
                    ...rev,
                    [parsed.panelId!]: (rev[parsed.panelId!] ?? 0) + 1
                  }))
                }
              } catch {
                // ignore
              }
            }
          }
        }
        messagesBySession.update((map) => {
          const current = map[sid] ?? []
          const existingIds = new Set(current.map((m) => m.id))
          const hasNewPersistedUser = incoming.some(
            (m) => m.role === 'user' && !existingIds.has(m.id)
          )
          const hasNewPersistedAssistant = incoming.some(
            (m) => m.role === 'assistant' && !existingIds.has(m.id)
          )
          // Preserve stable renderKey & live blocks when upgrading optimistic rows to persisted IDs so List never flashes.
          const optimisticUser = hasNewPersistedUser
            ? current.find((m) => m.role === 'user' && m.id.startsWith(OPTIMISTIC_USER_PREFIX))
            : undefined
          const optimisticAssistant = hasNewPersistedAssistant
            ? current.find(
                (m) => m.role === 'assistant' && m.id.startsWith(OPTIMISTIC_ASSISTANT_PREFIX)
              )
            : undefined
          const existing = current.filter((m) => {
            if (removed.has(m.id)) return false
            if (hasNewPersistedUser && m.id.startsWith(OPTIMISTIC_USER_PREFIX)) return false
            if (hasNewPersistedAssistant && m.id.startsWith(OPTIMISTIC_ASSISTANT_PREFIX))
              return false
            return true
          })
          const byId = new Map<string, ChatMessageItem>()
          for (const item of existing) byId.set(item.id, item)
          let claimedUserKey = false
          let claimedAssistantKey = false
          for (const item of incoming) {
            const prev = byId.get(item.id)
            let renderKey = prev?.renderKey
            if (
              !renderKey &&
              !claimedUserKey &&
              item.role === 'user' &&
              !existingIds.has(item.id) &&
              optimisticUser
            ) {
              renderKey = optimisticUser.renderKey ?? optimisticUser.id
              claimedUserKey = true
            }
            if (
              !renderKey &&
              !claimedAssistantKey &&
              item.role === 'assistant' &&
              !existingIds.has(item.id) &&
              optimisticAssistant
            ) {
              renderKey = optimisticAssistant.renderKey ?? optimisticAssistant.id
              claimedAssistantKey = true
            }
            const carriedBlocks =
              prev && prev.isStreaming && prev.blocks.length > 0
                ? prev.blocks
                : optimisticAssistant && optimisticAssistant.blocks.length > 0
                  ? optimisticAssistant.blocks
                  : null
            if (
              item.role === 'assistant' &&
              item.isStreaming &&
              item.blocks.length === 0 &&
              carriedBlocks
            ) {
              byId.set(item.id, {
                ...item,
                ...(renderKey ? { renderKey } : {}),
                blocks: carriedBlocks
              })
            } else {
              byId.set(item.id, renderKey ? { ...item, renderKey } : item)
            }
          }
          if (incoming.some((m) => m.role === 'assistant' && m.isStreaming)) {
            clearPendingTurnAck(sid)
            setSessionGeneratingState(sid, true, 'generating')
            if (sid === activeSessionId() && autoFollow()) {
              scrollToBottomTick.update((n) => n + 1)
            }
          }
          return {
            ...map,
            [sid]: keepOptimisticMessagesAtTail(Array.from(byId.values()))
          }
        })
      })
    )

    unsubs.push(
      sessionClient.onStatusChanged((payload) => {
        handleSessionStatusEvent(payload)
      })
    )

    unsubs.push(
      chatClient.onStreamUpdated((payload) => {
        const sid = payload.sessionId
        if (!sid) return
        if (isEphemeralStreamMessageId(payload.messageId)) return
        if (
          !acceptStreamSnapshot(
            sid,
            payload.requestId,
            payload.updatedAt ?? Date.now(),
            payload.revision
          )
        ) {
          return
        }
        clearPendingTurnAck(sid)
        bumpSessionMutationRevision(sid)
        const sessionMeta = sessions().find((s) => s.id === sid)
        const providerId =
          payload.providerId || sessionMeta?.providerId || selectedProviderId() || undefined
        const modelId = payload.modelId || sessionMeta?.modelId || selectedModelId() || undefined
        const modelName = resolveAgentOrModelDisplayName({
          agentId: sessionMeta?.agentId,
          providerId,
          modelId
        })
        const now = payload.updatedAt ?? Date.now()

        setSessionGeneratingState(sid, true, 'generating')
        messagesBySession.update((map) => {
          const list = map[sid] ?? []
          const targetIdx = findStreamingAssistantIndex(list, payload.messageId)
          const prevBlocks = targetIdx !== -1 ? list[targetIdx].blocks : []
          const blocks: ChatMessageBlock[] = (payload.blocks ?? []).map((b, idx) => {
            const rawRec = b as unknown as Record<string, unknown>
            const rawType: string = typeof b.type === 'string' ? b.type : 'content'
            const isReasoning =
              rawType === 'reasoning_content' ||
              rawType === 'artifact-thinking' ||
              rawType === 'reasoning'
            const blockId =
              typeof rawRec.id === 'string' && rawRec.id
                ? rawRec.id
                : `${payload.messageId ?? payload.requestId ?? 'stream'}-b-${idx}`
            const prevBlock = prevBlocks.find((pb) => pb.id === blockId) ?? prevBlocks[idx]
            const reasoningTime = (
              b as unknown as { reasoning_time?: { start?: number; end?: number } }
            ).reasoning_time
            const durationMs =
              reasoningTime &&
              typeof reasoningTime.start === 'number' &&
              typeof reasoningTime.end === 'number' &&
              reasoningTime.end >= reasoningTime.start
                ? reasoningTime.end - reasoningTime.start
                : undefined
            const blockTimestamp =
              typeof reasoningTime?.start === 'number'
                ? reasoningTime.start
                : typeof b.timestamp === 'number'
                  ? b.timestamp
                  : prevBlock?.type === (isReasoning ? 'reasoning' : rawType) && prevBlock.timestamp
                    ? prevBlock.timestamp
                    : now
            const toolCall = (rawRec.tool_call as Record<string, unknown> | undefined) ?? undefined
            const extra = (rawRec.extra as Record<string, unknown> | undefined) ?? undefined
            const actionType =
              typeof rawRec.action_type === 'string'
                ? (rawRec.action_type as ChatMessageBlock['actionType'])
                : undefined
            const rawHtmlRender = toolCall?.htmlRender as
              | { title?: string; height?: number; panelId?: string }
              | undefined
            const htmlRender =
              rawHtmlRender && typeof rawHtmlRender.title === 'string'
                ? {
                    title: rawHtmlRender.title,
                    height:
                      typeof rawHtmlRender.height === 'number' ? rawHtmlRender.height : undefined,
                    panelId:
                      typeof rawHtmlRender.panelId === 'string' ? rawHtmlRender.panelId : undefined
                  }
                : undefined
            const resolvedType: MessageBlockType = isReasoning
              ? 'reasoning'
              : rawType === 'action' && actionType === 'tool_call_permission'
                ? 'approval'
                : rawType === 'action' && actionType === 'question_request'
                  ? 'question'
                  : (rawType as MessageBlockType)
            const interaction =
              resolvedType === 'approval' || resolvedType === 'question' || rawType === 'action'
                ? extractToolInteractionFields(rawRec)
                : undefined
            const isUnconfirmedTool =
              resolvedType === 'tool_call' &&
              ((b.status as string | undefined) === 'unconfirmed' || extra?.unconfirmed === true)
            return {
              id: blockId,
              type: resolvedType,
              content:
                resolvedType === 'question' && typeof extra?.questionText === 'string'
                  ? extra.questionText
                  : typeof b.content === 'string'
                    ? b.content
                    : '',
              status: isUnconfirmedTool
                ? 'unconfirmed'
                : normalizeBlockStatus(b.status ?? 'streaming'),
              ...(isUnconfirmedTool ? { unconfirmed: true } : {}),
              timestamp: blockTimestamp,
              durationMs,
              toolId: b.tool_call?.id,
              toolName:
                b.tool_call?.name ??
                (typeof extra?.toolName === 'string' ? extra.toolName : undefined),
              toolServer: b.tool_call?.server_name,
              toolArgs: b.tool_call?.params,
              toolResponse: b.tool_call?.response,
              approvalId: interaction?.permissionRequestId,
              questionId: b.tool_call?.id,
              htmlRender,
              mcpResult: extractMcpToolResult(toolCall),
              actionType,
              interaction,
              truncationInfo: extractTruncationInfo(extra, actionType),
              retryInfo: actionType === 'rate_limit' ? extractRetryInfo(extra) : undefined,
              subagentProgress:
                resolvedType === 'tool_call' &&
                b.tool_call?.name === 'subagent_orchestrator' &&
                typeof extra?.subagentProgress === 'string'
                  ? extra.subagentProgress
                  : undefined
            }
          })

          if (targetIdx !== -1) {
            const target = list[targetIdx]
            const wasOptimistic = target.id.startsWith(OPTIMISTIC_ASSISTANT_PREFIX)
            const others = list.filter((_, i) => i !== targetIdx)
            const orderSeq = wasOptimistic
              ? Math.max(target.orderSeq ?? 0, nextOrderSeqFor(others))
              : target.orderSeq
            const updated: ChatMessageItem = {
              ...target,
              id: payload.messageId ?? target.id,
              renderKey: target.renderKey ?? target.id,
              role: 'assistant',
              status: 'pending',
              orderSeq,
              updatedAt: now,
              isStreaming: true,
              providerId: providerId ?? target.providerId,
              modelId: modelId ?? target.modelId,
              modelName: modelName || target.modelName,
              blocks
            }
            const next = [...list]
            next[targetIdx] = updated
            return { ...map, [sid]: sortChatMessages(next) }
          }
          const created: ChatMessageItem = {
            id: payload.messageId ?? `stream-${now}`,
            sessionId: sid,
            role: 'assistant',
            status: 'pending',
            orderSeq: nextOrderSeqFor(list),
            createdAt: now,
            updatedAt: now,
            isStreaming: true,
            providerId,
            modelId,
            modelName,
            blocks
          }
          return {
            ...map,
            [sid]: sortChatMessages([...list, created])
          }
        })
      })
    )

    unsubs.push(
      chatClient.onStreamCompleted((payload) => {
        const sid = payload.sessionId
        if (!sid) return
        const tracker = getStreamTracker(sid)
        const newerRequestActive = Boolean(
          tracker.currentRequestId &&
            payload.requestId &&
            tracker.currentRequestId !== payload.requestId
        )
        settleStreamRequest(sid, payload.requestId)
        bumpSessionMutationRevision(sid)
        pruneInteractionKeysForSession(sid)
        if (!newerRequestActive) {
          clearPendingTurnAck(sid)
          setSessionGeneratingState(sid, false, sid === activeSessionId() ? 'idle' : 'completed')
        }
        messagesBySession.update((map) => {
          const list = map[sid] ?? []
          const targetIdx = findStreamingAssistantIndex(list, payload.messageId)
          if (targetIdx === -1) return map
          const next = [...list]
          const target = next[targetIdx]
          next[targetIdx] = {
            ...target,
            isStreaming: false,
            status: target.blocks.some((b) => b.type === 'error') ? 'error' : 'sent'
          }
          return { ...map, [sid]: next }
        })
        if (!newerRequestActive && sid === activeSessionId()) {
          void loadSessionMessages(sid)
        }
        void refreshPendingInputs(sid)
      })
    )

    unsubs.push(
      chatClient.onStreamFailed((payload) => {
        const sid = payload.sessionId
        if (!sid) return
        const tracker = getStreamTracker(sid)
        const newerRequestActive = Boolean(
          tracker.currentRequestId &&
            payload.requestId &&
            tracker.currentRequestId !== payload.requestId
        )
        settleStreamRequest(sid, payload.requestId)
        bumpSessionMutationRevision(sid)
        pruneInteractionKeysForSession(sid)
        if (!newerRequestActive) {
          clearPendingTurnAck(sid)
          setSessionGeneratingState(sid, false, 'error')
        }
        const errText = payload.error ?? 'Generation failed'
        const sessionMeta = sessions().find((s) => s.id === sid)
        const providerId = sessionMeta?.providerId || selectedProviderId() || undefined
        const modelId = sessionMeta?.modelId || selectedModelId() || undefined
        const modelName = resolveAgentOrModelDisplayName({
          agentId: sessionMeta?.agentId,
          providerId,
          modelId
        })

        messagesBySession.update((map) => {
          const list = map[sid] ?? []
          const targetIdx = findStreamingAssistantIndex(list, payload.messageId)
          if (targetIdx !== -1) {
            const target = list[targetIdx]
            const alreadyHasError = target.blocks.some((b) => b.type === 'error')
            const next = [...list]
            next[targetIdx] = {
              ...target,
              isStreaming: false,
              status: 'error',
              providerId: target.providerId ?? providerId,
              modelId: target.modelId ?? modelId,
              modelName: target.modelName ?? modelName,
              blocks: alreadyHasError
                ? target.blocks
                : [
                    ...target.blocks.filter(
                      (b) => !(b.type === 'content' && b.content.trim().length === 0)
                    ),
                    {
                      id: `${target.id}-err`,
                      type: 'error',
                      content: errText,
                      status: 'error'
                    }
                  ]
            }
            return { ...map, [sid]: next }
          }
          return {
            ...map,
            [sid]: sortChatMessages([
              ...list,
              {
                id: payload.messageId ?? `err-${Date.now()}`,
                sessionId: sid,
                role: 'assistant',
                status: 'error',
                orderSeq: nextOrderSeqFor(list),
                createdAt: Date.now(),
                isStreaming: false,
                providerId,
                modelId,
                modelName,
                blocks: [
                  {
                    id: `err-blk-${Date.now()}`,
                    type: 'error',
                    content: errText,
                    status: 'error'
                  }
                ]
              }
            ])
          }
        })
        if (!newerRequestActive && sid === activeSessionId()) {
          void loadSessionMessages(sid)
        }
        void refreshPendingInputs(sid)
      })
    )

    unsubs.push(
      sessionClient.onPendingInputsChanged((payload) => {
        if (payload.sessionId) {
          void refreshPendingInputs(payload.sessionId)
        }
      })
    )

    unsubs.push(subscribeAgentsChangedEvents())

    unsubs.push(
      sessionClient.onAcpConfigOptionsReady((payload) => {
        applyAcpConfigOptionsReady(payload)
      })
    )

    if (typeof sessionClient.onAcpModesReady === 'function') {
      unsubs.push(
        sessionClient.onAcpModesReady((payload) => {
          applyAcpModesReady(payload)
        })
      )
    }

    unsubs.push(
      sessionClient.onAcpCommandsReady((payload) => {
        applyAcpCommandsReady(payload)
      })
    )

    // Global CLI approvals are owned exclusively by CliApprovalDialog (E09).
  } catch {
    // Bridge not yet installed in standalone test mode
  }
  return () => {
    for (const fn of unsubs) {
      fn()
    }
  }
}
