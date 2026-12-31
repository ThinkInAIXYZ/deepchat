import { type TimestampMs, defineEventContract, type } from '../common'
import type { AcpAuthRunState } from '../routes/acp-auth.routes'

export const acpAuthOutputEvent = defineEventContract({
  name: 'acpAuth.output',
  payload: type<{
    challengeId: string
    runId: string
    data: string
    version: TimestampMs
  }>()
})

export const acpAuthStateChangedEvent = defineEventContract({
  name: 'acpAuth.stateChanged',
  payload: type<{
    challengeId: string
    runId?: string
    state: AcpAuthRunState
    error?: string
    version: TimestampMs
  }>()
})
