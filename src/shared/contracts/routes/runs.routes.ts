import {
  type EntityId,
  type MessagePageCursor,
  type SessionStatus,
  type TimestampMs,
  defineRouteContract,
  type,
  type RouteContractInput,
  type RouteContractOutput
} from '../common'

export const RUN_PROMPT_MAX_CHARACTERS = 256 * 1024

export const RUN_SYSTEM_PROMPT_MAX_CHARACTERS = 256 * 1024

export const RUN_MESSAGE_MAX_TEXT_BYTES = 128 * 1024

export const RUN_MAX_MESSAGE_PAGE_SIZE = 100

export type RunId = EntityId

export type RunEventCursor = string

export type PublicRunPhase = 'running' | 'awaiting_interaction' | 'terminal'

type UniqueIdentifierList = string[]

export type PublicRunMessage = {
  id: EntityId
  role: 'user' | 'assistant'
  status: 'pending' | 'sent' | 'error'
  text: string
  textTruncated: boolean
  createdAt: TimestampMs
  updatedAt: TimestampMs
}

export type PublicRunSnapshot = {
  runId: RunId
  sessionId: EntityId
  agentId: EntityId
  title: string
  status: SessionStatus
  phase: PublicRunPhase
  providerId: string
  modelId: string
  createdAt: TimestampMs
  updatedAt: TimestampMs
  messages: PublicRunMessage[]
  nextCursor: MessagePageCursor | null
  hasMore: boolean
}

export const sessionsRunDetachedRoute = defineRouteContract({
  name: 'sessions.runDetached',
  input: type<{
    prompt: string
    agentId?: string
    title?: string
    projectDir?: string
    providerId?: string
    modelId?: string
    systemPrompt?: string
    activeSkills?: UniqueIdentifierList
    disabledAgentTools?: UniqueIdentifierList
    maxTurns?: number
  }>(),
  output: type<{
    runId: RunId
    sessionId: EntityId
    status: SessionStatus
    requestId: EntityId | null
    messageId: EntityId | null
    createdAt: TimestampMs
  }>()
})

export const runsGetRoute = defineRouteContract({
  name: 'runs.get',
  input: type<{
    runId: RunId
    cursor?: MessagePageCursor | null
    limit?: number
  }>(),
  output: type<PublicRunSnapshot>()
})

export const runsCancelRoute = defineRouteContract({
  name: 'runs.cancel',
  input: type<{ runId: RunId }>(),
  output: type<{
    runId: RunId
    cancelRequested: boolean
    status: SessionStatus
  }>()
})

export const eventsSubscribeRoute = defineRouteContract({
  name: 'events.subscribe',
  input: type<{
    runId: RunId
    cursor?: RunEventCursor
    messageLimit?: number
  }>(),
  output: type<{ runId: RunId; lastCursor: RunEventCursor }>()
})

export type RunDetachedInput = RouteContractInput<typeof sessionsRunDetachedRoute>

export type RunDetachedOutput = RouteContractOutput<typeof sessionsRunDetachedRoute>

export type RunGetInput = RouteContractInput<typeof runsGetRoute>

export type RunCancelInput = RouteContractInput<typeof runsCancelRoute>

export type EventsSubscribeInput = RouteContractInput<typeof eventsSubscribeRoute>
