import { type Revision, defineRouteContract, type } from '../common'
import type { EnvironmentSummary, Project } from '../domainSchemas'

export type EnvironmentStatus = 'active' | 'archived' | 'removed'

export type ProjectSnapshot = {
  version: Revision
  projects: Project[]
  environments: EnvironmentSummary[]
  archivedEnvironments: EnvironmentSummary[]
  removedEnvironments: EnvironmentSummary[]
  defaultProjectPath: string | null
  defaultChatWorkspacePath: string | null
}

export const projectGetSnapshotRoute = defineRouteContract({
  name: 'project.getSnapshot',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<ProjectSnapshot>()
})

export const projectEnsureChatWorkspaceRoute = defineRouteContract({
  name: 'project.ensureChatWorkspace',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ path: string; version: Revision }>()
})

export const projectListRecentRoute = defineRouteContract({
  name: 'project.listRecent',
  acceptsEmptyInput: true,
  input: type<{ limit?: number }>(),
  output: type<{ projects: Project[] }>()
})

export const projectListEnvironmentsRoute = defineRouteContract({
  name: 'project.listEnvironments',
  acceptsEmptyInput: true,
  input: type<{ status?: EnvironmentStatus }>(),
  output: type<{ environments: EnvironmentSummary[] }>()
})

export const projectReorderEnvironmentsRoute = defineRouteContract({
  name: 'project.reorderEnvironments',
  input: type<{ paths: string[] }>(),
  output: type<{ updated: boolean }>()
})

type ProjectPathInput = { path: string }

export const projectArchiveEnvironmentRoute = defineRouteContract({
  name: 'project.archiveEnvironment',
  input: type<ProjectPathInput>(),
  output: type<{ updated: boolean; version: Revision }>()
})

export const projectRestoreEnvironmentRoute = defineRouteContract({
  name: 'project.restoreEnvironment',
  input: type<ProjectPathInput>(),
  output: type<{ updated: boolean }>()
})

export const projectRemoveEnvironmentRoute = defineRouteContract({
  name: 'project.removeEnvironment',
  input: type<ProjectPathInput>(),
  output: type<{ clearedSessionIds: string[] }>()
})

export const projectOpenDirectoryRoute = defineRouteContract({
  name: 'project.openDirectory',
  input: type<ProjectPathInput>(),
  output: type<{ opened: boolean }>()
})

export const projectPathExistsRoute = defineRouteContract({
  name: 'project.pathExists',
  input: type<ProjectPathInput>(),
  output: type<{ exists: boolean }>()
})

export const projectSelectDirectoryRoute = defineRouteContract({
  name: 'project.selectDirectory',
  acceptsEmptyInput: true,
  input: type<Record<string, never>>(),
  output: type<{ path: string | null; version: Revision }>()
})
