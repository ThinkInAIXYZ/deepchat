import { describe, expect, it } from 'vitest'

import { MaintenanceBudget } from '@/memory/core/maintenanceBudget'

describe('MaintenanceBudget', () => {
  it('enforces non-borrowable step quotas and the global token ceiling', () => {
    const budget = new MaintenanceBudget()
    expect(Array.from({ length: 4 }, () => budget.reserve('challenge', 1_000))).toEqual([
      true,
      true,
      true,
      true
    ])
    expect(budget.reserve('challenge', 1)).toBe(false)
    expect(budget.reserve('merge', 9_000)).toBe(true)
    expect(budget.reserve('merge', 9_000)).toBe(true)
    expect(budget.reserve('reflection', 5_001)).toBe(false)
    expect(budget.snapshot()).toMatchObject({
      calls: 6,
      inputTokens: 22_000,
      deniedByStep: { challenge: 1, merge: 0, reflection: 1, persona: 0 }
    })
  })
})
