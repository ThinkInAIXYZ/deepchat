import { computed, signal, type JSX } from 'nsh'
import {
  coreStatus,
  createApprovalClient,
  createChatClient,
  createSessionClient,
  offlinePreviewMode
} from '../api'
import { pushToast, tr } from '../ui'
import {
  activeSessionId,
  createNewSession,
  sessions,
  setSessionDraft,
  type SessionSummary
} from './sessionStore'
import {
  permissionMode,
  resolveModelDisplayName,
  selectedModelId,
  selectedProviderId,
  selectModel
} from './modelCatalogStore'
import { selectedAgentId, selectedProjectPath } from './projectStore'

export type MessageBlockType =
  | 'content'
  | 'reasoning'
  | 'tool_call'
  | 'activity_group'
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
  status?: 'streaming' | 'pending' | 'success' | 'error' | 'rejected'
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
  mediaUri?: string
  mediaMime?: string
  activities?: Array<{ label: string; status: string }>
}

export interface ChatMessageItem {
  id: string
  sessionId: string
  role: 'user' | 'assistant'
  orderSeq?: number
  createdAt: number
  updatedAt?: number
  isStreaming?: boolean
  modelId?: string
  modelName?: string
  providerId?: string
  blocks: ChatMessageBlock[]
}

export interface PendingAttachment {
  id: string
  name: string
  path: string
  mimeType: string
  size?: number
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
export const autoFollow = signal(true)
export const scrollToBottomTick = signal(0)
export const chatSearchQuery = signal('')
export const pendingQueue = signal<string[]>([])
export const pendingApprovals = signal<PendingApprovalItem[]>([])
export const mermaidCustomRenderer = signal<MermaidRendererFn | null>(null)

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

function clearStreamingFlagsOnMessages(sessionId: string): void {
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
      if (msg.isStreaming) {
        changed = true
        cleaned.push({ ...msg, isStreaming: false })
      } else {
        cleaned.push(msg)
      }
    }
    return changed ? { ...map, [sessionId]: cleaned } : map
  })
}

const sessionMutationRevisions = new Map<string, number>()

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

export const activeMessages = computed<ChatMessageItem[]>(() => {
  const sid = activeSessionId()
  if (!sid) return []
  return (messagesBySession()[sid] ?? []).filter(
    (m) =>
      m.role !== 'assistant' || Boolean(m.isStreaming) || hasRenderableAssistantBlocks(m.blocks)
  )
})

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

function normalizeBlockStatus(raw: unknown): ChatMessageBlock['status'] {
  if (raw === 'error') return 'error'
  if (raw === 'rejected') return 'rejected'
  if (raw === 'loading' || raw === 'streaming') return 'streaming'
  if (raw === 'pending') return 'pending'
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
}

function mapPersistedMessageRecord(
  raw: RawMessageLike,
  sessionId: string,
  fallbackMeta?: { providerId?: string | null; modelId?: string | null }
): ChatMessageItem {
  const role: 'user' | 'assistant' = raw.role === 'user' ? 'user' : 'assistant'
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
      ? (resolveModelDisplayName(metaModelId, metaProviderId) ?? 'DeepChat')
      : undefined

  let blocks: ChatMessageBlock[] = []
  try {
    const parsed = typeof raw.content === 'string' ? JSON.parse(raw.content) : raw.content
    if (Array.isArray(parsed)) {
      for (let idx = 0; idx < parsed.length; idx += 1) {
        const b = parsed[idx] as Record<string, unknown>
        const rawType = typeof b.type === 'string' ? b.type : 'content'
        const isReasoning = rawType === 'reasoning_content' || rawType === 'artifact-thinking'
        const contentStr =
          typeof b.content === 'string' ? b.content : b.content ? JSON.stringify(b.content) : ''
        if (isReasoning && contentStr.trim().length === 0) {
          continue
        }
        const toolCall = (b.tool_call as Record<string, unknown> | undefined) ?? undefined
        const reasoningTime = b.reasoning_time as { start?: number; end?: number } | undefined
        const durationMs =
          reasoningTime &&
          typeof reasoningTime.start === 'number' &&
          typeof reasoningTime.end === 'number' &&
          reasoningTime.end >= reasoningTime.start
            ? reasoningTime.end - reasoningTime.start
            : undefined
        blocks.push({
          id: typeof b.id === 'string' ? b.id : `${raw.id}-b-${idx}`,
          type: isReasoning ? 'reasoning' : (rawType as MessageBlockType),
          content: contentStr,
          status: normalizeBlockStatus(b.status),
          timestamp: typeof b.timestamp === 'number' ? b.timestamp : raw.createdAt,
          durationMs,
          toolId: typeof toolCall?.id === 'string' ? toolCall.id : undefined,
          toolName: typeof toolCall?.name === 'string' ? toolCall.name : undefined,
          toolServer: typeof toolCall?.server_name === 'string' ? toolCall.server_name : undefined,
          toolArgs: typeof toolCall?.params === 'string' ? toolCall.params : undefined,
          toolResponse: typeof toolCall?.response === 'string' ? toolCall.response : undefined
        })
      }
    } else if (
      parsed &&
      typeof parsed === 'object' &&
      typeof (parsed as { text?: unknown }).text === 'string'
    ) {
      const userPayload = parsed as {
        text: string
        files?: Array<{ name?: string; path?: string; mimeType?: string }>
      }
      if (userPayload.text.trim().length > 0) {
        blocks.push({ id: `${raw.id}-text`, type: 'content', content: userPayload.text })
      }
      for (const [idx, f] of (userPayload.files ?? []).entries()) {
        const isImg = typeof f.mimeType === 'string' && f.mimeType.startsWith('image/')
        blocks.push({
          id: `${raw.id}-file-${idx}`,
          type: isImg ? 'image' : 'content',
          content: f.name || f.path || 'attachment',
          mediaUri: f.path,
          mediaMime: f.mimeType
        })
      }
    } else if (typeof raw.content === 'string' && raw.content.trim().length > 0) {
      blocks = [{ id: `${raw.id}-raw`, type: 'content', content: raw.content }]
    }
  } catch {
    blocks = [{ id: `${raw.id}-raw`, type: 'content', content: String(raw.content ?? '') }]
  }

  return {
    id: raw.id,
    sessionId,
    role,
    orderSeq: typeof raw.orderSeq === 'number' ? raw.orderSeq : undefined,
    createdAt: raw.createdAt ?? Date.now(),
    updatedAt: raw.updatedAt ?? raw.createdAt ?? Date.now(),
    isStreaming: raw.status === 'pending',
    modelId: metaModelId,
    modelName,
    providerId: metaProviderId,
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
    let rawMessages: RawMessageLike[] = []
    let nextCursor: { orderSeq: number; id: string } | null = null
    let hasMore = false
    let restoredSession: {
      providerId?: string | null
      modelId?: string | null
      status?: string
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
        selectModel(sessionProviderId, sessionModelId, false)
      }
    }

    const isGeneratingSession = restoredSession?.status === 'generating'
    const mapped = sortChatMessages(
      rawMessages.map((raw) => {
        const mappedMsg = mapPersistedMessageRecord(raw, sessionId, {
          providerId: sessionProviderId,
          modelId: sessionModelId
        })
        if (restoredSession && !isGeneratingSession && mappedMsg.isStreaming) {
          return { ...mappedMsg, isStreaming: false }
        }
        return mappedMsg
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

export async function sendChatMessage(
  text: string,
  attachments: PendingAttachment[] = []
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
  let createdViaSessionsCreate = false
  const chosenProviderId = selectedProviderId() || undefined
  const chosenModelId = selectedModelId() || undefined

  if (!sessionId) {
    if (coreStatus().state === 'ready') {
      try {
        const res = await createSessionClient().create({
          agentId: selectedAgentId() || 'deepchat',
          message: trimmed,
          projectDir: selectedProjectPath() ?? undefined,
          providerId: chosenProviderId,
          modelId: chosenModelId,
          permissionMode: permissionMode()
        })
        const created: SessionSummary = {
          id: res.session.id,
          title: res.session.title || trimmed.slice(0, 36) || 'New Chat',
          agentId: res.session.agentId ?? (selectedAgentId() || 'deepchat'),
          projectDir: res.session.projectDir ?? selectedProjectPath() ?? null,
          providerId: res.session.providerId ?? chosenProviderId ?? null,
          modelId: res.session.modelId ?? chosenModelId ?? null,
          isPinned: Boolean(res.session.isPinned),
          updatedAt: res.session.updatedAt ?? Date.now(),
          status: 'generating',
          isGenerating: true
        }
        sessions.update((list) => [created, ...list.filter((s) => s.id !== created.id)])
        activeSessionId.set(created.id)
        sessionId = created.id
        createdViaSessionsCreate = true
      } catch (error) {
        pushToast({
          title: tr('common.error.operationFailed'),
          description: error instanceof Error ? error.message : String(error),
          tone: 'error',
          durationMs: 3600
        })
        return false
      }
    } else if (offlinePreviewMode()) {
      const created = await createNewSession({
        title: trimmed.slice(0, 36) || 'New Chat'
      })
      if (!created) return false
      sessionId = created.id
    } else {
      return false
    }
  }

  requestScrollToBottom()
  setSessionDraft('__new__', '')
  setSessionDraft(sessionId, '')
  bumpSessionMutationRevision(sessionId)

  const wasAlreadyStreaming = !createdViaSessionsCreate && Boolean(streamingSessionIds()[sessionId])
  const sessionMeta = sessions().find((s) => s.id === sessionId)
  const effectiveProviderId = chosenProviderId ?? sessionMeta?.providerId ?? undefined
  const effectiveModelId = chosenModelId ?? sessionMeta?.modelId ?? undefined
  const effectiveModelName =
    resolveModelDisplayName(effectiveModelId, effectiveProviderId) ?? 'DeepChat'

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
          sessionId: sessionId!,
          role: 'user',
          orderSeq: baseSeq,
          createdAt: now,
          blocks: [
            { id: `blk-u-${now}`, type: 'content', content: trimmed },
            ...attachments.map((att, idx) => ({
              id: `blk-att-${now}-${idx}`,
              type: (att.mimeType.startsWith('image/') ? 'image' : 'content') as MessageBlockType,
              content: att.name,
              mediaUri: att.path,
              mediaMime: att.mimeType
            }))
          ]
        })
      }
      if (!hasLiveAssistant) {
        additions.push({
          id: assistantId,
          sessionId: sessionId!,
          role: 'assistant',
          orderSeq: baseSeq + additions.length,
          createdAt: now + 1,
          isStreaming: true,
          providerId: effectiveProviderId,
          modelId: effectiveModelId,
          modelName: effectiveModelName,
          blocks: []
        })
      }
      if (additions.length === 0) return map
      return {
        ...map,
        [sessionId!]: sortChatMessages([...current, ...additions])
      }
    })
    setSessionGeneratingState(sessionId!, true, 'generating')
  }

  if (coreStatus().state === 'ready') {
    if (createdViaSessionsCreate) {
      return true
    }
    try {
      await createChatClient().sendMessage(sessionId, trimmed)
      return true
    } catch (error) {
      if (!wasAlreadyStreaming) {
        updateAssistantMessage(sessionId, assistantId, (msg) => ({
          ...msg,
          isStreaming: false,
          blocks: [
            {
              id: `${assistantId}-err`,
              type: 'error',
              content: error instanceof Error ? error.message : String(error),
              status: 'error'
            }
          ]
        }))
        setSessionGeneratingState(sessionId!, false, 'error')
      } else {
        setSessionDraft(sessionId, trimmed)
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
  const replyText = `Echo (${selectedProviderId()}/${selectedModelId()}): ${trimmed}`
  updateAssistantMessage(sessionId, assistantId, (msg) => ({
    ...msg,
    isStreaming: false,
    blocks: [{ id: `${assistantId}-c`, type: 'content', content: replyText, status: 'success' }]
  }))
  setSessionGeneratingState(sessionId!, false, 'idle')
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
  messagesBySession.update((map) => ({ ...map, [sessionId]: [] }))
  messagePaginationBySession.update((map) => ({
    ...map,
    [sessionId]: { nextCursor: null, hasMore: false, loadingOlder: false, error: false }
  }))
  return true
}

export async function stopActiveGeneration(): Promise<void> {
  const sid = activeSessionId()
  if (!sid) return
  bumpSessionMutationRevision(sid)
  setSessionGeneratingState(sid, false, 'idle')
  clearStreamingFlagsOnMessages(sid)
  if (coreStatus().state === 'ready') {
    try {
      await createChatClient().stopStream({ sessionId: sid })
    } catch (error) {
      console.warn('[ChatStreamStore] stopStream failed:', error)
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
            modelId: sessionMeta?.modelId
          })
        )
        messagesBySession.update((map) => {
          const current = map[sid] ?? []
          const existingIds = new Set(current.map((m) => m.id))
          const hasNewPersistedUser = incoming.some(
            (m) => m.role === 'user' && !existingIds.has(m.id)
          )
          const hasNewPersistedAssistant = incoming.some(
            (m) => m.role === 'assistant' && !existingIds.has(m.id)
          )
          // Capture any live blocks on an optimistic assistant before dropping it so there is zero flicker.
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
          for (const item of incoming) {
            const prev = byId.get(item.id)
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
              byId.set(item.id, { ...item, blocks: carriedBlocks })
            } else {
              byId.set(item.id, item)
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
        const sid = payload.sessionId
        if (!sid) return
        const prev = sessions().find((s) => s.id === sid)
        const isGenerating = payload.status === 'generating'
        const nextStatus: SessionSummary['status'] =
          !isGenerating &&
          payload.status === 'idle' &&
          prev?.isGenerating &&
          sid !== activeSessionId()
            ? 'completed'
            : payload.status
        setSessionGeneratingState(sid, isGenerating, nextStatus)
        if (!isGenerating) {
          clearStreamingFlagsOnMessages(sid)
        }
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
        bumpSessionMutationRevision(sid)
        const sessionMeta = sessions().find((s) => s.id === sid)
        const providerId =
          payload.providerId || sessionMeta?.providerId || selectedProviderId() || undefined
        const modelId = payload.modelId || sessionMeta?.modelId || selectedModelId() || undefined
        const modelName = resolveModelDisplayName(modelId, providerId) ?? 'DeepChat'
        const now = payload.updatedAt ?? Date.now()

        setSessionGeneratingState(sid, true, 'generating')
        messagesBySession.update((map) => {
          const list = map[sid] ?? []
          const targetIdx = findStreamingAssistantIndex(list, payload.messageId)
          const prevBlocks = targetIdx !== -1 ? list[targetIdx].blocks : []
          const blocks: ChatMessageBlock[] = (payload.blocks ?? []).map((b, idx) => {
            const rawType: string = typeof b.type === 'string' ? b.type : 'content'
            const isReasoning = rawType === 'reasoning_content' || rawType === 'artifact-thinking'
            const prevBlock = prevBlocks[idx]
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
            return {
              id: `${payload.messageId ?? payload.requestId ?? 'stream'}-${idx}`,
              type: isReasoning ? 'reasoning' : (rawType as MessageBlockType),
              content: typeof b.content === 'string' ? b.content : '',
              status: normalizeBlockStatus(b.status ?? 'streaming'),
              timestamp: blockTimestamp,
              durationMs,
              toolId: b.tool_call?.id,
              toolName: b.tool_call?.name,
              toolServer: b.tool_call?.server_name,
              toolArgs: b.tool_call?.params,
              toolResponse: b.tool_call?.response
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
              role: 'assistant',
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
        settleStreamRequest(sid, payload.requestId)
        bumpSessionMutationRevision(sid)
        setSessionGeneratingState(sid, false, sid === activeSessionId() ? 'idle' : 'completed')
        messagesBySession.update((map) => {
          const list = map[sid] ?? []
          const targetIdx = findStreamingAssistantIndex(list, payload.messageId)
          if (targetIdx === -1) return map
          const next = [...list]
          next[targetIdx] = { ...next[targetIdx], isStreaming: false }
          return { ...map, [sid]: next }
        })
        if (sid === activeSessionId()) {
          void loadSessionMessages(sid)
        }
      })
    )

    unsubs.push(
      chatClient.onStreamFailed((payload) => {
        const sid = payload.sessionId
        if (!sid) return
        settleStreamRequest(sid, payload.requestId)
        bumpSessionMutationRevision(sid)
        setSessionGeneratingState(sid, false, 'error')
        const errText = payload.error ?? 'Generation failed'
        const sessionMeta = sessions().find((s) => s.id === sid)
        const providerId = sessionMeta?.providerId || selectedProviderId() || undefined
        const modelId = sessionMeta?.modelId || selectedModelId() || undefined
        const modelName = resolveModelDisplayName(modelId, providerId) ?? 'DeepChat'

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
        if (sid === activeSessionId()) {
          void loadSessionMessages(sid)
        }
      })
    )

    const approvalClient = createApprovalClient()
    unsubs.push(
      approvalClient.onRequested((req) => {
        pendingApprovals.update((list) => [
          ...list.filter((item) => item.id !== req.requestId),
          {
            id: req.requestId,
            sessionId: activeSessionId() ?? 'global',
            toolName: req.operation,
            summary: `${req.principal} requested ${req.operation} (${req.effect})`,
            scope: req.effect,
            expiresAt: req.expiresAt
          }
        ])
      })
    )
    unsubs.push(
      approvalClient.onClosed((ev) => {
        pendingApprovals.update((list) => list.filter((item) => item.id !== ev.requestId))
      })
    )
  } catch {
    // Bridge not yet installed in standalone test mode
  }
  return () => {
    for (const fn of unsubs) {
      fn()
    }
  }
}
