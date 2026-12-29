import { computed, LayoutAnimation, reduceMotion, signal, Storage } from 'nsh'
import type { MessageFile, UserMessageInlineItem } from '@shared/types/agent-interface'
import {
  coreStatus,
  createSessionClient,
  createSkillClient,
  offlinePreviewMode,
  readUiPrefs,
  writeUiPrefs
} from '../api'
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
export const newThreadDraftSessionId = signal<string | null>(null)

const activeSessionChangeListeners = new Set<(sessionId: string | null) => void>()
const sessionNavigationListeners = new Set<() => void>()

export function onActiveSessionChange(listener: (sessionId: string | null) => void): () => void {
  activeSessionChangeListeners.add(listener)
  return () => {
    activeSessionChangeListeners.delete(listener)
  }
}

export function onSessionNavigation(listener: () => void): () => void {
  sessionNavigationListeners.add(listener)
  return () => {
    sessionNavigationListeners.delete(listener)
  }
}

function notifySessionNavigation(): void {
  for (const listener of sessionNavigationListeners) {
    listener()
  }
}

function setActiveSessionId(sessionId: string | null): void {
  if (activeSessionId() === sessionId) return
  activeSessionId.set(sessionId)
  for (const listener of activeSessionChangeListeners) {
    listener(sessionId)
  }
}
export const sessionSearchQuery = signal('')
export const sessionsLoading = signal(false)
export const sessionsLoaded = signal(false)
export const sessionsLoadingMore = signal(false)
export const sessionsHasMore = signal(false)
export const sessionsNextCursor = signal<SessionPageCursor | null>(null)
export const sessionsError = signal<string | null>(null)
export const groupBatches = signal<Record<string, SessionGroupBatch>>({})
export interface PendingAttachment {
  id: string
  name: string
  path: string
  mimeType: string
  size?: number
  previewUri?: string
  preparedFile?: MessageFile
}

export interface ComposerDraftState {
  text: string
  attachments: PendingAttachment[]
  inlineItems: UserMessageInlineItem[]
  skillProjectDir?: string | null
}

const EMPTY_DRAFT: ComposerDraftState = { text: '', attachments: [], inlineItems: [] }

export const sidebarGroupMode = signal<'project' | 'date'>('project')
export const draftBySession = signal<Record<string, string>>({})
export const composerDraftsByKey = signal<Record<string, ComposerDraftState>>({})

const SIDEBAR_GROUP_MODE_STORAGE_KEY = 'deepchat.nsh.sidebarGroupMode'
const COMPOSER_DRAFTS_STORAGE_KEY = 'deepchat.nsh.composerDrafts.v1'

interface PersistedNshUiPrefs {
  sidebarGroupMode?: 'project' | 'date'
  newThreadDrafts?: Record<string, ComposerDraftState>
}

let persistDraftsTimer: ReturnType<typeof setTimeout> | null = null
let prefsWriteChain: Promise<void> = Promise.resolve()
let sidebarGroupModeUserSet = false

function resolveUiPrefsUserDataDir(): string | null {
  if (offlinePreviewMode()) return null
  const dir = coreStatus().userDataPath?.trim()
  return dir ? dir : null
}

function readProfileUiPrefsSync(): PersistedNshUiPrefs | null {
  const userDataDir = resolveUiPrefsUserDataDir()
  if (!userDataDir) return null
  try {
    const raw = readUiPrefs(userDataDir)
    if (!raw) return null
    const parsed = JSON.parse(raw) as PersistedNshUiPrefs
    return parsed && typeof parsed === 'object' ? parsed : null
  } catch {
    return null
  }
}

function writeProfileUiPrefsSync(patch: Partial<PersistedNshUiPrefs>): boolean {
  const userDataDir = resolveUiPrefsUserDataDir()
  if (!userDataDir) return false
  try {
    const existing = readProfileUiPrefsSync() ?? {}
    const merged: PersistedNshUiPrefs = { ...existing, ...patch }
    return writeUiPrefs(JSON.stringify(merged, null, 2), userDataDir)
  } catch {
    return false
  }
}

function collectPersistedNewThreadDrafts(): Record<string, ComposerDraftState> {
  const all = composerDraftsByKey()
  const toPersist: Record<string, ComposerDraftState> = {}
  for (const [k, v] of Object.entries(all)) {
    if (!k.startsWith('__new__::')) continue
    if (v.text || v.attachments.length > 0 || v.inlineItems.length > 0) {
      toPersist[k] = {
        text: v.text,
        attachments: v.attachments.map((att) => ({
          id: att.id,
          name: att.name,
          path: att.path,
          mimeType: att.mimeType,
          size: att.size,
          previewUri:
            att.previewUri && att.previewUri.length <= 128_000 ? att.previewUri : undefined
        })),
        inlineItems: v.inlineItems,
        skillProjectDir: v.skillProjectDir
      }
    }
  }
  return toPersist
}

function enqueuePersistUiPrefs(patch: Partial<PersistedNshUiPrefs>): Promise<void> {
  // Write profile-scoped UI preferences synchronously via deepchat-native so quick restarts
  // and shutdown flushes never race with process termination.
  writeProfileUiPrefsSync(patch)

  const run = async () => {
    if (patch.sidebarGroupMode) {
      await Storage.setItem(SIDEBAR_GROUP_MODE_STORAGE_KEY, patch.sidebarGroupMode).catch(() => {})
    }
    if (patch.newThreadDrafts !== undefined) {
      await Storage.setItem(
        COMPOSER_DRAFTS_STORAGE_KEY,
        JSON.stringify(patch.newThreadDrafts)
      ).catch(() => {})
    }
  }
  prefsWriteChain = prefsWriteChain.then(run, run)
  return prefsWriteChain
}

export function getComposerDraftKey(sessionId: string | null, agentId?: string | null): string {
  if (sessionId) return sessionId
  const aid = (agentId ?? selectedAgentId() ?? 'deepchat').trim() || 'deepchat'
  return `__new__::${aid}`
}

export function flushPersistedNewThreadDrafts(): Promise<void> {
  if (persistDraftsTimer) {
    clearTimeout(persistDraftsTimer)
    persistDraftsTimer = null
  }
  return enqueuePersistUiPrefs({ newThreadDrafts: collectPersistedNewThreadDrafts() })
}

function schedulePersistNewThreadDrafts(): void {
  if (persistDraftsTimer) clearTimeout(persistDraftsTimer)
  persistDraftsTimer = setTimeout(() => {
    persistDraftsTimer = null
    void enqueuePersistUiPrefs({ newThreadDrafts: collectPersistedNewThreadDrafts() })
  }, 100)
}

function applyHydratedNewThreadDrafts(
  parsed: Record<string, Partial<ComposerDraftState>> | null | undefined
): void {
  if (!parsed || typeof parsed !== 'object') return
  composerDraftsByKey.update((prev) => {
    const next = { ...prev }
    for (const [k, v] of Object.entries(parsed)) {
      if (!k.startsWith('__new__::') || !v || typeof v !== 'object') continue
      if (
        next[k] &&
        (next[k].text || next[k].attachments.length > 0 || next[k].inlineItems.length > 0)
      ) {
        continue
      }
      next[k] = {
        text: typeof v.text === 'string' ? v.text : '',
        attachments: Array.isArray(v.attachments) ? (v.attachments as PendingAttachment[]) : [],
        inlineItems: Array.isArray(v.inlineItems) ? (v.inlineItems as UserMessageInlineItem[]) : [],
        skillProjectDir: v.skillProjectDir
      }
    }
    return next
  })
  draftBySession.update((prev) => {
    const next = { ...prev }
    for (const [k, v] of Object.entries(composerDraftsByKey())) {
      if (k.startsWith('__new__::') && !(k in next)) {
        next[k] = v.text
      }
    }
    return next
  })
}

export async function hydrateComposerDrafts(): Promise<void> {
  try {
    const userDataDir = resolveUiPrefsUserDataDir()
    if (userDataDir) {
      const profilePrefs = readProfileUiPrefsSync()
      if (profilePrefs?.newThreadDrafts) {
        applyHydratedNewThreadDrafts(profilePrefs.newThreadDrafts)
      }
      // If the user typed a draft before Core finished starting, flush it now.
      const pendingDrafts = collectPersistedNewThreadDrafts()
      if (Object.keys(pendingDrafts).length > 0 && !profilePrefs?.newThreadDrafts) {
        writeProfileUiPrefsSync({ newThreadDrafts: pendingDrafts })
      }
      return
    }
    if (!offlinePreviewMode()) return
    const raw = await Storage.getItem(COMPOSER_DRAFTS_STORAGE_KEY)
    if (!raw) return
    const parsed = JSON.parse(raw) as Record<string, Partial<ComposerDraftState>>
    applyHydratedNewThreadDrafts(parsed)
  } catch {
    // ignore malformed storage
  }
}

function draftProjectDir(sessionId: string | null): string | null {
  return sessionId
    ? (sessions().find((session) => session.id === sessionId)?.projectDir ?? null)
    : selectedProjectPath()
}

export function getComposerDraft(
  sessionId: string | null,
  agentId?: string | null
): ComposerDraftState {
  const key = getComposerDraftKey(sessionId, agentId)
  const draft = composerDraftsByKey()[key] ?? EMPTY_DRAFT
  // A session can also move in a different window.
  if (
    draft.inlineItems.some((item) => item.type === 'skill') &&
    draft.skillProjectDir !== draftProjectDir(sessionId)
  ) {
    return { ...draft, inlineItems: draft.inlineItems.filter((item) => item.type !== 'skill') }
  }
  return draft
}

export function updateComposerDraft(
  sessionId: string | null,
  updater: (prev: ComposerDraftState) => ComposerDraftState,
  agentId?: string | null
): void {
  const key = getComposerDraftKey(sessionId, agentId)
  const next = updater(getComposerDraft(sessionId, agentId))
  const updated = next.inlineItems.some((item) => item.type === 'skill')
    ? { ...next, skillProjectDir: draftProjectDir(sessionId) }
    : next
  composerDraftsByKey.update((map) => ({ ...map, [key]: updated }))
  draftBySession.update((map) => ({ ...map, [key]: updated.text }))
  if (key.startsWith('__new__::')) {
    schedulePersistNewThreadDrafts()
  }
}

export function clearComposerDraft(sessionId: string | null, agentId?: string | null): void {
  const key = getComposerDraftKey(sessionId, agentId)
  updateComposerDraft(sessionId, () => EMPTY_DRAFT, agentId)
  if (key.startsWith('__new__::')) {
    void flushPersistedNewThreadDrafts()
  }
}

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
    const userDataDir = resolveUiPrefsUserDataDir()
    if (userDataDir) {
      if (sidebarGroupModeUserSet) {
        writeProfileUiPrefsSync({ sidebarGroupMode: sidebarGroupMode() })
        return
      }
      const profilePrefs = readProfileUiPrefsSync()
      const profileMode = profilePrefs?.sidebarGroupMode
      if (profileMode === 'project' || profileMode === 'date') {
        sidebarGroupMode.set(profileMode)
      }
      return
    }
    if (!offlinePreviewMode()) return
    const local = await Storage.getItem(SIDEBAR_GROUP_MODE_STORAGE_KEY)
    if ((local === 'project' || local === 'date') && !sidebarGroupModeUserSet) {
      sidebarGroupMode.set(local)
    }
  } catch {
    // ignore
  }
}

export function setSidebarGroupMode(mode: 'project' | 'date'): void {
  sidebarGroupModeUserSet = true
  sidebarGroupMode.set(mode)
  void enqueuePersistUiPrefs({ sidebarGroupMode: mode })
}

let sessionListEpoch = 0
let sessionEventsUnsub: (() => void) | null = null
let sessionEventsRefCount = 0
let sessionSyncDebounceTimer: ReturnType<typeof setTimeout> | null = null
let sessionSyncInFlight = false
let sessionSyncNeedsReschedule = false
let pendingSessionFullRefresh = false
const pendingUpdatedSessionIds = new Set<string>()

const SESSION_SYNC_DEBOUNCE_MS = 150

function clearPendingSessionSyncTimer(): void {
  if (sessionSyncDebounceTimer) {
    clearTimeout(sessionSyncDebounceTimer)
    sessionSyncDebounceTimer = null
  }
}

async function flushSessionEventRefresh(): Promise<void> {
  if (coreStatus().state !== 'ready' || offlinePreviewMode()) {
    pendingUpdatedSessionIds.clear()
    pendingSessionFullRefresh = false
    return
  }
  if (sessionSyncInFlight) {
    sessionSyncNeedsReschedule = true
    return
  }

  const doFull = pendingSessionFullRefresh
  const targetIds = Array.from(pendingUpdatedSessionIds)
  pendingSessionFullRefresh = false
  pendingUpdatedSessionIds.clear()

  sessionSyncInFlight = true
  try {
    if (!doFull && targetIds.length > 0) {
      const existingIds = new Set(sessions().map((s) => s.id))
      const allKnown = targetIds.every((id) => existingIds.has(id))
      if (allKnown) {
        try {
          const updatedItems = await createSessionClient().getLightweightByIds(targetIds)
          const mapped = (updatedItems ?? []).map((item) => mapRawSessionItem(item))
          if (mapped.length > 0) {
            sessions.update((prev) => mergeSessionSummaries(prev, mapped))
          }
          if (mapped.length === targetIds.length) {
            return
          }
        } catch {
          // Fall back to full silent page refresh below
        }
      }
    }
    await loadSessions({ silent: true })
  } finally {
    sessionSyncInFlight = false
    if (
      sessionSyncNeedsReschedule ||
      pendingSessionFullRefresh ||
      pendingUpdatedSessionIds.size > 0
    ) {
      sessionSyncNeedsReschedule = false
      scheduleSessionEventRefresh()
    }
  }
}

function scheduleSessionEventRefresh(): void {
  clearPendingSessionSyncTimer()
  sessionSyncDebounceTimer = setTimeout(() => {
    sessionSyncDebounceTimer = null
    void flushSessionEventRefresh()
  }, SESSION_SYNC_DEBOUNCE_MS)
}

function ensureSessionEventsListener(): boolean {
  if (sessionEventsUnsub) return true
  if (offlinePreviewMode()) return false
  try {
    const client = createSessionClient()
    sessionEventsUnsub = client.onUpdated((payload) => {
      if (coreStatus().state !== 'ready' || offlinePreviewMode()) return
      const ids = Array.isArray(payload.sessionIds) ? payload.sessionIds : []

      if (payload.reason === 'deleted') {
        if (ids.length > 0) {
          const removedSet = new Set(ids)
          sessions.update((list) => list.filter((s) => !removedSet.has(s.id)))
          const curActive = activeSessionId()
          if (curActive && removedSet.has(curActive)) {
            setActiveSessionId(null)
          }
          if (sessionsHasMore()) {
            pendingSessionFullRefresh = true
            scheduleSessionEventRefresh()
          }
        } else {
          pendingSessionFullRefresh = true
          scheduleSessionEventRefresh()
        }
        return
      }

      if (payload.reason === 'activated' || payload.reason === 'deactivated') {
        const nextActive = payload.activeSessionId
        if (
          payload.reason === 'activated' &&
          nextActive &&
          !sessions().some((s) => s.id === nextActive)
        ) {
          pendingUpdatedSessionIds.add(nextActive)
          pendingSessionFullRefresh = true
          scheduleSessionEventRefresh()
        }
        return
      }

      if (payload.reason === 'updated' && ids.length > 0) {
        for (const id of ids) {
          if (id) pendingUpdatedSessionIds.add(id)
        }
        scheduleSessionEventRefresh()
        return
      }

      // 'created', 'list-refreshed', 'synced', or unscoped 'updated'
      pendingSessionFullRefresh = true
      scheduleSessionEventRefresh()
    })
    return true
  } catch {
    return false
  }
}

/**
 * Subscribes to `sessions.updated` bridge events so external mutations (cron jobs, CLI,
 * remote channels, fork/rename/delete) automatically refresh the sidebar session list
 * and active session metadata without polling or infinite loops.
 */
export function subscribeSessionEvents(): () => void {
  if (!ensureSessionEventsListener()) {
    return () => {}
  }
  sessionEventsRefCount += 1
  let disposed = false
  return () => {
    if (disposed) return
    disposed = true
    sessionEventsRefCount = Math.max(0, sessionEventsRefCount - 1)
    if (sessionEventsRefCount === 0 && sessionEventsUnsub) {
      clearPendingSessionSyncTimer()
      pendingUpdatedSessionIds.clear()
      pendingSessionFullRefresh = false
      sessionSyncNeedsReschedule = false
      try {
        sessionEventsUnsub()
      } catch {
        // ignore
      }
      sessionEventsUnsub = null
    }
  }
}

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
  const resolvedSession = sessionId === '__new__' ? null : sessionId
  updateComposerDraft(resolvedSession, (prev) => ({ ...prev, text }))
}

export function getSessionDraft(sessionId: string | null): string {
  return getComposerDraft(sessionId).text
}

let newThreadDraftAgentId: string | null = null
let newThreadDraftEpoch = 0
let pendingDraftSessionPromise: Promise<string | null> | null = null
let pendingDraftSessionKey: string | null = null
let pendingDiscardDraftPromise: Promise<void> | null = null
let offlineDraftCounter = 0

export function getMatchingNewThreadDraftSessionId(agentId?: string | null): string | null {
  const draftId = newThreadDraftSessionId()
  if (!draftId) return null
  if (agentId && newThreadDraftAgentId && newThreadDraftAgentId !== agentId) {
    return null
  }
  return draftId
}

export async function waitPendingNewThreadDraftSession(): Promise<void> {
  const pending = pendingDraftSessionPromise
  if (pending) {
    await pending.catch(() => null)
  }
}

export async function ensureNewThreadDraftSession(
  agentId?: string | null,
  projectDir?: string | null
): Promise<string | null> {
  const resolvedAgentId = (agentId ?? selectedAgentId() ?? 'deepchat').trim() || 'deepchat'
  const resolvedProjectDir = projectDir !== undefined ? projectDir : (selectedProjectPath() ?? null)

  const existing = newThreadDraftSessionId()
  if (existing && newThreadDraftAgentId === resolvedAgentId) {
    return existing
  }
  if (existing && newThreadDraftAgentId !== resolvedAgentId) {
    await discardNewThreadDraftSession()
  }

  const requestKey = `${resolvedAgentId}::${resolvedProjectDir ?? ''}`
  if (pendingDraftSessionPromise && pendingDraftSessionKey === requestKey) {
    return await pendingDraftSessionPromise
  }

  if (coreStatus().state !== 'ready') {
    if (offlinePreviewMode()) {
      const localId = `offline-draft-${++offlineDraftCounter}`
      newThreadDraftAgentId = resolvedAgentId
      newThreadDraftSessionId.set(localId)
      return localId
    }
    return null
  }

  const epoch = ++newThreadDraftEpoch
  let task: Promise<string | null> | null = null
  task = (async (): Promise<string | null> => {
    try {
      if (pendingDiscardDraftPromise) {
        await pendingDiscardDraftPromise.catch(() => {})
      }
      if (epoch !== newThreadDraftEpoch || activeSessionId() !== null) {
        return null
      }
      const res = await createSessionClient().createDraftSession(
        resolvedAgentId,
        resolvedProjectDir
      )
      const sid = res?.sessionId?.trim()
      if (!sid) return null
      if (epoch !== newThreadDraftEpoch || activeSessionId() !== null) {
        void createSessionClient()
          .discardDraftSession(sid)
          .catch(() => {})
        return null
      }
      newThreadDraftAgentId = resolvedAgentId
      newThreadDraftSessionId.set(sid)
      return sid
    } catch (error) {
      console.warn('[SessionStore] createDraftSession failed:', error)
      return null
    } finally {
      if (pendingDraftSessionPromise === task) {
        pendingDraftSessionPromise = null
        pendingDraftSessionKey = null
      }
    }
  })()

  pendingDraftSessionPromise = task
  pendingDraftSessionKey = requestKey
  return await task
}

export function consumeNewThreadDraftSession(expectedSessionId?: string | null): string | null {
  const current = newThreadDraftSessionId()
  if (!current) return null
  if (expectedSessionId && current !== expectedSessionId) return null
  newThreadDraftEpoch += 1
  pendingDraftSessionPromise = null
  pendingDraftSessionKey = null
  newThreadDraftAgentId = null
  newThreadDraftSessionId.set(null)
  return current
}

export async function discardNewThreadDraftSession(): Promise<boolean> {
  newThreadDraftEpoch += 1
  pendingDraftSessionPromise = null
  pendingDraftSessionKey = null
  const draftId = newThreadDraftSessionId()
  newThreadDraftAgentId = null
  newThreadDraftSessionId.set(null)
  if (!draftId) return false
  if (coreStatus().state === 'ready' && !draftId.startsWith('offline-draft-')) {
    let discarded = false
    const discardTask = (async () => {
      try {
        const res = await createSessionClient().discardDraftSession(draftId)
        discarded = Boolean(res?.discarded)
      } catch (error) {
        console.warn('[SessionStore] discardDraftSession failed:', error)
      }
    })()
    pendingDiscardDraftPromise = discardTask
    try {
      await discardTask
    } finally {
      if (pendingDiscardDraftPromise === discardTask) {
        pendingDiscardDraftPromise = null
      }
    }
    return discarded
  }
  return true
}

export function startNewThread(projectDir?: string | null): void {
  notifySessionNavigation()
  void discardNewThreadDraftSession()
  setActiveSessionId(null)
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
export async function loadSessions(options?: { silent?: boolean }): Promise<void> {
  if (coreStatus().state !== 'ready') {
    return
  }
  ensureSessionEventsListener()
  const silent = Boolean(options?.silent)
  const epoch = ++sessionListEpoch
  if (!silent) {
    sessionsLoading.set(true)
  }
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
    if (!silent) {
      groupBatches.set({})
    }
  } catch (error) {
    if (epoch === sessionListEpoch) {
      sessionsError.set(error instanceof Error ? error.message : String(error))
    }
    console.warn('[SessionStore] failed to load sessions:', error)
  } finally {
    if (epoch === sessionListEpoch) {
      if (!silent) {
        sessionsLoading.set(false)
      }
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
  id?: string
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
      notifySessionNavigation()
      setActiveSessionId(created.id)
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
    id: options?.id || `local-${Date.now()}-${Math.random().toString(36).slice(2, 6)}`,
    title: options?.title ?? 'New Chat',
    agentId,
    projectDir,
    isPinned: false,
    updatedAt: Date.now(),
    status: 'idle'
  }
  animateSingleRowMutation()
  sessions.update((list) => [local, ...list])
  notifySessionNavigation()
  setActiveSessionId(local.id)
  return local
}

export function selectSession(sessionId: string | null): void {
  notifySessionNavigation()
  setActiveSessionId(sessionId)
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

// Unsent chips can otherwise select a different package on the next send.
async function retainDraftSkills(
  sessionId: string,
  projectDir: string | null,
  active?: string[]
): Promise<void> {
  const before = composerDraftsByKey()[sessionId]
  if (!before?.inlineItems.some((item) => item.type === 'skill')) return
  const kept =
    active ??
    (await createSkillClient()
      .getActiveSkills(sessionId)
      .catch(() => []))
  // Only the move result can rebind a shared global package to the new directory.
  composerDraftsByKey.update((drafts) => {
    const draft = drafts[sessionId]
    if (!draft || draft.skillProjectDir !== before.skillProjectDir) return drafts
    const inlineItems = draft.inlineItems.filter(
      (item) => item.type !== 'skill' || kept.includes(item.skillName)
    )
    return { ...drafts, [sessionId]: { ...draft, inlineItems, skillProjectDir: projectDir } }
  })
}

export async function clearRemovedProject(path: string, sessionIds: string[]): Promise<void> {
  if (selectedProjectPath() === path) selectProject(null)
  const cleared = new Set(sessionIds)
  sessions.update((list) =>
    list.map((s) => (cleared.has(s.id) && s.projectDir === path ? { ...s, projectDir: null } : s))
  )
  await Promise.all(sessionIds.map((id) => retainDraftSkills(id, null)))
}

export async function moveSessionToProject(
  sessionId: string,
  projectDir: string | null
): Promise<boolean> {
  if (coreStatus().state === 'ready') {
    try {
      const moved = await createSessionClient().setSessionProjectDir(sessionId, projectDir)
      await retainDraftSkills(sessionId, projectDir, moved.activeSkills)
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
    void discardNewThreadDraftSession()
    setActiveSessionId(null)
  }
  return true
}
