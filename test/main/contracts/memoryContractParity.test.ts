import { describe, expect, it } from 'vitest'
import type { z } from 'zod'

import {
  MemoryUpdateReasonSchema,
  memoryUpdatedEvent,
  type MemoryUpdateReason as SharedMemoryUpdateReason
} from '@shared/contracts/events/memory.events'
import type { MemoryUpdateReason as PresenterMemoryUpdateReason } from '@/memory/types'

type Equal<Left, Right> =
  (<Value>() => Value extends Left ? 1 : 2) extends <Value>() => Value extends Right ? 1 : 2
    ? true
    : false

type SchemaMemoryUpdateReason = z.infer<typeof MemoryUpdateReasonSchema>
type EventMemoryUpdateReason = z.infer<typeof memoryUpdatedEvent.payload>['reason']

const reasonTypeParity: [
  Equal<SharedMemoryUpdateReason, SchemaMemoryUpdateReason>,
  Equal<SharedMemoryUpdateReason, EventMemoryUpdateReason>,
  Equal<SharedMemoryUpdateReason, PresenterMemoryUpdateReason>
] = [true, true, true]

describe('memory contract single sources of truth', () => {
  it('keeps update reasons type-identical and rejects unknown wire reasons', () => {
    expect(reasonTypeParity).toEqual([true, true, true])
    expect(
      memoryUpdatedEvent.payload.safeParse({
        agentId: 'agent-a',
        reason: 'extract',
        version: 1
      }).success
    ).toBe(true)
    expect(
      memoryUpdatedEvent.payload.safeParse({
        agentId: 'agent-a',
        reason: 'future-reason',
        version: 1
      }).success
    ).toBe(false)
  })
})
