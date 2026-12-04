import { describe, expect, it } from 'vitest'
import { isJevJudgmentModelId } from '../../../src/shared/jevProtocol'

describe('isJevJudgmentModelId', () => {
  it('recognizes the Jev namespace and family, whatever the casing and padding', () => {
    expect(isJevJudgmentModelId('typesafe/jev')).toBe(true)
    expect(isJevJudgmentModelId(' JEV ')).toBe(true)
    expect(isJevJudgmentModelId('jev-latest')).toBe(true)
    expect(isJevJudgmentModelId('jev-1.13.0')).toBe(true)
    // A versioned third-party id stays in the family.
    expect(isJevJudgmentModelId('typesafe/jev-1.14.0')).toBe(true)
  })
})
