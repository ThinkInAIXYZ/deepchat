import type { WorkspaceFileOpenAppKind } from '@shared/workspace/fileOpenApps'

export type SidePanelTab = 'workspace' | 'browser' | 'terminal' | 'mcp-app' | 'tape-inspector'

export type WorkspaceNavSection = 'files' | 'git' | 'subagents'

export type WorkspaceViewMode = 'preview' | 'code'

export type WorkspaceFileNode = {
  name: string
  path: string
  isDirectory: boolean
  children?: WorkspaceFileNode[]
  expanded?: boolean
}

export type WorkspaceFileOpenApp = {
  id: string
  name: string
  kind: WorkspaceFileOpenAppKind
  iconDataUrl?: string
}

export type WorkspaceFilePreviewKind =
  | 'text'
  | 'markdown'
  | 'html'
  | 'pdf'
  | 'svg'
  | 'image'
  | 'binary'

export type WorkspaceFileMetadata = {
  fileName: string
  fileSize: number
  fileDescription?: string
  fileCreated: Date
  fileModified: Date
}

export type WorkspaceFilePreview = {
  path: string
  relativePath: string
  name: string
  mimeType: string
  kind: WorkspaceFilePreviewKind
  content: string
  previewUrl?: string
  thumbnail?: string
  language?: string | null
  metadata: WorkspaceFileMetadata
}

export type WorkspaceGitChangeType =
  | 'modified'
  | 'added'
  | 'deleted'
  | 'renamed'
  | 'copied'
  | 'untracked'
  | 'ignored'
  | 'unmerged'

export type WorkspaceGitFileChange = {
  path: string
  relativePath: string
  previousPath?: string | null
  stagedStatus: string | null
  unstagedStatus: string | null
  type: WorkspaceGitChangeType
}

export type WorkspaceGitState = {
  workspacePath: string
  branch: string | null
  ahead: number
  behind: number
  changes: WorkspaceGitFileChange[]
}

export type WorkspaceGitDiff = {
  workspacePath: string
  filePath: string | null
  relativePath: string | null
  staged: string
  unstaged: string
}

export type WorkspaceInvalidationKind = 'fs' | 'git' | 'full'

export type WorkspaceInvalidationSource = 'watcher' | 'fallback' | 'lifecycle'

export type WorkspaceInvalidationEvent = {
  workspacePath: string
  kind: WorkspaceInvalidationKind
  source: WorkspaceInvalidationSource
  version: number
}

export type WorkspaceWatchHealth = 'healthy' | 'degraded' | 'failed'

export type WorkspaceWatchMode = 'native' | 'snapshot-polling' | 'git-metadata-polling'

export type WorkspaceWatchStatusReason =
  | 'ready'
  | 'native-error'
  | 'utility-exit'
  | 'fallback-started'
  | 'overflow'
  | 'root-deleted'
  | 'shutdown'

export type WorkspaceWatchStatusEvent = {
  workspacePath: string
  health: WorkspaceWatchHealth
  mode: WorkspaceWatchMode
  reason: WorkspaceWatchStatusReason
  message?: string
  version: number
}

export type ResolveMarkdownLinkedFileInput = {
  workspacePath: string | null
  href: string
  sourceFilePath?: string | null
}

export type WorkspaceLinkedFileResolution = {
  path: string
  name: string
  relativePath: string
  workspaceRoot: string | null
}

export interface WorkspaceServicePort {
  registerWorkspace(workspacePath: string): Promise<void>

  unregisterWorkspace(workspacePath: string): Promise<void>

  watchWorkspace(workspacePath: string): Promise<void>

  unwatchWorkspace(workspacePath: string): Promise<void>

  readDirectory(dirPath: string): Promise<WorkspaceFileNode[]>

  expandDirectory(dirPath: string): Promise<WorkspaceFileNode[]>

  revealFileInFolder(filePath: string): Promise<void>

  openFile(filePath: string): Promise<void>

  listFileOpenApps(filePath: string): Promise<WorkspaceFileOpenApp[]>

  openFileWithApp(filePath: string, appId: string): Promise<void>

  readFilePreview(filePath: string): Promise<WorkspaceFilePreview | null>

  writeFile(filePath: string, content: string): Promise<void>

  readFileBase64(filePath: string, maxBytes?: number): Promise<{ base64: string; size: number }>

  resolveMarkdownLinkedFile(
    input: ResolveMarkdownLinkedFileInput
  ): Promise<WorkspaceLinkedFileResolution | null>

  getGitStatus(workspacePath: string): Promise<WorkspaceGitState | null>

  getGitDiff(workspacePath: string, filePath?: string): Promise<WorkspaceGitDiff | null>

  searchFiles(workspacePath: string, query: string): Promise<WorkspaceFileNode[]>

  destroy(): Promise<void>
}
