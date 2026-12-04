import { describe, expect, it, beforeEach, vi } from 'vitest'
import { isValidExternalUrl } from '@shared/externalUrl'

describe('external URL validation', () => {
  beforeEach(() => {
    vi.clearAllMocks()
  })

  it('allows only approved external URL protocols', () => {
    expect(isValidExternalUrl('https://example.com')).toBe(true)
    expect(isValidExternalUrl('http://example.com')).toBe(true)
    expect(isValidExternalUrl('mailto:test@example.com')).toBe(true)
    expect(isValidExternalUrl('tel:+123456789')).toBe(true)
    expect(isValidExternalUrl('DEEPCHAT://provider/install')).toBe(true)

    expect(isValidExternalUrl('calculator://')).toBe(false)
    expect(isValidExternalUrl('smb://host/share')).toBe(false)
    expect(isValidExternalUrl('file:///etc/passwd')).toBe(false)
    expect(isValidExternalUrl('javascript:alert(1)')).toBe(false)
    expect(isValidExternalUrl('not a url')).toBe(false)
  })
})
