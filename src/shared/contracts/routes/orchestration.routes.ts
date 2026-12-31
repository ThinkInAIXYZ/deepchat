import { defineRouteContract, type } from '../common'
import type { OrchestrationCapability, OrchestrationPolicy } from '../../orchestration/policy'
import type {
  LiveDelegationDetail,
  LiveDelegationSummary
} from '../../orchestration/liveDelegation'

export const orchestrationGetCapabilityRoute = defineRouteContract({
  name: 'orchestration.getCapability',
  input: type<{ sessionId: string } | { agentId: string }>(),
  output: type<{ capability: OrchestrationCapability }>()
})

export const orchestrationSetPolicyRoute = defineRouteContract({
  name: 'orchestration.setPolicy',
  input: type<{ sessionId: string; policy: OrchestrationPolicy }>(),
  output: type<{
    applied: boolean
    policy: OrchestrationPolicy
    capability: OrchestrationCapability
  }>()
})

export const orchestrationListLiveDelegationsRoute = defineRouteContract({
  name: 'orchestration.liveDelegation.list',
  input: type<{ parentSessionId: string; limit: number }>(),
  output: type<{ delegations: LiveDelegationSummary[] }>()
})

export const orchestrationInspectLiveDelegationRoute = defineRouteContract({
  name: 'orchestration.liveDelegation.inspect',
  input: type<{ parentSessionId: string; delegationId: string }>(),
  output: type<{ delegation: LiveDelegationDetail }>()
})

export const orchestrationInterruptLiveDelegationRoute = defineRouteContract({
  name: 'orchestration.liveDelegation.interrupt',
  input: type<{ parentSessionId: string; delegationId: string }>(),
  output: type<{ delegation: LiveDelegationDetail }>()
})
