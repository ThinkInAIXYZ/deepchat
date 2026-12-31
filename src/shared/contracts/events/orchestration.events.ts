import { defineEventContract, type } from '../common'
import type { LiveDelegationSummary } from '../../orchestration/liveDelegation'

export const liveDelegationChangedEvent = defineEventContract({
  name: 'orchestration.liveDelegation.changed',
  payload: type<{
    schemaVersion: 1
    parentSessionId: string
    delegation: LiveDelegationSummary
  }>()
})
