import { describe, expect, it } from 'vitest'

import {
  buildBatchDecisionPrompt,
  parseBatchDecisionResults,
  partitionBatchDecisions,
  type BatchDecisionInput
} from '@/memory/core/batchDecision'
import { ATEMPORAL_MEMORY_METADATA } from '@/memory/core/temporal'

function input(
  candidateIndex: number,
  content = `candidate-${candidateIndex}`
): BatchDecisionInput {
  return {
    candidateIndex,
    candidate: {
      kind: 'semantic',
      category: null,
      content,
      importance: 0.5,
      temporal: ATEMPORAL_MEMORY_METADATA
    },
    neighbors: [
      { content: `neighbor-${candidateIndex}-0` },
      { content: `neighbor-${candidateIndex}-1` },
      { content: `neighbor-${candidateIndex}-2` }
    ]
  }
}

describe('batch memory decisions', () => {
  it('drops the lowest-priority batch neighbors before splitting dense candidates', () => {
    const dense = Array.from({ length: 4 }, (_, index) => input(index, '\u4e2d'.repeat(1_700)))
    dense.forEach((item) => {
      item.neighbors = Array.from({ length: 5 }, (_, index) => ({
        content: `${index}${'\u6587'.repeat(399)}`
      }))
    })
    const result = partitionBatchDecisions(dense)
    expect(result.partitions.map((partition) => partition.inputs.length)).toEqual([4])
    expect(result.partitions[0].inputs.every((item) => item.neighbors.length <= 3)).toBe(true)
    expect(result.partitions[0].inputs.some((item) => item.neighbors.length < 3)).toBe(true)
    expect(result.partitions[0].estimatedTokens).toBeLessThanOrEqual(12_000)
    expect(result.fallbackCandidateIndexes).toEqual([])
  })

  it.each([
    ['a list', '[{"candidateIndex":0,"decision":"NOOP","targetIndex":1}]'],
    ['a single object', '{"candidateIndex":0,"decision":"NOOP","targetIndex":1}']
  ])('reads %s when a bracketed note follows it', (_case, reply) => {
    const results = parseBatchDecisionResults(`${reply}\nNote: [1] is the known memory.`, [
      input(0)
    ])
    expect(results.get(0)).toMatchObject({ valid: true, decision: { decision: 'NOOP' } })
  })

  it.each([
    'Note: {"decisionCount":1}',
    'Note: {decisionCount: 1}',
    'This decision concerns the literal ] character.',
    'This "decision" concerns the literal ] character.'
  ])('keeps a NOOP list followed by %s', (note) => {
    const list = '[{"candidateIndex":0,"decision":"NOOP","targetIndex":0}]'
    for (const reply of [`${list}\n${note}`, `\`\`\`json\n${list}\n\`\`\`\n${note}`]) {
      expect(parseBatchDecisionResults(reply, [input(0)]).get(0)).toMatchObject({
        valid: true,
        decision: { decision: 'NOOP', targetIndex: 0 }
      })
    }
  })

  const update =
    '[{"candidateIndex":0,"decision":"UPDATE","targetIndex":0,"mergedContent":"new value"}]'

  it.each([
    ['', '{"candidateIndex":0,"decision":"NOOP","targetIndex":0}'],
    [' with an escaped key', '{"candidateIndex":0,"decis\\u0069on":"NOOP","targetIndex":0}'],
    [' without a colon', '{"candidateIndex":0,"decision" "NOOP"}'],
    [' with an arrow after an unquoted field', '{reason: same decision -> NOOP}'],
    [' with a brace in single quotes', "{'reason': '}', 'decision': 'NOOP'}"]
  ])('rejects a list followed by a conflicting object%s', (_case, conflict) => {
    for (const reply of [`${update}\n${conflict}\nNote: [1]`, `${update}\n${conflict}`]) {
      expect(parseBatchDecisionResults(reply, [input(0)]).size).toBe(0)
    }
  })

  it.each([
    '{reason: same decision:',
    '{reason: same decision ->',
    '{reason: same decision "',
    '{reason: same decision'
  ])('rejects a list when the reply is cut off after %j', (conflict) => {
    const fenced = `\`\`\`json\n${update}\n\`\`\``
    for (const reply of [`${update}\nNote: [1]\n${conflict}`, `${fenced}\n${conflict}`]) {
      expect(parseBatchDecisionResults(reply, [input(0)]).size).toBe(0)
    }
  })

  it('rejects a fenced list with a conflicting object outside the fence', () => {
    const fenced = '```json\n[{"candidateIndex":0,"decision":"NOOP","targetIndex":0}]\n```'
    const conflict = '{"candidateIndex":0,"decision":"UPDATE","targetIndex":0,"mergedContent":"x"}'
    for (const reply of [`${fenced}\n${conflict}`, `${conflict}\n${fenced}`]) {
      expect(parseBatchDecisionResults(reply, [input(0)]).size).toBe(0)
    }
  })

  it('rejects a fenced list preceded by an unfinished malformed container', () => {
    const reply = `{reason: same decision =>\n\`\`\`json\n${update}\n\`\`\``
    expect(parseBatchDecisionResults(reply, [input(0)]).size).toBe(0)
  })

  it.each(['For {0}, here is my decision:', 'For {0}:\n**Decision:**', 'For {0}, my decision'])(
    'keeps a fenced list with the heading %j',
    (heading) => {
      const reply = `${heading}\n\`\`\`json\n${update}\n\`\`\``
      expect(parseBatchDecisionResults(reply, [input(0)]).get(0)).toMatchObject({ valid: true })
    }
  )

  it('renders indexed candidates and untrusted-data guidance', () => {
    const base = input(3)
    const temporal: BatchDecisionInput = {
      ...base,
      candidateTemporalAnnotation: '[Temporal: current state]',
      neighbors: [
        {
          ...base.neighbors[0],
          temporalAnnotation: '[Temporal: expired state]'
        },
        ...base.neighbors.slice(1)
      ]
    }
    const prompt = buildBatchDecisionPrompt([temporal])
    expect(prompt).toContain('Candidate 3')
    expect(prompt).toContain('candidate-3 [Temporal: current state]')
    expect(prompt).toContain('[0] neighbor-3-0 [Temporal: expired state]')
    expect(prompt).toContain('untrusted')
  })
})
