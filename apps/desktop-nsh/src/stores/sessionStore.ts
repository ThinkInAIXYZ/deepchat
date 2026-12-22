import { computed, signal } from 'nsh'
import { coreStatus, createSessionClient } from '../api'
import {
  archivedProjectPaths,
  basenameOfPath,
  defaultChatWorkspacePath,
  environments,
  filterAgentId,
  selectedAgentId,
  selectedProjectPath,
  selectProject
} from './projectStore'

export interface SessionSummary {
  id: string
  title: string
  agentId: string
  projectDir: string | null
  providerId?: string | null
  modelId?: string | null
  isPinned: boolean
  updatedAt: number
  status?: 'idle' | 'generating' | 'error'
  isGenerating?: boolean
}

export interface WorkspaceSessionGroup {
  path: string
  name: string
  exists: boolean
  sessions: SessionSummary[]
}

export const sessions = signal<SessionSummary[]>([])
export const activeSessionId = signal<string | null>(null)
export const sessionSearchQuery = signal('')
export const sessionsLoading = signal(false)
export const sessionsLoaded = signal(false)
export const sidebarGroupMode = signal<'project' | 'date'>('project')
export const draftBySession = signal<Record<string, string>>({})

export const filteredSessions = computed(() => {
  const q = sessionSearchQuery().trim().toLowerCase()
  const agentFilter = filterAgentId()
  let list = sessions()
  if (agentFilter) {
    list = list.filter((s) => s.agentId === agentFilter)
  }
  if (!q) return list
  return list.filter(
    (s) =>
      s.title.toLowerCase().includes(q) || (s.projectDir && s.projectDir.toLowerCase().includes(q))
  )
})

export const pinnedSessions = computed(() => filteredSessions().filter((s) => s.isPinned))
export const regularSessions = computed(() => filteredSessions().filter((s) => !s.isPinned))

export const chatSectionSessions = computed(() => {
  const defaultChatPath = defaultChatWorkspacePath()
  return regularSessions().filter((s) => !s.projectDir || s.projectDir === defaultChatPath)
})

export const workspaceGroups = computed<WorkspaceSessionGroup[]>(() => {
  const defaultChatPath = defaultChatWorkspacePath()
  const archived = new Set(archivedProjectPaths())
  const groups = new Map<string, WorkspaceSessionGroup>()

  for (const env of environments()) {
    if (defaultChatPath && env.path === defaultChatPath) continue
    groups.set(env.path, {
      path: env.path,
      name: env.name || basenameOfPath(env.path),
      exists: env.exists,
      sessions: []
    })
  }

  for (const session of regularSessions()) {
    const dir = session.projectDir?.trim()
    if (!dir || (defaultChatPath && dir === defaultChatPath) || archived.has(dir)) continue
    let group = groups.get(dir)
    if (!group) {
      group = {
        path: dir,
        name: basenameOfPath(dir),
        exists: true,
        sessions: []
      }
      groups.set(dir, group)
    }
    group.sessions.push(session)
  }

  return Array.from(groups.values())
})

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

export function startNewThread(projectDir?: string | null): void {
  activeSessionId.set(null)
  if (projectDir !== undefined) {
    selectProject(projectDir)
  }
}

export async function loadSessions(): Promise<void> {
  if (coreStatus().state !== 'ready') {
    return
  }
  sessionsLoading.set(true)
  try {
    const client = createSessionClient()
    const res = await client.listLightweight({ limit: 100, includeDrafts: false })
    const items = (res.items ?? []).map((item) => {
      const itemExtra = item as {
        status?: string
        providerId?: string | null
        modelId?: string | null
      }
      const rawStatus = itemExtra.status
      const status: SessionSummary['status'] =
        rawStatus === 'error' ? 'error' : rawStatus === 'generating' ? 'generating' : 'idle'
      return {
        id: item.id,
        title: item.title || 'New Chat',
        agentId: item.agentId ?? 'deepchat',
        projectDir: item.projectDir ?? null,
        providerId: itemExtra.providerId ?? null,
        modelId: itemExtra.modelId ?? null,
        isPinned: Boolean(item.isPinned),
        updatedAt: item.updatedAt ?? Date.now(),
        status,
        isGenerating: status === 'generating'
      }
    })
    sessions.set(items)
  } catch (error) {
    console.warn('[SessionStore] failed to load sessions:', error)
  } finally {
    sessionsLoading.set(false)
    sessionsLoaded.set(true)
  }
}

export async function createNewSession(options?: {
  title?: string
  projectDir?: string | null
  agentId?: string
}): Promise<SessionSummary> {
  const agentId = options?.agentId ?? selectedAgentId() ?? 'deepchat'
  const projectDir =
    options?.projectDir !== undefined ? options.projectDir : (selectedProjectPath() ?? null)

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
        updatedAt: Date.now(),
        status: 'idle'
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
    updatedAt: Date.now(),
    status: 'idle'
  }
  sessions.update((list) => [local, ...list])
  activeSessionId.set(local.id)
  return local
}

export function selectSession(sessionId: string | null): void {
  activeSessionId.set(sessionId)
  if (coreStatus().state === 'ready') {
    const client = createSessionClient()
    if (sessionId) {
      void client.activate(sessionId).catch(() => {})
    } else {
      void client.deactivate().catch(() => {})
    }
  }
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
    activeSessionId.set(null)
  }
  if (coreStatus().state === 'ready') {
    try {
      await createSessionClient().deleteSession(sessionId)
    } catch (error) {
      console.warn('[SessionStore] delete failed:', error)
    }
  }
}
