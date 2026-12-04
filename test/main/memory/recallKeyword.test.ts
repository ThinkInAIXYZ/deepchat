import { describe, expect, it } from 'vitest'

import { extractRecallKeywordCandidates } from '@/memory/core/recallKeyword'

describe('recall keyword selection', () => {
  it('extracts ascii, code-like, and CJK candidates without duplicates', () => {
    const candidates = extractRecallKeywordCandidates(
      'Please retry api/v1.redis_error in 中文回答问题 and retry api/v1.redis_error'
    )

    expect(candidates.map((candidate) => [candidate.term, candidate.kind])).toEqual([
      ['please', 'ascii'],
      ['retry', 'ascii'],
      ['api/v1.redis_error', 'code'],
      ['中文回答', 'cjk'],
      ['文回答问', 'cjk'],
      ['回答问题', 'cjk'],
      ['and', 'ascii']
    ])
  })
})
