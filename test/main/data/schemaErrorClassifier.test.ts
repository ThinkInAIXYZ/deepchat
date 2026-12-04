import { describe, expect, it } from 'vitest'
import { buildDatabaseRepairSuggestedIntent } from '../../../src/main/data/schemaErrorClassifier'

describe('schemaErrorClassifier', () => {
  it('builds a semantic repair suggestion for repairable schema errors', () => {
    expect(
      buildDatabaseRepairSuggestedIntent(
        new Error('table deepchat_sessions has 14 columns but 16 values were supplied')
      )
    ).toEqual({
      code: 'databaseSecurity.repairSuggested',
      reason: 'column-count-mismatch',
      dedupeKey: 'column-count-mismatch:deepchat_sessions'
    })
  })
})
