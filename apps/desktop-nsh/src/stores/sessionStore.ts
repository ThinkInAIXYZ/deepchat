import { computed, signal } from 'nsh'
import { coreStatus, createSessionClient } from '../api'

export interface SessionSummary {
  id: string
  title: string
  agentId: string
  projectDir: string | null
  isPinned: boolean
  updatedAt: number
  isGenerating?: boolean
}

export const sessions = signal<SessionSummary[]>([])
export const activeSessionId = signal<string | null>(null)
export const sessionSearchQuery = signal('')
export const sessionsLoading = signal(false)
export const draftBySession = signal<Record<string, string>>({})

export const filteredSessions = computed(() => {
  const q = sessionSearchQuery().trim().toLowerCase()
  const list = sessions()
  if (!q) return list
  return list.filter(
    (s) =>
      s.title.toLowerCase().includes(q) || (s.projectDir && s.projectDir.toLowerCase().includes(q))
  )
})

export const pinnedSessions = computed(() => filteredSessions().filter((s) => s.isPinned))
export const regularSessions = computed(() => filteredSessions().filter((s) => !s.isPinned))
export const activeSession = computed(
  () => sessions().find((s) => s.id === activeSessionId()) ?? null
)

export function setSessionDraft(sessionId: string, text: string): void {
  draftBySession.update((map) => ({ ...map, [sessionId]: text }))
}

export function getSessionDraft(sessionId: string | null): string {
  if (!sessionId) return draftBySession()['__new__'] ?? ''
  return draftBySession()[sessionId] ?? ''
}

export async function loadSessions(): Promise<void> {
  if (coreStatus().state !== 'ready') {
    return
  }
  sessionsLoading.set(true)
  try {
    const client = createSessionClient()
    const res = await client.listLightweight({ limit: 100 })
    const items = (res.items ?? []).map((item) => ({
      id: item.id,
      title: item.title || 'New Chat',
      agentId: item.agentId ?? 'deepchat',
      projectDir: item.projectDir ?? null,
      isPinned: Boolean(item.isPinned),
      updatedAt: item.updatedAt ?? Date.now()
    }))
    sessions.set(items)
  } catch (error) {
    console.warn('[SessionStore] failed to load sessions:', error)
  } finally {
    sessionsLoading.set(false)
  }
}

export async function createNewSession(options?: {
  title?: string
  projectDir?: string | null
  agentId?: string
}): Promise<SessionSummary> {
  const agentId = options?.agentId ?? 'deepchat'
  const projectDir = options?.projectDir ?? null

  if (coreStatus().state === 'ready') {
    try {
      const client = createSessionClient()
      const res = await client.createDraftSession(agentId, projectDir)
      const created: SessionSummary = {
        id: res.sessionId,
        title: options?.title ?? 'New Chat',
        agentId,
        projectDir,
        isPinned: false,
        updatedAt: Date.now()
      }
      sessions.update((list) => [created, ...list.filter((s) => s.id !== created.id)])
      activeSessionId.set(created.id)
      return created
    } catch (error) {
      console.warn('[SessionStore] createDraftSession fallback:', error)
    }
  }

  const local: SessionSummary = {
    id: `local-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
    title: options?.title ?? 'New Chat',
    agentId,
    projectDir,
    isPinned: false,
    updatedAt: Date.now()
  }
  sessions.update((list) => [local, ...list])
  activeSessionId.set(local.id)
  return local
}

export function selectSession(sessionId: string | null): void {
  activeSessionId.set(sessionId)
}

export async function renameSession(sessionId: string, title: string): Promise<void> {
  const trimmed = title.trim()
  if (!trimmed) return
  sessions.update((list) =>
    list.map((s) => (s.id === sessionId ? { ...s, title: trimmed, updatedAt: Date.now() } : s))
  )
  if (coreStatus().state === 'ready') {
    try {
      await createSessionClient().renameSession(sessionId, trimmed)
    } catch (error) {
      console.warn('[SessionStore] rename failed:', error)
    }
  }
}

export async function togglePinSession(sessionId: string): Promise<void> {
  const current = sessions().find((s) => s.id === sessionId)
  if (!current) return
  const nextPinned = !current.isPinned
  sessions.update((list) =>
    list.map((s) => (s.id === sessionId ? { ...s, isPinned: nextPinned } : s))
  )
  if (coreStatus().state === 'ready') {
    try {
      await createSessionClient().toggleSessionPinned(sessionId, nextPinned)
    } catch (error) {
      console.warn('[SessionStore] togglePinned failed:', error)
    }
  }
}

export async function deleteSession(sessionId: string): Promise<void> {
  sessions.update((list) => list.filter((s) => s.id !== sessionId))
  if (activeSessionId() === sessionId) {
    activeSessionId.set(sessions()[0]?.id ?? null)
  }
  if (coreStatus().state === 'ready') {
    try {
      await createSessionClient().deleteSession(sessionId)
    } catch (error) {
      console.warn('[SessionStore] delete failed:', error)
    }
  }
}
