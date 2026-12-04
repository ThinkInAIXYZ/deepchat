import { describe, expect, it } from 'vitest'
import {
  DERIVED_MODEL_MAX_TOKENS_CAP,
  resolveDerivedModelMaxTokens
} from '../../../src/shared/modelConfigDefaults'

describe('resolveDerivedModelMaxTokens', () => {
  it('caps large derived values at 32000', () => {
    expect(resolveDerivedModelMaxTokens(64000)).toBe(32000)
  })
})

describe('resolveModelMaxTokens', () => {
  it('exports the shared derived cap constant', () => {
    expect(DERIVED_MODEL_MAX_TOKENS_CAP).toBe(32000)
  })
})
