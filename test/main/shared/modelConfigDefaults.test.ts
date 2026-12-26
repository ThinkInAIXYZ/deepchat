import { describe, expect, it } from 'vitest'
import {
  resolveDerivedModelMaxTokens,
  resolveModelTokenLimits
} from '../../../src/shared/modelConfigDefaults'

describe('resolveDerivedModelMaxTokens', () => {
  it('caps large derived values at 32000', () => {
    expect(resolveDerivedModelMaxTokens(64000)).toBe(32000)
  })
})

describe('resolveModelTokenLimits', () => {
  it('fills a missing context without capping an explicit user output', () => {
    expect(resolveModelTokenLimits(undefined, 64_000)).toEqual({
      contextLength: 1_000_000,
      maxTokens: 64_000
    })
  })
})
