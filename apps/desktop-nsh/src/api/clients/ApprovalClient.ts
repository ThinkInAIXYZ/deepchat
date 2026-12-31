import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as events from '@shared/contracts/events/approvals.events'
import * as routes from '@shared/contracts/routes/approvals.routes'
import type { DeepchatEventPayload } from '@shared/contracts/events'

import { getDeepchatBridge } from './core'

export function createApprovalClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  return {
    onRequested(
      listener: (payload: DeepchatEventPayload<typeof events.approvalRequestedEvent.name>) => void
    ) {
      return bridge.on(events.approvalRequestedEvent.name, listener)
    },
    onClosed(
      listener: (payload: DeepchatEventPayload<typeof events.approvalClosedEvent.name>) => void
    ) {
      return bridge.on(events.approvalClosedEvent.name, listener)
    },
    async resolve(requestId: string, decision: 'approved' | 'denied'): Promise<boolean> {
      const result = await bridge.invoke(routes.approvalsResolveRoute.name, { requestId, decision })
      return result.accepted
    }
  }
}

export type ApprovalClient = ReturnType<typeof createApprovalClient>
