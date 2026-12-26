import { expect, it } from 'vitest'
import { dimModelParameters } from '@/agent/dim/modelCatalog'
import type { ReasoningPortrait } from '@shared/types/model-db'
import { resolveModelRequestPolicy } from '@shared/modelRequestPolicy'

const base = {
  temperature: 0.7,
  maxTokens: 1024,
  topP: 0.9
}
const baseParameters = { temperature: 0.7, maxTokens: 1024, topP: 0.9 }

it.each(['openai-compatible', 'openai-responses', 'deepseek-open-responses'])(
  'does not leak budget or visibility fields into %s',
  (providerKind) => {
    expect(
      dimModelParameters(
        { ...base, reasoningEffort: 'high', thinkingBudget: 2048, reasoningVisibility: 'full' },
        { providerKind }
      )
    ).toEqual({ ...baseParameters, reasoning: { effort: 'high' } })
  }
)

it('uses Gemini controls for Vertex and preserves supported Bedrock budgets without effort', () => {
  expect(
    dimModelParameters(
      { ...base, thinkingBudget: 2048, reasoningVisibility: 'hidden' },
      { providerKind: 'vertex' }
    )
  ).toEqual({ ...baseParameters, reasoning: { budgetTokens: 2048, includeThoughts: false } })
  for (const providerKind of ['aws-bedrock', 'amazon-bedrock']) {
    expect(
      dimModelParameters(
        { ...base, thinkingBudget: 2048, reasoningEffort: 'high' },
        { providerKind }
      )
    ).toEqual({ ...baseParameters, reasoning: { budgetTokens: 2048 } })
    expect(dimModelParameters({ ...base, thinkingBudget: 0 }, { providerKind })).toEqual(
      baseParameters
    )
  }
})

it.each(['claude-fable-5', 'claude-mythos-5'])(
  'never sends disabled thinking or manual budget for always-on %s portraits',
  (modelId) => {
    const reasoningPortrait: ReasoningPortrait = {
      mode: 'effort',
      defaultEnabled: true,
      effort: 'high',
      effortOptions: ['low', 'medium', 'high', 'xhigh', 'max']
    }
    const context = { providerKind: 'anthropic', modelId, reasoningPortrait }
    expect(dimModelParameters(base, context)).toEqual({
      ...baseParameters,
      providerOptions: { anthropic: { thinking: { type: 'adaptive' } } }
    })
    expect(
      dimModelParameters({ ...base, reasoningEffort: 'none', thinkingBudget: 2048 }, context)
    ).toEqual({
      ...baseParameters,
      reasoning: { effort: 'high' },
      providerOptions: { anthropic: { thinking: { type: 'adaptive' } } }
    })
    expect(dimModelParameters({ ...base, thinkingBudget: 0 }, context)).toEqual({
      ...baseParameters,
      providerOptions: { anthropic: { thinking: { type: 'adaptive' } } }
    })
  }
)

it.each(['claude-opus-4-7', 'claude-opus-4-8'])(
  'preserves explicit off but never sends manual budget for adaptive-only %s',
  (modelId) => {
    const reasoningPortrait: ReasoningPortrait = {
      mode: 'effort',
      defaultEnabled: false,
      effort: 'high',
      effortOptions: ['low', 'medium', 'high', 'xhigh', 'max']
    }
    const context = { providerKind: 'anthropic', modelId, reasoningPortrait }
    expect(dimModelParameters(base, context)).toEqual(baseParameters)
    for (const settings of [{ reasoningEffort: 'none' as const }, { thinkingBudget: 0 }]) {
      expect(dimModelParameters({ ...base, ...settings }, context)).toEqual({
        ...baseParameters,
        providerOptions: { anthropic: { thinking: { type: 'disabled' } } }
      })
    }
    expect(dimModelParameters({ ...base, thinkingBudget: 2048 }, context)).toEqual({
      ...baseParameters,
      providerOptions: { anthropic: { thinking: { type: 'adaptive' } } }
    })
    expect(dimModelParameters({ ...base, reasoningEffort: 'high' }, context)).toEqual({
      ...baseParameters,
      reasoning: { effort: 'high' },
      providerOptions: { anthropic: { thinking: { type: 'adaptive' } } }
    })
  }
)

it.each(['MiniMax-M3', 'vendor/minimax-m3-preview', 'minimax-m3.1-flash'])(
  'enables adaptive thinking for qualified/case-insensitive MiniMax family %s',
  (modelId) => {
    expect(
      dimModelParameters(base, { providerKind: 'anthropic', providerId: 'custom', modelId })
    ).toEqual({
      ...baseParameters,
      providerOptions: { anthropic: { thinking: { type: 'adaptive' } } }
    })
  }
)

it.each([
  'minimax-m3-free',
  'MiniMax-M3-Free',
  'minimax-m3.1-flash-free',
  'minimax-m3.1-flash:free',
  'minimax/minimax-m3.1-flash:free',
  'minimax-m3-preview:free'
])('does not enable MiniMax adaptive thinking for free SKU %s', (modelId) => {
  expect(
    dimModelParameters(base, { providerKind: 'anthropic', providerId: 'opencode', modelId })
  ).toEqual(baseParameters)
})

it.each(['minimax/MiniMax-M4', 'MiniMax-M4-Highspeed'])(
  'keeps %s adaptive when reasoning metadata is unavailable',
  (modelId) => {
    const context = { providerKind: 'anthropic', modelId }
    const adaptive = { anthropic: { thinking: { type: 'adaptive' } } }
    for (const settings of [
      {},
      { reasoningEffort: 'none' as const },
      { thinkingBudget: 0 },
      { thinkingBudget: 2048 }
    ]) {
      expect(dimModelParameters({ ...base, ...settings }, context)).toEqual({
        ...baseParameters,
        providerOptions: adaptive
      })
    }
    for (const thinkingBudget of [undefined, 0]) {
      expect(
        dimModelParameters({ ...base, thinkingBudget, reasoningEffort: 'low' }, context)
      ).toEqual({
        ...baseParameters,
        reasoning: { effort: 'low' },
        providerOptions: adaptive
      })
    }
  }
)

it('omits unsupported sampling keys while preserving passthrough zero temperature', () => {
  const omitSampling = {
    temperature: { mode: 'omit' as const },
    topP: { mode: 'omit' as const },
    reasoning: { mode: 'passthrough' as const }
  }
  const omitted = dimModelParameters(base, {
    providerKind: 'openai-compatible',
    requestPolicy: omitSampling
  })
  expect(omitted).toEqual({ maxTokens: 1024 })
  expect(omitted).not.toHaveProperty('temperature')
  expect(omitted).not.toHaveProperty('topP')

  const passthrough = {
    temperature: { mode: 'passthrough' as const },
    topP: { mode: 'passthrough' as const },
    reasoning: { mode: 'passthrough' as const }
  }
  expect(
    dimModelParameters(
      { ...base, temperature: 0 },
      { providerKind: 'openai-compatible', requestPolicy: passthrough }
    )
  ).toEqual({ ...baseParameters, temperature: 0 })

  const fixed = {
    temperature: { mode: 'fixed' as const, value: 1 },
    topP: { mode: 'passthrough' as const },
    reasoning: { mode: 'passthrough' as const }
  }
  expect(
    dimModelParameters(base, { providerKind: 'openai-compatible', requestPolicy: fixed })
  ).toEqual({ ...baseParameters, temperature: 1 })
})

it.each(['openai-compatible', 'anthropic'] as const)(
  'never sends a sampling temperature for the K3.1 family over %s',
  (providerKind) => {
    const parameters = dimModelParameters(
      { ...base, reasoningEffort: 'high' },
      {
        providerKind,
        modelId: 'kimi-k3.1-pro',
        requestPolicy: resolveModelRequestPolicy('moonshot', 'kimi-k3.1-pro', false)
      }
    )
    expect(parameters).not.toHaveProperty('temperature')
    expect(parameters).not.toHaveProperty('topP')
    expect(parameters.maxTokens).toBe(1024)
  }
)

it.each(['openai-compatible', 'anthropic'] as const)(
  'keeps the stored sampling values for adjustable models over %s',
  (providerKind) => {
    expect(
      dimModelParameters(base, {
        providerKind,
        modelId: 'kimi-k2.6',
        requestPolicy: resolveModelRequestPolicy('moonshot', 'gpt-5', false)
      })
    ).toMatchObject({ temperature: 0.7, topP: 0.9, maxTokens: 1024 })
  }
)
