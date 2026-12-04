import { describe, expect, it } from 'vitest'
import { checkRequiresRebuild } from '../../../src/shared/provider-operations'

describe('checkRequiresRebuild', () => {
  it('requires a rebuild for the credential and endpoint fields', () => {
    expect(checkRequiresRebuild({ apiKey: 'sk-test' })).toBe(true)
    expect(checkRequiresRebuild({ baseUrl: 'https://example.com/v1' })).toBe(true)
    expect(checkRequiresRebuild({ enable: true })).toBe(true)
  })
})
