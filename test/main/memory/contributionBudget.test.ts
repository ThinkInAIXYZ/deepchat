import { describe, expect, it } from 'vitest'

import {
  allocateMemoryContributionBudget,
  DIRECTIVE_TOKEN_CEILING,
  PERSONA_TOKEN_CEILING,
  PERSONA_TOKEN_FLOOR,
  QUERY_RECALL_TOKEN_RESERVATION,
  WORKING_TOKEN_CEILING,
  WORKING_TOKEN_FLOOR
} from '@/memory/core/contributionBudget'

const FULL_DEMAND = {
  directive: 1_000,
  persona: 1_000,
  working: 1_000,
  queryRecall: 1_000
}

describe('memory contribution budget allocator', () => {
  it('applies the directive ceiling, memory guarantees, and lane ceilings', () => {
    const decision = allocateMemoryContributionBudget({
      totalTokenBudget: 2_000,
      overheadTokens: 50,
      demand: FULL_DEMAND
    })

    expect(decision.allocated).toEqual({
      directive: DIRECTIVE_TOKEN_CEILING,
      persona: PERSONA_TOKEN_CEILING,
      working: WORKING_TOKEN_CEILING,
      queryRecall: 638
    })
    expect(decision.allocated.persona).toBeGreaterThanOrEqual(PERSONA_TOKEN_FLOOR)
    expect(decision.allocated.working).toBeGreaterThanOrEqual(WORKING_TOKEN_FLOOR)
    expect(decision.allocated.queryRecall).toBeGreaterThanOrEqual(QUERY_RECALL_TOKEN_RESERVATION)
    expect(decision.unallocatedTokens).toBe(0)
  })

  it('normalizes malformed values and is deterministic', () => {
    const input = {
      totalTokenBudget: 100.9,
      overheadTokens: Number.NaN,
      demand: {
        directive: -1,
        persona: 20.8,
        working: Number.POSITIVE_INFINITY,
        queryRecall: 20.8
      }
    }

    const first = allocateMemoryContributionBudget(input)
    const second = allocateMemoryContributionBudget(input)

    expect(first).toEqual(second)
    expect(first.totalTokenBudget).toBe(100)
    expect(first.demand).toEqual({
      directive: 0,
      persona: 20,
      working: 0,
      queryRecall: 20
    })
  })
})
