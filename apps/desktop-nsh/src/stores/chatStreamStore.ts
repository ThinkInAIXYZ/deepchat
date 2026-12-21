import { computed, signal, type JSX } from 'nsh'
import { coreStatus, createApprovalClient, createChatClient, createSessionClient } from '../api'
import {
  activeSessionId,
  createNewSession,
  sessions,
  setSessionDraft,
  type SessionSummary
} from './sessionStore'
import { permissionMode, selectedModelId, selectedProviderId } from './modelCatalogStore'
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
  toolName?: string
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
  createdAt: number
  isStreaming?: boolean
  modelId?: string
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

export const messagesBySession = signal<Record<string, ChatMessageItem[]>>({})
export const streamingSessionIds = signal<Record<string, boolean>>({})
export const autoFollow = signal(true)
export const chatSearchQuery = signal('')
export const pendingQueue = signal<string[]>([])
export const pendingApprovals = signal<PendingApprovalItem[]>([])
export const mermaidCustomRenderer = signal<MermaidRendererFn | null>(null)

export const activeMessages = computed<ChatMessageItem[]>(() => {
  const sid = activeSessionId()
  if (!sid) return []
  return messagesBySession()[sid] ?? []
})

export const isActiveStreaming = computed<boolean>(() => {
  const sid = activeSessionId()
  return sid ? Boolean(streamingSessionIds()[sid]) : false
})

export function appendMessage(sessionId: string, msg: ChatMessageItem): void {
  messagesBySession.update((map) => ({
    ...map,
    [sessionId]: [...(map[sessionId] ?? []), msg]
  }))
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

export async function loadSessionMessages(sessionId: string): Promise<void> {
  if (coreStatus().state !== 'ready') return
  try {
    const res = await createSessionClient().listMessagesPage(sessionId, { limit: 100 })
    const mapped: ChatMessageItem[] = (res.messages ?? []).map((raw) => {
      const role: 'user' | 'assistant' = raw.role === 'user' ? 'user' : 'assistant'
      let blocks: ChatMessageBlock[] = []
      try {
        const parsed = typeof raw.content === 'string' ? JSON.parse(raw.content) : raw.content
        if (Array.isArray(parsed)) {
          blocks = parsed.map((b: Record<string, unknown>, idx: number) => ({
            id: `${raw.id}-b-${idx}`,
            type:
              b.type === 'reasoning_content'
                ? 'reasoning'
                : (b.type as MessageBlockType) || 'content',
            content: typeof b.content === 'string' ? b.content : JSON.stringify(b.content ?? ''),
            status: (b.status as ChatMessageBlock['status']) ?? 'success',
            toolName:
              typeof (b.tool_call as { name?: unknown } | undefined)?.name === 'string'
                ? (b.tool_call as { name: string }).name
                : undefined,
            toolArgs:
              typeof (b.tool_call as { params?: unknown } | undefined)?.params === 'string'
                ? (b.tool_call as { params: string }).params
                : undefined,
            toolResponse:
              typeof (b.tool_call as { response?: unknown } | undefined)?.response === 'string'
                ? (b.tool_call as { response: string }).response
                : undefined
          }))
        } else if (
          parsed &&
          typeof parsed === 'object' &&
          typeof (parsed as { text?: unknown }).text === 'string'
        ) {
          blocks = [
            { id: `${raw.id}-text`, type: 'content', content: (parsed as { text: string }).text }
          ]
        } else {
          blocks = [{ id: `${raw.id}-raw`, type: 'content', content: String(raw.content ?? '') }]
        }
      } catch {
        blocks = [{ id: `${raw.id}-raw`, type: 'content', content: String(raw.content ?? '') }]
      }
      return {
        id: raw.id,
        sessionId,
        role,
        createdAt: raw.createdAt ?? Date.now(),
        isStreaming: raw.status === 'pending',
        blocks
      }
    })
    messagesBySession.update((map) => ({ ...map, [sessionId]: mapped }))
  } catch (error) {
    console.warn('[ChatStreamStore] getMessages failed:', error)
  }
}

export async function sendChatMessage(
  text: string,
  attachments: PendingAttachment[] = []
): Promise<void> {
  const trimmed = text.trim()
  if (!trimmed && attachments.length === 0) return

  let sessionId = activeSessionId()
  let createdViaSessionsCreate = false
  if (!sessionId) {
    if (coreStatus().state === 'ready') {
      try {
        const res = await createSessionClient().create({
          agentId: selectedAgentId() || 'deepchat',
          message: trimmed,
          projectDir: selectedProjectPath() ?? undefined,
          providerId: selectedProviderId() || undefined,
          modelId: selectedModelId() || undefined,
          permissionMode: permissionMode()
        })
        const created: SessionSummary = {
          id: res.session.id,
          title: res.session.title || trimmed.slice(0, 36) || 'New Chat',
          agentId: res.session.agentId ?? (selectedAgentId() || 'deepchat'),
          projectDir: res.session.projectDir ?? selectedProjectPath() ?? null,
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
        console.warn('[ChatStreamStore] sessions.create fallback:', error)
      }
    }
    if (!sessionId) {
      const created = await createNewSession({
        title: trimmed.slice(0, 36) || 'New Chat'
      })
      sessionId = created.id
    }
  }

  autoFollow.set(true)
  setSessionDraft('__new__', '')
  setSessionDraft(sessionId, '')

  const userMsg: ChatMessageItem = {
    id: `msg-u-${Date.now()}`,
    sessionId,
    role: 'user',
    createdAt: Date.now(),
    blocks: [
      { id: `blk-u-${Date.now()}`, type: 'content', content: trimmed },
      ...attachments.map((att, idx) => ({
        id: `blk-att-${Date.now()}-${idx}`,
        type: (att.mimeType.startsWith('image/') ? 'image' : 'content') as MessageBlockType,
        content: att.name,
        mediaUri: att.path,
        mediaMime: att.mimeType
      }))
    ]
  }
  appendMessage(sessionId, userMsg)

  const assistantId = `msg-a-${Date.now() + 1}`
  appendMessage(sessionId, {
    id: assistantId,
    sessionId,
    role: 'assistant',
    createdAt: Date.now(),
    isStreaming: true,
    modelId: selectedModelId(),
    blocks: [{ id: `${assistantId}-c`, type: 'content', content: '', status: 'streaming' }]
  })
  streamingSessionIds.update((m) => ({ ...m, [sessionId!]: true }))

  if (coreStatus().state === 'ready') {
    if (createdViaSessionsCreate) {
      return
    }
    try {
      await createChatClient().sendMessage(sessionId, trimmed)
      return
    } catch (error) {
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
      streamingSessionIds.update((m) => ({ ...m, [sessionId!]: false }))
      return
    }
  }

  // Offline / headless UI test local echo fallback when Headless Core is not booted.
  const replyText = `Echo (${selectedProviderId()}/${selectedModelId()}): ${trimmed}`
  updateAssistantMessage(sessionId, assistantId, (msg) => ({
    ...msg,
    isStreaming: false,
    blocks: [{ id: `${assistantId}-c`, type: 'content', content: replyText, status: 'success' }]
  }))
  streamingSessionIds.update((m) => ({ ...m, [sessionId!]: false }))
}

export async function stopActiveGeneration(): Promise<void> {
  const sid = activeSessionId()
  if (!sid) return
  streamingSessionIds.update((m) => ({ ...m, [sid]: false }))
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

export function subscribeChatStreamEvents(): () => void {
  const unsubs: Array<() => void> = []
  try {
    const chatClient = createChatClient()
    unsubs.push(
      chatClient.onStreamUpdated((payload) => {
        const sid = payload.sessionId
        if (!sid) return
        const blocks: ChatMessageBlock[] = (payload.blocks ?? []).map((b, idx) => ({
          id: `${payload.requestId ?? 'stream'}-${idx}`,
          type:
            b.type === 'reasoning_content'
              ? 'reasoning'
              : (b.type as MessageBlockType) || 'content',
          content: typeof b.content === 'string' ? b.content : '',
          status: (b.status as ChatMessageBlock['status']) ?? 'streaming',
          toolName: b.tool_call?.name,
          toolArgs: b.tool_call?.params,
          toolResponse: b.tool_call?.response
        }))
        messagesBySession.update((map) => {
          const list = map[sid] ?? []
          const last = list[list.length - 1]
          if (last && last.role === 'assistant' && last.isStreaming) {
            return {
              ...map,
              [sid]: [...list.slice(0, -1), { ...last, blocks }]
            }
          }
          return {
            ...map,
            [sid]: [
              ...list,
              {
                id: payload.messageId ?? `stream-${Date.now()}`,
                sessionId: sid,
                role: 'assistant',
                createdAt: Date.now(),
                isStreaming: true,
                blocks
              }
            ]
          }
        })
      })
    )
    unsubs.push(
      chatClient.onStreamCompleted((payload) => {
        const sid = payload.sessionId
        if (!sid) return
        streamingSessionIds.update((m) => ({ ...m, [sid]: false }))
        messagesBySession.update((map) => {
          const list = map[sid] ?? []
          return {
            ...map,
            [sid]: list.map((m, idx) =>
              idx === list.length - 1 && m.role === 'assistant' ? { ...m, isStreaming: false } : m
            )
          }
        })
      })
    )
    unsubs.push(
      chatClient.onStreamFailed((payload) => {
        const sid = payload.sessionId
        if (!sid) return
        streamingSessionIds.update((m) => ({ ...m, [sid]: false }))
        appendMessage(sid, {
          id: `err-${Date.now()}`,
          sessionId: sid,
          role: 'assistant',
          createdAt: Date.now(),
          blocks: [
            {
              id: `err-blk-${Date.now()}`,
              type: 'error',
              content: payload.error ?? 'Generation failed',
              status: 'error'
            }
          ]
        })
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
