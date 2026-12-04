import { describe, expect, it, vi } from 'vitest'
import { extractPlainUrlFromClipboard, normalizeSingleHttpUrl } from '@/lib/clipboardUrlPaste'

function createClipboardData(data: Record<string, string>) {
  return {
    getData: vi.fn((format: string) => data[format] || '')
  }
}

describe('clipboardUrlPaste', () => {
  it('extracts a single URL from text/uri-list when plain text is absent', () => {
    const clipboard = createClipboardData({
      'text/uri-list': '# copied from browser\nhttps://example.com/path\n'
    })

    expect(extractPlainUrlFromClipboard(clipboard)).toBe('https://example.com/path')
  })

  it('rejects leftover markup around a URL', () => {
    expect(normalizeSingleHttpUrl('https://example.com</a>')).toBeNull()
  })
})
