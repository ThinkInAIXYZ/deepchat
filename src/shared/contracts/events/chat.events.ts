import { z } from 'zod'
import {
  AssistantMessageBlockSchema,
  EntityIdSchema,
  TimestampMsSchema,
  defineEventContract
} from '../common'

export const chatStreamUpdatedEvent = defineEventContract({
  name: 'chat.stream.updated',
  payload: z.object({
    kind: z.literal('snapshot'),
    requestId: EntityIdSchema,
    sessionId: EntityIdSchema,
    messageId: EntityIdSchema,
    providerId: z.string().optional(),
    modelId: z.string().optional(),
    updatedAt: TimestampMsSchema,
    revision: z.number().int().nonnegative(),
    blocks: z.array(AssistantMessageBlockSchema)
  })
})

export const chatStreamCompletedEvent = defineEventContract({
  name: 'chat.stream.completed',
  payload: z.object({
    requestId: EntityIdSchema,
    sessionId: EntityIdSchema,
    messageId: EntityIdSchema,
    completedAt: TimestampMsSchema
  })
})

export const chatStreamFailedEvent = defineEventContract({
  name: 'chat.stream.failed',
  payload: z.object({
    requestId: EntityIdSchema,
    sessionId: EntityIdSchema,
    messageId: EntityIdSchema,
    failedAt: TimestampMsSchema,
    error: z.string()
  })
})

export const chatStreamActivityEvent = defineEventContract({
  name: 'chat.stream.activity',
  payload: z.object({
    sessionId: EntityIdSchema
  })
})
