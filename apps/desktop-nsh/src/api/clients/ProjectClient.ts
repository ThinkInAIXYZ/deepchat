import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as events from '@shared/contracts/events/project.events'
import * as routes from '@shared/contracts/routes/project.routes'

import type { EnvironmentStatus } from '@shared/types/agent-interface'
import { getDeepchatBridge } from './core'

export function createProjectClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function getSnapshot() {
    return await bridge.invoke(routes.projectGetSnapshotRoute.name, {})
  }

  async function ensureChatWorkspace() {
    return await bridge.invoke(routes.projectEnsureChatWorkspaceRoute.name, {})
  }

  async function listRecent(limit: number = 20) {
    const result = await bridge.invoke(routes.projectListRecentRoute.name, { limit })
    return result.projects
  }

  async function listEnvironments(status?: EnvironmentStatus) {
    const result = await bridge.invoke(routes.projectListEnvironmentsRoute.name, { status })
    return result.environments
  }

  async function reorderEnvironments(paths: string[]) {
    return await bridge.invoke(routes.projectReorderEnvironmentsRoute.name, { paths })
  }

  async function archiveEnvironment(path: string) {
    return await bridge.invoke(routes.projectArchiveEnvironmentRoute.name, { path })
  }

  async function restoreEnvironment(path: string) {
    return await bridge.invoke(routes.projectRestoreEnvironmentRoute.name, { path })
  }

  async function removeEnvironment(path: string) {
    return await bridge.invoke(routes.projectRemoveEnvironmentRoute.name, { path })
  }

  async function openDirectory(path: string) {
    return await bridge.invoke(routes.projectOpenDirectoryRoute.name, { path })
  }

  async function pathExists(path: string) {
    const result = await bridge.invoke(routes.projectPathExistsRoute.name, { path })
    return result.exists
  }

  async function selectDirectoryWithVersion() {
    return await bridge.invoke(routes.projectSelectDirectoryRoute.name, {})
  }

  async function selectDirectory() {
    const result = await selectDirectoryWithVersion()
    return result.path
  }

  function onEnvironmentsChanged(
    listener: (payload: {
      action: 'reorder' | 'archive' | 'restore' | 'remove' | 'select'
      path: string | null
      version: number
    }) => void
  ) {
    return bridge.on(events.projectEnvironmentsChangedEvent.name, listener)
  }

  return {
    ensureChatWorkspace,
    getSnapshot,
    listRecent,
    listEnvironments,
    reorderEnvironments,
    archiveEnvironment,
    restoreEnvironment,
    removeEnvironment,
    openDirectory,
    pathExists,
    selectDirectoryWithVersion,
    selectDirectory,
    onEnvironmentsChanged
  }
}

export type ProjectClient = ReturnType<typeof createProjectClient>
