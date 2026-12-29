import { describe, expect, it } from 'vitest'
import { resolveProviderId } from '../../../src/main/provider/providerId'

describe('resolveProviderId', () => {
  it('maps the MartLLM preset id to its provider-db catalog id', () => {
    expect(resolveProviderId('uberllm')).toBe('martllm')
  })

  it('keeps ids without an alias as they are', () => {
    expect(resolveProviderId('martllm')).toBe('martllm')
    expect(resolveProviderId('openai')).toBe('openai')
    expect(resolveProviderId(undefined)).toBeUndefined()
  })
})
