import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as events from '@shared/contracts/events/workspace.events'
import * as routes from '@shared/contracts/routes/workspace.routes'
import type { WorkspaceWatchStatusEvent } from '@shared/types/workspace'

import { getDeepchatBridge } from './core'

type WorkspaceRegistrationMode = 'workspace' | 'workdir'

export function createWorkspaceClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function registerWorkspace(
    workspacePath: string,
    mode: WorkspaceRegistrationMode = 'workspace'
  ) {
    return await bridge.invoke(routes.workspaceRegisterRoute.name, { workspacePath, mode })
  }

  async function unregisterWorkspace(
    workspacePath: string,
    mode: WorkspaceRegistrationMode = 'workspace'
  ) {
    return await bridge.invoke(routes.workspaceUnregisterRoute.name, { workspacePath, mode })
  }

  async function watchWorkspace(workspacePath: string) {
    return await bridge.invoke(routes.workspaceWatchRoute.name, { workspacePath })
  }

  async function unwatchWorkspace(workspacePath: string) {
    return await bridge.invoke(routes.workspaceUnwatchRoute.name, { workspacePath })
  }

  async function readDirectory(path: string) {
    const result = await bridge.invoke(routes.workspaceReadDirectoryRoute.name, { path })
    return result.nodes
  }

  async function expandDirectory(path: string) {
    const result = await bridge.invoke(routes.workspaceExpandDirectoryRoute.name, { path })
    return result.nodes
  }

  async function revealFileInFolder(path: string) {
    return await bridge.invoke(routes.workspaceRevealFileInFolderRoute.name, { path })
  }

  async function openFile(path: string) {
    return await bridge.invoke(routes.workspaceOpenFileRoute.name, { path })
  }

  async function listFileOpenApps(path: string) {
    const result = await bridge.invoke(routes.workspaceListFileOpenAppsRoute.name, { path })
    return result.apps
  }

  async function openFileWithApp(path: string, appId: string) {
    return await bridge.invoke(routes.workspaceOpenFileWithAppRoute.name, { path, appId })
  }

  async function readFilePreview(path: string) {
    const result = await bridge.invoke(routes.workspaceReadFilePreviewRoute.name, { path })
    return result.preview
  }

  async function writeFile(path: string, content: string) {
    return await bridge.invoke(routes.workspaceWriteFileRoute.name, { path, content })
  }

  async function readFileBase64(path: string, maxBytes?: number) {
    return await bridge.invoke(routes.workspaceReadFileBase64Route.name, { path, maxBytes })
  }

  async function resolveMarkdownLinkedFile(input: {
    workspacePath: string | null
    href: string
    sourceFilePath?: string | null
  }) {
    const result = await bridge.invoke(routes.workspaceResolveMarkdownLinkedFileRoute.name, input)
    return result.resolution
  }

  async function getGitStatus(workspacePath: string) {
    const result = await bridge.invoke(routes.workspaceGetGitStatusRoute.name, { workspacePath })
    return result.state
  }

  async function getGitDiff(workspacePath: string, filePath?: string) {
    const result = await bridge.invoke(routes.workspaceGetGitDiffRoute.name, {
      workspacePath,
      filePath
    })
    return result.diff
  }

  async function searchFiles(workspacePath: string, query: string) {
    const result = await bridge.invoke(routes.workspaceSearchFilesRoute.name, {
      workspacePath,
      query
    })
    return result.nodes
  }

  function onInvalidated(
    listener: (payload: {
      workspacePath: string
      kind: 'fs' | 'git' | 'full'
      source: 'watcher' | 'fallback' | 'lifecycle'
      version: number
    }) => void
  ) {
    return bridge.on(events.workspaceInvalidatedEvent.name, listener)
  }

  function onWatchStatusChanged(listener: (payload: WorkspaceWatchStatusEvent) => void) {
    return bridge.on(events.workspaceWatchStatusChangedEvent.name, listener)
  }

  return {
    registerWorkspace,
    unregisterWorkspace,
    watchWorkspace,
    unwatchWorkspace,
    readDirectory,
    expandDirectory,
    revealFileInFolder,
    openFile,
    listFileOpenApps,
    openFileWithApp,
    readFilePreview,
    writeFile,
    readFileBase64,
    resolveMarkdownLinkedFile,
    getGitStatus,
    getGitDiff,
    searchFiles,
    onInvalidated,
    onWatchStatusChanged
  }
}

export type WorkspaceClient = ReturnType<typeof createWorkspaceClient>
