import type { DeepchatBridge } from '@shared/contracts/bridge'
import * as routes from '@shared/contracts/routes/orchestration.routes'
import * as events from '@shared/contracts/events/orchestration.events'
import type { DeepchatEventPayload } from '@shared/contracts/events'

import type { OrchestrationPolicy } from '@shared/orchestration/policy'
import { getDeepchatBridge } from './core'

export function createOrchestrationClient(bridge: DeepchatBridge = getDeepchatBridge()) {
  async function getCapability(target: { sessionId: string } | { agentId: string }) {
    return (await bridge.invoke(routes.orchestrationGetCapabilityRoute.name, target)).capability
  }

  async function setPolicy(sessionId: string, policy: OrchestrationPolicy) {
    return await bridge.invoke(routes.orchestrationSetPolicyRoute.name, { sessionId, policy })
  }

  async function listLiveDelegations(parentSessionId: string, limit = 100) {
    return (
      await bridge.invoke(routes.orchestrationListLiveDelegationsRoute.name, {
        parentSessionId,
        limit
      })
    ).delegations
  }

  async function inspectLiveDelegation(parentSessionId: string, delegationId: string) {
    return (
      await bridge.invoke(routes.orchestrationInspectLiveDelegationRoute.name, {
        parentSessionId,
        delegationId
      })
    ).delegation
  }

  async function interruptLiveDelegation(parentSessionId: string, delegationId: string) {
    return (
      await bridge.invoke(routes.orchestrationInterruptLiveDelegationRoute.name, {
        parentSessionId,
        delegationId
      })
    ).delegation
  }

  function onLiveDelegationChanged(
    listener: (payload: DeepchatEventPayload<typeof events.liveDelegationChangedEvent.name>) => void
  ) {
    return bridge.on(events.liveDelegationChangedEvent.name, listener)
  }

  return {
    getCapability,
    setPolicy,
    listLiveDelegations,
    inspectLiveDelegation,
    interruptLiveDelegation,
    onLiveDelegationChanged
  }
}
