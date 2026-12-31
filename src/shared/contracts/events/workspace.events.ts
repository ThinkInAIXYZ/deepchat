import { type TimestampMs, defineEventContract, type } from '../common'
import type {
  WorkspaceWatchHealth,
  WorkspaceInvalidationKind,
  WorkspaceInvalidationSource,
  WorkspaceWatchMode,
  WorkspaceWatchStatusReason
} from '../domainSchemas'

export const workspaceInvalidatedEvent = defineEventContract({
  name: 'workspace.invalidated',
  payload: type<{
    workspacePath: string
    kind: WorkspaceInvalidationKind
    source: WorkspaceInvalidationSource
    version: TimestampMs
  }>()
})

export const workspaceWatchStatusChangedEvent = defineEventContract({
  name: 'workspace.watch.status.changed',
  payload: type<{
    workspacePath: string
    health: WorkspaceWatchHealth
    mode: WorkspaceWatchMode
    reason: WorkspaceWatchStatusReason
    message?: string
    version: TimestampMs
  }>()
})
