import {
  type EntityId,
  type SessionStatus,
  type TimestampMs,
  defineEventContract,
  type
} from '../common'
import type { PublicRunSnapshot, RunEventCursor, RunId } from '../routes/runs.routes'

export type RunEventRecoveryReason =
  | 'cursor_missing'
  | 'cursor_expired'
  | 'cursor_ahead'
  | 'server_restarted'

export const runsCreatedEvent = defineEventContract({
  name: 'runs.created',
  payload: type<{
    runId: RunId
    sessionId: EntityId
    status: SessionStatus
    createdAt: TimestampMs
  }>()
})

export const runsTurnAcceptedEvent = defineEventContract({
  name: 'runs.turn.accepted',
  payload: type<{
    runId: RunId
    sessionId: EntityId
    requestId: EntityId | null
    messageId: EntityId | null
    acceptedAt: TimestampMs
  }>()
})

export const runsTurnFailedEvent = defineEventContract({
  name: 'runs.turn.failed',
  payload: type<{
    runId: RunId
    sessionId: EntityId
    failedAt: TimestampMs
    error: string
  }>()
})

export const runsCancelRequestedEvent = defineEventContract({
  name: 'runs.cancel.requested',
  payload: type<{
    runId: RunId
    sessionId: EntityId
    requestedAt: TimestampMs
  }>()
})

export const runsSnapshotEvent = defineEventContract({
  name: 'runs.snapshot',
  payload: type<{
    cursor: RunEventCursor
    recoveryReason: RunEventRecoveryReason
    run: PublicRunSnapshot
  }>()
})

export const SESSION_RUN_STREAM_EVENT_NAMES = [
  'chat.stream.updated',
  'chat.stream.completed',
  'chat.stream.failed',
  'sessions.status.changed',
  'sessions.compaction.changed',
  'sessions.acp.modes.ready',
  'sessions.acp.commands.ready',
  'sessions.acp.configOptions.ready'
] as const

export const RUN_STREAM_EVENT_NAMES = [
  runsCreatedEvent.name,
  runsTurnAcceptedEvent.name,
  runsTurnFailedEvent.name,
  runsCancelRequestedEvent.name,
  runsSnapshotEvent.name,
  ...SESSION_RUN_STREAM_EVENT_NAMES
] as const

export type RunStreamEventName = (typeof RUN_STREAM_EVENT_NAMES)[number]
