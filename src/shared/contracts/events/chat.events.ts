import {
  type AssistantMessageBlock,
  type EntityId,
  type TimestampMs,
  defineEventContract,
  type
} from '../common'

export const chatStreamUpdatedEvent = defineEventContract({
  name: 'chat.stream.updated',
  payload: type<{
    kind: 'snapshot'
    requestId: EntityId
    sessionId: EntityId
    messageId: EntityId
    providerId?: string
    modelId?: string
    updatedAt: TimestampMs
    revision: number
    blocks: AssistantMessageBlock[]
  }>()
})

export const chatStreamCompletedEvent = defineEventContract({
  name: 'chat.stream.completed',
  payload: type<{
    requestId: EntityId
    sessionId: EntityId
    messageId: EntityId
    completedAt: TimestampMs
  }>()
})

export const chatStreamFailedEvent = defineEventContract({
  name: 'chat.stream.failed',
  payload: type<{
    requestId: EntityId
    sessionId: EntityId
    messageId: EntityId
    failedAt: TimestampMs
    error: string
  }>()
})

export const chatStreamActivityEvent = defineEventContract({
  name: 'chat.stream.activity',
  payload: type<{ sessionId: EntityId }>()
})
