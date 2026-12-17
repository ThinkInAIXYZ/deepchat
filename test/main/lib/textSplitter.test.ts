import { describe, expect, it } from 'vitest'
import { RecursiveCharacterTextSplitter } from '@/lib/textsplitters'

// Text without any separator falls through to the '' separator, which used to split
// by UTF-16 code unit and cut surrogate pairs / combining sequences in half.
describe('RecursiveCharacterTextSplitter', () => {
  it('does not cut surrogate pairs when falling back to the empty separator', async () => {
    const splitter = new RecursiveCharacterTextSplitter({ chunkSize: 5, chunkOverlap: 1 })

    const chunks = await splitter.splitText('😀'.repeat(20))

    expect(chunks.length).toBeGreaterThan(1)
    for (const chunk of chunks) {
      expect(chunk.isWellFormed()).toBe(true)
    }
  })

  it('keeps an Arabic letter together with its diacritics and ZWJ emoji sequences', async () => {
    const splitter = new RecursiveCharacterTextSplitter({ chunkSize: 4, chunkOverlap: 0 })
    const family = '👨‍👩‍👧'
    const word = 'بِسْمِ'

    const chunks = await splitter.splitText(`${word}${family}${word}${family}`)

    for (const chunk of chunks) {
      expect(chunk.isWellFormed()).toBe(true)
      expect(chunk.startsWith('\u200d')).toBe(false)
      expect(/^\p{M}/u.test(chunk)).toBe(false)
    }
  })
})
