import { type JsonValue, type TimestampMs, defineEventContract, type } from '../common'
import type { LocalControlEffect, LocalControlPrincipal } from '../localControl'
import type { ApprovalRequestId } from '../routes/approvals.routes'

export const approvalRequestedEvent = defineEventContract({
  name: 'approvals.requested',
  payload: type<{
    requestId: ApprovalRequestId
    operation: string
    effect: LocalControlEffect
    principal: LocalControlPrincipal
    expiresAt: TimestampMs
    displayData?: JsonValue
  }>()
})

export const approvalClosedEvent = defineEventContract({
  name: 'approvals.closed',
  payload: type<{
    requestId: ApprovalRequestId
    reason: 'approved' | 'denied' | 'cancelled' | 'timeout' | 'unavailable'
  }>()
})
