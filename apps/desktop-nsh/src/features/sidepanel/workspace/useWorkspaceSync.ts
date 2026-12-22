import { computed, signal } from 'nsh'
import type {
  WorkspaceFileNode,
  WorkspaceFilePreview,
  WorkspaceGitDiff,
  WorkspaceGitFileChange,
  WorkspaceGitState
} from '@shared/types/workspace'
import { coreStatus, createWorkspaceClient, offlinePreviewMode } from '../../../api'
import { activeWorkspacePath } from '../../../stores/uiLayoutStore'

export const MAX_INLINE_EDITOR_BYTES = 2 * 1024 * 1024

export interface OpenWorkspaceTab {
  path: string
  name: string
  viewMode: 'code' | 'diff' | 'preview'
  preview: WorkspaceFilePreview | null
  diff: WorkspaceGitDiff | null
  loading: boolean
  error?: string | null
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

export const workspaceNodes = signal<WorkspaceFileNode[]>([])
export const workspaceExpandedIds = signal<string[]>([])
export const workspaceSelectedPath = signal<string | null>(null)
export const workspaceSearchQuery = signal('')
export const workspaceSearchResults = signal<WorkspaceFileNode[] | null>(null)
export const workspaceGitState = signal<WorkspaceGitState | null>(null)
export const workspaceError = signal<string | null>(null)
export const openWorkspaceTabs = signal<OpenWorkspaceTab[]>([])
export const activeWorkspaceTabPath = signal<string | null>(null)
export const workspaceLoading = signal(false)

export function seedOfflineWorkspaceDemo(): void {
  if (!offlinePreviewMode()) return
  if (workspaceNodes().length === 0) {
    workspaceNodes.set(DEMO_TREE)
    workspaceExpandedIds.set(['/workspace/src'])
    workspaceGitState.set(DEMO_GIT_STATE)
  }
}

export const gitStatusByPath = computed<Record<string, WorkspaceGitFileChange>>(() => {
  const state = workspaceGitState()
  if (!state) return {}
  const map: Record<string, WorkspaceGitFileChange> = {}
  for (const ch of state.changes) {
    map[ch.path] = ch
  }
  return map
})

export const activeWorkspaceTab = computed<OpenWorkspaceTab | null>(() => {
  const path = activeWorkspaceTabPath()
  if (!path) return openWorkspaceTabs()[0] ?? null
  return openWorkspaceTabs().find((t) => t.path === path) ?? openWorkspaceTabs()[0] ?? null
})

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

export function clearWorkspaceState(): void {
  activeWorkspacePath.set(null)
  workspaceNodes.set([])
  workspaceExpandedIds.set([])
  workspaceSelectedPath.set(null)
  workspaceSearchQuery.set('')
  workspaceSearchResults.set(null)
  workspaceGitState.set(null)
  workspaceError.set(null)
}

export async function loadWorkspaceRoot(rootPath: string): Promise<void> {
  const normalized = rootPath.trim()
  if (!normalized) {
    clearWorkspaceState()
    return
  }
  activeWorkspacePath.set(normalized)
  workspaceError.set(null)
  if (coreStatus().state !== 'ready') {
    if (offlinePreviewMode()) {
      workspaceNodes.set(DEMO_TREE)
      workspaceGitState.set(DEMO_GIT_STATE)
    } else {
      workspaceNodes.set([])
      workspaceGitState.set(null)
      workspaceError.set('Core runtime is unavailable. Start or reconnect Core to inspect files.')
    }
    return
  }
  workspaceLoading.set(true)
  try {
    const client = createWorkspaceClient()
    await client.registerWorkspace(normalized, 'workspace').catch(() => {})
    await client.watchWorkspace(normalized).catch(() => {})
    const [nodes, gitState] = await Promise.all([
      client.readDirectory(normalized),
      client.getGitStatus(normalized).catch(() => null)
    ])
    workspaceNodes.set(normalizeWorkspaceNodes(nodes))
    workspaceGitState.set(gitState)
  } catch (error) {
    workspaceNodes.set([])
    workspaceGitState.set(null)
    workspaceError.set(error instanceof Error ? error.message : String(error))
    console.warn('[WorkspaceSync] loadWorkspaceRoot failed:', error)
  } finally {
    workspaceLoading.set(false)
  }
}

export async function expandWorkspaceDirectory(dirPath: string): Promise<void> {
  if (coreStatus().state !== 'ready') return
  try {
    const children = normalizeWorkspaceNodes(await createWorkspaceClient().expandDirectory(dirPath))
    workspaceNodes.update((nodes) => replaceNodeChildren(nodes, dirPath, children))
  } catch (error) {
    console.warn('[WorkspaceSync] expandDirectory failed:', error)
  }
}

export async function searchWorkspaceFiles(query: string): Promise<void> {
  workspaceSearchQuery.set(query)
  const trimmed = query.trim()
  if (!trimmed) {
    workspaceSearchResults.set(null)
    return
  }
  const root = activeWorkspacePath()
  if (coreStatus().state !== 'ready' || !root) {
    const lower = trimmed.toLowerCase()
    const flat: WorkspaceFileNode[] = []
    const walk = (list: WorkspaceFileNode[]) => {
      for (const item of list) {
        if (item.name.toLowerCase().includes(lower)) flat.push(item)
        if (item.children) walk(item.children)
      }
    }
    walk(workspaceNodes())
    workspaceSearchResults.set(flat)
    return
  }
  try {
    const hits = normalizeWorkspaceNodes(await createWorkspaceClient().searchFiles(root, trimmed))
    workspaceSearchResults.set(hits)
  } catch {
    workspaceSearchResults.set([])
  }
}

export async function openWorkspaceFile(
  filePath: string,
  preferredMode?: 'code' | 'diff' | 'preview'
): Promise<void> {
  workspaceSelectedPath.set(filePath)
  const name = filePath.split(/[\\/]/).pop() || filePath
  const existing = openWorkspaceTabs().find((t) => t.path === filePath)
  if (existing) {
    activeWorkspaceTabPath.set(filePath)
    if (preferredMode) {
      openWorkspaceTabs.update((tabs) =>
        tabs.map((t) => (t.path === filePath ? { ...t, viewMode: preferredMode } : t))
      )
    }
    return
  }

  const initialMode: 'code' | 'diff' | 'preview' =
    preferredMode ??
    (/\.(md|markdown|png|jpe?g|gif|webp|svg|html?)$/i.test(name) ? 'preview' : 'code')

  const pendingTab: OpenWorkspaceTab = {
    path: filePath,
    name,
    viewMode: initialMode,
    preview: null,
    diff: null,
    loading: true
  }
  openWorkspaceTabs.update((tabs) => [...tabs, pendingTab])
  activeWorkspaceTabPath.set(filePath)

  if (coreStatus().state !== 'ready') {
    if (!offlinePreviewMode()) {
      openWorkspaceTabs.update((tabs) =>
        tabs.map((t) =>
          t.path === filePath ? { ...t, loading: false, error: 'Core runtime is unavailable.' } : t
        )
      )
      return
    }
    const preview = DEMO_PREVIEWS[filePath] ?? {
      path: filePath,
      relativePath: name,
      name,
      mimeType: 'text/plain',
      kind: 'text' as const,
      content: `// Preview of ${filePath}`,
      metadata: {
        fileName: name,
        fileSize: 32,
        fileCreated: new Date(),
        fileModified: new Date()
      }
    }
    const diff = filePath === DEMO_DIFF.filePath ? DEMO_DIFF : null
    openWorkspaceTabs.update((tabs) =>
      tabs.map((t) => (t.path === filePath ? { ...t, preview, diff, loading: false } : t))
    )
    return
  }

  try {
    const client = createWorkspaceClient()
    const root = activeWorkspacePath()
    const [preview, diff] = await Promise.all([
      client.readFilePreview(filePath),
      root ? client.getGitDiff(root, filePath).catch(() => null) : Promise.resolve(null)
    ])
    openWorkspaceTabs.update((tabs) =>
      tabs.map((t) => (t.path === filePath ? { ...t, preview, diff, loading: false } : t))
    )
  } catch (error) {
    openWorkspaceTabs.update((tabs) =>
      tabs.map((t) =>
        t.path === filePath
          ? {
              ...t,
              loading: false,
              error: error instanceof Error ? error.message : String(error)
            }
          : t
      )
    )
  }
}

export function setWorkspaceTabMode(filePath: string, mode: 'code' | 'diff' | 'preview'): void {
  openWorkspaceTabs.update((tabs) =>
    tabs.map((t) => (t.path === filePath ? { ...t, viewMode: mode } : t))
  )
}

export function closeWorkspaceTab(filePath: string): void {
  openWorkspaceTabs.update((tabs) => tabs.filter((t) => t.path !== filePath))
  if (activeWorkspaceTabPath() === filePath) {
    activeWorkspaceTabPath.set(openWorkspaceTabs()[0]?.path ?? null)
  }
}

export function subscribeWorkspaceEvents(): () => void {
  try {
    const client = createWorkspaceClient()
    return client.onInvalidated((ev) => {
      const root = activeWorkspacePath()
      if (!root || ev.workspacePath !== root) return
      if (ev.kind === 'git' || ev.kind === 'full') {
        void client
          .getGitStatus(root)
          .then((state) => workspaceGitState.set(state))
          .catch(() => {})
      }
      if (ev.kind === 'fs' || ev.kind === 'full') {
        void client
          .readDirectory(root)
          .then((nodes) => workspaceNodes.set(normalizeWorkspaceNodes(nodes)))
          .catch(() => {})
      }
    })
  } catch {
    return () => {}
  }
}
