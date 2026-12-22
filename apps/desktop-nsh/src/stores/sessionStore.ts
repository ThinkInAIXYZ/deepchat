import { computed, LayoutAnimation, reduceMotion, signal, Storage } from 'nsh'
import { coreStatus, createSessionClient, offlinePreviewMode } from '../api'
import { pushToast, tr } from '../ui'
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

export const INITIAL_SESSION_PAGE_SIZE = 30
export const SESSION_BATCH_SIZE = 5
export const CHAT_SECTION_GROUP_ID = '__chat__'

export interface SessionPageCursor {
  updatedAt: number
  id: string
}

export interface SessionSummary {
  id: string
  title: string
  agentId: string
  projectDir: string | null
  providerId?: string | null
  modelId?: string | null
  isPinned: boolean
  updatedAt: number
  status?: 'idle' | 'generating' | 'completed' | 'error'
  isGenerating?: boolean
}

export interface WorkspaceSessionGroup {
  path: string
  name: string
  exists: boolean
  sessionCount?: number
  sessions: SessionSummary[]
}

export interface SessionGroupBatch {
  visibleLimit: number
  cursor: SessionPageCursor | null
  initialized: boolean
  hasMore: boolean
  loading: boolean
  error: boolean
}

export const sessions = signal<SessionSummary[]>([])
export const activeSessionId = signal<string | null>(null)
export const sessionSearchQuery = signal('')
export const sessionsLoading = signal(false)
export const sessionsLoaded = signal(false)
export const sessionsLoadingMore = signal(false)
export const sessionsHasMore = signal(false)
export const sessionsNextCursor = signal<SessionPageCursor | null>(null)
export const sessionsError = signal<string | null>(null)
export const groupBatches = signal<Record<string, SessionGroupBatch>>({})
export const sidebarGroupMode = signal<'project' | 'date'>('project')
export const draftBySession = signal<Record<string, string>>({})

const SIDEBAR_GROUP_MODE_STORAGE_KEY = 'deepchat.nsh.sidebarGroupMode'

function animateSingleRowMutation(): void {
  if (reduceMotion()) return
  try {
    LayoutAnimation.configureNext({
      duration: 180,
      update: { type: 'easeInEaseOut' },
      create: { type: 'easeOut', property: 'opacity' },
      delete: { type: 'easeOut', property: 'opacity' }
    })
  } catch {
    // ignore in headless test environments
  }
}

export async function hydrateSidebarGroupMode(): Promise<void> {
  try {
    const local = await Storage.getItem(SIDEBAR_GROUP_MODE_STORAGE_KEY)
    if (local === 'project' || local === 'date') {
      sidebarGroupMode.set(local)
    }
  } catch {
    // ignore
  }
}

export function setSidebarGroupMode(mode: 'project' | 'date'): void {
  sidebarGroupMode.set(mode)
  void Storage.setItem(SIDEBAR_GROUP_MODE_STORAGE_KEY, mode).catch(() => {})
}

let sessionListEpoch = 0

function createDefaultGroupBatch(): SessionGroupBatch {
  return {
    visibleLimit: SESSION_BATCH_SIZE,
    cursor: null,
    initialized: false,
    hasMore: true,
    loading: false,
    error: false
  }
}

export function getGroupBatch(groupId: string): SessionGroupBatch {
  return groupBatches()[groupId] ?? createDefaultGroupBatch()
}

function updateGroupBatch(
  groupId: string,
  updater: (prev: SessionGroupBatch) => SessionGroupBatch
): void {
  groupBatches.update((map) => ({
    ...map,
    [groupId]: updater(map[groupId] ?? createDefaultGroupBatch())
  }))
}

function mapRawSessionItem(item: {
  id: string
  title?: string | null
  agentId?: string | null
  projectDir?: string | null
  isPinned?: boolean
  updatedAt?: number
  status?: string
  providerId?: string | null
  modelId?: string | null
}): SessionSummary {
  const rawStatus = item.status
  const status: SessionSummary['status'] =
    rawStatus === 'error'
      ? 'error'
      : rawStatus === 'generating'
        ? 'generating'
        : rawStatus === 'completed'
          ? 'completed'
          : 'idle'
  return {
    id: item.id,
    title: item.title || 'New Chat',
    agentId: item.agentId ?? 'deepchat',
    projectDir: item.projectDir ?? null,
    providerId: item.providerId ?? null,
    modelId: item.modelId ?? null,
    isPinned: Boolean(item.isPinned),
    updatedAt: item.updatedAt ?? Date.now(),
    status,
    isGenerating: status === 'generating'
  }
}

function mergeSessionSummaries(
  existing: SessionSummary[],
  incoming: SessionSummary[]
): SessionSummary[] {
  const map = new Map<string, SessionSummary>()
  for (const s of existing) map.set(s.id, s)
  for (const next of incoming) {
    const prev = map.get(next.id)
    map.set(next.id, {
      ...next,
      providerId: next.providerId ?? prev?.providerId ?? null,
      modelId: next.modelId ?? prev?.modelId ?? null
    })
  }
  return Array.from(map.values()).sort((a, b) => {
    if (b.updatedAt !== a.updatedAt) return b.updatedAt - a.updatedAt
    return a.id < b.id ? -1 : a.id > b.id ? 1 : 0
  })
}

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
      sessionCount: env.sessionCount,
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

export function hasMoreForGroup(
  groupId: string,
  loadedCount: number,
  knownSessionCount?: number
): boolean {
  const batch = getGroupBatch(groupId)
  if (batch.loading || batch.error) return true
  if (loadedCount > batch.visibleLimit) return true
  if (!sessionsHasMore()) return false
  if (batch.initialized) return batch.hasMore
  if (typeof knownSessionCount === 'number') {
    return knownSessionCount > loadedCount
  }
  return batch.hasMore
}

export function resetGroupBatchLimit(groupId: string): void {
  updateGroupBatch(groupId, (prev) => ({
    ...prev,
    visibleLimit: SESSION_BATCH_SIZE
  }))
}

/**
 * Loads the initial lightweight page of sessions (30 items matching original DeepChat)
 * instead of eagerly fetching every historical session at startup.
 */
export async function loadSessions(): Promise<void> {
  if (coreStatus().state !== 'ready') {
    return
  }
  const epoch = ++sessionListEpoch
  sessionsLoading.set(true)
  sessionsError.set(null)
  try {
    const client = createSessionClient()
    const agentId = filterAgentId() ?? undefined
    const res = await client.listLightweight({
      limit: INITIAL_SESSION_PAGE_SIZE,
      cursor: null,
      includeDrafts: false,
      includeSubagents: false,
      agentId,
      prioritizeSessionId: activeSessionId() ?? undefined
    })
    if (epoch !== sessionListEpoch) return
    const items = (res.items ?? []).map((item) => mapRawSessionItem(item))
    sessions.set(items)
    sessionsHasMore.set(Boolean(res.hasMore))
    sessionsNextCursor.set(res.nextCursor ?? null)
    groupBatches.set({})
  } catch (error) {
    if (epoch === sessionListEpoch) {
      sessionsError.set(error instanceof Error ? error.message : String(error))
    }
    console.warn('[SessionStore] failed to load sessions:', error)
  } finally {
    if (epoch === sessionListEpoch) {
      sessionsLoading.set(false)
      sessionsLoaded.set(true)
    }
  }
}

/**
 * Switches sidebar agent filter and reloads the initial paginated slice for that agent.
 */
export async function setAgentFilterAndReload(agentId: string | null): Promise<void> {
  filterAgentId.set(agentId)
  groupBatches.set({})
  if (coreStatus().state === 'ready') {
    await loadSessions()
  }
}

/**
 * Cursor-paginated next page for global / date-grouped session list.
 */
export async function loadMoreSessions(): Promise<void> {
  if (
    coreStatus().state !== 'ready' ||
    sessionsLoading() ||
    sessionsLoadingMore() ||
    !sessionsHasMore() ||
    !sessionsNextCursor()
  ) {
    return
  }
  const epoch = sessionListEpoch
  const cursor = sessionsNextCursor()
  if (!cursor) return
  sessionsLoadingMore.set(true)
  sessionsError.set(null)
  try {
    const res = await createSessionClient().listLightweight({
      limit: INITIAL_SESSION_PAGE_SIZE,
      cursor: { updatedAt: cursor.updatedAt, id: cursor.id },
      includeDrafts: false,
      includeSubagents: false,
      agentId: filterAgentId() ?? undefined
    })
    if (epoch !== sessionListEpoch) return
    const incoming = (res.items ?? []).map((item) => mapRawSessionItem(item))
    sessions.update((prev) => mergeSessionSummaries(prev, incoming))
    sessionsHasMore.set(Boolean(res.hasMore))
    sessionsNextCursor.set(res.nextCursor ?? null)
  } catch (error) {
    if (epoch === sessionListEpoch) {
      sessionsError.set(error instanceof Error ? error.message : String(error))
    }
    console.warn('[SessionStore] loadMoreSessions failed:', error)
  } finally {
    if (epoch === sessionListEpoch) {
      sessionsLoadingMore.set(false)
    }
  }
}

function getLoadedCountForGroup(groupId: string): number {
  if (groupId === CHAT_SECTION_GROUP_ID) {
    return chatSectionSessions().length
  }
  return workspaceGroups().find((g) => g.path === groupId)?.sessions.length ?? 0
}

/**
 * Lazily fetches sessions for a specific group (Chat or an expanded Workspace folder)
 * only when needed and only if additional sessions remain on the server.
 */
export async function ensureGroupSessions(groupId: string): Promise<void> {
  if (coreStatus().state !== 'ready') return
  const currentBatch = getGroupBatch(groupId)
  if (currentBatch.loading || currentBatch.error) return
  if (!sessionsHasMore()) {
    updateGroupBatch(groupId, (prev) => ({ ...prev, initialized: true, hasMore: false }))
    return
  }
  const loadedBefore = getLoadedCountForGroup(groupId)
  if (
    currentBatch.initialized &&
    (loadedBefore >= currentBatch.visibleLimit || !currentBatch.hasMore)
  ) {
    return
  }

  const epoch = sessionListEpoch
  const defaultChatPath = defaultChatWorkspacePath()
  const projectDirs: Array<string | null> =
    groupId === CHAT_SECTION_GROUP_ID
      ? [null, '', ...(defaultChatPath ? [defaultChatPath] : [])]
      : [groupId]

  updateGroupBatch(groupId, (prev) => ({ ...prev, loading: true, error: false }))
  try {
    let batch = getGroupBatch(groupId)
    while (epoch === sessionListEpoch && batch.hasMore) {
      const loadedCount = batch.initialized ? getLoadedCountForGroup(groupId) : 0
      if (batch.initialized && loadedCount >= batch.visibleLimit) break

      const prevCursor = batch.cursor
      const limit = Math.min(50, Math.max(SESSION_BATCH_SIZE, batch.visibleLimit - loadedCount))
      const page = await createSessionClient().listLightweight({
        projectDirs,
        agentId: filterAgentId() ?? undefined,
        isPinned: false,
        includeDrafts: false,
        includeSubagents: false,
        limit,
        cursor: prevCursor ? { updatedAt: prevCursor.updatedAt, id: prevCursor.id } : null
      })
      if (epoch !== sessionListEpoch) return

      const incoming = (page.items ?? []).map((item) => mapRawSessionItem(item))
      if (incoming.length > 0) {
        sessions.update((prev) => mergeSessionSummaries(prev, incoming))
      }

      const nextCursor = page.nextCursor ?? null
      const cursorStuck =
        Boolean(page.hasMore) &&
        (!nextCursor ||
          (prevCursor !== null &&
            nextCursor.id === prevCursor.id &&
            nextCursor.updatedAt === prevCursor.updatedAt))
      if (cursorStuck) {
        throw new Error('Session group cursor did not advance')
      }

      updateGroupBatch(groupId, (prev) => ({
        ...prev,
        cursor: nextCursor,
        hasMore: Boolean(page.hasMore),
        initialized: true
      }))
      batch = getGroupBatch(groupId)
    }
  } catch (error) {
    if (epoch === sessionListEpoch) {
      updateGroupBatch(groupId, (prev) => ({ ...prev, error: true }))
      console.warn('[SessionStore] ensureGroupSessions failed:', groupId, error)
    }
  } finally {
    if (epoch === sessionListEpoch) {
      updateGroupBatch(groupId, (prev) => ({ ...prev, loading: false }))
    }
  }
}

export async function showMoreGroupSessions(groupId: string): Promise<void> {
  const batch = getGroupBatch(groupId)
  if (batch.loading) return
  if (batch.error) {
    updateGroupBatch(groupId, (prev) => ({ ...prev, error: false }))
  } else {
    updateGroupBatch(groupId, (prev) => ({
      ...prev,
      visibleLimit: prev.visibleLimit + SESSION_BATCH_SIZE
    }))
  }
  await ensureGroupSessions(groupId)
}

export async function createNewSession(options?: {
  title?: string
  projectDir?: string | null
  agentId?: string
}): Promise<SessionSummary | null> {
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
      animateSingleRowMutation()
      sessions.update((list) => [created, ...list.filter((s) => s.id !== created.id)])
      activeSessionId.set(created.id)
      return created
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
      return null
    }
  }

  if (!offlinePreviewMode()) {
    pushToast({
      title: tr('common.error.operationFailed'),
      description: 'Core runtime is unavailable. Reconnect Core to start a new conversation.',
      tone: 'error'
    })
    return null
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
  animateSingleRowMutation()
  sessions.update((list) => [local, ...list])
  activeSessionId.set(local.id)
  return local
}

export function selectSession(sessionId: string | null): void {
  activeSessionId.set(sessionId)
  if (sessionId) {
    sessions.update((list) =>
      list.map((s) =>
        s.id === sessionId && s.status === 'completed' ? { ...s, status: 'idle' } : s
      )
    )
  }
  if (coreStatus().state === 'ready') {
    const client = createSessionClient()
    if (sessionId) {
      void client.activate(sessionId).catch(() => {})
    } else {
      void client.deactivate().catch(() => {})
    }
  }
}

export async function renameSession(sessionId: string, title: string): Promise<boolean> {
  const trimmed = title.trim()
  if (!trimmed) return false
  if (coreStatus().state === 'ready') {
    try {
      await createSessionClient().renameSession(sessionId, trimmed)
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
      return false
    }
  }
  sessions.update((list) =>
    list.map((s) => (s.id === sessionId ? { ...s, title: trimmed, updatedAt: Date.now() } : s))
  )
  return true
}

export async function moveSessionToProject(
  sessionId: string,
  projectDir: string | null
): Promise<boolean> {
  if (coreStatus().state === 'ready') {
    try {
      await createSessionClient().setSessionProjectDir(sessionId, projectDir)
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
      return false
    }
  }
  animateSingleRowMutation()
  sessions.update((list) =>
    list.map((s) => (s.id === sessionId ? { ...s, projectDir, updatedAt: Date.now() } : s))
  )
  return true
}

export async function togglePinSession(sessionId: string): Promise<void> {
  const current = sessions().find((s) => s.id === sessionId)
  if (!current) return
  const nextPinned = !current.isPinned
  if (coreStatus().state === 'ready') {
    try {
      await createSessionClient().toggleSessionPinned(sessionId, nextPinned)
    } catch (error) {
      pushToast({
        title: tr('common.error.operationFailed'),
        description: error instanceof Error ? error.message : String(error),
        tone: 'error'
      })
      return
    }
  }
  animateSingleRowMutation()
  sessions.update((list) =>
    list.map((s) => (s.id === sessionId ? { ...s, isPinned: nextPinned } : s))
  )
}

export async function deleteSession(sessionId: string): Promise<boolean> {
  if (coreStatus().state === 'ready') {
    try {
      await createSessionClient().deleteSession(sessionId)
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
      description: 'Core runtime is unavailable. Cannot delete session while disconnected.',
      tone: 'error'
    })
    return false
  }
  animateSingleRowMutation()
  sessions.update((list) => list.filter((s) => s.id !== sessionId))
  if (activeSessionId() === sessionId) {
    activeSessionId.set(null)
  }
  return true
}
