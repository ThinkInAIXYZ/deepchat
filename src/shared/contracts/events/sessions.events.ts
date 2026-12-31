import type { PendingSessionInputRecord } from '@shared/types/agent-interface'
import {
  type ChatMessageRecord,
  type EntityId,
  type DimTimelinePosition,
  type SessionCompactionState,
  type SessionCompactionStateInput,
  type SessionStatus,
  defineEventContract,
  type
} from '../common'
import type { AcpConfigState } from '../domainSchemas'

type AcpSessionCommand = {
  name: string
  description: string
  input?: { hint: string } | null
}

type AcpSessionMode = {
  id: string
  name: string
  description: string
}

export const sessionsUpdatedEvent = defineEventContract({
  name: 'sessions.updated',
  payload: type<{
    sessionIds: EntityId[]
    reason:
      | 'created'
      | 'activated'
      | 'deactivated'
      | 'list-refreshed'
      | 'updated'
      | 'deleted'
      | 'synced'
    activeSessionId?: EntityId | null
    webContentsId?: number
  }>()
})

export const sessionsStatusChangedEvent = defineEventContract({
  name: 'sessions.status.changed',
  payload: type<{
    sessionId: EntityId
    status: SessionStatus
    version: number
  }>()
})

export const sessionsCompactionChangedEvent = defineEventContract({
  name: 'sessions.compaction.changed',
  payload: type<
    SessionCompactionState & {
      sessionId: EntityId
      emitSeq: number
      latestAnchorEntryId: number | null
      timeline?: DimTimelinePosition
    }
  >()
})

export const sessionsPendingInputsChangedEvent = defineEventContract({
  name: 'sessions.pendingInputs.changed',
  payload: type<{
    sessionId: EntityId
    items?: PendingSessionInputRecord[]
    version: number
  }>()
})

export const sessionsMessagesChangedEvent = defineEventContract({
  name: 'sessions.messages.changed',
  payload: type<{
    sessionId: EntityId
    messages: ChatMessageRecord[]
    removedMessageIds?: EntityId[]
    version: number
  }>()
})

export const sessionsTapeInspectorHeadChangedEvent = defineEventContract({
  name: 'sessions.tapeInspector.head.changed',
  payload: type<{
    sessionId: EntityId
    tapeIncarnationId: EntityId
    maxEntryId: number
  }>()
})

export const sessionsAcpModesReadyEvent = defineEventContract({
  name: 'sessions.acp.modes.ready',
  payload: type<{
    conversationId?: EntityId
    agentId: EntityId
    workdir: string
    current: string
    available: AcpSessionMode[]
    version: number
  }>()
})

export const sessionsAcpCommandsReadyEvent = defineEventContract({
  name: 'sessions.acp.commands.ready',
  payload: type<{
    conversationId: EntityId
    agentId: EntityId
    commands: AcpSessionCommand[]
    version: number
  }>()
})

export const sessionsAcpConfigOptionsReadyEvent = defineEventContract({
  name: 'sessions.acp.configOptions.ready',
  payload: type<{
    conversationId?: EntityId
    agentId: EntityId
    workdir: string
    configState: AcpConfigState
    version: number
  }>()
})
