import { describe, expect, it } from 'vitest'
import {
  getMarkstreamLanguageFromFilename,
  normalizeMarkstreamCodeFenceLanguages
} from '@/lib/markstreamLanguage'

describe('Markstream language normalization', () => {
  it.each([
    ['/tmp/example.ts', 'typescript'],
    ['/tmp/example.sh', 'shell'],
    ['/tmp/example.conf', 'ini'],
    ['/tmp/example.f90', 'fortran-free-form'],
    ['/tmp/.htaccess', 'apache'],
    ['/tmp/.gitignore', 'plaintext'],
    ['/tmp/unknown', 'plain']
  ])('maps %s to a stream-diffs language', (filename, expected) => {
    expect(getMarkstreamLanguageFromFilename(filename)).toBe(expected)
  })

  it.each([
    ['zsh', 'shell'],
    ['plaintext', 'plain']
  ])('rewrites the %s fence alias to %s', (language, expected) => {
    expect(normalizeMarkstreamCodeFenceLanguages(`\`\`\`${language}\nvalue\n\`\`\``)).toBe(
      `\`\`\`${expected}\nvalue\n\`\`\``
    )
  })
})
