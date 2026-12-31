import { type } from '../common'
import { defineRouteContract } from '../contract'

export type ApprovalRequestId = string

export const approvalsResolveRoute = defineRouteContract({
  name: 'approvals.resolve',
  input: type<{ requestId: ApprovalRequestId; decision: 'approved' | 'denied' }>(),
  output: type<{ accepted: boolean }>()
})
