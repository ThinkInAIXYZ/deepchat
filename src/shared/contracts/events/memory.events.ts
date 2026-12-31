import { type TimestampMs, defineEventContract, type } from '../common'

export type MemoryUpdateReason =
  | 'extract'
  | 'delete'
  | 'clear'
  | 'persona-evolve'
  | 'persona-anchor'
  | 'persona-draft'
  | 'persona-approve'
  | 'persona-reject'
  | 'persona-rollback'
  | 'manual-edit'
  | 'directive-suggest'
  | 'directive-create'
  | 'directive-approve'
  | 'directive-reject'
  | 'directive-delete'
  | 'reindex'

export const memoryUpdatedEvent = defineEventContract({
  name: 'memory.updated',
  payload: type<{
    agentId: string
    reason: MemoryUpdateReason
    version: TimestampMs
    memoryId?: string
    directiveId?: string
    sessionId?: string
    createdIds?: string[]
  }>()
})
