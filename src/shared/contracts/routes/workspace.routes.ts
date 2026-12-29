import { defineRouteContract, type } from '../common'
import type {
  WorkspaceFileNode,
  WorkspaceFileOpenApp,
  WorkspaceFilePreview,
  WorkspaceFilePreviewInput,
  WorkspaceGitDiff,
  WorkspaceGitState,
  WorkspaceLinkedFileResolution
} from '../domainSchemas'

type WorkspaceRegistrationMode = 'workspace' | 'workdir'

export const workspaceRegisterRoute = defineRouteContract({
  name: 'workspace.register',
  input: type<{ workspacePath: string; mode?: WorkspaceRegistrationMode }>(),
  output: type<{ registered: boolean }>()
})

export const workspaceUnregisterRoute = defineRouteContract({
  name: 'workspace.unregister',
  input: type<{ workspacePath: string; mode?: WorkspaceRegistrationMode }>(),
  output: type<{ unregistered: boolean }>()
})

export const workspaceWatchRoute = defineRouteContract({
  name: 'workspace.watch',
  input: type<{ workspacePath: string }>(),
  output: type<{ watching: boolean }>()
})

export const workspaceUnwatchRoute = defineRouteContract({
  name: 'workspace.unwatch',
  input: type<{ workspacePath: string }>(),
  output: type<{ watching: boolean }>()
})

type WorkspacePathInput = { path: string }

export const workspaceReadDirectoryRoute = defineRouteContract({
  name: 'workspace.readDirectory',
  input: type<WorkspacePathInput>(),
  output: type<{ nodes: WorkspaceFileNode[] }>()
})

export const workspaceExpandDirectoryRoute = defineRouteContract({
  name: 'workspace.expandDirectory',
  input: type<WorkspacePathInput>(),
  output: type<{ nodes: WorkspaceFileNode[] }>()
})

export const workspaceRevealFileInFolderRoute = defineRouteContract({
  name: 'workspace.revealFileInFolder',
  input: type<WorkspacePathInput>(),
  output: type<{ revealed: boolean }>()
})

export const workspaceOpenFileRoute = defineRouteContract({
  name: 'workspace.openFile',
  input: type<WorkspacePathInput>(),
  output: type<{ opened: boolean }>()
})

export const workspaceListFileOpenAppsRoute = defineRouteContract({
  name: 'workspace.listFileOpenApps',
  input: type<WorkspacePathInput>(),
  output: type<{ apps: WorkspaceFileOpenApp[] }>()
})

export const workspaceOpenFileWithAppRoute = defineRouteContract({
  name: 'workspace.openFileWithApp',
  input: type<{ path: string; appId: string }>(),
  output: type<{ opened: boolean }>()
})

export const workspaceReadFilePreviewRoute = defineRouteContract({
  name: 'workspace.readFilePreview',
  input: type<WorkspacePathInput>(),
  output: type<{ preview: WorkspaceFilePreview | null }>()
})

export const workspaceWriteFileRoute = defineRouteContract({
  name: 'workspace.writeFile',
  input: type<{ path: string; content: string }>(),
  output: type<{ written: boolean }>()
})

export const workspaceReadFileBase64Route = defineRouteContract({
  name: 'workspace.readFileBase64',
  input: type<{ path: string; maxBytes?: number }>(),
  output: type<{ base64: string; size: number }>()
})

export const workspaceResolveMarkdownLinkedFileRoute = defineRouteContract({
  name: 'workspace.resolveMarkdownLinkedFile',
  input: type<{
    workspacePath: string | null
    href: string
    sourceFilePath?: string | null
  }>(),
  output: type<{ resolution: WorkspaceLinkedFileResolution | null }>()
})

export const workspaceGetGitStatusRoute = defineRouteContract({
  name: 'workspace.getGitStatus',
  input: type<{ workspacePath: string }>(),
  output: type<{ state: WorkspaceGitState | null }>()
})

export const workspaceGetGitDiffRoute = defineRouteContract({
  name: 'workspace.getGitDiff',
  input: type<{ workspacePath: string; filePath?: string }>(),
  output: type<{ diff: WorkspaceGitDiff | null }>()
})

export const workspaceSearchFilesRoute = defineRouteContract({
  name: 'workspace.searchFiles',
  input: type<{ workspacePath: string; query: string }>(),
  output: type<{ nodes: WorkspaceFileNode[] }>()
})
