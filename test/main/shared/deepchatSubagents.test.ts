import { describe, expect, it } from 'vitest'
import {
  resolveDeepChatSubagentCapability,
  type ResolveDeepChatSubagentCapabilityInput
} from '@shared/lib/deepchatSubagents'
import type { DeepChatSubagentSlot } from '@shared/types/agent-interface'

const reviewerSlot: DeepChatSubagentSlot = {
  id: 'reviewer',
  targetType: 'agent',
  targetAgentId: 'review-agent',
  displayName: 'Reviewer',
  description: 'Review the result.'
}

const explorerSlot: DeepChatSubagentSlot = {
  id: 'explorer',
  targetType: 'self',
  displayName: 'Explorer',
  description: 'Collect evidence.'
}

const availableInput = (
  overrides: Partial<ResolveDeepChatSubagentCapabilityInput> = {}
): ResolveDeepChatSubagentCapabilityInput => ({
  agentType: 'deepchat',
  sessionKind: 'regular',
  agentPolicyEnabled: true,
  slots: [reviewerSlot, explorerSlot],
  ...overrides
})

describe('DeepChat Subagent capability', () => {
  it.each([
    ['policy_disabled', { agentPolicyEnabled: false }, 'policy_disabled'],
    ['child session', { sessionKind: 'subagent' as const }, 'unsupported_session'],
    ['ACP session', { agentType: 'acp' as const }, 'unsupported_session'],
    ['invalid slots', { slots: [] }, 'no_valid_slots']
  ])('fails closed for %s', (_case, overrides, expectedReason) => {
    const capability = resolveDeepChatSubagentCapability(availableInput(overrides))

    expect(capability).toMatchObject({ available: false, reason: expectedReason })
  })
})
