import { describe, expect, it } from 'vitest'
import {
  applyModelRequestPolicy,
  isKimiK3ModelId,
  isMiniMaxM3AdaptiveThinkingModel,
  resolveAnthropicThinking,
  resolveCapabilityAwareRequestParameterPolicy,
  resolveModelRequestPolicy
} from '../../../src/shared/modelRequestPolicy'

describe('moonshot Kimi temperature policy', () => {
  it.each([
    ['moonshot', 'kimi-k3'],
    ['new-api', 'kimi-k3'],
    ['new-api', 'moonshot/kimi-k3'],
    ['new-api', 'moonshotai/kimi-k3'],
    ['new-api', 'models/moonshotai/kimi-k3'],
    ['new-api', 'MOONSHOTAI/KIMI-K3'],
    ['aihubmix', 'coding-kimi-k3'],
    ['aihubmix', 'coding-kimi-k3-free'],
    ['zenmux', 'moonshotai/kimi-k3-free'],
    ['new-api', 'kimi_k3']
  ])(
    'recognizes exact K3 identities for %s including qualified aliases: %s',
    (providerId, modelId) => {
      expect(isKimiK3ModelId(modelId)).toBe(true)
      expect(resolveModelRequestPolicy(providerId, modelId, false)).toEqual({
        temperature: { mode: 'omit' },
        topP: { mode: 'omit' },
        reasoning: { mode: 'fixed', value: true }
      })
    }
  )

  it.each([
    ['moonshot', 'kimi-k3.1-pro'],
    ['moonshot', 'kimi-k3.1-pro-highspeed'],
    ['openrouter', 'moonshotai/kimi-k3.1-pro'],
    ['openrouter', 'moonshotai/kimi-k3.1-pro:batch'],
    ['aihubmix', 'coding-kimi-k3.1-pro'],
    ['new-api', 'kimi_k3_1_pro'],
    ['new-api', 'kimi-k3.1'],
    ['custom', 'kimi-k3-fast'],
    ['ollama', 'kimi-k3:cloud'],
    ['doubao', 'kimi-k3-1-pro-261024']
  ])(
    'omits temperature for every K3.1 identity regardless of catalog flags: %s/%s',
    (providerId, modelId) => {
      expect(isKimiK3ModelId(modelId)).toBe(true)
      expect(resolveModelRequestPolicy(providerId, modelId, false)).toEqual({
        temperature: { mode: 'omit' },
        topP: { mode: 'omit' },
        reasoning: { mode: 'fixed', value: true }
      })
    }
  )

  it.each([
    'kimi-k3-preview',
    'kimi-k30',
    'not-kimi-k3-model',
    'kimi-k3:thinking',
    'coding-kimi-k3-preview',
    'kimi-k3-1-pro-abliterated'
  ])('does not apply K3 policy to substring or variant matches: %s', (modelId) => {
    expect(isKimiK3ModelId(modelId)).toBe(false)
    expect(resolveModelRequestPolicy('new-api', modelId, false)).toEqual({
      temperature: { mode: 'passthrough' },
      topP: { mode: 'passthrough' },
      reasoning: { mode: 'passthrough' }
    })
  })

  it('normalizes unsupported temperature into effective omit without overriding explicit policy', () => {
    const passthrough = resolveModelRequestPolicy('openai', 'gpt-5', false).temperature

    expect(resolveCapabilityAwareRequestParameterPolicy(passthrough, false)).toEqual({
      mode: 'omit'
    })
    expect(resolveCapabilityAwareRequestParameterPolicy(passthrough, undefined)).toEqual({
      mode: 'passthrough'
    })

    const fixed = resolveModelRequestPolicy('moonshot', 'kimi-k2.6', true).temperature
    expect(resolveCapabilityAwareRequestParameterPolicy(fixed, false)).toEqual({
      mode: 'fixed',
      value: 1
    })

    const miniMaxOmit = resolveModelRequestPolicy('minimax', 'MiniMax-M3', true).temperature
    expect(resolveCapabilityAwareRequestParameterPolicy(miniMaxOmit, true)).toEqual({
      mode: 'omit'
    })
  })
})

describe('MiniMax-M3 thinking temperature policy', () => {
  const omitTemperaturePolicy = {
    temperature: { mode: 'omit' },
    topP: { mode: 'passthrough' },
    reasoning: { mode: 'passthrough' }
  }
  const passthroughPolicy = {
    temperature: { mode: 'passthrough' },
    topP: { mode: 'passthrough' },
    reasoning: { mode: 'passthrough' }
  }

  it.each([
    ['minimax', 'MiniMax-M3'],
    ['minimax', 'minimax-m3'],
    ['minimax', 'MiniMaxAI/MiniMax-M3'],
    ['minimax-cn', 'MiniMax-M3'],
    ['minimax-global', 'minimax-m3']
  ])('omits temperature for %s/%s when thinking is enabled', (providerId, modelId) => {
    expect(isMiniMaxM3AdaptiveThinkingModel(providerId, modelId)).toBe(true)
    expect(resolveModelRequestPolicy(providerId, modelId, true)).toEqual(omitTemperaturePolicy)
  })

  it.each([
    ['minimax', 'MiniMax-M3'],
    ['minimax-cn', 'minimax-m3'],
    ['minimax-global', 'MiniMaxAI/MiniMax-M3']
  ])('keeps temperature for %s/%s when thinking is disabled', (providerId, modelId) => {
    expect(resolveModelRequestPolicy(providerId, modelId, false)).toEqual(passthroughPolicy)
    expect(resolveModelRequestPolicy(providerId, modelId, undefined)).toEqual(passthroughPolicy)
  })

  it.each([
    ['minimax', 'MiniMax-M2.5'],
    ['minimax', 'minimax-m2.7'],
    ['minimax', 'minimax-m3-free'],
    ['minimax', 'minimax-m3:thinking'],
    ['openrouter', 'minimax/minimax-m3'],
    ['openai', 'MiniMax-M3'],
    ['anthropic', 'claude-opus-4-7']
  ])('does not apply MiniMax-M3 thinking policy to %s/%s', (providerId, modelId) => {
    expect(isMiniMaxM3AdaptiveThinkingModel(providerId, modelId)).toBe(false)
    expect(resolveModelRequestPolicy(providerId, modelId, true)).toEqual(passthroughPolicy)
  })

  it('applies MiniMax-M3 omit without mutating stored generation settings', () => {
    const stored = {
      reasoning: true,
      temperature: 0.6,
      topP: 0.8
    }
    const effective = applyModelRequestPolicy(
      stored,
      resolveModelRequestPolicy('minimax', 'MiniMax-M3', stored.reasoning)
    )

    expect(effective).toEqual({
      reasoning: true,
      temperature: undefined,
      topP: 0.8
    })
    expect(stored).toEqual({
      reasoning: true,
      temperature: 0.6,
      topP: 0.8
    })
  })
})

describe('Anthropic MiniMax thinking identity', () => {
  const adaptiveThinking = { thinking: { type: 'adaptive' as const }, effort: undefined }

  it.each(['MiniMax-M3', 'minimax-m3', 'MiniMaxAI/MiniMax-M3', 'vendor/minimax-m3-preview'])(
    'enables adaptive thinking for MiniMax-M3 identity %s',
    (modelId) => {
      expect(resolveAnthropicThinking(modelId, null, {})).toEqual(adaptiveThinking)
    }
  )

  it.each(['minimax-m3.1-flash', 'MiniMax-M3.1-Flash', 'minimax/minimax-m3.1-flash'])(
    'keeps adaptive thinking for MiniMax-M3.1 Flash identity %s',
    (modelId) => {
      expect(resolveAnthropicThinking(modelId, null, {})).toEqual(adaptiveThinking)
    }
  )

  it.each([
    'minimax-m3-free',
    'MiniMax-M3-Free',
    'opencode/minimax-m3-free',
    'minimax-m3.1-flash-free',
    'minimax-m3.1-flash:free',
    'minimax/minimax-m3.1-flash:free',
    'minimax-m3-preview:free',
    'minimax-m3:thinking',
    'minimax-m30'
  ])('does not treat %s as MiniMax-M3 adaptive thinking', (modelId) => {
    expect(resolveAnthropicThinking(modelId, null, {})).toEqual({ effort: undefined })
  })

  it.each(['minimax-m4', 'MiniMax-M4-Highspeed', 'minimax/minimax-m4-highspeed'])(
    'keeps MiniMax-M4 family %s adaptive without reasoning metadata',
    (modelId) => {
      expect(resolveAnthropicThinking(modelId, null, { reasoningEffort: 'none' })).toEqual({
        thinking: { type: 'adaptive' },
        effort: undefined
      })
    }
  )
})
