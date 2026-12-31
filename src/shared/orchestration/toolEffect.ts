export const ORCHESTRATION_EFFECT_STATES = ['none', 'read', 'unknown', 'write'] as const

export type OrchestrationEffectState = (typeof ORCHESTRATION_EFFECT_STATES)[number]

export interface OrchestrationEffectEvidence {
  toolId: string
  toolCallId?: string
  source: 'builtin' | 'mcp' | 'plugin' | 'shell' | 'unknown'
  basis: 'reviewed_contract' | 'conservative_fallback'
  classification: 'read' | 'unknown' | 'write'
  reason: string
}
