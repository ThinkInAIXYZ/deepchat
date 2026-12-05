import { describe, expect, it } from 'vitest'
import { normalizeWorkspacePath } from '@shared/utils/filesystem'

describe('filesystem utilities', () => {
  it('normalizes trailing separators without collapsing filesystem roots', () => {
    expect(normalizeWorkspacePath('/workspace/')).toBe('/workspace')
    expect(normalizeWorkspacePath('C:\\workspace\\')).toBe('C:\\workspace')
    expect(normalizeWorkspacePath('/')).toBe('/')
    expect(normalizeWorkspacePath('///')).toBe('/')
    expect(normalizeWorkspacePath('C:\\')).toBe('C:\\')
    expect(normalizeWorkspacePath('C:////')).toBe('C:/')
    expect(normalizeWorkspacePath('  ')).toBe('')
  })
})
