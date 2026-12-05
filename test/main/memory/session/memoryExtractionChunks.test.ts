import { describe, expect, it } from 'vitest'

import {
  MEMORY_EXTRACTION_CHUNK_CHAR_LIMIT,
  MEMORY_EXTRACTION_CHUNK_TOKEN_LIMIT,
  buildMemoryExtractionChunks
} from '@/memory/session/memoryExtractionChunks'
import { estimateTokens } from '@/memory/core/injectionPort'
import { renderExtractionEvidence } from '@/memory/core/extraction'

describe('buildMemoryExtractionChunks', () => {
  it('budgets evidence labels and preserves escape-heavy input', () => {
    const content = '\"\\\t\n'.repeat(4_000)
    const messages = [
      { orderSeq: 1, entryId: 11, role: 'user' as const, text: content },
      ...Array.from({ length: 800 }, (_, index) => ({
        orderSeq: index + 2,
        entryId: index + 12,
        role: 'user' as const,
        text: 'ok'
      }))
    ]
    const chunks = buildMemoryExtractionChunks(messages)
    expect(chunks.length).toBeGreaterThan(2)
    for (const chunk of chunks) {
      const payload = renderExtractionEvidence(chunk.evidence.map((item) => item.text))
      expect(estimateTokens(payload)).toBeLessThanOrEqual(MEMORY_EXTRACTION_CHUNK_TOKEN_LIMIT)
      expect(Array.from(payload).length).toBeLessThanOrEqual(MEMORY_EXTRACTION_CHUNK_CHAR_LIMIT)
    }
    expect(
      chunks
        .flatMap((chunk) => chunk.evidence)
        .filter((item) => item.sourceEntryId === 11)
        .map((item) => item.text.replace(/^User(?: \[fragment \d+\])?: /u, ''))
        .join('')
    ).toBe(content)
    expect(chunks.at(-1)?.cursorCommitOrderSeq).toBe(801)
  })

  it('does not commit an oversized message until its final Unicode-safe fragment', () => {
    const content = `${'😀'.repeat(15_000)}e\u0301`
    const chunks = buildMemoryExtractionChunks([
      { orderSeq: 7, entryId: 70, role: 'assistant', text: content }
    ])

    expect(chunks.length).toBeGreaterThan(1)
    expect(chunks.slice(0, -1).every((chunk) => chunk.cursorCommitOrderSeq === null)).toBe(true)
    expect(chunks.at(-1)?.cursorCommitOrderSeq).toBe(7)
    expect(chunks.flatMap((chunk) => chunk.sourceEntryIds)).toEqual(
      Array.from({ length: chunks.length }, () => 70)
    )
    expect(chunks.map((chunk) => chunk.text).join('')).not.toContain('\ud83d\n')
    expect(chunks.every((chunk) => chunk.evidence.every((item) => item.sourceEntryId === 70))).toBe(
      true
    )
    expect(
      chunks
        .flatMap((chunk) => chunk.evidence)
        .map((item) => item.text)
        .join('\n')
    ).toBe(chunks.map((chunk) => chunk.text).join('\n'))
  })
})
