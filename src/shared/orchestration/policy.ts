export type OrchestrationPolicy = 'explicit' | 'proactive'

export type OrchestrationCapabilityUnavailableReason =
  | 'session_unavailable'
  | 'agent_unavailable'
  | 'deepchat_agent_required'
  | 'regular_parent_required'
  | 'agent_policy_unavailable'
  | 'subagents_disabled'

export type OrchestrationCapability =
  | { available: true }
  | { available: false; reason: OrchestrationCapabilityUnavailableReason }

export const DEFAULT_ORCHESTRATION_POLICY: OrchestrationPolicy = 'explicit'

export function normalizeOrchestrationPolicy(value: unknown): OrchestrationPolicy {
  return value === 'explicit' || value === 'proactive' ? value : DEFAULT_ORCHESTRATION_POLICY
}
