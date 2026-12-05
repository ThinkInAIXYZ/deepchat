import { z } from 'zod'
import { TimestampMsSchema, defineEventContract } from '../common'

export const MemoryUpdateReasonSchema = z.enum([
  'extract',
  'delete',
  'clear',
  'persona-evolve',
  'persona-anchor',
  'persona-draft',
  'persona-approve',
  'persona-reject',
  'persona-rollback',
  'manual-edit',
  'directive-suggest',
  'directive-create',
  'directive-approve',
  'directive-reject',
  'directive-delete',
  'reindex'
])

export type MemoryUpdateReason = z.infer<typeof MemoryUpdateReasonSchema>

export const memoryUpdatedEvent = defineEventContract({
  name: 'memory.updated',
  payload: z.object({
    agentId: z.string(),
    reason: MemoryUpdateReasonSchema,
    version: TimestampMsSchema,
    memoryId: z.string().optional(),
    directiveId: z.string().optional(),
    sessionId: z.string().optional(),
    createdIds: z.array(z.string()).max(50).optional()
  })
})
