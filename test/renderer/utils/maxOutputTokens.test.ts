import { describe, it, expect } from 'vitest'
import { calculateSafeDefaultMaxTokens, GLOBAL_OUTPUT_TOKEN_MAX } from '@/utils/maxOutputTokens'

describe('calculateSafeDefaultMaxTokens', () => {
  describe('base cases', () => {
    it('should cap at global limit (model 200k → 32000)', () => {
      const result = calculateSafeDefaultMaxTokens({
        modelMaxTokens: 200000,
        reasoningSupported: false
      })
      expect(result).toBe(32000)
    })
  })

  describe('thinking mode with reasoning supported', () => {
    it('should allow user config when fits within limit (user 6k, budget 20k, limit 32k → 6k)', () => {
      const result = calculateSafeDefaultMaxTokens({
        modelMaxTokens: 200000,
        reasoningSupported: true,
        thinkingBudget: 20000
      })
      expect(result).toBe(12000)
    })
  })

  describe('reasoning not supported', () => {
    it('should ignore thinkingBudget when reasoning false (budget 20k, model 200k → 32k)', () => {
      const result = calculateSafeDefaultMaxTokens({
        modelMaxTokens: 200000,
        reasoningSupported: false,
        thinkingBudget: 20000
      })
      expect(result).toBe(32000)
    })
  })

  describe('edge cases', () => {
    it('should handle model limit exactly equal to thinking budget (32k model, 32k budget → 0)', () => {
      const result = calculateSafeDefaultMaxTokens({
        modelMaxTokens: 32000,
        reasoningSupported: true,
        thinkingBudget: 32000
      })
      expect(result).toBe(0)
    })
  })

  describe('real-world scenarios', () => {
    it('scenario: new conversation with reasoning model and budget', () => {
      const result = calculateSafeDefaultMaxTokens({
        modelMaxTokens: 200000,
        reasoningSupported: true,
        thinkingBudget: 12000
      })
      expect(result).toBe(20000)
    })
  })
})

describe('GLOBAL_OUTPUT_TOKEN_MAX', () => {
  it('should be 32000', () => {
    expect(GLOBAL_OUTPUT_TOKEN_MAX).toBe(32000)
  })
})
