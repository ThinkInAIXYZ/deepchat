import { computed, signal } from 'nsh'
import type {
  WorkspaceFileNode,
  WorkspaceFilePreview,
  WorkspaceGitDiff,
  WorkspaceGitFileChange,
  WorkspaceGitState,
  WorkspaceInvalidationKind,
  WorkspaceWatchStatusEvent
} from '@shared/types/workspace'
import { coreStatus, createWorkspaceClient, offlinePreviewMode } from '../../../api'
import { selectedProjectPath } from '../../../stores/projectStore'
import { activeSessionId, sessions } from '../../../stores/sessionStore'
import { activeWorkspacePath } from '../../../stores/uiLayoutStore'
import { pushToast, tr } from '../../../ui'
import { normalizeWorkspaceKey } from '../utils'

export const MAX_INLINE_EDITOR_BYTES = 2 * 1024 * 1024
export const NEW_THREAD_SESSION_KEY = '__new__'

const REFRESH_DEBOUNCE_MS = 120

export interface OpenWorkspaceTab {
  path: string
  name: string
  viewMode: 'code' | 'diff' | 'preview'
  preview: WorkspaceFilePreview | null
  diff: WorkspaceGitDiff | null
  diffError?: string | null
  loading: boolean
  error?: string | null
  readOnly: boolean
  draftContent: string | null
  saving?: boolean
  saveError?: string | null
}

async function fetchGitDiffSafe(
  client: ReturnType<typeof createWorkspaceClient>,
  root: string | null,
  filePath: string
): Promise<{ diff: WorkspaceGitDiff | null; diffError: string | null }> {
  if (!root) return { diff: null, diffError: null }
  try {
    const diff = await client.getGitDiff(root, filePath)
    return { diff, diffError: null }
  } catch (error) {
    const msg = error instanceof Error ? error.message : String(error)
    return { diff: null, diffError: msg || tr('chat.workspace.git.loadFailed') }
  }
}

export interface PendingUnsavedGuard {
  sessionKey: string
  filePaths: string[]
  title: string
  description: string
  onProceed: () => void
}

interface SessionWorkspaceState {
  rootPath: string | null
  manualRootOverride: string | null
  nodes: WorkspaceFileNode[]
  expandedIds: string[]
  selectedPath: string | null
  searchQuery: string
  searchResults: WorkspaceFileNode[] | null
  gitState: WorkspaceGitState | null
  error: string | null
  openTabs: OpenWorkspaceTab[]
  activeTabPath: string | null
  loading: boolean
}

function createEmptySessionWorkspace(): SessionWorkspaceState {
  return {
    rootPath: null,
    manualRootOverride: null,
    nodes: [],
    expandedIds: [],
    selectedPath: null,
    searchQuery: '',
    searchResults: null,
    gitState: null,
    error: null,
    openTabs: [],
    activeTabPath: null,
    loading: false
  }
}

const DEMO_TREE: WorkspaceFileNode[] = [
  {
    name: 'src',
    path: '/workspace/src',
    isDirectory: true,
    children: [
      { name: 'App.tsx', path: '/workspace/src/App.tsx', isDirectory: false },
      { name: '说明 文档.md', path: '/workspace/src/说明 文档.md', isDirectory: false },
      { name: 'preview.html', path: '/workspace/src/preview.html', isDirectory: false }
    ]
  },
  { name: 'README.md', path: '/workspace/README.md', isDirectory: false }
]

const DEMO_PREVIEWS: Record<string, WorkspaceFilePreview> = {
  '/workspace/src/App.tsx': {
    path: '/workspace/src/App.tsx',
    relativePath: 'src/App.tsx',
    name: 'App.tsx',
    mimeType: 'text/typescript',
    kind: 'text',
    language: 'tsx',
    content:
      "import { Text } from 'nsh'\n\nexport function App() {\n  return <Text>DeepChat NSH</Text>\n}\n",
    metadata: {
      fileName: 'App.tsx',
      fileSize: 96,
      fileCreated: new Date(),
      fileModified: new Date()
    }
  },
  '/workspace/src/说明 文档.md': {
    path: '/workspace/src/说明 文档.md',
    relativePath: 'src/说明 文档.md',
    name: '说明 文档.md',
    mimeType: 'text/markdown',
    kind: 'markdown',
    language: 'markdown',
    content: '# DeepChat NSH\n\n支持含空格与中文文件名的代码与差异审查。\n',
    metadata: {
      fileName: '说明 文档.md',
      fileSize: 64,
      fileCreated: new Date(),
      fileModified: new Date()
    }
  },
  '/workspace/src/preview.html': {
    path: '/workspace/src/preview.html',
    relativePath: 'src/preview.html',
    name: 'preview.html',
    mimeType: 'text/html',
    kind: 'html',
    language: 'html',
    content: '<!doctype html><html><body><h1>Sandboxed Preview</h1></body></html>',
    metadata: {
      fileName: 'preview.html',
      fileSize: 67,
      fileCreated: new Date(),
      fileModified: new Date()
    }
  },
  '/workspace/README.md': {
    path: '/workspace/README.md',
    relativePath: 'README.md',
    name: 'README.md',
    mimeType: 'text/markdown',
    kind: 'markdown',
    language: 'markdown',
    content: '# DeepChat\n\nNative Shell desktop workspace.\n',
    metadata: {
      fileName: 'README.md',
      fileSize: 44,
      fileCreated: new Date(),
      fileModified: new Date()
    }
  }
}

const DEMO_DIFF: WorkspaceGitDiff = {
  workspacePath: '/workspace',
  filePath: '/workspace/src/App.tsx',
  relativePath: 'src/App.tsx',
  staged: '',
  unstaged: [
    'diff --git a/src/App.tsx b/src/App.tsx',
    '--- a/src/App.tsx',
    '+++ b/src/App.tsx',
    '@@ -1,5 +1,5 @@',
    " import { Text } from 'nsh'",
    ' ',
    ' export function App() {',
    '-  return <Text>DeepChat Electron</Text>',
    '+  return <Text>DeepChat NSH</Text>',
    ' }'
  ].join('\n')
}

const DEMO_GIT_STATE: WorkspaceGitState = {
  workspacePath: '/workspace',
  branch: 'feat/nsh-migration',
  ahead: 0,
  behind: 0,
  changes: [
    {
      path: '/workspace/src/App.tsx',
      relativePath: 'src/App.tsx',
      stagedStatus: null,
      unstagedStatus: 'M',
      type: 'modified'
    }
  ]
}

const EMPTY_SESSION_STATE: SessionWorkspaceState = createEmptySessionWorkspace()

const workspaceBySession = signal<Record<string, SessionWorkspaceState>>({})
export const workspaceWatchStatus = signal<WorkspaceWatchStatusEvent | null>(null)
export const pendingUnsavedGuard = signal<PendingUnsavedGuard | null>(null)

export function sessionKeyFor(sessionId: string | null | undefined): string {
  const trimmed = sessionId?.trim()
  return trimmed ? trimmed : NEW_THREAD_SESSION_KEY
}

export const currentWorkspaceSessionKey = computed(() => sessionKeyFor(activeSessionId()))

function getSessionState(sessionKey: string): SessionWorkspaceState {
  return workspaceBySession()[sessionKey] ?? EMPTY_SESSION_STATE
}

function updateSessionState(
  sessionKey: string,
  updater: (prev: SessionWorkspaceState) => SessionWorkspaceState
): void {
  workspaceBySession.update((map) => {
    const prev = map[sessionKey] ?? createEmptySessionWorkspace()
    const next = updater(prev)
    if (next === prev) return map
    return { ...map, [sessionKey]: next }
  })
}

const activeSessionState = computed<SessionWorkspaceState>(
  () => workspaceBySession()[currentWorkspaceSessionKey()] ?? EMPTY_SESSION_STATE
)

export const activeSessionWorkspacePath = computed(() => activeSessionState().rootPath)
export const activeSessionManualRootOverride = computed(
  () => activeSessionState().manualRootOverride
)
export const workspaceNodes = computed(() => activeSessionState().nodes)
export const workspaceExpandedIds = computed(() => activeSessionState().expandedIds)
export const workspaceSelectedPath = computed(() => activeSessionState().selectedPath)
export const workspaceSearchQuery = computed(() => activeSessionState().searchQuery)
export const workspaceSearchResults = computed(() => activeSessionState().searchResults)
export const workspaceGitState = computed(() => activeSessionState().gitState)
export const workspaceError = computed(() => activeSessionState().error)
export const openWorkspaceTabs = computed(() => activeSessionState().openTabs)
export const activeWorkspaceTabPath = computed(() => activeSessionState().activeTabPath)
export const workspaceLoading = computed(() => activeSessionState().loading)

export function resolveWorkspaceRootForSession(
  sessionId: string | null | undefined
): string | null {
  const key = sessionKeyFor(sessionId)
  const snap = workspaceBySession()[key]
  if (snap?.manualRootOverride) {
    return snap.manualRootOverride
  }
  const normalizedSid = sessionId?.trim() || null
  if (normalizedSid) {
    const session = sessions().find((s) => s.id === normalizedSid)
    return session?.projectDir?.trim() || null
  }
  const selected = selectedProjectPath()?.trim() || null
  if (selected) return selected
  if (offlinePreviewMode()) {
    return snap?.rootPath || '/workspace'
  }
  return null
}

export function setWorkspaceExpandedIds(
  ids: string[],
  sessionKey = currentWorkspaceSessionKey()
): void {
  updateSessionState(sessionKey, (prev) => ({ ...prev, expandedIds: ids }))
}

export function setWorkspaceSelectedPath(
  path: string | null,
  sessionKey = currentWorkspaceSessionKey()
): void {
  updateSessionState(sessionKey, (prev) => ({ ...prev, selectedPath: path }))
}

export function setActiveWorkspaceTabPath(
  path: string | null,
  sessionKey = currentWorkspaceSessionKey()
): void {
  updateSessionState(sessionKey, (prev) => ({ ...prev, activeTabPath: path }))
}

export function seedOfflineWorkspaceDemo(): void {
  if (!offlinePreviewMode()) return
  const key = currentWorkspaceSessionKey()
  const existing = workspaceBySession()[key]
  if (!existing || existing.nodes.length === 0) {
    updateSessionState(key, (prev) => ({
      ...prev,
      rootPath: prev.rootPath ?? '/workspace',
      nodes: DEMO_TREE,
      expandedIds: prev.expandedIds.length > 0 ? prev.expandedIds : ['/workspace/src'],
      gitState: DEMO_GIT_STATE
    }))
    activeWorkspacePath.set('/workspace')
  }
}

export const gitStatusByPath = computed<Record<string, WorkspaceGitFileChange>>(() => {
  const state = workspaceGitState()
  if (!state) return {}
  const map: Record<string, WorkspaceGitFileChange> = {}
  for (const ch of state.changes) {
    map[ch.path] = ch
    const normalized = normalizeWorkspaceKey(ch.path)
    if (normalized && normalized !== ch.path) {
      map[normalized] = ch
    }
  }
  return map
})

export const activeWorkspaceTab = computed<OpenWorkspaceTab | null>(() => {
  const tabs = openWorkspaceTabs()
  const path = activeWorkspaceTabPath()
  if (!path) return tabs[0] ?? null
  return tabs.find((t) => t.path === path) ?? tabs[0] ?? null
})

export function isWorkspaceTabDirty(tab: OpenWorkspaceTab | null | undefined): boolean {
  if (!tab || tab.draftContent === null) return false
  return tab.draftContent !== (tab.preview?.content ?? '')
}

export function getDirtyWorkspaceTabs(
  sessionKey = currentWorkspaceSessionKey(),
  filePaths?: string[]
): OpenWorkspaceTab[] {
  const tabs = getSessionState(sessionKey).openTabs
  const pathFilter = filePaths ? new Set(filePaths) : null
  return tabs.filter((tab) => isWorkspaceTabDirty(tab) && (!pathFilter || pathFilter.has(tab.path)))
}

export function hasDirtyWorkspaceTabs(
  sessionKey = currentWorkspaceSessionKey(),
  filePaths?: string[]
): boolean {
  return getDirtyWorkspaceTabs(sessionKey, filePaths).length > 0
}

export function guardDirtyTabs(options: {
  filePaths?: string[]
  sessionKey?: string
  actionDescription?: string
  onProceed: () => void
}): void {
  const sessionKey = options.sessionKey ?? currentWorkspaceSessionKey()
  const dirtyTabs = getDirtyWorkspaceTabs(sessionKey, options.filePaths)
  if (dirtyTabs.length === 0) {
    options.onProceed()
    return
  }
  const names =
    dirtyTabs.length === 1
      ? dirtyTabs[0].name
      : `${dirtyTabs
          .slice(0, 2)
          .map((t) => t.name)
          .join(', ')}${dirtyTabs.length > 2 ? ', ...' : ''}`
  pendingUnsavedGuard.set({
    sessionKey,
    filePaths: dirtyTabs.map((t) => t.path),
    title: tr('settings.leaveGuard.dirtyTitle'),
    description: `${names} — ${tr('settings.leaveGuard.dirtyDescription')}`,
    onProceed: options.onProceed
  })
}

export function setWorkspaceTabReadOnly(
  filePath: string,
  readOnly: boolean,
  sessionKey = currentWorkspaceSessionKey()
): void {
  updateSessionState(sessionKey, (prev) => ({
    ...prev,
    openTabs: prev.openTabs.map((t) => (t.path === filePath ? { ...t, readOnly } : t))
  }))
}

export function updateWorkspaceTabDraft(
  filePath: string,
  nextValue: string,
  sessionKey = currentWorkspaceSessionKey()
): void {
  updateSessionState(sessionKey, (prev) => ({
    ...prev,
    openTabs: prev.openTabs.map((t) => {
      if (t.path !== filePath || t.readOnly) return t
      const original = t.preview?.content ?? ''
      return {
        ...t,
        draftContent: nextValue === original ? null : nextValue,
        saveError: null
      }
    })
  }))
}

export function discardWorkspaceTabDraft(
  filePath: string,
  sessionKey = currentWorkspaceSessionKey()
): void {
  updateSessionState(sessionKey, (prev) => ({
    ...prev,
    openTabs: prev.openTabs.map((t) =>
      t.path === filePath ? { ...t, draftContent: null, saveError: null } : t
    )
  }))
}

export function discardDirtyWorkspaceTabs(
  filePaths: string[],
  sessionKey = currentWorkspaceSessionKey()
): void {
  const set = new Set(filePaths)
  updateSessionState(sessionKey, (prev) => ({
    ...prev,
    openTabs: prev.openTabs.map((t) =>
      set.has(t.path) ? { ...t, draftContent: null, saveError: null } : t
    )
  }))
}

export async function saveWorkspaceTab(
  filePath: string,
  sessionKey = currentWorkspaceSessionKey()
): Promise<boolean> {
  const state = getSessionState(sessionKey)
  const tab = state.openTabs.find((t) => t.path === filePath)
  if (!tab || !isWorkspaceTabDirty(tab) || tab.draftContent === null) {
    return true
  }
  const contentToSave = tab.draftContent

  updateSessionState(sessionKey, (prev) => ({
    ...prev,
    openTabs: prev.openTabs.map((t) =>
      t.path === filePath ? { ...t, saving: true, saveError: null } : t
    )
  }))

  const applySavedContent = () => {
    const now = new Date()
    updateSessionState(sessionKey, (prev) => ({
      ...prev,
      openTabs: prev.openTabs.map((t) => {
        if (t.path !== filePath) return t
        const nextPreview: WorkspaceFilePreview | null = t.preview
          ? {
              ...t.preview,
              content: contentToSave,
              metadata: {
                ...t.preview.metadata,
                fileSize: contentToSave.length,
                fileModified: now
              }
            }
          : null
        return {
          ...t,
          preview: nextPreview,
          draftContent: null,
          saving: false,
          saveError: null
        }
      })
    }))
  }

  if (coreStatus().state !== 'ready') {
    if (offlinePreviewMode()) {
      if (DEMO_PREVIEWS[filePath]) {
        DEMO_PREVIEWS[filePath] = {
          ...DEMO_PREVIEWS[filePath],
          content: contentToSave,
          metadata: {
            ...DEMO_PREVIEWS[filePath].metadata,
            fileSize: contentToSave.length,
            fileModified: new Date()
          }
        }
      }
      applySavedContent()
      pushToast({
        title: tr('common.saved'),
        description: tab.name,
        tone: 'success',
        durationMs: 1800
      })
      return true
    }
    const msg = tr('common.error.operationFailed')
    updateSessionState(sessionKey, (prev) => ({
      ...prev,
      openTabs: prev.openTabs.map((t) =>
        t.path === filePath ? { ...t, saving: false, saveError: msg } : t
      )
    }))
    pushToast({
      title: tr('settings.deepchatAgents.saveFeedback.saveFailed'),
      description: msg,
      tone: 'error'
    })
    return false
  }

  try {
    await createWorkspaceClient().writeFile(filePath, contentToSave)
    applySavedContent()
    pushToast({
      title: tr('common.saved'),
      description: tab.name,
      tone: 'success',
      durationMs: 1800
    })

    // Refresh git status and diff in background after successful save
    const root = getSessionState(sessionKey).rootPath
    if (root) {
      const client = createWorkspaceClient()
      void Promise.all([
        client.getGitStatus(root).catch(() => null),
        fetchGitDiffSafe(client, root, filePath)
      ]).then(([gitState, diffRes]) => {
        updateSessionState(sessionKey, (prev) => {
          if (normalizeWorkspaceKey(prev.rootPath) !== normalizeWorkspaceKey(root)) return prev
          return {
            ...prev,
            gitState: gitState ?? prev.gitState,
            openTabs: prev.openTabs.map((t) =>
              t.path === filePath ? { ...t, diff: diffRes.diff, diffError: diffRes.diffError } : t
            )
          }
        })
      })
    }
    return true
  } catch (error) {
    const msg = error instanceof Error ? error.message : String(error)
    updateSessionState(sessionKey, (prev) => ({
      ...prev,
      openTabs: prev.openTabs.map((t) =>
        t.path === filePath ? { ...t, saving: false, saveError: msg } : t
      )
    }))
    pushToast({
      title: tr('settings.deepchatAgents.saveFeedback.saveFailed'),
      description: msg,
      tone: 'error'
    })
    return false
  }
}

export async function saveWorkspaceTabs(
  filePaths: string[],
  sessionKey = currentWorkspaceSessionKey()
): Promise<boolean> {
  for (const path of filePaths) {
    const ok = await saveWorkspaceTab(path, sessionKey)
    if (!ok) return false
  }
  return true
}

function normalizeWorkspaceNodes(raw: unknown): WorkspaceFileNode[] {
  if (!Array.isArray(raw)) return []
  return raw.map((item) => {
    const rec = item as Record<string, unknown>
    return {
      name: String(rec.name ?? ''),
      path: String(rec.path ?? ''),
      isDirectory: Boolean(rec.isDirectory),
      expanded: typeof rec.expanded === 'boolean' ? rec.expanded : undefined,
      children: Array.isArray(rec.children) ? normalizeWorkspaceNodes(rec.children) : undefined
    }
  })
}

function replaceNodeChildren(
  nodes: WorkspaceFileNode[],
  targetPath: string,
  children: WorkspaceFileNode[]
): WorkspaceFileNode[] {
  return nodes.map((node) => {
    if (node.path === targetPath) {
      return { ...node, children, expanded: true }
    }
    if (node.children) {
      return { ...node, children: replaceNodeChildren(node.children, targetPath, children) }
    }
    return node
  })
}

// --- Serialized, refcount-safe workspace watcher lifecycle (D03) ---
let watchedWorkspacePath: string | null = null
let watchTransitionSeq = 0
let watchQueue: Promise<void> = Promise.resolve()

function enqueueWatchOp(op: () => Promise<void>): Promise<void> {
  const next = watchQueue.then(op, op)
  watchQueue = next.catch(() => {})
  return next
}

export function ensureWorkspaceWatched(targetPath: string | null): Promise<void> {
  const normalizedTarget = targetPath?.trim() || null
  const seq = ++watchTransitionSeq
  return enqueueWatchOp(async () => {
    const nextKey = normalizeWorkspaceKey(normalizedTarget)
    const prevPath = watchedWorkspacePath
    const prevKey = normalizeWorkspaceKey(prevPath)

    if (seq !== watchTransitionSeq) {
      return
    }

    if (prevPath && prevKey !== nextKey) {
      watchedWorkspacePath = null
      workspaceWatchStatus.set(null)
      if (coreStatus().state === 'ready') {
        await createWorkspaceClient()
          .unwatchWorkspace(prevPath)
          .catch(() => {})
      }
    }

    if (seq !== watchTransitionSeq) {
      return
    }

    if (!normalizedTarget || coreStatus().state !== 'ready') {
      return
    }

    if (normalizeWorkspaceKey(watchedWorkspacePath) === nextKey) {
      return
    }

    workspaceWatchStatus.set(null)
    const client = createWorkspaceClient()
    await client.registerWorkspace(normalizedTarget, 'workspace').catch(() => {})
    if (seq !== watchTransitionSeq) {
      return
    }

    let watched = false
    try {
      await client.watchWorkspace(normalizedTarget)
      watched = true
    } catch (error) {
      console.warn('[WorkspaceSync] watchWorkspace failed; continuing without live updates:', error)
    }

    if (watched) {
      if (seq !== watchTransitionSeq) {
        await client.unwatchWorkspace(normalizedTarget).catch(() => {})
        return
      }
      watchedWorkspacePath = normalizedTarget
    }
  })
}

export function unwatchActiveWorkspace(): Promise<void> {
  const seq = ++watchTransitionSeq
  return enqueueWatchOp(async () => {
    if (seq !== watchTransitionSeq) return
    const prevPath = watchedWorkspacePath
    watchedWorkspacePath = null
    workspaceWatchStatus.set(null)
    if (prevPath && coreStatus().state === 'ready') {
      await createWorkspaceClient()
        .unwatchWorkspace(prevPath)
        .catch(() => {})
    }
  })
}

const loadSeqBySession = new Map<string, number>()

function nextLoadSeq(sessionKey: string): number {
  const next = (loadSeqBySession.get(sessionKey) ?? 0) + 1
  loadSeqBySession.set(sessionKey, next)
  return next
}

async function restoreExpandedTree(
  nodes: WorkspaceFileNode[],
  expandedSet: Set<string>,
  sessionKey: string,
  seq: number
): Promise<WorkspaceFileNode[]> {
  if (expandedSet.size === 0 || coreStatus().state !== 'ready') return nodes
  const client = createWorkspaceClient()
  const out: WorkspaceFileNode[] = []
  for (const node of nodes) {
    if (loadSeqBySession.get(sessionKey) !== seq) return out
    if (node.isDirectory && expandedSet.has(node.path)) {
      try {
        const rawChildren = await client.expandDirectory(node.path)
        if (loadSeqBySession.get(sessionKey) !== seq) return out
        const normalizedChildren = normalizeWorkspaceNodes(rawChildren)
        const hydrated = await restoreExpandedTree(normalizedChildren, expandedSet, sessionKey, seq)
        out.push({ ...node, expanded: true, children: hydrated })
        continue
      } catch {
        // leave unexpanded on error
      }
    }
    out.push(node)
  }
  return out
}

export function clearWorkspaceState(sessionKey = currentWorkspaceSessionKey()): void {
  nextLoadSeq(sessionKey)
  updateSessionState(sessionKey, (prev) => ({
    ...createEmptySessionWorkspace(),
    manualRootOverride: prev.manualRootOverride
  }))
  if (sessionKey === currentWorkspaceSessionKey()) {
    activeWorkspacePath.set(null)
  }
}

export async function setManualWorkspaceRootForSession(
  rootPath: string,
  sessionKey = currentWorkspaceSessionKey()
): Promise<void> {
  const normalized = rootPath.trim()
  if (!normalized) return
  const prevRoot = getSessionState(sessionKey).rootPath
  const changedRoot = normalizeWorkspaceKey(prevRoot) !== normalizeWorkspaceKey(normalized)
  updateSessionState(sessionKey, (prev) => ({
    ...(changedRoot ? createEmptySessionWorkspace() : prev),
    rootPath: normalized,
    manualRootOverride: normalized
  }))
  await loadWorkspaceRoot(normalized, { sessionKey, forceRefresh: true })
}

export async function loadWorkspaceRoot(
  rootPath: string,
  options?: { sessionKey?: string; forceRefresh?: boolean; skipWatch?: boolean }
): Promise<void> {
  const sessionKey = options?.sessionKey ?? currentWorkspaceSessionKey()
  const normalized = rootPath.trim()
  if (!normalized) {
    clearWorkspaceState(sessionKey)
    if (sessionKey === currentWorkspaceSessionKey()) {
      void unwatchActiveWorkspace()
    }
    return
  }

  const prevState = getSessionState(sessionKey)
  const sameRoot = normalizeWorkspaceKey(prevState.rootPath) === normalizeWorkspaceKey(normalized)

  updateSessionState(sessionKey, (prev) => ({
    ...(sameRoot ? prev : createEmptySessionWorkspace()),
    manualRootOverride: prev.manualRootOverride,
    rootPath: normalized,
    error: null
  }))

  if (sessionKey === currentWorkspaceSessionKey()) {
    activeWorkspacePath.set(normalized)
  }

  if (coreStatus().state !== 'ready') {
    if (offlinePreviewMode()) {
      updateSessionState(sessionKey, (prev) => ({
        ...prev,
        rootPath: normalized,
        nodes: prev.nodes.length > 0 && sameRoot ? prev.nodes : DEMO_TREE,
        expandedIds:
          prev.expandedIds.length > 0 && sameRoot ? prev.expandedIds : ['/workspace/src'],
        gitState: DEMO_GIT_STATE,
        loading: false
      }))
    } else {
      updateSessionState(sessionKey, (prev) => ({
        ...prev,
        nodes: [],
        gitState: null,
        loading: false,
        error: tr('common.error.requestFailed')
      }))
    }
    return
  }

  const seq = nextLoadSeq(sessionKey)
  const expandedSnapshot = new Set(sameRoot ? prevState.expandedIds : [])
  updateSessionState(sessionKey, (prev) => ({ ...prev, loading: prev.nodes.length === 0 }))

  try {
    const client = createWorkspaceClient()
    if (!options?.skipWatch && sessionKey === currentWorkspaceSessionKey()) {
      await ensureWorkspaceWatched(normalized)
    } else {
      await client.registerWorkspace(normalized, 'workspace').catch(() => {})
    }
    if (loadSeqBySession.get(sessionKey) !== seq) return

    const [rawNodes, gitState] = await Promise.all([
      client.readDirectory(normalized),
      client.getGitStatus(normalized).catch(() => null)
    ])
    if (loadSeqBySession.get(sessionKey) !== seq) return

    const normalizedNodes = normalizeWorkspaceNodes(rawNodes)
    const hydratedNodes = await restoreExpandedTree(
      normalizedNodes,
      expandedSnapshot,
      sessionKey,
      seq
    )
    if (loadSeqBySession.get(sessionKey) !== seq) return

    updateSessionState(sessionKey, (prev) => ({
      ...prev,
      rootPath: normalized,
      nodes: hydratedNodes,
      gitState,
      error: null,
      loading: false
    }))
  } catch (error) {
    if (loadSeqBySession.get(sessionKey) !== seq) return
    updateSessionState(sessionKey, (prev) => ({
      ...prev,
      nodes: [],
      gitState: null,
      loading: false,
      error: error instanceof Error ? error.message : String(error)
    }))
    console.warn('[WorkspaceSync] loadWorkspaceRoot failed:', error)
  }
}

export async function expandWorkspaceDirectory(
  dirPath: string,
  sessionKey = currentWorkspaceSessionKey()
): Promise<void> {
  if (coreStatus().state !== 'ready') return
  const expectedRoot = normalizeWorkspaceKey(getSessionState(sessionKey).rootPath)
  try {
    const children = normalizeWorkspaceNodes(await createWorkspaceClient().expandDirectory(dirPath))
    updateSessionState(sessionKey, (prev) => {
      if (normalizeWorkspaceKey(prev.rootPath) !== expectedRoot) return prev
      return { ...prev, nodes: replaceNodeChildren(prev.nodes, dirPath, children) }
    })
  } catch (error) {
    console.warn('[WorkspaceSync] expandDirectory failed:', error)
  }
}

const searchSeqBySession = new Map<string, number>()

export async function searchWorkspaceFiles(
  query: string,
  sessionKey = currentWorkspaceSessionKey()
): Promise<void> {
  updateSessionState(sessionKey, (prev) => ({ ...prev, searchQuery: query }))
  const trimmed = query.trim()
  const seq = (searchSeqBySession.get(sessionKey) ?? 0) + 1
  searchSeqBySession.set(sessionKey, seq)

  if (!trimmed) {
    updateSessionState(sessionKey, (prev) => ({ ...prev, searchResults: null }))
    return
  }

  const state = getSessionState(sessionKey)
  const root = state.rootPath
  if (coreStatus().state !== 'ready' || !root) {
    const lower = trimmed.toLowerCase()
    const flat: WorkspaceFileNode[] = []
    const walk = (list: WorkspaceFileNode[]) => {
      for (const item of list) {
        if (item.name.toLowerCase().includes(lower)) flat.push(item)
        if (item.children) walk(item.children)
      }
    }
    walk(state.nodes)
    updateSessionState(sessionKey, (prev) => ({ ...prev, searchResults: flat }))
    return
  }

  try {
    const hits = normalizeWorkspaceNodes(await createWorkspaceClient().searchFiles(root, trimmed))
    if (searchSeqBySession.get(sessionKey) !== seq) return
    updateSessionState(sessionKey, (prev) => {
      if (normalizeWorkspaceKey(prev.rootPath) !== normalizeWorkspaceKey(root)) return prev
      return { ...prev, searchResults: hits }
    })
  } catch {
    if (searchSeqBySession.get(sessionKey) !== seq) return
    updateSessionState(sessionKey, (prev) => ({ ...prev, searchResults: [] }))
  }
}

export async function openWorkspaceFile(
  filePath: string,
  preferredMode?: 'code' | 'diff' | 'preview',
  sessionKey = currentWorkspaceSessionKey()
): Promise<void> {
  updateSessionState(sessionKey, (prev) => ({ ...prev, selectedPath: filePath }))
  const name = filePath.split(/[\\/]/).pop() || filePath
  const targetKey = normalizeWorkspaceKey(filePath)
  const existing = getSessionState(sessionKey).openTabs.find(
    (t) =>
      t.path === filePath || (targetKey !== null && normalizeWorkspaceKey(t.path) === targetKey)
  )
  if (existing) {
    updateSessionState(sessionKey, (prev) => ({
      ...prev,
      selectedPath: existing.path,
      activeTabPath: existing.path,
      openTabs: preferredMode
        ? prev.openTabs.map((t) =>
            t.path === existing.path ? { ...t, viewMode: preferredMode } : t
          )
        : prev.openTabs
    }))
    return
  }

  const initialMode: 'code' | 'diff' | 'preview' =
    preferredMode ??
    (/\.(md|markdown|png|jpe?g|gif|webp|svg|html?|pdf)$/i.test(name) ? 'preview' : 'code')

  const pendingTab: OpenWorkspaceTab = {
    path: filePath,
    name,
    viewMode: initialMode,
    preview: null,
    diff: null,
    loading: true,
    readOnly: true,
    draftContent: null,
    saving: false,
    saveError: null
  }
  updateSessionState(sessionKey, (prev) => ({
    ...prev,
    openTabs: [...prev.openTabs, pendingTab],
    activeTabPath: filePath
  }))

  if (coreStatus().state !== 'ready') {
    if (!offlinePreviewMode()) {
      updateSessionState(sessionKey, (prev) => ({
        ...prev,
        openTabs: prev.openTabs.map((t) =>
          t.path === filePath
            ? { ...t, loading: false, error: tr('common.error.requestFailed') }
            : t
        )
      }))
      return
    }
    const preview = DEMO_PREVIEWS[filePath] ?? {
      path: filePath,
      relativePath: name,
      name,
      mimeType: /\.pdf$/i.test(name) ? 'application/pdf' : 'text/plain',
      kind: /\.pdf$/i.test(name) ? ('pdf' as const) : ('text' as const),
      content: /\.pdf$/i.test(name) ? '' : `// Preview of ${filePath}`,
      metadata: {
        fileName: name,
        fileSize: 32,
        fileCreated: new Date(),
        fileModified: new Date()
      }
    }
    const diff = filePath === DEMO_DIFF.filePath ? DEMO_DIFF : null
    updateSessionState(sessionKey, (prev) => ({
      ...prev,
      openTabs: prev.openTabs.map((t) =>
        t.path === filePath ? { ...t, preview, diff, loading: false } : t
      )
    }))
    return
  }

  try {
    const client = createWorkspaceClient()
    const root = getSessionState(sessionKey).rootPath
    const [previewOutcome, diffRes] = await Promise.all([
      client.readFilePreview(filePath).then(
        (value) => ({ ok: true as const, value }),
        (err) => ({ ok: false as const, error: err instanceof Error ? err.message : String(err) })
      ),
      fetchGitDiffSafe(client, root, filePath)
    ])
    const preview = previewOutcome.ok ? previewOutcome.value : null
    const previewError = previewOutcome.ok ? null : previewOutcome.error
    const hasDiffContent = Boolean(diffRes.diff?.staged || diffRes.diff?.unstaged)
    const resolvedViewMode =
      preferredMode ??
      (!preview && hasDiffContent
        ? 'diff'
        : preview &&
            (preview.kind === 'markdown' ||
              preview.kind === 'html' ||
              preview.kind === 'pdf' ||
              preview.kind === 'svg' ||
              preview.kind === 'image')
          ? 'preview'
          : preview?.kind === 'text'
            ? 'code'
            : initialMode)
    const effectiveTabError =
      previewError && resolvedViewMode !== 'diff' && !hasDiffContent ? previewError : null
    updateSessionState(sessionKey, (prev) => ({
      ...prev,
      openTabs: prev.openTabs.map((t) =>
        t.path === filePath
          ? {
              ...t,
              preview,
              diff: diffRes.diff,
              diffError: diffRes.diffError,
              error: effectiveTabError,
              loading: false,
              viewMode: t.viewMode === initialMode ? resolvedViewMode : t.viewMode
            }
          : t
      )
    }))
  } catch (error) {
    updateSessionState(sessionKey, (prev) => ({
      ...prev,
      openTabs: prev.openTabs.map((t) =>
        t.path === filePath
          ? {
              ...t,
              loading: false,
              error: error instanceof Error ? error.message : String(error)
            }
          : t
      )
    }))
  }
}

export function setWorkspaceTabMode(
  filePath: string,
  mode: 'code' | 'diff' | 'preview',
  sessionKey = currentWorkspaceSessionKey()
): void {
  updateSessionState(sessionKey, (prev) => ({
    ...prev,
    openTabs: prev.openTabs.map((t) => (t.path === filePath ? { ...t, viewMode: mode } : t))
  }))
}

export function closeWorkspaceTab(
  filePath: string,
  sessionKey = currentWorkspaceSessionKey()
): void {
  updateSessionState(sessionKey, (prev) => {
    const nextTabs = prev.openTabs.filter((t) => t.path !== filePath)
    const nextActive =
      prev.activeTabPath === filePath ? (nextTabs[0]?.path ?? null) : prev.activeTabPath
    const nextSelected = prev.selectedPath === filePath ? nextActive : prev.selectedPath
    return {
      ...prev,
      openTabs: nextTabs,
      activeTabPath: nextActive,
      selectedPath: nextSelected
    }
  })
}

async function refreshCleanTabsForSession(
  sessionKey: string,
  root: string,
  kind: WorkspaceInvalidationKind
): Promise<void> {
  if (coreStatus().state !== 'ready') return
  const state = getSessionState(sessionKey)
  if (normalizeWorkspaceKey(state.rootPath) !== normalizeWorkspaceKey(root)) return
  const activeTab =
    state.openTabs.find((t) => t.path === state.activeTabPath) ?? state.openTabs[0] ?? null
  if (!activeTab) return

  const client = createWorkspaceClient()
  const shouldRefreshPreview = kind !== 'git' && !isWorkspaceTabDirty(activeTab)
  try {
    const [nextPreview, diffRes] = await Promise.all([
      shouldRefreshPreview ? client.readFilePreview(activeTab.path).catch(() => null) : null,
      fetchGitDiffSafe(client, root, activeTab.path)
    ])
    updateSessionState(sessionKey, (prev) => {
      if (normalizeWorkspaceKey(prev.rootPath) !== normalizeWorkspaceKey(root)) return prev
      return {
        ...prev,
        openTabs: prev.openTabs.map((t) => {
          if (t.path !== activeTab.path) return t
          return {
            ...t,
            preview:
              shouldRefreshPreview && nextPreview && !isWorkspaceTabDirty(t)
                ? nextPreview
                : t.preview,
            diff: diffRes.diff,
            diffError: diffRes.diffError
          }
        })
      }
    })
  } catch {
    // ignore transient invalidation errors
  }
}

export function subscribeWorkspaceEvents(): () => void {
  let refreshTimer: ReturnType<typeof setTimeout> | null = null
  let pendingKind: WorkspaceInvalidationKind | null = null
  let pendingRoot: string | null = null
  let disposed = false

  const flushInvalidation = () => {
    if (disposed) return
    const kind = pendingKind
    const root = pendingRoot
    pendingKind = null
    pendingRoot = null
    refreshTimer = null
    if (!kind || !root || coreStatus().state !== 'ready') return

    const sessionKey = currentWorkspaceSessionKey()
    const activeRoot = getSessionState(sessionKey).rootPath
    if (!activeRoot || normalizeWorkspaceKey(activeRoot) !== normalizeWorkspaceKey(root)) return

    const client = createWorkspaceClient()
    if (kind === 'git' || kind === 'full') {
      void client
        .getGitStatus(activeRoot)
        .then((gitState) => {
          if (disposed) return
          updateSessionState(sessionKey, (prev) =>
            normalizeWorkspaceKey(prev.rootPath) === normalizeWorkspaceKey(activeRoot)
              ? { ...prev, gitState }
              : prev
          )
        })
        .catch(() => {})
    }
    if (kind === 'fs' || kind === 'full') {
      const expandedSnapshot = new Set(getSessionState(sessionKey).expandedIds)
      const seq = nextLoadSeq(sessionKey)
      void client
        .readDirectory(activeRoot)
        .then(async (nodes) => {
          if (disposed || loadSeqBySession.get(sessionKey) !== seq) return
          const hydrated = await restoreExpandedTree(
            normalizeWorkspaceNodes(nodes),
            expandedSnapshot,
            sessionKey,
            seq
          )
          if (disposed || loadSeqBySession.get(sessionKey) !== seq) return
          updateSessionState(sessionKey, (prev) =>
            normalizeWorkspaceKey(prev.rootPath) === normalizeWorkspaceKey(activeRoot)
              ? { ...prev, nodes: hydrated }
              : prev
          )
        })
        .catch(() => {})
    }
    void refreshCleanTabsForSession(sessionKey, activeRoot, kind)
  }

  try {
    const client = createWorkspaceClient()
    const offInvalidated = client.onInvalidated((ev) => {
      if (disposed) return
      const activeRoot = getSessionState(currentWorkspaceSessionKey()).rootPath
      const activeKey = normalizeWorkspaceKey(activeRoot)
      const eventKey = normalizeWorkspaceKey(ev.workspacePath)
      if (!activeKey || !eventKey || activeKey !== eventKey) return

      const kind: WorkspaceInvalidationKind =
        ev.kind === 'fs' || ev.kind === 'git' || ev.kind === 'full' ? ev.kind : 'full'
      if (
        !pendingKind ||
        (pendingKind === 'git' && kind !== 'git') ||
        (pendingKind === 'fs' && kind === 'full')
      ) {
        pendingKind = kind
      }
      pendingRoot = activeRoot
      if (refreshTimer) clearTimeout(refreshTimer)
      refreshTimer = setTimeout(flushInvalidation, REFRESH_DEBOUNCE_MS)
    })

    const offWatchStatus = client.onWatchStatusChanged((ev) => {
      if (disposed) return
      const activeRoot = getSessionState(currentWorkspaceSessionKey()).rootPath
      if (
        !activeRoot ||
        normalizeWorkspaceKey(ev.workspacePath) !== normalizeWorkspaceKey(activeRoot)
      ) {
        return
      }
      workspaceWatchStatus.set(ev)
    })

    return () => {
      disposed = true
      if (refreshTimer) {
        clearTimeout(refreshTimer)
        refreshTimer = null
      }
      offInvalidated()
      offWatchStatus()
    }
  } catch {
    return () => {
      disposed = true
      if (refreshTimer) {
        clearTimeout(refreshTimer)
        refreshTimer = null
      }
    }
  }
}
