import { describe, expect, it } from 'vitest'

import { pluralRules } from '@/i18n/pluralRules'

describe('ar-SA plural rules', () => {
  it('maps counts to the six CLDR categories', () => {
    const rule = pluralRules['ar-SA']
    const cases: Array<[number, number]> = [
      [0, 0],
      [1, 1],
      [2, 2],
      [3, 3],
      [10, 3],
      [11, 4],
      [99, 4],
      [100, 5],
      [102, 5],
      [103, 3],
      [111, 4]
    ]
    for (const [count, expected] of cases) {
      expect(rule(count, 6)).toBe(expected)
    }
  })

  it('keeps the default behaviour for three-form messages', () => {
    const rule = pluralRules['ar-SA']
    expect([0, 1, 5].map((count) => rule(count, 3))).toEqual([0, 1, 2])
  })
})
