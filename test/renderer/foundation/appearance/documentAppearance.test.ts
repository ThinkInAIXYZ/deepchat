import { afterEach, describe, expect, it, vi } from 'vitest'
import { resolveDocumentDirection } from '@/foundation/appearance/documentAppearance'

describe('applyDocumentAppearance', () => {
  afterEach(() => {
    document.documentElement.className = ''
    document.body.className = ''
    document.documentElement.lang = ''
    document.documentElement.dir = ''
    delete document.documentElement.dataset.theme
    vi.restoreAllMocks()
  })

  it('resolves direction from the persisted locale', () => {
    expect(resolveDocumentDirection('he-IL')).toBe('rtl')
    expect(resolveDocumentDirection('ar-SA')).toBe('rtl')
    expect(resolveDocumentDirection('ug-CN')).toBe('rtl')
    expect(resolveDocumentDirection('zh-CN')).toBe('auto')
  })
})
